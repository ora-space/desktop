use gio::prelude::*;

use super::{HostProxyError, StaticProxy};

/// Reads GNOME's static GIO settings directly. Generic resolver plugins may evaluate PAC during
/// lookup, so only the readable static settings backend is used here.
pub(super) fn read() -> Result<Option<StaticProxy>, HostProxyError> {
    let is_gnome = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|desktop| desktop.eq_ignore_ascii_case("GNOME"));
    if !is_gnome {
        return Ok(None);
    }
    let Some(schema) = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("org.gnome.system.proxy", true))
    else {
        return Ok(None);
    };
    let backend = gio::SettingsBackend::default();
    if backend.type_().name() == "GMemorySettingsBackend" {
        return Ok(None);
    }
    let settings = gio::Settings::new_full(&schema, Some(&backend), None);
    read_settings(&settings).map(Some)
}

/// Applies the static GNOME scheme precedence without calling the PAC evaluator.
fn read_settings(settings: &gio::Settings) -> Result<StaticProxy, HostProxyError> {
    match settings.string("mode").as_str() {
        "none" => Ok(StaticProxy::default()),
        "auto" => Err(HostProxyError::Automatic),
        "manual" => {
            let http = endpoint(settings, "http", "http")?;
            // GNOME uses the HTTP proxy for HTTPS unless an HTTPS proxy is configured.
            let https = endpoint(settings, "https", "http")?.or_else(|| http.clone());
            Ok(StaticProxy {
                http,
                https,
                default: endpoint(settings, "socks", "socks5h")?,
                bypass: settings
                    .strv("ignore-hosts")
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            })
        }
        _ => Err(HostProxyError::SystemRead),
    }
}

/// Reads the host and port of one static proxy protocol.
fn endpoint(
    settings: &gio::Settings,
    protocol: &'static str,
    scheme: &str,
) -> Result<Option<String>, HostProxyError> {
    let settings = settings.child(protocol);
    let host = settings.string("host");
    let port = settings.int("port");
    if host.is_empty() {
        return Ok(None);
    }
    let port = u16::try_from(port)
        .ok()
        .filter(|port| *port != 0)
        .ok_or(HostProxyError::InvalidGnomePort { protocol })?;
    let mut endpoint = super::proxy_endpoint(&format!("{scheme}://{host}:{port}"))?;
    if scheme == "http"
        && settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key("use-authentication"))
        && settings.boolean("use-authentication")
    {
        endpoint
            .set_username(&settings.string("authentication-user"))
            .map_err(|_| HostProxyError::InvalidEndpoint)?;
        endpoint
            .set_password(Some(&settings.string("authentication-password")))
            .map_err(|_| HostProxyError::InvalidEndpoint)?;
    }
    Ok(Some(endpoint.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Checks each environment fallback in a fresh process, before GIO caches the schema and backend.
    #[test]
    fn host_proxy_uses_environment_without_persistent_gnome_settings() {
        use crate::http::{HostProxy, ProxyOrigin};

        const CHILD: &str = "ORA_TEST_GNOME_PROXY_FALLBACK_CHILD";
        if let Ok(context) = std::env::var(CHILD) {
            if context == "missing-schema" {
                assert!(
                    gio::SettingsSchemaSource::default()
                        .and_then(|source| source.lookup("org.gnome.system.proxy", true))
                        .is_none()
                );
            }
            let route = HostProxy::system()
                .route(&"https://example.test/".parse().unwrap())
                .unwrap();
            assert_eq!(route.origin, ProxyOrigin::Environment);
            assert_eq!(route.endpoint.unwrap().as_str(), "http://127.0.0.1:3128/");
            return;
        }
        let name = format!(
            "{}::host_proxy_uses_environment_without_persistent_gnome_settings",
            module_path!()
        );
        let name = name.split_once("::").unwrap().1;
        let profile = tempfile::tempdir().unwrap();
        let keyfile = profile.path().join("glib-2.0").join("settings");
        std::fs::create_dir_all(&keyfile).unwrap();
        std::fs::write(keyfile.join("keyfile"), "[system/proxy]\nmode='auto'\n").unwrap();
        let empty_data = tempfile::tempdir().unwrap();
        for (context, desktop, backend) in [
            ("memory", "GNOME", "memory"),
            ("non-gnome", "KDE", "keyfile"),
            ("missing-schema", "GNOME", "keyfile"),
        ] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", name])
                .env(CHILD, context)
                .env("XDG_CURRENT_DESKTOP", desktop)
                .env("XDG_CONFIG_HOME", profile.path())
                .env("GSETTINGS_BACKEND", backend)
                .env("https_proxy", "http://127.0.0.1:3128")
                .env_remove("no_proxy")
                .env_remove("NO_PROXY");
            if context == "missing-schema" {
                child
                    .env("XDG_DATA_DIRS", empty_data.path())
                    .env("XDG_DATA_HOME", empty_data.path())
                    .env_remove("GSETTINGS_SCHEMA_DIR");
            }
            let output = child.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{context}: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr),
            );
        }
    }

    /// Real GNOME automatic mode remains an error even with a usable environment fallback.
    #[test]
    fn host_proxy_gnome_preserves_an_automatic_mode_error() {
        const CHILD: &str = "ORA_TEST_GNOME_PROXY_AUTOMATIC_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(matches!(
                super::super::HostProxy::system()
                    .route(&"https://origin.example/".parse().unwrap()),
                Err(HostProxyError::Automatic),
            ));
            return;
        }
        let profile = tempfile::tempdir().unwrap();
        let settings = profile.path().join("glib-2.0").join("settings");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(settings.join("keyfile"), "[system/proxy]\nmode='auto'\n").unwrap();
        let name = format!(
            "{}::host_proxy_gnome_preserves_an_automatic_mode_error",
            module_path!()
        );
        let name = name.split_once("::").unwrap().1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(CHILD, "1")
            .env("XDG_CURRENT_DESKTOP", "GNOME")
            .env("XDG_CONFIG_HOME", profile.path())
            .env("GSETTINGS_BACKEND", "keyfile")
            .env("https_proxy", "http://127.0.0.1:3128")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
    }

    /// Exercises GNOME HTTPS precedence and validation of lower-priority GSettings entries.
    #[test]
    fn host_proxy_gnome_https_follows_http_until_an_override_is_enabled() {
        let schema = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup("org.gnome.system.proxy", true))
            .expect("install gsettings-desktop-schemas for the desktop proxy tests");
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        settings.set_string("mode", "manual").expect("mode");
        let http = settings.child("http");
        http.set_string("host", "http-proxy.example")
            .expect("HTTP host");
        http.set_int("port", 8080).expect("HTTP port");
        let socks = settings.child("socks");
        socks.set_int("port", 1080).unwrap();
        socks.set_string("host", "socks-proxy.example").unwrap();
        let https = settings.child("https");
        assert_eq!(
            read_settings(&settings)
                .expect("HTTP fallback")
                .https
                .as_deref(),
            Some("http://http-proxy.example:8080/")
        );

        https
            .set_string("host", "https-proxy.example")
            .expect("HTTPS host");
        assert!(matches!(
            read_settings(&settings),
            Err(HostProxyError::InvalidGnomePort { protocol: "https" })
        ));
        https.set_int("port", 8443).expect("HTTPS port");
        assert_eq!(
            read_settings(&settings)
                .expect("explicit HTTPS")
                .https
                .as_deref(),
            Some("http://https-proxy.example:8443/")
        );
        socks.set_int("port", 0).unwrap();
        assert!(matches!(
            read_settings(&settings),
            Err(HostProxyError::InvalidGnomePort { protocol: "socks" })
        ));
        socks.set_int("port", 1080).unwrap();
        https.set_string("host", "").unwrap();
        http.set_string("host", "").unwrap();
        let policy = super::super::HostProxy {
            settings: read_settings(&settings),
            origin: crate::http::ProxyOrigin::System,
        };
        let route = policy
            .route(&"https://origin.example/".parse().unwrap())
            .unwrap();
        assert_eq!(
            route.endpoint.unwrap().as_str(),
            "socks5h://socks-proxy.example:1080"
        );
    }
}
