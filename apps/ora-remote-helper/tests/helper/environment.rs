//! What commands inherit from the account, and what the server does at logout.

use crate::commands::{background, finish, text};
use crate::harness::{Account, Helper, TestResult, hello};
use ora_remote_protocol::{HelloReply, LogoutCleanup};
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// Commands find what a terminal session would find, whatever the login scripts print.
#[test]
fn commands_get_the_environment_of_a_login() -> TestResult {
    let account = Account::new()?;
    fs::write(
        account.home()?.join(".profile"),
        "echo Welcome\nexport FROM_PROFILE='two words'\nPATH=\"$HOME/tools:$PATH\"\n",
    )?;
    let helper = account.connect()?;
    helper.call(&background(
        &account,
        "print",
        "echo \"$FROM_PROFILE\"; echo \"${PATH%%:*}\"",
    )?)?;
    assert_eq!(
        text(finish(&helper, "print")?.stdout)?,
        format!("two words\n{}/tools\n", account.home()?.display())
    );
    Ok(())
}

/// Connects with a login manager that gives `answer`, as shell code.
fn with_login_manager(answer: &str) -> TestResult<LogoutCleanup> {
    let account = Account::new()?;
    let tools = account.outside("tools");
    fs::create_dir(&tools)?;
    let busctl = tools.join("busctl");
    fs::write(&busctl, format!("#!/bin/sh\n{answer}\n"))?;
    fs::set_permissions(&busctl, fs::Permissions::from_mode(0o700))?;
    let path = format!("{}:/usr/bin:/bin", tools.display());
    let mut command = account.command()?;
    command.env("PATH", path);
    let helper = Helper::spawn(&mut command)?;
    match helper.call(&hello("connection", 0)?)? {
        HelloReply::Ready(ready) => Ok(ready.server.logout_cleanup),
        other => Err(format!("not ready: {other:?}").into()),
    }
}

/// Every answer is passed on, and none keeps the helper from working. What "ends processes" also
/// depends on, the kernel group of the login, is covered next to the rule itself.
#[test]
fn the_logout_setting_is_reported() -> TestResult {
    let keeps = "echo 'b false'; echo 'as 0'; echo 'as 1 \"root\"'";
    assert_eq!(with_login_manager(keeps)?, LogoutCleanup::KeepsProcesses);
    assert_eq!(with_login_manager("exit 1")?, LogoutCleanup::Unknown);
    assert_eq!(with_login_manager("exec sleep 60")?, LogoutCleanup::Unknown);
    Ok(())
}
