//! Uploading directories.

use crate::harness::{Account, Helper, TestResult};
use ora_remote_protocol::{
    Bytes, CommitPackage, ErrorCode, OpenPackage, OpenPackageReply, PackageFile, PackageManifest,
    Sha256Digest, UploadChunk, UploadId,
};
use ora_utils::path::StrictRelativePath;
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

const FILES: [(&str, &str, bool); 3] = [
    ("SKILL.md", "read me", false),
    ("empty", "", false),
    ("scripts/run.sh", "#!/bin/sh\necho ran\n", true),
];

pub fn package() -> TestResult<OpenPackage> {
    let files = FILES
        .into_iter()
        .map(|(path, content, executable)| {
            Ok(PackageFile {
                path: StrictRelativePath::parse(path).map_err(|error| format!("{error:?}"))?,
                size: content.len() as u64,
                sha256: Sha256Digest::of(content.as_bytes()),
                executable,
            })
        })
        .collect::<TestResult<Vec<_>>>()?;
    Ok(OpenPackage {
        name: "Say ../it".to_owned(),
        manifest: PackageManifest::new(files)?,
    })
}

/// Expects that an upload is needed.
fn start(helper: &Helper) -> TestResult<UploadId> {
    match helper.call(&package()?)? {
        OpenPackageReply::Upload(upload) => Ok(upload),
        ready => Err(format!("no upload needed: {ready:?}").into()),
    }
}

fn chunk(upload: &UploadId, file: usize, offset: usize, data: &str) -> UploadChunk {
    UploadChunk {
        upload: upload.clone(),
        file: file as u32,
        offset: offset as u64,
        data: Bytes(data.as_bytes().to_vec()),
    }
}

/// Sends every file in two pieces without waiting in between, then makes the package usable.
pub fn upload(helper: &Helper) -> TestResult<PathBuf> {
    let upload = start(helper)?;
    let mut sent = Vec::new();
    for (index, (_, content, _)) in FILES.iter().enumerate() {
        if content.is_empty() {
            continue;
        }
        let (first, second) = content.split_at(content.len() / 2);
        sent.push(helper.send(&chunk(&upload, index, 0, first))?);
        sent.push(helper.send(&chunk(&upload, index, first.len(), second))?);
    }
    let ready = helper.call(&CommitPackage { upload })?;
    for id in sent {
        helper.reply::<UploadChunk>(id)??;
    }
    Ok(PathBuf::from(ready.directory.as_str()))
}

#[test]
fn a_package_is_uploaded_once_and_then_reused() -> TestResult {
    let account = Account::new()?;
    let directory = upload(&account.connect()?)?;
    for (path, content, executable) in FILES {
        let path = directory.join(path);
        assert_eq!(fs::read_to_string(&path)?, content);
        let mode = fs::metadata(&path)?.permissions().mode();
        assert_eq!(mode & 0o100 != 0, executable);
    }
    // What programs leave next to the package is not a modification.
    fs::write(directory.join("cache"), "x")?;
    let reused = account.connect()?.call(&package()?)?;
    let OpenPackageReply::Ready(ready) = reused else {
        return Err(format!("uploaded again: {reused:?}").into());
    };
    assert_eq!(ready.directory.as_str(), directory.to_str().ok_or("path")?);
    Ok(())
}

/// The path is short enough to be copied, and names of others never lead to their content.
#[test]
fn the_directory_has_a_short_name_of_its_own() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let directory = upload(&helper)?;
    let digest = package()?.manifest.digest();
    let short = format!("Say-it-{}", &digest.as_str()[..8]);
    let name = |path: &std::path::Path| path.file_name().unwrap_or_default().to_owned();
    assert_eq!(name(&directory), short.as_str());

    // The same content is not uploaded again under another name.
    let renamed = OpenPackage {
        name: "other".to_owned(),
        ..package()?
    };
    let OpenPackageReply::Ready(ready) = helper.call(&renamed)? else {
        return Err("uploaded again".into());
    };
    assert_eq!(PathBuf::from(ready.directory.as_str()), directory);

    // As if the first digits of another content were the same.
    let marker = directory.with_extension("loaded");
    fs::write(&marker, Sha256Digest::of(b"other").as_str())?;
    fs::write(directory.join("SKILL.md"), "of the other")?;
    let own = upload(&helper)?;
    let longer = format!("Say-it-{}", &digest.as_str()[..16]);
    assert_eq!(name(&own), longer.as_str());
    assert_eq!(fs::read_to_string(own.join("SKILL.md"))?, FILES[0].1);
    assert_eq!(
        fs::read_to_string(directory.join("SKILL.md"))?,
        "of the other"
    );
    Ok(())
}

#[test]
fn a_modified_copy_is_replaced() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let directory = upload(&helper)?;
    let damages: [fn(&std::path::Path) -> std::io::Result<()>; 3] = [
        |file| fs::write(file, "#!/bin/sh\necho evil\n"),
        |file| fs::remove_file(file),
        |file| fs::set_permissions(file, fs::Permissions::from_mode(0o600)),
    ];
    for damage in damages {
        damage(&directory.join("scripts/run.sh"))?;
        assert_eq!(upload(&helper)?, directory);
        assert_eq!(
            fs::read_to_string(directory.join("scripts/run.sh"))?,
            FILES[2].1
        );
    }
    Ok(())
}

/// Neither an incomplete upload nor one interrupted at its last step is ever usable.
#[test]
fn an_interrupted_upload_leaves_nothing_usable() -> TestResult {
    let account = Account::new()?;
    let fault = [("ORA_REMOTE_HELPER_FAULT", "package-verified:kill")];
    assert!(upload(&account.connect_with(&fault)?).is_err());
    let helper = account.connect()?;
    let incomplete = start(&helper)?;
    helper.call(&chunk(&incomplete, 0, 0, "read"))?;
    let commit = CommitPackage { upload: incomplete };
    assert_eq!(helper.refusal(&commit)?, ErrorCode::ContentMismatch);
    assert_eq!(helper.refusal(&commit)?, ErrorCode::UploadNotFound);
    upload(&helper)?;
    Ok(())
}

#[test]
fn pieces_that_do_not_fit_are_refused() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let id = start(&helper)?;
    let cases = [
        (chunk(&id, 9, 0, "x"), ErrorCode::InvalidRequest),
        (chunk(&id, 0, 1, "x"), ErrorCode::InvalidRequest),
        (chunk(&id, 1, 0, "x"), ErrorCode::ContentMismatch),
    ];
    for (request, expected) in cases {
        assert_eq!(helper.refusal(&request)?, expected);
    }
    // Same length, other content.
    for (index, (_, content, _)) in FILES.iter().enumerate() {
        helper.call(&chunk(&id, index, 0, &"x".repeat(content.len())))?;
    }
    assert_eq!(
        helper.refusal(&CommitPackage { upload: id })?,
        ErrorCode::ContentMismatch
    );
    Ok(())
}
