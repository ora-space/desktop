//! Finding out whether the server ends the processes of a login when it ends.

use crate::helper::brief::ask;
use ora_remote_protocol::LogoutCleanup;
use std::process::Command;
use std::time::Duration;

/// The answer normally takes milliseconds; opening the stream does not wait longer than this.
const PATIENCE: Duration = Duration::from_secs(2);

/// Reads the setting of systemd's login manager, which every account may do. Anything that stays
/// unclear is [`LogoutCleanup::Unknown`].
pub fn detect(user: &str) -> LogoutCleanup {
    let mut query = Command::new("busctl");
    query.args([
        "--system",
        "get-property",
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "KillUserProcesses",
        "KillOnlyUsers",
        "KillExcludeUsers",
    ]);
    let answer = ask(&mut query, PATIENCE, |_| false).unwrap_or_default();
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    judge(&String::from_utf8_lossy(&answer), user, &groups)
}

/// Applies the login manager's own rule: excluded users are kept, and when some users are named
/// only those are affected. It ends what is in the login's own process group of the kernel, so
/// outside of one its setting does not tell what happens.
fn judge(properties: &str, user: &str, groups: &str) -> LogoutCleanup {
    let mut lines = properties.lines();
    let (Some(enabled), Some(only), Some(excluded), None) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return LogoutCleanup::Unknown;
    };
    let (Some(only), Some(excluded)) = (names(only), names(excluded)) else {
        return LogoutCleanup::Unknown;
    };
    let applies = !excluded.contains(&user) && (only.is_empty() || only.contains(&user));
    let in_login = groups.lines().any(|group| {
        group
            .rsplit('/')
            .next()
            .is_some_and(|unit| unit.starts_with("session-") && unit.ends_with(".scope"))
    });
    match enabled {
        "b false" => LogoutCleanup::KeepsProcesses,
        "b true" if !applies => LogoutCleanup::KeepsProcesses,
        "b true" if in_login => LogoutCleanup::EndsProcesses,
        _ => LogoutCleanup::Unknown,
    }
}

/// Reads a list as `busctl` prints it: `as 2 "one" "two"`.
fn names(property: &str) -> Option<Vec<&str>> {
    let mut words = property.strip_prefix("as ")?.split(' ');
    let count: usize = words.next()?.parse().ok()?;
    let names: Vec<_> = words
        .map(|word| word.strip_prefix('"')?.strip_suffix('"'))
        .collect::<Option<_>>()?;
    (names.len() == count).then_some(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn the_setting_is_judged_for_this_user_and_login() {
        use LogoutCleanup::{EndsProcesses, KeepsProcesses, Unknown};
        const LOGIN: &str = "0::/user.slice/user-1000.slice/session-3.scope\n";
        const SERVICE: &str = "0::/system.slice/ssh.service\n";
        let cases = [
            ("b false\nas 0\nas 1 \"root\"\n", LOGIN, KeepsProcesses),
            ("b true\nas 0\nas 1 \"root\"\n", LOGIN, EndsProcesses),
            ("b true\nas 0\nas 1 \"ada\"\n", LOGIN, KeepsProcesses),
            ("b true\nas 1 \"bob\"\nas 0\n", LOGIN, KeepsProcesses),
            ("b true\nas 2 \"bob\" \"ada\"\nas 0\n", LOGIN, EndsProcesses),
            ("b true\nas 0\nas 0\n", SERVICE, Unknown),
            ("b maybe\nas 0\nas 0\n", LOGIN, Unknown),
            ("b true\n", LOGIN, Unknown),
            ("", LOGIN, Unknown),
        ];
        for (properties, groups, expected) in cases {
            assert_eq!(judge(properties, "ada", groups), expected, "{properties:?}");
        }
    }
}
