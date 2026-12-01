use super::*;
use base64::Engine as _;
use ora_application::{NetworkProxyMode, NetworkProxyPreferences, NetworkProxySettings};
use ora_backend::Settings;
use rustls::pki_types::PrivatePkcs8KeyDer;
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// Replies to one request and returns its line and proxy authentication value.
async fn respond(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    response: &str,
) -> (String, Option<String>) {
    let request = read_request(&mut BufReader::new(&mut *stream)).await;
    stream.write_all(response.as_bytes()).await.unwrap();
    request
}

/// Preserves buffered bytes so a challenge fixture can observe the rest of the connection.
async fn read_request(reader: &mut (impl AsyncBufRead + Unpin)) -> (String, Option<String>) {
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let mut authorization = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("Proxy-Authorization")
        {
            authorization = Some(value.trim().to_owned());
        }
    }
    (line, authorization)
}

/// Hosts a single HTTP redirect or final response on the loopback interface.
async fn serve_http(response: String) -> (Url, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        respond(&mut socket, &response).await.0
    });
    (url, handle)
}

/// Supplies a private CA and certificates valid for the HTTPS proxy and tunneled manifest host.
fn tls_fixture() -> (TlsAcceptor, updater_http::Certificate) {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::default();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
    let server_key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![
        "localhost".to_owned(),
        "manifest.example.test".to_owned(),
    ])
    .unwrap()
    .signed_by(&server_key, &ca)
    .unwrap();
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        PrivatePkcs8KeyDer::from(server_key.serialize_der()).into(),
    )
    .unwrap();
    (
        TlsAcceptor::from(Arc::new(server)),
        updater_http::Certificate::from_der(ca.der()).unwrap(),
    )
}

/// Accepts an HTTP CONNECT, then serves the actual HTTPS response inside that tunnel.
async fn serve_connect(
    mut proxy: impl AsyncRead + AsyncWrite + Unpin,
    tls: TlsAcceptor,
) -> (String, Option<String>, String) {
    let (connect, authorization) =
        respond(&mut proxy, "HTTP/1.1 200 Connection Established\r\n\r\n").await;
    let mut origin = tls.accept(proxy).await.unwrap();
    let (request, _) = respond(&mut origin, OK).await;
    (connect, authorization, request)
}

/// Verifies actual transport parity for bare hosts, HTTP proxies and TLS-wrapped HTTPS proxies.
#[tokio::test]
async fn manual_address_formats_work_for_the_probe_and_updater_transport() {
    let (tls, ca) = tls_fixture();
    let data = tempfile::tempdir().unwrap();
    let backend =
        ora_backend::Backend::open(crate::tests::test_backend_paths(data.path())).unwrap();
    let settings = backend.settings();
    let manifest: Url = "https://manifest.example.test/latest.json".parse().unwrap();
    for (host, credentials) in [
        ("localhost", None),
        ("http://localhost", Some(("fixture%2B", "password%40@"))),
        (
            "https://localhost",
            Some((" fixture ", "password%ff todayé 🌍")),
        ),
    ] {
        let expected_auth = credentials.map(|(user, password)| {
            let encoded =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            format!("Basic {encoded}")
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let preferences = NetworkProxyPreferences {
            mode: NetworkProxyMode::Manual,
            manual: Some(NetworkProxySettings {
                host: host.to_owned(),
                port: listener.local_addr().unwrap().port(),
                username: credentials.map(|(user, _)| user.to_owned()),
                password: credentials.map(|(_, password)| password.to_owned()),
            }),
        };
        let server_tls = tls.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (socket, _) = listener.accept().await.unwrap();
                let (connect, authorization, request) = if host.starts_with("https://") {
                    let socket = server_tls.accept(socket).await.unwrap();
                    serve_connect(socket, server_tls.clone()).await
                } else {
                    serve_connect(socket, server_tls.clone()).await
                };
                assert!(
                    connect.starts_with("CONNECT manifest.example.test:443 "),
                    "{connect}"
                );
                assert_eq!(authorization, expected_auth);
                assert!(request.starts_with("GET /latest.json "), "{request}");
            }
        });

        assert_eq!(
            check(
                updater_http::Client::builder().tls_certs_only([ca.clone()]),
                manifest.as_str(),
                || Settings::network_proxy_policy_for(&preferences),
            )
            .await,
            CheckProxySettingsResponse::Reachable {
                status: 200,
                route: Some(ProxyRoute::Manual),
            },
            "{host}"
        );
        let mut expected = preferences.clone();
        if host == "http://localhost" {
            expected.manual.as_mut().unwrap().host = "localhost".to_owned();
        }
        assert_eq!(
            settings
                .set_network_proxy_preferences(preferences)
                .await
                .unwrap(),
            expected
        );
        let saved_policy = settings.network_proxy_policy().await.unwrap();
        let response = configure_client(
            updater_http::Client::builder().tls_certs_only([ca.clone()]),
            &saved_policy,
        )
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .get(manifest.clone())
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), 200, "{host}");
        server.await.unwrap();
    }
}

/// Follows the configured proxy hop and then reports status and route at a direct destination.
#[tokio::test]
async fn reports_the_final_status_and_route_after_a_redirect() {
    for (status_line, expected) in [
        (
            "200 OK",
            CheckProxySettingsResponse::Reachable {
                status: 200,
                route: Some(ProxyRoute::Direct),
            },
        ),
        (
            "204 No Content",
            CheckProxySettingsResponse::Reachable {
                status: 204,
                route: Some(ProxyRoute::Direct),
            },
        ),
        (
            "403 Forbidden",
            CheckProxySettingsResponse::HttpError { status: 403 },
        ),
        (
            "404 Not Found",
            CheckProxySettingsResponse::HttpError { status: 404 },
        ),
    ] {
        let (destination, final_request) = serve_http(format!(
            "HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ))
        .await;
        let (proxy, initial_request) = serve_http(format!(
            "HTTP/1.1 301 Moved Permanently\r\nLocation: {destination}final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )).await;
        let preferences = NetworkProxyPreferences {
            mode: NetworkProxyMode::Manual,
            manual: Some(NetworkProxySettings {
                host: "127.0.0.1".to_owned(),
                port: proxy.port().unwrap(),
                username: None,
                password: None,
            }),
        };
        assert_eq!(
            check(
                updater_http::Client::builder(),
                "http://origin.example/first",
                || { Settings::network_proxy_policy_for(&preferences) }
            )
            .await,
            expected
        );
        assert!(
            initial_request
                .await
                .unwrap()
                .starts_with("GET http://origin.example/first ")
        );
        assert!(final_request.await.unwrap().starts_with("GET /final "));
    }
}

/// A response without a redirect target cannot prove the destination was reached.
#[tokio::test]
async fn reports_a_redirect_without_location_as_an_http_error() {
    let (url, server) = serve_http(
        "HTTP/1.1 301 Moved Permanently\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_owned(),
    )
    .await;
    let preferences = NetworkProxyPreferences {
        mode: NetworkProxyMode::Direct,
        manual: None,
    };
    assert_eq!(
        check(updater_http::Client::builder(), url.as_str(), || {
            Settings::network_proxy_policy_for(&preferences)
        })
        .await,
        CheckProxySettingsResponse::HttpError { status: 301 }
    );
    server.await.unwrap();
}

/// Ensures the shared Desktop transport refuses an HTTPS-to-HTTP redirect before sending it.
#[tokio::test]
async fn rejects_an_https_redirect_to_http_before_contacting_the_target() {
    let (tls, ca) = tls_fixture();
    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let start = format!(
        "https://localhost:{}/secure",
        origin.local_addr().unwrap().port()
    );
    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: http://{}/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        destination.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        let (socket, _) = origin.accept().await.unwrap();
        let mut socket = tls.accept(socket).await.unwrap();
        respond(&mut socket, &response).await.0
    });

    let result = check(
        updater_http::Client::builder().tls_certs_only([ca]),
        &start,
        || Ok(HostProxy::direct()),
    )
    .await;

    assert!(
        matches!(
            &result,
            CheckProxySettingsResponse::Unreachable { message }
                if message.contains("unsafe HTTP redirect")
        ),
        "{result:?}"
    );
    assert!(server.await.unwrap().starts_with("GET /secure "));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), destination.accept())
            .await
            .is_err(),
        "the HTTP redirect target received a connection"
    );
}

/// Reports plain proxy and CONNECT challenges, including CONNECT without saved credentials.
#[tokio::test]
async fn check_reports_proxy_authentication_failures() {
    use pretty_assertions::assert_eq;

    let credentials = Some(("fixture-user", "fixture-password"));
    for (version, scheme, credentials) in [
        ("HTTP/1.1", "http", credentials),
        ("HTTP/1.0", "https", credentials),
        ("HTTP/1.1", "https", credentials),
        ("HTTP/1.1", "https", None),
    ] {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let direct_address = direct.local_addr().unwrap();
        let host = "origin.example";
        let authority = format!("{host}:{}", direct_address.port());
        let url = format!("{scheme}://{authority}/probe");
        let preferences = NetworkProxyPreferences {
            mode: NetworkProxyMode::Manual,
            manual: Some(NetworkProxySettings {
                host: "127.0.0.1".to_owned(),
                port: proxy.local_addr().unwrap().port(),
                username: credentials.map(|(username, _)| username.to_owned()),
                password: credentials.map(|(_, password)| password.to_owned()),
            }),
        };
        let ((request, authorization), response) =
            tokio::time::timeout(Duration::from_secs(5), async {
                let (check_finished, check_done) = tokio::sync::oneshot::channel();
                tokio::join!(
                    async {
                        let (socket, _) = proxy.accept().await.unwrap();
                        let mut reader = BufReader::new(socket);
                        let request = read_request(&mut reader).await;
                        // Keep the original socket open for both HTTP/1.0 and HTTP/1.1.
                        let challenge = format!(
                            "{version} 407 Proxy Authentication Required\r\nProxy-Authenticate: Negotiate\r\nProxy-Authenticate: NTLM\r\nProxy-Authenticate: Basic realm=ora\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n"
                        );
                        reader.get_mut().write_all(challenge.as_bytes()).await.unwrap();
                        tokio::select! {
                            biased;
                            _ = async {
                                if reader.fill_buf().await.unwrap().is_empty() {
                                    std::future::pending::<()>().await;
                                }
                            } => panic!("the proxy received more bytes on the original connection after 407"),
                            _ = proxy.accept() => panic!("the proxy received another connection after 407"),
                            _ = direct.accept() => panic!("the origin was contacted directly after 407"),
                            _ = async {
                                check_done.await.unwrap();
                                tokio::time::sleep(Duration::from_millis(150)).await;
                            } => {},
                        }
                        request
                    },
                    async {
                        let response = check(
                            updater_http::Client::builder().resolve(host, direct_address),
                            &url,
                            || Settings::network_proxy_policy_for(&preferences),
                        )
                        .await;
                        check_finished.send(()).unwrap();
                        response
                    },
                )
            })
            .await
            .unwrap();
        assert_eq!(
            response,
            CheckProxySettingsResponse::Unreachable {
                message: HostProxyError::Authentication.to_string()
            },
        );
        let expected_request = if scheme == "http" {
            format!("GET {url} ")
        } else {
            format!("CONNECT {authority} ")
        };
        assert!(request.starts_with(&expected_request), "{request}");
        let expected_authorization = credentials.map(|(username, password)| {
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
            )
        });
        assert_eq!(authorization, expected_authorization);
    }
}

/// A settings check stops before sending to an origin whose route cannot be determined.
#[tokio::test]
async fn check_blocks_initial_and_redirected_targets_when_system_read_fails() {
    let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = direct.local_addr().unwrap();
    let host = "origin.example.test";
    let target = format!("http://{host}:{}/probe", address.port());
    let (initial, server) = serve_http(format!(
        "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ))
    .await;
    for url in [target.as_str(), initial.as_str()] {
        let result = check(
            updater_http::Client::builder().resolve(host, address),
            url,
            || Ok(HostProxy::unavailable_system(HostProxyError::SystemRead)),
        )
        .await;
        assert!(matches!(
            result,
            CheckProxySettingsResponse::Unreachable { message }
                if message.contains("could not read the system proxy settings")
        ));
    }
    assert!(server.await.unwrap().starts_with("GET / "));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), direct.accept())
            .await
            .is_err(),
        "the origin must not receive a direct connection",
    );
}
