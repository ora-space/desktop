//! Opening, cancelling and ending a stream.

use crate::harness::{Account, Helper, TestResult, hello, remote};
use ora_remote_protocol::{
    CancelRequest, Empty, ErrorCode, HelloReply, Ping, ProtocolRange, ProtocolVersion,
    SUPPORTED_PROTOCOLS, SearchContents, SearchPattern, SearchScope, Shutdown, StatPaths,
};
use pretty_assertions::assert_eq;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;

#[test]
fn an_unsupported_version_is_refused_before_anything_is_created() -> TestResult {
    let account = Account::new()?;
    let helper = Helper::spawn(&mut account.command()?)?;
    let mut request = hello("connection", 0)?;
    request.protocol = ProtocolRange {
        oldest: ProtocolVersion(900),
        newest: ProtocolVersion(901),
    };
    assert_eq!(
        helper.call(&request)?,
        HelloReply::Incompatible {
            supported: SUPPORTED_PROTOCOLS
        }
    );
    assert!(!account.home()?.join(".ora-remote").exists());
    // The same stream can still be opened by a caller that then names a known version.
    assert!(matches!(
        helper.call(&hello("connection", 0)?)?,
        HelloReply::Ready(_)
    ));
    Ok(())
}

#[test]
fn only_opening_and_liveness_work_before_the_stream_is_open() -> TestResult {
    let account = Account::new()?;
    let helper = Helper::spawn(&mut account.command()?)?;
    assert_eq!(helper.call(&Ping {})?, Empty {});
    let stat = StatPaths {
        paths: vec![remote("/")?],
        within: None,
    };
    assert_eq!(helper.refusal(&stat)?, ErrorCode::NotReady);
    Ok(())
}

#[test]
fn the_server_is_described_and_the_private_directory_is_closed_to_others() -> TestResult {
    let account = Account::new()?;
    let private = account.home()?.join(".ora-remote");
    std::fs::create_dir(&private)?;
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o755))?;
    let helper = account.connect()?;
    let server = helper.ready.as_ref().ok_or("not ready")?.server.clone();
    assert_eq!(
        (server.user.as_str(), server.home, server.private_directory),
        ("tester", remote(account.home()?)?, remote(&private)?)
    );
    let mode = std::fs::metadata(&private)?.permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    Ok(())
}

#[test]
fn a_home_that_cannot_be_written_is_named_as_the_reason() -> TestResult {
    let account = Account::new()?;
    // A file in the place of the directory stops every account, root included.
    std::fs::write(account.home()?.join(".ora-remote"), "")?;
    let helper = Helper::spawn(&mut account.command()?)?;
    assert_eq!(
        helper.refusal(&hello("connection", 0)?)?,
        ErrorCode::PrivateDirectoryUnusable
    );
    Ok(())
}

/// A search that would take long gives up on request, and other requests go on meanwhile.
#[test]
fn a_cancelled_search_ends_early() -> TestResult {
    let account = Account::new()?;
    let large = std::fs::File::create(account.project()?.join("large"))?;
    // Sparse, so it costs no space; it reads as one endless line.
    let mut first = &large;
    first.write_all(&[b'a'; 10_000])?;
    large.set_len(1 << 40)?;
    let helper = account.connect()?;
    let search = helper.send(&SearchContents {
        scope: SearchScope {
            path: remote(account.project()?)?,
            within: None,
            globs: Vec::new(),
            include_ignored: false,
        },
        pattern: SearchPattern::Literal("b".to_owned()),
        ignore_case: false,
        skip: 0,
        limit: 1,
        time_limit_ms: 60_000,
    })?;
    assert_eq!(helper.call(&Ping {})?, Empty {});
    helper.call(&CancelRequest { request: search })?;
    let outcome = helper.reply::<SearchContents>(search)?;
    assert_eq!(
        outcome.map_err(|error| error.code),
        Err(ErrorCode::Cancelled)
    );
    Ok(())
}

#[test]
fn the_helper_ends_with_its_stream_or_on_request() -> TestResult {
    let account = Account::new()?;
    assert!(account.connect()?.disconnect()?.success());
    let mut helper = account.connect()?;
    assert_eq!(helper.call(&Shutdown {})?, Empty {});
    assert!(helper.process.wait()?.success());
    Ok(())
}
