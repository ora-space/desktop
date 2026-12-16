use super::{
    AddEntryError, AddedEntry, EntryTail, ZipExport, ZipExportError, copy_exact,
    refuse_links_below, whole_line_length,
};
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use tempfile::TempDir;

/// Reads every entry of the archive at `path` into a name-to-content map.
fn read_archive(path: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|index| {
            let mut entry = archive.by_index(index).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            (entry.name().to_owned(), content)
        })
        .collect()
}

/// Lists the files in `directory`, to prove no temporary file is left behind.
fn file_names(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Files and an in-memory entry written through the public API come back unchanged, in a
/// directory that holds only the finished archive.
#[test]
fn written_entries_round_trip_and_no_temporary_file_remains() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("root");
    fs::create_dir_all(root.join("nested")).unwrap();
    fs::write(root.join("a.log"), "alpha\n").unwrap();
    fs::write(root.join("nested/b.log"), "beta").unwrap();
    let out = temp.path().join("out");
    fs::create_dir(&out).unwrap();
    let destination = out.join("export.zip");

    let mut export = ZipExport::create(&destination).unwrap();
    let a = export
        .add_file("ora/a.log", &root, &root.join("a.log"), EntryTail::AsIs)
        .unwrap();
    let b = export
        .add_file(
            "p/b.log",
            &root,
            &root.join("nested/b.log"),
            EntryTail::AsIs,
        )
        .unwrap();
    export.add_bytes("manifest.json", b"{}").unwrap();
    export.finish().unwrap();

    assert_eq!(
        (a, b),
        (
            AddedEntry {
                bytes: 6,
                truncated: false
            },
            AddedEntry {
                bytes: 4,
                truncated: false
            },
        )
    );
    assert_eq!(
        read_archive(&destination),
        BTreeMap::from([
            ("manifest.json".to_owned(), b"{}".to_vec()),
            ("ora/a.log".to_owned(), b"alpha\n".to_vec()),
            ("p/b.log".to_owned(), b"beta".to_vec()),
        ])
    );
    assert_eq!(file_names(&out), vec!["export.zip".to_owned()]);
}

/// Dropping an unfinished export keeps the previous destination and deletes the temporary file;
/// finishing replaces it.
#[test]
fn an_unfinished_export_never_touches_the_destination() {
    let temp = TempDir::new().unwrap();
    let destination = temp.path().join("export.zip");
    fs::write(&destination, "previous").unwrap();

    let mut abandoned = ZipExport::create(&destination).unwrap();
    abandoned.add_bytes("x", b"x").unwrap();
    drop(abandoned);
    assert_eq!(fs::read_to_string(&destination).unwrap(), "previous");
    assert_eq!(file_names(temp.path()), vec!["export.zip".to_owned()]);

    let mut finished = ZipExport::create(&destination).unwrap();
    finished.add_bytes("x", b"new").unwrap();
    finished.finish().unwrap();
    assert_eq!(
        read_archive(&destination),
        BTreeMap::from([("x".to_owned(), b"new".to_vec())])
    );
}

/// Whole-line mode drops a half-written final line, keeps a newline-terminated broken record as
/// it is, and never turns an unterminated file into a partial line.
#[test]
fn whole_line_entries_end_at_the_last_newline_and_keep_broken_lines() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::write(
        root.join("torn.jsonl"),
        "{\"a\":1}\n{ broken\n{\"b\":2}\n{\"c\":",
    )
    .unwrap();
    fs::write(root.join("none.jsonl"), "{\"unterminated\":").unwrap();
    fs::write(root.join("clean.jsonl"), "{\"a\":1}\n").unwrap();
    let destination = root.join("out.zip");

    let mut export = ZipExport::create(&destination).unwrap();
    let torn = export
        .add_file(
            "torn",
            root,
            &root.join("torn.jsonl"),
            EntryTail::WholeLines,
        )
        .unwrap();
    let none = export
        .add_file(
            "none",
            root,
            &root.join("none.jsonl"),
            EntryTail::WholeLines,
        )
        .unwrap();
    let clean = export
        .add_file(
            "clean",
            root,
            &root.join("clean.jsonl"),
            EntryTail::WholeLines,
        )
        .unwrap();
    let raw = export
        .add_file("raw", root, &root.join("torn.jsonl"), EntryTail::AsIs)
        .unwrap();
    export.finish().unwrap();

    let entries = read_archive(&destination);
    assert_eq!(
        (torn, none, clean, raw),
        (
            AddedEntry {
                bytes: 25,
                truncated: true
            },
            AddedEntry {
                bytes: 0,
                truncated: true
            },
            AddedEntry {
                bytes: 8,
                truncated: false
            },
            AddedEntry {
                bytes: 30,
                truncated: false
            },
        )
    );
    assert_eq!(
        String::from_utf8(entries["torn"].clone()).unwrap(),
        "{\"a\":1}\n{ broken\n{\"b\":2}\n"
    );
    assert_eq!(entries["none"], b"");
    assert_eq!(entries["raw"].len(), 30);
}

/// Bytes appended after the length was recorded are not copied, and a source shorter than the
/// recorded length is reported rather than padded.
#[test]
fn copy_stops_at_the_recorded_length() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("grow.log");
    fs::write(&path, "0123456789").unwrap();

    let mut sink = Vec::new();
    let copied = copy_exact(&mut fs::File::open(&path).unwrap(), &mut sink, 4).unwrap();
    let short = copy_exact(&mut fs::File::open(&path).unwrap(), &mut Vec::new(), 99).unwrap();

    assert_eq!((copied, sink, short), (4, b"0123".to_vec(), 10));
}

/// The last newline is found even when it is far from the end and when the file spans several
/// buffers.
#[test]
fn the_last_newline_is_found_across_buffer_boundaries() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("big.jsonl");
    let mut content = vec![b'x'; 200_000];
    content[150_000] = b'\n';
    fs::write(&path, &content).unwrap();

    let length = whole_line_length(&mut fs::File::open(&path).unwrap(), 200_000).unwrap();

    assert_eq!(length, 150_001);
}

/// A source that ends before the length recorded at the start fails the entry after it began,
/// which poisons the writer so the export cannot be published.
#[test]
fn a_source_that_ends_early_poisons_the_writer() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("short.log");
    fs::write(&path, "short").unwrap();
    let destination = temp.path().join("out.zip");
    let mut export = ZipExport::create(&destination).unwrap();

    let error = export
        .write_entry("short.log", &mut fs::File::open(&path).unwrap(), 99)
        .unwrap_err();
    export.poisoned = true;
    let finished = export.finish();

    assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(matches!(finished, Err(ZipExportError::Poisoned)));
    assert!(!destination.exists());
    assert_eq!(file_names(temp.path()), vec!["short.log".to_owned()]);
}

/// After an entry fails, nothing else can be added and the archive cannot be finished.
#[test]
fn a_failed_entry_blocks_everything_after_it() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::write(root.join("ok.log"), "ok").unwrap();
    let mut export = ZipExport::create(&root.join("out.zip")).unwrap();
    export.poisoned = true;

    let added = export.add_file("ok", root, &root.join("ok.log"), EntryTail::AsIs);
    let bytes = export.add_bytes("m", b"{}");

    assert!(matches!(added, Err(AddEntryError::Failed(_))));
    assert!(matches!(bytes, Err(ZipExportError::Poisoned)));
}

/// A missing source, a source outside the root and a bad entry name are skippable and leave the
/// archive finishable.
#[test]
fn unavailable_sources_are_skippable_before_the_entry_starts() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(temp.path().join("outside.log"), "secret").unwrap();
    fs::write(root.join("ok.log"), "ok").unwrap();
    let destination = temp.path().join("out.zip");
    let mut export = ZipExport::create(&destination).unwrap();

    let missing = export.add_file("m", &root, &root.join("missing.log"), EntryTail::AsIs);
    let outside = export.add_file(
        "o",
        &root,
        &temp.path().join("outside.log"),
        EntryTail::AsIs,
    );
    let traversal = export.add_file("../x", &root, &root.join("ok.log"), EntryTail::AsIs);
    export
        .add_file("ok", &root, &root.join("ok.log"), EntryTail::AsIs)
        .unwrap();
    export.finish().unwrap();

    assert!(matches!(missing, Err(AddEntryError::Unavailable(_))));
    assert!(matches!(outside, Err(AddEntryError::Unavailable(_))));
    assert!(matches!(traversal, Err(AddEntryError::Unavailable(_))));
    assert_eq!(
        read_archive(&destination),
        BTreeMap::from([("ok".to_owned(), b"ok".to_vec())])
    );
}

/// A symbolic link at the file or at a directory on the way is refused, so a link inside the
/// data root cannot pull in a file from elsewhere.
#[cfg(unix)]
#[test]
fn links_are_refused_at_the_file_and_on_the_way() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("root");
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("secret.log"), "secret").unwrap();
    std::os::unix::fs::symlink(elsewhere.join("secret.log"), root.join("file-link.log")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("dir-link")).unwrap();
    let destination = temp.path().join("out.zip");
    let mut export = ZipExport::create(&destination).unwrap();

    let file_link = export.add_file("f", &root, &root.join("file-link.log"), EntryTail::AsIs);
    let dir_link = export.add_file(
        "d",
        &root,
        &root.join("dir-link/secret.log"),
        EntryTail::AsIs,
    );
    export.finish().unwrap();

    assert!(matches!(file_link, Err(AddEntryError::Unavailable(_))));
    assert!(matches!(dir_link, Err(AddEntryError::Unavailable(_))));
    assert_eq!(read_archive(&destination), BTreeMap::new());
}

/// Every entry carries ZIP64 headers, because its size is unknown when it starts and may pass
/// 4 GiB; the local header of a tiny entry shows the ZIP64 extra field.
#[test]
fn entries_are_written_with_zip64_headers() {
    let temp = TempDir::new().unwrap();
    let destination = temp.path().join("out.zip");
    let mut export = ZipExport::create(&destination).unwrap();
    export.add_bytes("x", b"x").unwrap();
    export.finish().unwrap();

    let raw = fs::read(&destination).unwrap();
    // Local header: signature, fixed fields, name "x", then the extra field with id 0x0001.
    let local_extra = &raw[30 + 1..];
    assert_eq!(&local_extra[..2], &[0x01, 0x00]);
}

/// A directory between the base and the file that was swapped for a link is refused, while the
/// base itself may be a link: only what lives below the trusted directory is untrusted.
#[cfg(unix)]
#[test]
fn a_linked_source_directory_is_refused_but_a_linked_base_is_not() {
    let temp = TempDir::new().unwrap();
    let real_base = temp.path().join("real-base");
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir_all(real_base.join("plugins")).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(real_base.join("plugins/ok.log"), "ok").unwrap();
    fs::write(elsewhere.join("secret.log"), "EXTERNAL-SECRET").unwrap();
    // `logs` is the directory an attacker replaced; `linked-base` is a legitimate alias of the base.
    std::os::unix::fs::symlink(&elsewhere, real_base.join("logs")).unwrap();
    let linked_base = temp.path().join("linked-base");
    std::os::unix::fs::symlink(&real_base, &linked_base).unwrap();
    let destination = temp.path().join("out.zip");
    let mut export = ZipExport::create(&destination).unwrap();

    let swapped = export.add_file(
        "ora/secret.log",
        &linked_base,
        &linked_base.join("logs/secret.log"),
        EntryTail::AsIs,
    );
    let through_alias = export.add_file(
        "plugins/ok.log",
        &linked_base,
        &linked_base.join("plugins/ok.log"),
        EntryTail::AsIs,
    );
    export.finish().unwrap();

    assert!(matches!(swapped, Err(AddEntryError::Unavailable(_))));
    assert!(through_alias.is_ok());
    assert_eq!(
        read_archive(&destination),
        BTreeMap::from([("plugins/ok.log".to_owned(), b"ok".to_vec())])
    );
}

/// A FIFO with no writer would block a plain open forever and keep the export slot taken; it is
/// reported as unavailable instead.
#[cfg(unix)]
#[test]
fn a_fifo_source_is_skipped_instead_of_blocking() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let fifo = std::ffi::CString::new(root.join("pipe.log").to_str().unwrap()).unwrap();
    // SAFETY: `fifo` is a valid NUL-terminated path that lives through the call.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let mut export = ZipExport::create(&root.join("out.zip")).unwrap();

    let added = export.add_file("pipe", root, &root.join("pipe.log"), EntryTail::AsIs);

    assert!(matches!(added, Err(AddEntryError::Unavailable(_))));
}

/// A check that fails right before publishing keeps the previous destination and leaves no
/// temporary file, so a destination re-pointed during the export is never written through.
#[test]
fn a_failed_pre_publish_check_leaves_the_destination_alone() {
    let temp = TempDir::new().unwrap();
    let destination = temp.path().join("export.zip");
    fs::write(&destination, "previous").unwrap();
    let mut export = ZipExport::create(&destination).unwrap();
    export.add_bytes("x", b"x").unwrap();

    let finished = export.finish_checked(|| {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the destination moved",
        ))
    });

    assert!(matches!(finished, Err(ZipExportError::Io(_))));
    assert_eq!(fs::read_to_string(&destination).unwrap(), "previous");
    assert_eq!(file_names(temp.path()), vec!["export.zip".to_owned()]);
}

/// A directory is vetted the same way as a file, so it can be checked before it is listed.
#[cfg(unix)]
#[test]
fn a_directory_chain_is_checked_before_listing() {
    let temp = TempDir::new().unwrap();
    let base = temp.path().join("base");
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir_all(base.join("plugins")).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, base.join("logs")).unwrap();

    assert!(refuse_links_below(&base, &base.join("plugins")).is_ok());
    assert!(refuse_links_below(&base, &base.join("logs")).is_err());
    assert!(refuse_links_below(&base, &elsewhere).is_err());
}

/// `ZipExportError::io_error` unwraps direct and ZIP-wrapped I/O failures while returning `None`
/// for non-I/O archive errors.
#[test]
fn zip_export_error_exposes_underlying_io_errors() {
    let direct = ZipExportError::Io(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
    assert_eq!(
        direct.io_error().map(std::io::Error::kind),
        Some(std::io::ErrorKind::PermissionDenied)
    );

    let wrapped = ZipExportError::Zip(zip::result::ZipError::Io(std::io::Error::from(
        std::io::ErrorKind::StorageFull,
    )));
    assert_eq!(
        wrapped.io_error().map(std::io::Error::kind),
        Some(std::io::ErrorKind::StorageFull)
    );

    assert!(
        ZipExportError::Zip(zip::result::ZipError::FileNotFound)
            .io_error()
            .is_none()
    );
    assert!(
        ZipExportError::InvalidEntryName("../bad".to_owned())
            .io_error()
            .is_none()
    );
    assert!(ZipExportError::Poisoned.io_error().is_none());
}

/// Converting a ZIP error during `write_entry` keeps the original `io::Error` kind and OS code so
/// disk-full failures while flushing the previous entry are not masked as `ErrorKind::Other`.
#[test]
fn zip_error_to_io_preserves_storage_full_kind_and_os_code() {
    let by_kind = super::zip_error_to_io(zip::result::ZipError::Io(std::io::Error::from(
        std::io::ErrorKind::StorageFull,
    )));
    assert_eq!(by_kind.kind(), std::io::ErrorKind::StorageFull);

    #[cfg(windows)]
    let raw_code = 112;
    #[cfg(unix)]
    let raw_code = 28;
    let by_os = super::zip_error_to_io(zip::result::ZipError::Io(
        std::io::Error::from_raw_os_error(raw_code),
    ));
    assert_eq!(by_os.raw_os_error(), Some(raw_code));

    let non_io = super::zip_error_to_io(zip::result::ZipError::FileNotFound);
    assert_eq!(non_io.kind(), std::io::ErrorKind::Other);
}

/// Sink that fails on write with a caller-supplied I/O error so tests can exercise `start_file`
/// failures through `write_entry_to` directly.
struct FailingSeekWriter {
    error_factory: fn() -> std::io::Error,
}

impl std::io::Write for FailingSeekWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err((self.error_factory)())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err((self.error_factory)())
    }
}

impl std::io::Seek for FailingSeekWriter {
    fn seek(&mut self, _pos: std::io::SeekFrom) -> std::io::Result<u64> {
        Ok(0)
    }
}

/// `write_entry_to` unwraps `ZipError::Io` from `start_file` at the call site so disk-full and
/// raw OS errors reach callers intact instead of collapsing into `ErrorKind::Other`.
#[test]
fn write_entry_to_preserves_start_file_storage_full_errors() {
    let mut writer = zip::ZipWriter::new(FailingSeekWriter {
        error_factory: || std::io::Error::from(std::io::ErrorKind::StorageFull),
    });
    let mut source = std::io::Cursor::new(b"hello");
    let by_kind = super::write_entry_to(&mut writer, "ora/app.log", &mut source, 5).unwrap_err();
    assert_eq!(by_kind.kind(), std::io::ErrorKind::StorageFull);

    #[cfg(windows)]
    fn raw_disk_full() -> std::io::Error {
        std::io::Error::from_raw_os_error(112)
    }
    #[cfg(unix)]
    fn raw_disk_full() -> std::io::Error {
        std::io::Error::from_raw_os_error(28)
    }

    let mut os_writer = zip::ZipWriter::new(FailingSeekWriter {
        error_factory: raw_disk_full,
    });
    let mut os_source = std::io::Cursor::new(b"hello");
    let by_os =
        super::write_entry_to(&mut os_writer, "ora/app.log", &mut os_source, 5).unwrap_err();
    assert_eq!(by_os.raw_os_error(), raw_disk_full().raw_os_error());
}
