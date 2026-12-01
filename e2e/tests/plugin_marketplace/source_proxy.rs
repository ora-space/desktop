use std::net::{IpAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ora_contracts::{
    InstallOutcome, InstallPluginRequest, MarketplaceArtifactRetrievalUpdate,
    MarketplaceS3CredentialsUpdate, PublicError, UpdateMarketplaceSourceRequest,
};
use pretty_assertions::assert_eq;
use rustls::pki_types::PrivatePkcs8KeyDer;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::*;

const CHILD_ORIGIN: &str = "ORA_MARKETPLACE_TEST_S3_ORIGIN";
const MEMBER: &str = "ora-space.fixture-member";
const PACK: &str = "ora-space.fixture-pack";

/// Drives Pack installation against a signed HTTPS source and an observable redirect target.
#[tokio::test]
async fn signed_pack_download_does_not_forward_to_redirect_target()
-> Result<(), Box<dyn std::error::Error>> {
    if let Ok(origin) = std::env::var(CHILD_ORIGIN) {
        return install_pack_from_s3(&origin).await;
    }

    let fixture = tempdir()?;
    let ca_path = fixture.path().join("fixture-ca.pem");
    let ip = local_routed_ip()?;
    let tls = tls_acceptor(&ca_path, ip)?;
    let signed_origin = TcpListener::bind((ip, 0)).await?;
    let git_origin = TcpListener::bind((ip, 0)).await?;
    let ambient_proxy = TcpListener::bind("127.0.0.1:0").await?;
    let git_proxy = TcpListener::bind("127.0.0.1:0").await?;
    let redirected_origin = TcpListener::bind("127.0.0.1:0").await?;
    let redirected_port = redirected_origin.local_addr()?.port();
    let ambient = format!("http://{}", ambient_proxy.local_addr()?);
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "source_proxy::signed_pack_download_does_not_forward_to_redirect_target",
            "--nocapture",
        ])
        .env(
            CHILD_ORIGIN,
            format!("https://{}", signed_origin.local_addr()?),
        )
        .env("ORA_MARKETPLACE_TEST_ROOT", fixture.path())
        .env("GIT_CONFIG_GLOBAL", fixture.path().join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "ORA_MARKETPLACE_TEST_GIT_ORIGIN",
            format!("http://{}/registry.git", git_origin.local_addr()?),
        )
        .env(
            "ORA_MARKETPLACE_TEST_GIT_PROXY",
            format!("http://{}", git_proxy.local_addr()?),
        )
        .env("http_proxy", &ambient)
        .env("https_proxy", &ambient)
        .env("HTTP_PROXY", &ambient)
        .env("HTTPS_PROXY", &ambient)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .env("SSL_CERT_FILE", &ca_path)
        .env_remove("SSL_CERT_DIR")
        .kill_on_drop(true);

    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: https://localhost:{redirected_port}/other.orax\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let git_requested = Arc::new(AtomicUsize::new(0));
    let git_server = tokio::spawn(serve_git_refs(
        git_origin,
        fixture.path().join("registry-origin").join(".git"),
        Arc::clone(&git_requested),
    ));
    let (output, request) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::select! {
            biased;
            connection = ambient_proxy.accept() => {
                connection?;
                Err(io::Error::other("the explicitly direct source contacted the environment proxy"))
            }
            connection = git_proxy.accept() => {
                connection?;
                Err(io::Error::other("the explicitly direct source contacted the Git-configured proxy"))
            }
            connection = redirected_origin.accept() => {
                connection?;
                Err(io::Error::other("the signed member download contacted the redirect target"))
            }
            result = async { tokio::try_join!(command.output(), serve_redirect(&signed_origin, &tls, &response)) } => result,
        }
    }).await??;
    git_server.abort();
    assert!(
        output.status.success(),
        "child failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        request
            .lines()
            .next()
            .is_some_and(|line| line.starts_with("GET /fixture-bucket/member.orax ")),
        "{request}",
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: aws4-hmac-sha256 credential=fixture-access/")
    );
    assert!(
        git_requested.load(Ordering::Relaxed) > 0,
        "Git must reach its direct origin"
    );
    Ok(())
}

/// Uses the real source editor and Pack API with a temporary Git registry and settings database.
async fn install_pack_from_s3(s3_origin: &str) -> Result<(), Box<dyn std::error::Error>> {
    initialize_process_logging()?;
    let root =
        PathBuf::from(std::env::var_os("ORA_MARKETPLACE_TEST_ROOT").ok_or("missing fixture root")?);
    let home = root.join("home");
    let (backend, checkout) = marketplace_fixture(
        &root,
        &home,
        &[
            (
                MEMBER,
                format!(
                    "resolver = 1\nidentifier = \"{MEMBER}\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"fixture member\"\nmarketplace_visible = false\nurl = \"member.orax\"\nsha256 = \"{}\"\n",
                    "ab".repeat(32),
                ),
            ),
            (
                PACK,
                format!(
                    "resolver = 1\nidentifier = \"{PACK}\"\nkind = \"pack\"\nversion = \"1.0.0\"\ndescription = \"fixture pack\"\n[[pack.members]]\nidentifier = \"{MEMBER}\"\n",
                ),
            ),
        ],
    )?;
    let git = root.join("gitconfig");
    let git_origin = std::env::var("ORA_MARKETPLACE_TEST_GIT_ORIGIN")?;
    let git_proxy = std::env::var("ORA_MARKETPLACE_TEST_GIT_PROXY")?;
    run_git(&root.join("registry-origin"), &git, &["update-server-info"])?;
    run_git(
        &checkout,
        &git,
        &["config", "--local", "http.proxy", &git_proxy],
    )?;
    run_git(
        &checkout,
        &git,
        &["remote", "set-url", "origin", &git_origin],
    )?;
    let plugins = backend.plugins();
    plugins.update_source(UpdateMarketplaceSourceRequest {
        url: SOURCE_URL.to_owned(),
        new_url: SOURCE_URL.to_owned(),
        branch: "main".to_owned(),
        use_proxy: false,
        enabled: true,
        artifact_retrieval: MarketplaceArtifactRetrievalUpdate::S3SigV4 {
            endpoint: s3_origin.to_owned(),
            bucket: "fixture-bucket".to_owned(),
            region: "test-region".to_owned(),
            credentials: MarketplaceS3CredentialsUpdate::Replace {
                access_key_id: "fixture-access".to_owned(),
                secret_access_key: "fixture-secret".to_owned(),
            },
        },
    })?;
    let sync = plugins.sync_available(SyncAvailablePluginsRequest {})?;
    assert!(sync.failed_sources.is_empty(), "{:?}", sync.failed_sources);
    let result = plugins
        .install(InstallPluginRequest {
            plugin_id: format!("official/{PACK}"),
            hook_execution_acknowledged: false,
        })
        .await?;
    let InstallOutcome::PackInstalled {
        members,
        failed: Some(failure),
        ..
    } = result.outcome
    else {
        panic!(
            "the signed redirect must fail member installation: {:?}",
            result.outcome
        );
    };
    assert!(members.is_empty());
    assert_eq!(failure.plugin_id, format!("official/{MEMBER}"));
    assert!(failure.rollback_failures.is_empty());
    Ok(())
}

/// A real Git sync and package install both stop at a proxy 407 without contacting their origins.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn marketplace_407_never_falls_back_to_direct() -> Result<(), Box<dyn std::error::Error>> {
    initialize_process_logging()?;
    let ip = local_routed_ip()?;
    let package_origin = TcpListener::bind((ip, 0)).await?;
    let git_origin = TcpListener::bind((ip, 0)).await?;
    let package_address = package_origin.local_addr()?;
    let git_address = git_origin.local_addr()?;
    for listener in [&package_origin, &git_origin] {
        // Prove each can actually observe a direct connection before exercising the proxy.
        let _ = tokio::try_join!(
            tokio::net::TcpStream::connect(listener.local_addr()?),
            listener.accept(),
        )?;
    }
    let mut direct_attempt = tokio::spawn(async move {
        tokio::select! {
            result = git_origin.accept() => result.map(|_| "Git origin"),
            result = package_origin.accept() => result.map(|_| "package origin"),
        }
    });
    let package_url = format!("https://{package_address}/member.orax");
    let workspace = tempdir()?;
    let root = workspace.path();
    let (backend, checkout) = marketplace_fixture(
        root,
        &root.join("home"),
        &[(
            MEMBER,
            format!(
                "resolver = 1\nidentifier = \"{MEMBER}\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"fixture member\"\nurl = \"{package_url}\"\nsha256 = \"{}\"\n",
                "ab".repeat(32),
            ),
        )],
    )?;
    let plugins = backend.plugins();
    let initial = plugins.sync_available(SyncAvailablePluginsRequest {})?;
    assert!(
        initial.failed_sources.is_empty(),
        "{:?}",
        initial.failed_sources
    );
    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    let settings = backend.settings();
    let mut preferences = settings.network_proxy_preferences().await?;
    preferences.mode = "manual".parse()?;
    preferences.manual = Some(serde_json::from_value(serde_json::json!({
        "host": "127.0.0.1",
        "port": proxy.local_addr()?.port(),
        "username": null,
        "password": null,
    }))?);
    settings.set_network_proxy_preferences(preferences).await?;
    plugins.update_source(UpdateMarketplaceSourceRequest {
        url: SOURCE_URL.to_owned(),
        new_url: SOURCE_URL.to_owned(),
        branch: "main".to_owned(),
        use_proxy: true,
        enabled: true,
        artifact_retrieval: MarketplaceArtifactRetrievalUpdate::DirectHttps,
    })?;
    let (git_requests, package_requests) =
        (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let server = tokio::spawn(reply_407(
        proxy,
        (git_address.port(), Arc::clone(&git_requests)),
        (package_address.port(), Arc::clone(&package_requests)),
    ));
    let Err(error) = tokio::time::timeout(
        Duration::from_secs(5),
        plugins.install(InstallPluginRequest {
            plugin_id: format!("official/{MEMBER}"),
            hook_execution_acknowledged: false,
        }),
    )
    .await?
    else {
        return Err("the package install succeeded after the proxy returned 407".into());
    };
    assert!(matches!(
        error.public_error(),
        PublicError::ProxyAuthenticationFailed(_)
    ));
    run_git(
        &checkout,
        &root.join("gitconfig"),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("https://{git_address}/registry.git"),
        ],
    )?;
    let failed = plugins.sync_available(SyncAvailablePluginsRequest {})?;
    assert_eq!(failed.failed_sources.len(), 1);
    assert_eq!(
        failed.failed_sources[0].message,
        "proxy authentication failed (HTTP 407)"
    );
    assert!(
        git_requests.load(Ordering::Relaxed) > 0,
        "Git must reach the proxy"
    );
    assert!(
        package_requests.load(Ordering::Relaxed) > 0,
        "the package must reach the proxy"
    );
    if let Ok(attempt) = tokio::time::timeout(Duration::from_millis(150), &mut direct_attempt).await
    {
        panic!("{} was contacted directly after 407", attempt??);
    }
    direct_attempt.abort();
    server.abort();
    Ok(())
}

/// Picks a real local non-loopback interface through a route lookup without sending packets.
fn local_routed_ip() -> io::Result<IpAddr> {
    let route = UdpSocket::bind("0.0.0.0:0")?;
    route.connect("192.0.2.1:9")?;
    let ip = route.local_addr()?.ip();
    assert!(!ip.is_loopback());
    Ok(ip)
}

/// Serves the subset of Git's dumb HTTP protocol needed to fetch an up-to-date checkout.
async fn serve_git_refs(
    listener: TcpListener,
    git_dir: PathBuf,
    requested: Arc<AtomicUsize>,
) -> io::Result<()> {
    loop {
        let (socket, _) = listener.accept().await?;
        let mut stream = BufReader::new(socket);
        let request = read_http_headers(&mut stream).await?;
        let path = request
            .split_whitespace()
            .nth(1)
            .and_then(|target| target.split('?').next());
        let body = match path {
            Some("/registry.git/info/refs") => {
                requested.fetch_add(1, Ordering::Relaxed);
                fs::read(git_dir.join("info").join("refs"))?
            }
            Some("/registry.git/HEAD") => fs::read(git_dir.join("HEAD"))?,
            _ => {
                stream
                    .get_mut()
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                continue;
            }
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.get_mut().write_all(response.as_bytes()).await?;
        stream.get_mut().write_all(&body).await?;
    }
}

/// Serves 407 throughout both operations, including Git's possible additional requests.
async fn reply_407(
    proxy: TcpListener,
    git: (u16, Arc<AtomicUsize>),
    package: (u16, Arc<AtomicUsize>),
) -> io::Result<()> {
    loop {
        let (socket, _) = proxy.accept().await?;
        let mut stream = BufReader::new(socket);
        let request = read_http_headers(&mut stream).await?;
        let authority = request
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("CONNECT "))
            .and_then(|line| line.split_once(' '))
            .map(|(authority, _)| authority);
        for (port, requests) in [&git, &package] {
            if authority.is_some_and(|authority| authority.ends_with(&format!(":{port}"))) {
                requests.fetch_add(1, Ordering::Relaxed);
            }
        }
        stream.get_mut().write_all(
            b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ).await?;
    }
}

/// Stages a real cloned registry at the checkout path used by the Marketplace backend.
fn marketplace_fixture(
    root: &Path,
    home: &Path,
    listings: &[(&str, String)],
) -> Result<(Backend, PathBuf), Box<dyn std::error::Error>> {
    let data = root.join("data");
    let origin = root.join("registry-origin");
    let git_config = root.join("gitconfig");
    fs::create_dir_all(home)?;
    fs::create_dir_all(&data)?;
    fs::create_dir_all(&origin)?;
    fs::write(&git_config, "")?;
    run_git(&origin, &git_config, &["init", "--initial-branch=main"])?;
    for (identifier, listing) in listings {
        stage_listing(&origin, identifier, listing)?;
    }
    publish(&origin, &git_config, "publish fixture listings")?;
    let source = RegistrySource::try_from_git(
        SOURCE_URL,
        PluginNamespace::official(),
        "main",
        home.join("plugins").join("sources"),
    )?;
    let checkout = source.checkout_dir();
    fs::create_dir_all(checkout.parent().ok_or("missing checkout parent")?)?;
    run_git(
        &origin,
        &git_config,
        &[
            "clone",
            "--branch",
            "main",
            ".",
            &checkout.to_string_lossy(),
        ],
    )?;
    let backend = Backend::open(BackendPaths {
        app_data_directory: data,
        home_directory: home.to_path_buf(),
        deno_path: PathBuf::from(env!("CARGO_BIN_EXE_fake-agent")),
        relative_path_base: root.to_path_buf(),
        timezone: chrono_tz::Asia::Shanghai,
    })?;
    Ok((backend, checkout.to_path_buf()))
}

/// Gives the child process a local trust anchor without changing the host trust store.
fn tls_acceptor(ca_path: &Path, ip: IpAddr) -> Result<TlsAcceptor, Box<dyn std::error::Error>> {
    let ca_key = rcgen::KeyPair::generate()?;
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = rcgen::CertifiedIssuer::self_signed(params, ca_key)?;
    fs::write(ca_path, ca.pem())?;
    let key = rcgen::KeyPair::generate()?;
    let cert = rcgen::CertificateParams::new(vec![ip.to_string()])?.signed_by(&key, &ca)?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Captures the headers at the trusted S3 endpoint before sending its redirect.
async fn serve_redirect(
    listener: &TcpListener,
    tls: &TlsAcceptor,
    response: &str,
) -> io::Result<String> {
    let (stream, _) = listener.accept().await?;
    let mut stream = BufReader::new(tls.accept(stream).await?);
    let request = read_http_headers(&mut stream).await?;
    stream.get_mut().write_all(response.as_bytes()).await?;
    stream.get_mut().shutdown().await?;
    Ok(request)
}

/// Reads the request line and headers without consuming the connection for the response.
async fn read_http_headers(stream: &mut (impl AsyncBufRead + Unpin)) -> io::Result<String> {
    let mut request = String::new();
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        request.push_str(&line);
    }
    Ok(request)
}
