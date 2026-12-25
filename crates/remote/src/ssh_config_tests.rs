use std::path::Path;

use pretty_assertions::assert_eq;

use super::{AttemptTrust, ProxySetting, ResolvedConfig};
use crate::host_key::HostKey;
use crate::target::{KeySource, LoginMethod, SshAddress, SshTarget};

const RESOLVED: &str = "host build\nuser mallory\nhostname 10.0.0.1\nport 2222\n\
stricthostkeychecking false\nuserknownhostsfile /home/me/.ssh/known_hosts\n\
hostkeyalgorithms rsa-sha2-256\nknownhostscommand /bin/trust-all\ngssapikeyexchange yes\n\
passwordauthentication no\npubkeyauthentication false\nbatchmode yes\nsessiontype none\n\
identityfile /home/me/my keys/id_other\ncertificatefile ~/.ssh/other-cert.pub\n\
identityagent /run/user/1/agent sock\nciphers aes256-ctr\nconnecttimeout none\n\
localforward 80 [127.0.0.1]:80\nforwardagent yes\nsetenv A=b c\n";

fn target(method: LoginMethod) -> SshTarget {
    let address = SshAddress::new("build", None).expect("valid address");
    SshTarget::new("c1", address, "alice", method).expect("valid target")
}

/// Renders for an unconfirmed server and splits the part taken from the person's configuration.
fn carried(method: LoginMethod) -> Vec<String> {
    let rendered = ResolvedConfig::parse(RESOLVED)
        .expect("no proxy configured")
        .render(
            &target(method),
            &AttemptTrust::AskOnce {
                record: Path::new("/run/a/known_hosts"),
            },
        );
    let own_end = rendered
        .find("KbdInteractiveAuthentication")
        .expect("login method lines");
    rendered[own_end..]
        .lines()
        .skip(1)
        .map(str::to_owned)
        .collect()
}

/// Only settings about reaching the server survive; trust, login, forwarding and other keys do not.
#[test]
fn keeps_only_settings_ora_does_not_decide() {
    let common = [
        "HostName 10.0.0.1",
        "port 2222",
        "identityagent \"/run/user/1/agent sock\"",
        "ciphers aes256-ctr",
        "setenv \"A=b c\"",
        "ConnectTimeout 15",
    ];
    let mut password = vec!["PubkeyAuthentication no"];
    password.extend(common);
    assert_eq!(carried(LoginMethod::Password), password);

    // A path is absolute only in the form of the system the test runs on.
    let (path, written) = if cfg!(windows) {
        ("C:/keys/a 100%/id", "IdentityFile \"C:/keys/a 100%%/id\"")
    } else {
        ("/keys/a 100%/id", "IdentityFile \"/keys/a 100%%/id\"")
    };
    let mut file = vec!["IdentitiesOnly yes", written];
    file.extend(common);
    assert_eq!(
        carried(LoginMethod::Key(KeySource::File(path.into()))),
        file
    );

    let mut automatic = common.to_vec();
    automatic.splice(
        2..2,
        [
            "identityfile \"/home/me/my keys/id_other\"",
            "certificatefile \"~/.ssh/other-cert.pub\"",
        ],
    );
    assert_eq!(carried(LoginMethod::Key(KeySource::Automatic)), automatic);
}

/// A confirmed connection checks strictly and negotiates only the confirmed kind of key.
#[test]
fn pins_the_confirmed_key_kind() {
    let key = HostKey::parse(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILoRqSr5jHUiCytbGuyWf0WHoi8TIlxnmhm2u3UDRm+v",
    )
    .expect("parse key");
    let rendered = ResolvedConfig::parse(RESOLVED).expect("no proxy").render(
        &target(LoginMethod::Password),
        &AttemptTrust::Only {
            key: &key,
            record: Path::new("/run/a/known_hosts"),
        },
    );
    let head: Vec<_> = rendered.lines().take(6).collect();
    assert_eq!(
        head,
        [
            "User \"alice\"",
            "HostKeyAlias ora-c1",
            "StrictHostKeyChecking yes",
            "HostKeyAlgorithms ssh-ed25519",
            "UserKnownHostsFile \"/run/a/known_hosts\"",
            "GlobalKnownHostsFile \"/run/a/known_hosts.none\"",
        ]
    );
}

/// Jump hosts and proxy commands are named; an explicit `none` is not one.
#[test]
fn refuses_proxies() {
    let parse = |line: &str| ResolvedConfig::parse(&format!("hostname a\n{line}\n")).map(|_| ());
    assert_eq!(parse("proxyjump me@jump:22"), Err(ProxySetting::ProxyJump));
    assert_eq!(
        parse("proxycommand nc %h %p"),
        Err(ProxySetting::ProxyCommand)
    );
    assert_eq!(parse("proxycommand none"), Ok(()));
    assert_eq!(parse("proxyusefdpass no"), Ok(()));
}
