use std::future::Future;
use std::net::{IpAddr, UdpSocket};
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ora_contracts::{
    EmptyErrorParams, InstallPluginRequest, MarketplaceArtifactRetrievalUpdate, PublicError,
    UpdateMarketplaceSourceRequest,
};
#[cfg(target_os = "linux")]
use ora_contracts::{InstallOutcome, MarketplaceS3CredentialsUpdate};
use pretty_assertions::assert_eq;
#[cfg(target_os = "linux")]
use rustls::pki_types::PrivatePkcs8KeyDer;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
#[cfg(target_os = "linux")]
use tokio_rustls::TlsAcceptor;

use super::*;

#[cfg(target_os = "linux")]
const CHILD_ORIGIN: &str = "ORA_MARKETPLACE_TEST_S3_ORIGIN";
const MEMBER: &str = "ora-space.fixture-member";
#[cfg(target_os = "linux")]
const PACK: &str = "ora-space.fixture-pack";

struct ProxyCredentials {
    username: &'static str,
    password: &'static str,
    basic_authorization: &'static str,
}

/// Selects the expected route for both marketplace operations.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum FixtureRoute {
    SourceOptOut,
    SystemWithoutProxy,
    SystemBypass,
    SystemProxyControl,
}

/// Drives Pack installation against a signed HTTPS source and an observable redirect target.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn signed_pack_download_does_not_forward_to_redirect_target()
-> Result<(), Box<dyn std::error::Error>> {
    assert_pack_and_git_routes(
        "source_proxy::signed_pack_download_does_not_forward_to_redirect_target",
        FixtureRoute::SourceOptOut,
        &TcpListener::bind("127.0.0.1:0").await?,
    )
    .await
}

/// A proxy-enabled source stays direct when System resolves no proxy.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn system_marketplace_without_proxy_reaches_direct_origins()
-> Result<(), Box<dyn std::error::Error>> {
    assert_pack_and_git_routes(
        "source_proxy::system_marketplace_without_proxy_reaches_direct_origins",
        FixtureRoute::SystemWithoutProxy,
        &TcpListener::bind("127.0.0.1:0").await?,
    )
    .await
}

/// Both operations go direct for a matching bypass and use the same proxy for a non-match.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn system_marketplace_bypass_reaches_direct_origins() -> Result<(), Box<dyn std::error::Error>>
{
    if let Ok(origin) = std::env::var(CHILD_ORIGIN) {
        return install_pack_from_s3(&origin, FixtureRoute::SystemBypass).await;
    }
    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    for route in [FixtureRoute::SystemBypass, FixtureRoute::SystemProxyControl] {
        assert_pack_and_git_routes(
            "source_proxy::system_marketplace_bypass_reaches_direct_origins",
            route,
            &proxy,
        )
        .await?;
    }
    Ok(())
}

/// Isolates the host resolver and observes the real Git and signed package requests.
#[cfg(target_os = "linux")]
async fn assert_pack_and_git_routes(
    test_name: &str,
    route: FixtureRoute,
    ambient_proxy: &TcpListener,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Ok(origin) = std::env::var(CHILD_ORIGIN) {
        return install_pack_from_s3(&origin, route).await;
    }

    let fixture = tempdir()?;
    let ca_path = fixture.path().join("fixture-ca.pem");
    let ip = local_routed_ip()?;
    let tls = tls_acceptor(&ca_path, ip)?;
    let signed_origin = TcpListener::bind((ip, 0)).await?;
    let git_origin = TcpListener::bind((ip, 0)).await?;
    let git_address = git_origin.local_addr()?;
    let signed_address = signed_origin.local_addr()?;
    let git_proxy = TcpListener::bind("127.0.0.1:0").await?;
    let redirected_origin = TcpListener::bind("127.0.0.1:0").await?;
    let redirected_port = redirected_origin.local_addr()?.port();
    let ambient = format!("http://{}", ambient_proxy.local_addr()?);
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .args(["--exact", test_name, "--format", "terse", "--nocapture"])
        .env(
            CHILD_ORIGIN,
            format!("https://{}", signed_origin.local_addr()?),
        )
        .env("ORA_MARKETPLACE_TEST_ROOT", fixture.path())
        .env("GIT_CONFIG_GLOBAL", fixture.path().join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("XDG_CURRENT_DESKTOP", "fixture")
        .env(
            "ORA_MARKETPLACE_TEST_GIT_ORIGIN",
            format!("https://{}/registry.git", git_origin.local_addr()?),
        )
        .env(
            "ORA_MARKETPLACE_TEST_GIT_PROXY",
            format!("http://{}", git_proxy.local_addr()?),
        )
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .env("SSL_CERT_FILE", &ca_path)
        .env("GIT_SSL_CAINFO", &ca_path)
        .env_remove("SSL_CERT_DIR")
        .kill_on_drop(true);
    if !matches!(route, FixtureRoute::SystemWithoutProxy) {
        command
            .env("http_proxy", &ambient)
            .env("https_proxy", &ambient);
    }
    match route {
        FixtureRoute::SystemBypass => {
            command.env("no_proxy", ip.to_string());
        }
        FixtureRoute::SystemProxyControl => {
            command.env("no_proxy", "unrelated.example.test");
        }
        FixtureRoute::SourceOptOut | FixtureRoute::SystemWithoutProxy => {}
    }

    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: https://localhost:{redirected_port}/other.orax\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let git_requested = Arc::new(AtomicUsize::new(0));
    let tunneled_origins = AtomicUsize::new(0);
    let expect_tunnels = matches!(route, FixtureRoute::SystemProxyControl);
    let git_server = tokio::spawn(serve_git_refs(
        git_origin,
        tls.clone(),
        fixture.path().join("registry-origin").join(".git"),
        Arc::clone(&git_requested),
    ));
    let (output, request) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::select! {
            biased;
            result = async {
                if expect_tunnels {
                    serve_fixture_proxy(ambient_proxy, [git_address, signed_address], &tunneled_origins).await
                } else {
                    ambient_proxy.accept().await?;
                    Err(io::Error::other("the direct route contacted the environment proxy"))
                }
            } => result,
            connection = git_proxy.accept() => {
                connection?;
                Err(io::Error::other("the direct route contacted the Git-configured proxy"))
            }
            connection = redirected_origin.accept() => {
                connection?;
                Err(io::Error::other("the signed member download contacted the redirect target"))
            }
            result = async { tokio::try_join!(command.output(), serve_redirect(&signed_origin, &tls, &response)) } => result,
        }
    }).await??;
    git_server.abort();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed;")),
        "child failed:\n{}\n{}",
        stdout,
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
        "Git must reach its origin"
    );
    if expect_tunnels {
        assert_eq!(
            tunneled_origins.load(Ordering::Relaxed),
            0b11,
            "Git and the signed download must both CONNECT to the environment proxy"
        );
    }
    Ok(())
}

/// Tunnels only the two fixture origins and records which targets use the proxy.
#[cfg(target_os = "linux")]
async fn serve_fixture_proxy<T>(
    listener: &TcpListener,
    origins: [std::net::SocketAddr; 2],
    tunneled_origins: &AtomicUsize,
) -> io::Result<T> {
    let mut tunnels = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            connection = listener.accept() => {
                let (socket, _) = connection?;
                let mut client = BufReader::new(socket);
                let request = read_http_headers(&mut client).await?;
                let mut parts = request.split_whitespace();
                if parts.next() != Some("CONNECT") {
                    return Err(io::Error::other("the fixture proxy expected a CONNECT request"));
                }
                let target = parts.next().and_then(|target| target.parse().ok());
                let index = origins
                    .iter()
                    .position(|origin| Some(*origin) == target)
                    .ok_or_else(|| io::Error::other("the proxy CONNECT did not target a fixture origin"))?;
                tunneled_origins.fetch_or(1 << index, Ordering::Relaxed);
                let mut origin = tokio::net::TcpStream::connect(origins[index]).await?;
                client.get_mut().write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
                tunnels.spawn(async move {
                    tokio::io::copy_bidirectional(&mut client, &mut origin).await?;
                    Ok::<(), io::Error>(())
                });
            }
            Some(done) = tunnels.join_next(), if !tunnels.is_empty() => {
                done??;
            }
        }
    }
}

/// Uses the real source editor and Pack API with a temporary Git registry and settings database.
#[cfg(target_os = "linux")]
async fn install_pack_from_s3(
    s3_origin: &str,
    route: FixtureRoute,
) -> Result<(), Box<dyn std::error::Error>> {
    initialize_process_logging()?;
    let root =
        PathBuf::from(std::env::var_os("ORA_MARKETPLACE_TEST_ROOT").ok_or("missing fixture root")?);
    let home = root.join("home");
    let git_origin = std::env::var("ORA_MARKETPLACE_TEST_GIT_ORIGIN")?;
    let (backend, checkout) = marketplace_fixture(
        &root,
        &home,
        &git_origin,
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
    let settings = backend.settings();
    let mut preferences = settings.network_proxy_preferences().await?;
    preferences.mode = "system".parse()?;
    settings.set_network_proxy_preferences(preferences).await?;
    plugins.update_source(UpdateMarketplaceSourceRequest {
        url: SOURCE_URL.to_owned(),
        new_url: git_origin,
        branch: "main".to_owned(),
        use_proxy: !matches!(route, FixtureRoute::SourceOptOut),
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
    let pack = sync
        .plugins
        .iter()
        .find(|plugin| plugin.name == PACK)
        .ok_or("the fixture pack must appear in the catalog")?;
    let result = plugins
        .install(InstallPluginRequest {
            plugin_id: pack.id.clone(),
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
    assert_eq!(failure.plugin_id, format!("{}/{MEMBER}", pack.namespace));
    assert!(failure.rollback_failures.is_empty());
    Ok(())
}

/// Real Git sync and package install stop at 407 with or without proxy credentials.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn marketplace_407_never_falls_back_to_direct() -> Result<(), Box<dyn std::error::Error>> {
    const CHILD: &str = "ORA_MARKETPLACE_TEST_407_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // The Git process launched by sync_available must also use an isolated configuration.
        let fixture = tempdir()?;
        let git_config = fixture.path().join("gitconfig");
        fs::write(&git_config, "")?;
        let output = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "source_proxy::marketplace_407_never_falls_back_to_direct",
                    "--format",
                    "terse",
                ])
                .env(CHILD, "1")
                .env("GIT_CONFIG_GLOBAL", &git_config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_CONFIG_COUNT")
                .env_remove("GIT_CONFIG_PARAMETERS")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        let stdout = String::from_utf8_lossy(&output.stdout);
        // A stale exact filter can exit successfully without running the fixture.
        let ran_one_test = stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed;"));
        assert!(
            output.status.success() && ran_one_test,
            "407 fixture must pass exactly one test (exit status {}):\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }

    initialize_process_logging()?;
    for credentials in [
        None,
        Some(ProxyCredentials {
            username: "fixture-user",
            password: "fixture-password",
            basic_authorization: "Basic Zml4dHVyZS11c2VyOmZpeHR1cmUtcGFzc3dvcmQ=",
        }),
    ] {
        exercise_marketplace_407(credentials.as_ref())
            .await
            .map_err(|error| {
                let mode = if credentials.is_some() {
                    "with"
                } else {
                    "without"
                };
                format!("marketplace 407 {mode} proxy credentials: {error}")
            })?;
    }
    Ok(())
}

/// Uses fresh endpoints and Marketplace state for each proxy credential configuration.
async fn exercise_marketplace_407(
    credentials: Option<&ProxyCredentials>,
) -> Result<(), Box<dyn std::error::Error>> {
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
    let package_url = format!("https://{package_address}/member.orax");
    let workspace = tempdir()?;
    let root = workspace.path();
    let (backend, checkout) = marketplace_fixture(
        root,
        &root.join("home"),
        SOURCE_URL,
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
        "username": credentials.map(|credentials| credentials.username),
        "password": credentials.map(|credentials| credentials.password),
    }))?);
    let expected_authorization = credentials.map(|credentials| credentials.basic_authorization);
    settings.set_network_proxy_preferences(preferences).await?;
    plugins.update_source(UpdateMarketplaceSourceRequest {
        url: SOURCE_URL.to_owned(),
        new_url: SOURCE_URL.to_owned(),
        branch: "main".to_owned(),
        use_proxy: true,
        enabled: true,
        artifact_retrieval: MarketplaceArtifactRetrievalUpdate::DirectHttps,
    })?;
    let Err(error) = observe_407(
        &proxy,
        &package_origin,
        expected_authorization,
        plugins.install(InstallPluginRequest {
            plugin_id: format!("official/{MEMBER}"),
            hook_execution_acknowledged: false,
        }),
    )
    .await?
    else {
        return Err("the package install succeeded after the proxy returned 407".into());
    };
    assert_eq!(
        error.public_error(),
        &PublicError::ProxyAuthenticationFailed(EmptyErrorParams {})
    );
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
    let failed = observe_407(
        &proxy,
        &git_origin,
        expected_authorization,
        tokio::task::spawn_blocking(move || {
            backend
                .plugins()
                .sync_available(SyncAvailablePluginsRequest {})
        }),
    )
    .await???;
    assert_eq!(failed.failed_sources.len(), 1);
    assert_eq!(
        failed.failed_sources[0].message,
        "proxy authentication failed (HTTP 407)"
    );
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
#[cfg(target_os = "linux")]
async fn serve_git_refs(
    listener: TcpListener,
    tls: TlsAcceptor,
    git_dir: PathBuf,
    requested: Arc<AtomicUsize>,
) -> io::Result<()> {
    loop {
        let (socket, _) = listener.accept().await?;
        let mut stream = BufReader::new(tls.accept(socket).await?);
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

/// Keeps the CONNECT socket open and watches both listeners until the operation has stopped.
async fn observe_407<T>(
    proxy: &TcpListener,
    origin: &TcpListener,
    expected_authorization: Option<&str>,
    operation: impl Future<Output = T>,
) -> Result<T, Box<dyn std::error::Error>> {
    let authority = origin.local_addr()?;
    let ((), result) = tokio::time::timeout(Duration::from_secs(8), async {
        let (finished, done) = tokio::sync::oneshot::channel();
        let observe = async {
            let (socket, _) = tokio::select! {
                biased;
                socket = origin.accept() => {
                    socket?;
                    return Err(io::Error::other(format!("{authority} was contacted directly")));
                }
                socket = proxy.accept() => socket?,
            };
            let mut stream = BufReader::new(socket);
            let request = read_http_headers(&mut stream).await?;
            assert!(
                request.starts_with(&format!("CONNECT {authority} ")),
                "the proxy did not receive a CONNECT for {authority}"
            );
            let mut authorization = request.lines().skip(1).filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("Proxy-Authorization").then(|| value.trim())
            });
            assert!(
                authorization.next() == expected_authorization && authorization.next().is_none(),
                "the initial CONNECT for {authority} had unexpected proxy authorization"
            );
            stream.get_mut().write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Negotiate\r\nProxy-Authenticate: NTLM\r\nProxy-Authenticate: Basic realm=fixture\r\nContent-Length: 0\r\n\r\n",
            ).await?;
            tokio::select! {
                biased;
                received = async {
                    if stream.fill_buf().await?.is_empty() {
                        std::future::pending::<()>().await;
                    }
                    Ok::<_, io::Error>(())
                } => {
                    received?;
                    Err(io::Error::other(format!("{authority} received more proxy bytes on the original connection after 407")))
                }
                socket = proxy.accept() => {
                    socket?;
                    Err(io::Error::other(format!("{authority} opened another proxy connection after 407")))
                }
                socket = origin.accept() => {
                    socket?;
                    Err(io::Error::other(format!("{authority} was contacted directly after 407")))
                }
                elapsed = async {
                    done.await.map_err(io::Error::other)?;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    Ok(())
                } => elapsed,
            }
        };
        tokio::try_join!(observe, async {
            let result = operation.await;
            let _ = finished.send(());
            Ok(result)
        })
    })
    .await
    .map_err(|_| format!("timed out observing the 407 challenge for {authority}"))??;
    Ok(result)
}

/// Stages a real cloned registry at the checkout path used by the Marketplace backend.
fn marketplace_fixture(
    root: &Path,
    home: &Path,
    source_url: &str,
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
        source_url,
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
#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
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
