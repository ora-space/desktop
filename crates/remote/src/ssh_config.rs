//! Turns the person's SSH configuration into the one configuration a connection runs with.
//!
//! `ssh -G` first resolves everything that applies to the host. Ora refuses what it does not
//! support, drops what it decides itself, and starts `ssh` with the result as its only
//! configuration file. What was checked is therefore exactly what is used: a `Match exec` that
//! answers differently a moment later cannot bring in a jump host, and a configured key cannot be
//! tried next to the chosen one, which command-line options alone cannot prevent because
//! `IdentityFile` accumulates.

use std::path::Path;

use crate::host_key::{FIRST_CONNECTION_ALGORITHMS, HostKey};
use crate::target::{KeySource, LoginMethod, SshTarget};

/// Settings of the resolved configuration that never reach the connection: Ora decides them, or
/// they only matter for terminals, forwarding and host trust that Ora does not use.
const DROPPED: &[&str] = &[
    // Printed by newer versions as a plain word; read back it would start a new `Host` section.
    "host",
    "user",
    "hostkeyalias",
    "stricthostkeychecking",
    "userknownhostsfile",
    "globalknownhostsfile",
    "knownhostscommand",
    "revokedhostkeys",
    "verifyhostkeydns",
    "checkhostip",
    "nohostauthenticationforlocalhost",
    "hostkeyalgorithms",
    "casignaturealgorithms",
    "updatehostkeys",
    "hashknownhosts",
    "visualhostkey",
    "fingerprinthash",
    "preferredauthentications",
    "pubkeyauthentication",
    "passwordauthentication",
    "kbdinteractiveauthentication",
    "kbdinteractivedevices",
    "challengeresponseauthentication",
    "hostbasedauthentication",
    "hostbasedacceptedalgorithms",
    "hostbasedkeytypes",
    "enablesshkeysign",
    "numberofpasswordprompts",
    "batchmode",
    "proxycommand",
    "proxyjump",
    "proxyusefdpass",
    "forwardagent",
    "forwardx11",
    "forwardx11timeout",
    "forwardx11trusted",
    "xauthlocation",
    "clearallforwardings",
    "exitonforwardfailure",
    "gatewayports",
    "localforward",
    "remoteforward",
    "dynamicforward",
    "permitremoteopen",
    "streamlocalbindmask",
    "streamlocalbindunlink",
    "tunnel",
    "tunneldevice",
    "permitlocalcommand",
    "localcommand",
    "remotecommand",
    "controlmaster",
    "controlpath",
    "controlpersist",
    "requesttty",
    "sessiontype",
    "stdinnull",
    "forkafterauthentication",
    "escapechar",
    "enableescapecommandline",
    "channeltimeout",
    "obscurekeystroketiming",
    "loglevel",
    "logverbose",
    "syslogfacility",
    "serveraliveinterval",
    "serveralivecountmax",
    // Already applied to `hostname`; applying them again could rewrite it a second time.
    "canonicalizehostname",
    "canonicaldomains",
    "canonicalizemaxdots",
    "canonicalizefallbacklocal",
    "canonicalizepermittedcnames",
];

/// Settings that choose keys. They apply only to a key login without a chosen file.
const KEY_SELECTION: &[&str] = &[
    "identityfile",
    "certificatefile",
    "identitiesonly",
    "pkcs11provider",
];

/// Settings whose whole value is one path, printed by `ssh -G` without the quotes a space needs.
const PATH_VALUES: &[&str] = &[
    "identityfile",
    "certificatefile",
    "identityagent",
    "pkcs11provider",
    "securitykeyprovider",
];

/// The settings `ssh -G` reported for one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedConfig {
    settings: Vec<(String, String)>,
}

/// A setting the first version does not support for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxySetting {
    ProxyJump,
    ProxyCommand,
}

impl ResolvedConfig {
    /// Reads `ssh -G` output, or names the jump host or proxy command it contains.
    ///
    /// A connection through either would show prompts Ora cannot tell from the server's own, so
    /// they are refused here, before anything is contacted.
    pub(crate) fn parse(output: &str) -> Result<Self, ProxySetting> {
        let mut settings = Vec::new();
        for line in output.lines() {
            let (name, value) = line.split_once(' ').unwrap_or((line, ""));
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            let configured = !value.is_empty() && !value.eq_ignore_ascii_case("none");
            match name.as_str() {
                "proxyjump" if configured => return Err(ProxySetting::ProxyJump),
                "proxycommand" if configured => return Err(ProxySetting::ProxyCommand),
                "" => {}
                _ => settings.push((name, value.to_owned())),
            }
        }
        Ok(Self { settings })
    }

    /// Renders the configuration for one attempt. The first value of a setting wins in `ssh`, so
    /// Ora's own come first and the person's remaining ones follow.
    pub(crate) fn render(&self, target: &SshTarget, trust: &AttemptTrust<'_>) -> String {
        let mut lines = vec![
            format!("User \"{}\"", target.user()),
            format!("HostKeyAlias {}", target.host_key_alias()),
        ];
        match trust {
            AttemptTrust::AskOnce { record } => {
                lines.push("StrictHostKeyChecking ask".to_owned());
                lines.push(format!("HostKeyAlgorithms {FIRST_CONNECTION_ALGORITHMS}"));
                lines.push(format!("UserKnownHostsFile {}", quoted_path(record)));
            }
            AttemptTrust::Only { key, record } => {
                lines.push("StrictHostKeyChecking yes".to_owned());
                lines.push(format!("HostKeyAlgorithms {}", key.algorithms()));
                lines.push(format!("UserKnownHostsFile {}", quoted_path(record)));
            }
        }
        // A file that never exists: neither the system's trust list nor a company-wide one counts.
        let (AttemptTrust::AskOnce { record } | AttemptTrust::Only { record, .. }) = trust;
        lines.push(format!(
            "GlobalKnownHostsFile {}",
            quoted_path(&record.with_extension("none"))
        ));
        lines.extend(
            [
                "CheckHostIP no",
                "VerifyHostKeyDNS no",
                "NoHostAuthenticationForLocalhost no",
                "UpdateHostKeys no",
                "HashKnownHosts no",
                "VisualHostKey no",
                "FingerprintHash sha256",
                // A configured batch mode would keep `ssh` from asking anything at all.
                "BatchMode no",
                "NumberOfPasswordPrompts 1",
                "ForwardAgent no",
                "ForwardX11 no",
                "ClearAllForwardings yes",
                "PermitLocalCommand no",
                "ControlMaster no",
                "ControlPath none",
                "ProxyCommand none",
                "RequestTTY no",
                "RemoteCommand none",
                "EscapeChar none",
                "ServerAliveInterval 15",
                "ServerAliveCountMax 3",
                // The login result is only visible in these messages.
                "LogLevel DEBUG2",
            ]
            .map(str::to_owned),
        );
        match target.method() {
            LoginMethod::Password => lines.extend(
                [
                    // Many servers ask for the ordinary password through keyboard-interactive.
                    "PreferredAuthentications password,keyboard-interactive",
                    "PasswordAuthentication yes",
                    "KbdInteractiveAuthentication yes",
                    "PubkeyAuthentication no",
                ]
                .map(str::to_owned),
            ),
            LoginMethod::Key(source) => {
                lines.extend(
                    [
                        "PreferredAuthentications publickey",
                        "PubkeyAuthentication yes",
                        "PasswordAuthentication no",
                        "KbdInteractiveAuthentication no",
                    ]
                    .map(str::to_owned),
                );
                if let KeySource::File(path) = source {
                    lines.push("IdentitiesOnly yes".to_owned());
                    lines.push(format!("IdentityFile {}", quoted_path(path)));
                }
            }
        }
        let own_keys = matches!(target.method(), LoginMethod::Key(KeySource::Automatic));
        for (name, value) in &self.settings {
            let name = name.as_str();
            if DROPPED.contains(&name)
                || name.starts_with("gssapi")
                || (KEY_SELECTION.contains(&name) && !own_keys)
                || value.is_empty()
            {
                continue;
            }
            match name {
                "connecttimeout" if value == "none" => {}
                // The resolved name is expanded again when read back.
                "hostname" => lines.push(format!("HostName {}", value.replace('%', "%%"))),
                _ if PATH_VALUES.contains(&name) => lines.push(format!("{name} \"{value}\"")),
                "setenv" => lines.push(format!("{name} \"{value}\"")),
                _ => lines.push(format!("{name} {value}")),
            }
        }
        lines.push("ConnectTimeout 15".to_owned());
        lines.push(String::new());
        lines.join("\n")
    }

    /// The address `ssh` will contact, for messages that explain a failed attempt.
    pub(crate) fn address(&self) -> String {
        let value = |wanted: &str| {
            self.settings
                .iter()
                .find(|(name, _)| name == wanted)
                .map_or("", |(_, value)| value.as_str())
        };
        format!("{}:{}", value("hostname"), value("port"))
    }
}

/// How one attempt treats the server's host key. `record` is the attempt's own `known_hosts`.
#[derive(Debug)]
pub(crate) enum AttemptTrust<'a> {
    AskOnce { record: &'a Path },
    Only { key: &'a HostKey, record: &'a Path },
}

/// Writes a path so `ssh` reads back exactly these characters.
fn quoted_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    // Inside quotes a backslash can start an escape; Windows accepts forward slashes everywhere.
    let text = if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    };
    format!("\"{}\"", text.replace('%', "%%"))
}

#[cfg(test)]
#[path = "ssh_config_tests.rs"]
mod tests;
