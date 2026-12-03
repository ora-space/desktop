//! HTTP(S) download backend built on `reqwest`.
//!
//! This backend streams a remote response straight to a verified destination while honoring byte
//! limits, per-phase timeouts, retries with backoff, progress callbacks, and cancellation. It talks
//! to the outside world through the injected `ProxyConfig` and the standard proxy environment
//! variables, so it needs an async runtime provided by the caller.

use sha2::{Digest, Sha256};
use std::error::Error as StdError;
use std::fs::File;
use std::future::Future;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

use super::error::{DownloadError, TimeoutPhase};
use super::progress::Progress;
use super::proxy::{Proxy, ProxyConfig, resolve_proxy};
use super::target::{io_error, remove_temporary, rename_over, temporary_sibling};
use super::types::{
    DownloadOptions, DownloadOutcome, DownloadRequest, DownloadSource, HttpDownload,
};
use super::{HostProxy, HostProxyError};

/// User-Agent sent unless the caller overrides it on the downloader.
const DEFAULT_USER_AGENT: &str = "Ora-Desktop";
/// FNV prime and offset used to derive a deterministic per-attempt jitter without a RNG dependency.
const FNV_PRIME: u64 = 0x100000001b3;
const FNV_OFFSET: u64 = 0xcbf29ce484222325;

/// Fetches remote release artifacts over HTTP(S) with progress, retries, and cancellation.
///
/// Construct one per stable proxy/User-Agent configuration and reuse it; each request still rebuilds
/// the underlying client so a proxy change is picked up without restarting.
#[derive(Clone, Debug)]
pub struct ReqwestDownloader {
    proxy_config: ProxyConfig,
    host_proxy: Option<HostProxy>,
    user_agent: String,
    tls_extra_roots: Vec<rustls::pki_types::CertificateDer<'static>>,
}

impl ReqwestDownloader {
    /// Creates a downloader using `proxy_config` and a default User-Agent.
    pub fn new(proxy_config: ProxyConfig) -> Self {
        Self {
            proxy_config,
            host_proxy: None,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            tls_extra_roots: Vec::new(),
        }
    }

    /// Creates a host-routed downloader that reapplies policy to each allowed redirect.
    pub fn for_host_proxy(policy: HostProxy) -> Self {
        Self {
            host_proxy: Some(policy),
            ..Self::new(ProxyConfig::default())
        }
    }

    /// Adds a private CA root to explicit test trust for deterministic HTTPS regression tests.
    #[cfg(test)]
    pub(crate) fn with_extra_tls_root(
        mut self,
        root: rustls::pki_types::CertificateDer<'static>,
    ) -> Self {
        self.tls_extra_roots.push(root);
        self
    }

    /// Builds a downloader with an explicit User-Agent, useful for gateway/CDN identification.
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// Runs one download, retrying transient failures with exponential backoff and jitter.
    async fn download_inner(
        &self,
        request: DownloadRequest,
    ) -> Result<DownloadOutcome, DownloadError> {
        self.download_signed(request, &[]).await
    }

    /// Runs one download with extra request headers, used by SigV4-signed S3 GETs.
    pub(crate) async fn download_with_headers(
        &self,
        request: DownloadRequest,
        extra_headers: &[(String, String)],
    ) -> Result<DownloadOutcome, DownloadError> {
        self.download_signed(request, extra_headers).await
    }

    /// Resolves the URL and drives retries, attaching `extra_headers` to every attempt.
    async fn download_signed(
        &self,
        request: DownloadRequest,
        extra_headers: &[(String, String)],
    ) -> Result<DownloadOutcome, DownloadError> {
        let url = match &request.source {
            DownloadSource::Url(url) => url.clone(),
            DownloadSource::Local(_) => {
                return Err(DownloadError::InvalidSource(
                    "local sources require the local downloader".to_owned(),
                ));
            }
            DownloadSource::S3 { .. } => {
                return Err(DownloadError::InvalidSource(
                    "S3 object-key sources require the S3-aware downloader".to_owned(),
                ));
            }
        };

        let extra_headers = extra_headers.to_vec();
        let operation = async {
            self.attempt_with_retries(&request, &url, &extra_headers)
                .await
        };
        match request.options.total_timeout {
            Some(total) => tokio::time::timeout(total, operation).await.map_err(|_| {
                DownloadError::Timeout {
                    phase: TimeoutPhase::Total,
                }
            })?,
            None => operation.await,
        }
    }

    /// Runs the per-attempt loop, sleeping and retrying only when the failure looks transient.
    async fn attempt_with_retries(
        &self,
        request: &DownloadRequest,
        url: &Url,
        extra_headers: &[(String, String)],
    ) -> Result<DownloadOutcome, DownloadError> {
        let mut attempts: u32 = 0;
        loop {
            if attempts > 0 {
                tokio::time::sleep(retry_delay(
                    request.options.retry_base_delay,
                    attempts,
                    url.as_str(),
                ))
                .await;
            }
            match self.single_attempt(request, url, extra_headers).await {
                Ok(outcome) => return Ok(outcome),
                Err(error) if is_retryable(&error) && attempts < request.options.max_retries => {
                    attempts += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Executes one non-retrying download attempt against `url`.
    async fn single_attempt(
        &self,
        request: &DownloadRequest,
        url: &Url,
        extra_headers: &[(String, String)],
    ) -> Result<DownloadOutcome, DownloadError> {
        let temporary = temporary_sibling(&request.destination);
        if let Some(parent) = request.destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| io_error(&request.destination, error))?;
        }

        let mut response = self.send(&request.options, url, extra_headers).await?;
        let status = response.status().as_u16();
        if !response.status().is_success() {
            remove_temporary(&temporary);
            return Err(DownloadError::HttpStatus {
                url: url.clone(),
                status,
            });
        }
        let total = response.content_length();
        let mut output = File::create(&temporary).map_err(|error| {
            remove_temporary(&temporary);
            io_error(&temporary, error)
        })?;
        let mut hasher = Sha256::new();
        let mut transferred: u64 = 0;

        loop {
            if let Some(token) = &request.cancel
                && token.is_cancelled()
            {
                remove_temporary(&temporary);
                return Err(DownloadError::Cancelled);
            }
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(error) => {
                    remove_temporary(&temporary);
                    return Err(network_error(url, error));
                }
            };
            if let Some(limit) = request.options.max_bytes
                && transferred + chunk.len() as u64 > limit
            {
                remove_temporary(&temporary);
                return Err(DownloadError::TooLarge {
                    url: url.clone(),
                    limit,
                });
            }
            output.write_all(&chunk).map_err(|error| {
                remove_temporary(&temporary);
                io_error(&temporary, error)
            })?;
            hasher.update(&chunk);
            transferred += chunk.len() as u64;
            if let Some(callback) = &request.progress {
                callback(Progress {
                    bytes: transferred,
                    total,
                });
            }
        }
        output.flush().map_err(|error| {
            remove_temporary(&temporary);
            io_error(&temporary, error)
        })?;
        output.sync_all().map_err(|error| {
            remove_temporary(&temporary);
            io_error(&temporary, error)
        })?;

        let digest: [u8; 32] = hasher.finalize().into();
        if let Some(checksum) = &request.checksum
            && checksum.digest() != digest.as_slice()
        {
            remove_temporary(&temporary);
            return Err(DownloadError::ChecksumMismatch {
                url: url.clone(),
                expected: checksum.digest().to_vec(),
                actual: digest.to_vec(),
            });
        }
        rename_over(&request.destination, &temporary)?;
        Ok(DownloadOutcome {
            bytes: transferred,
            sha256: digest,
        })
    }

    /// Follows redirects within one time budget and returns the final status and URL without reading the body.
    #[cfg(test)]
    pub(super) async fn probe(
        &self,
        url: Url,
        timeout: Duration,
    ) -> Result<(u16, Url), DownloadError> {
        let options = DownloadOptions {
            connect_timeout: Some(timeout),
            per_attempt_timeout: Some(timeout),
            total_timeout: Some(timeout),
            max_retries: 0,
            ..DownloadOptions::default()
        };
        let operation = async {
            let response = self.send(&options, &url, &[]).await?;
            Ok((response.status().as_u16(), response.url().clone()))
        };
        match tokio::time::timeout(timeout, operation).await {
            Ok(result) => result,
            Err(_) => Err(DownloadError::Timeout {
                phase: TimeoutPhase::Total,
            }),
        }
    }

    /// Sends a GET and follows unsigned host-routed redirects with fresh route selection.
    async fn send(
        &self,
        options: &DownloadOptions,
        url: &Url,
        headers: &[(String, String)],
    ) -> Result<reqwest::Response, DownloadError> {
        let mut current = url.clone();
        for hop in 0..=10 {
            let client = self.build_client(options, &current)?;
            let mut request = client.get(current.clone());
            for (name, value) in headers {
                request = request.header(name.as_str(), value.as_str());
            }
            let response = request.send().await.map_err(|error| {
                if self.host_proxy.is_some() && super::host_proxy::is_proxy_auth_failure(&error) {
                    return proxy_error(HostProxyError::Authentication);
                }
                network_error(&current, error)
            })?;
            if self.host_proxy.is_some() && response.status().as_u16() == 407 {
                return Err(proxy_error(HostProxyError::Authentication));
            }
            if self.host_proxy.is_none()
                || !headers.is_empty()
                || !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308)
            {
                return Ok(response);
            }
            let Some(location) = response.headers().get(reqwest::header::LOCATION) else {
                return Ok(response);
            };
            let next = location
                .to_str()
                .ok()
                .and_then(|location| current.join(location).ok());
            current = next
                .filter(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.username().is_empty()
                        && url.password().is_none()
                })
                .ok_or_else(|| {
                    DownloadError::InvalidSource("invalid download redirect".to_owned())
                })?;
            if hop == 10 {
                return Err(DownloadError::InvalidSource(
                    "too many download redirects".to_owned(),
                ));
            }
        }
        unreachable!("redirect loop has a fixed limit")
    }

    /// Builds a per-request client with the resolved proxy and the requested timeouts.
    fn build_client(
        &self,
        options: &DownloadOptions,
        url: &Url,
    ) -> Result<reqwest::Client, DownloadError> {
        let tls_config =
            platform_tls_config(&self.tls_extra_roots).map_err(|error| DownloadError::Network {
                url: url.clone(),
                source: std::io::Error::other(format!(
                    "failed to initialize platform TLS verification: {error}"
                )),
            })?;
        let mut builder = reqwest::Client::builder()
            .use_preconfigured_tls(tls_config)
            .user_agent(&self.user_agent);
        if let Some(connect) = options.connect_timeout {
            builder = builder.connect_timeout(connect);
        }
        if let Some(attempt) = options.per_attempt_timeout {
            builder = builder.timeout(attempt);
        }
        if let Some(policy) = &self.host_proxy {
            builder = builder
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none());
            if let Some(endpoint) = policy.route(url).map_err(proxy_error)?.endpoint {
                let proxy = reqwest::Proxy::all(endpoint)
                    .map_err(|_| proxy_error(HostProxyError::InvalidEndpoint))?;
                builder = builder.proxy(proxy);
            }
        } else if let Some(proxy) = resolve_proxy(url, &self.proxy_config) {
            builder = builder.proxy(proxy_reqwest(proxy)?);
        }
        builder.build().map_err(|error| network_error(url, error))
    }
}

/// Keeps proxy credentials out of download errors.
fn proxy_error(error: HostProxyError) -> DownloadError {
    DownloadError::Proxy(error)
}

/// Builds a Rustls client with certificate verification adapted to the host platform.
///
/// Copying native roots into a WebPKI store is insufficient on Windows because it bypasses the
/// CryptoAPI chain engine, including enterprise policy and intermediate discovery. The explicit
/// roots branch is test-only so HTTPS behavior can be exercised without modifying machine trust.
pub(super) fn platform_tls_config(
    extra_roots: &[rustls::pki_types::CertificateDer<'static>],
) -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier: Arc<dyn rustls::client::danger::ServerCertVerifier> = if extra_roots.is_empty() {
        Arc::new(
            rustls_platform_verifier::Verifier::new(Arc::clone(&provider))
                .map_err(|error| error.to_string())?,
        )
    } else {
        let mut roots = rustls::RootCertStore::empty();
        for root in extra_roots.iter().cloned() {
            roots.add(root).map_err(|error| error.to_string())?;
        }
        rustls::client::WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::clone(&provider),
        )
        .build()
        .map_err(|error| error.to_string())?
    };
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

impl HttpDownload for ReqwestDownloader {
    #[allow(clippy::manual_async_fn)] // match the trait's explicit `+ Send` future bound
    fn download(
        &self,
        request: DownloadRequest,
    ) -> impl Future<Output = Result<DownloadOutcome, DownloadError>> + Send {
        async move { self.download_inner(request).await }
    }
}

/// Converts a resolved `Proxy` into a reqwest proxy, applying any credentials.
pub(super) fn proxy_reqwest(proxy: Proxy) -> Result<reqwest::Proxy, DownloadError> {
    let mut reqwest_proxy = reqwest::Proxy::all(proxy.endpoint.as_str())
        .map_err(|error| DownloadError::InvalidSource(error.to_string()))?;
    if let Some(auth) = proxy.auth {
        reqwest_proxy = reqwest_proxy.basic_auth(&auth.username, &auth.password);
    }
    Ok(reqwest_proxy)
}

/// Wraps a reqwest transport error as a structured error, carrying a URL for context.
///
/// The shared error model exposes `io::Error` as the transport source, so the richer `reqwest::Error`
/// is flattened into a displayable error string that preserves the full cause chain, so the real
/// failure reason (for example a TLS certificate verification error) is not hidden behind the
/// outermost "error sending request" message.
fn network_error(url: &Url, error: reqwest::Error) -> DownloadError {
    DownloadError::Network {
        url: url.clone(),
        // reqwest embeds the request URL in its message; the redirect hop is often a signed CDN
        // link, so drop it and let the typed `url` field carry the (redacted-on-display) locator.
        source: std::io::Error::other(flatten_reqwest_error(&error.without_url())),
    }
}

/// Flattens a reqwest error and its whole cause chain into a single displayable string.
///
/// reqwest's `Display` only surfaces the outermost error (for example "error sending request for
/// url ..."), hiding the underlying cause (such as "invalid peer certificate: UnknownIssuer") in
/// its `source()` chain. Joining every link with " <- " keeps that context without pulling in a
/// logging dependency.
pub(super) fn flatten_reqwest_error(error: &reqwest::Error) -> String {
    let mut links: Vec<String> = vec![error.to_string()];
    let mut current: Option<&(dyn StdError + 'static)> = error.source();
    while let Some(cause) = current {
        links.push(cause.to_string());
        current = cause.source();
    }
    links.join(" <- ")
}

/// Returns true for failures that are worth retrying (transient or rate-limited).
fn is_retryable(error: &DownloadError) -> bool {
    match error {
        DownloadError::Network { .. } | DownloadError::Timeout { .. } => true,
        DownloadError::HttpStatus { status, .. } => *status >= 500 || *status == 429,
        _ => false,
    }
}

/// Computes the delay before retry `attempt`:  exponential backoff with a small jitter.
fn retry_delay(base: Duration, attempt: u32, seed: &str) -> Duration {
    let exponent = base.saturating_mul(1_u32 << attempt.min(10));
    let jitter = 75 + jitter_percent(seed, attempt);
    exponent.saturating_mul(jitter) / 100
}

/// Returns a deterministic 0..100 value from a seed and attempt count, used as jitter.
fn jitter_percent(seed: &str, attempt: u32) -> u32 {
    let mut hash = FNV_OFFSET;
    for byte in seed.bytes().chain([attempt as u8]) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    (hash % 100) as u32
}
