//! Desktop-owned local directories. No operation here removes a user's files.
use crate::BackendError;
use crate::task::workspace_unavailable;
use ora_contracts::{ManagedChatInfo, ManagedDirectoryState};
use ora_db::{ManagedChat, RepositoryPool, SqliteWorkspaceRepository};
use ora_utils::path::PhysicalDirectory;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) fn db(error: ora_db::DatabaseError) -> BackendError {
    BackendError::internal("managed chat storage", error)
}

pub(crate) fn local(error: io::Error) -> BackendError {
    BackendError::with_source(
        crate::ErrorClassification::Conflict,
        ora_contracts::PublicError::WorkspaceUnavailable(ora_contracts::EmptyErrorParams {}),
        "managed directory unavailable",
        error,
    )
}

fn directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || redirected(&metadata) {
        return Err(io::Error::other(
            "managed directory is not a real directory",
        ));
    }
    Ok(())
}

fn redirected(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn ensure(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    directory(path)
}

fn identity(path: &Path) -> io::Result<String> {
    directory(path)?;
    let (volume, file) = PhysicalDirectory::open(path)?.confirmation_identity();
    let birth = fs::symlink_metadata(path)?
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    Ok(format!(
        "{volume:x}-{:032x}-{birth:?}",
        u128::from_le_bytes(file)
    ))
}

fn checked_path(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let id = relative
        .strip_suffix("/work")
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| io::Error::other("invalid chat container"))?;
    if relative != format!("{id}/work") {
        return Err(io::Error::other("invalid chat path"));
    }
    directory(root)?;
    let container = root.join(id.to_string());
    directory(&container)?;
    Ok(container.join("work"))
}

pub(crate) fn allocate(root: &Path) -> io::Result<(String, String)> {
    ensure(root)?;
    loop {
        let id = Uuid::new_v4();
        let container = root.join(id.to_string());
        match fs::create_dir(&container) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            other => other?,
        }
        let path = container.join("work");
        fs::create_dir(&path)?;
        return Ok((format!("{id}/work"), identity(&path)?));
    }
}

/// Lock a stable ID even when the corresponding directory is missing. The lock lives outside
/// the provider's working directory and survives a change of location.
pub(crate) fn lock(root: &Path, id: &str, exclusive: bool) -> io::Result<File> {
    ensure(root)?;
    let locks = root.join(".locks");
    ensure(&locks)?;
    if id != "discovery" && Uuid::parse_str(id).is_err() {
        return Err(io::Error::other("invalid workspace ID"));
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(locks.join(id))?;
    if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    }
    .map_err(io::Error::from)?;
    Ok(file)
}

pub(crate) fn discover(root: &Path) -> io::Result<PathBuf> {
    use std::io::{Read, Seek, Write};
    // Only the short marker update is serialized, never provider discovery.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    let mut marker = loop {
        match lock(root, "discovery", true) {
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => break other?,
        }
    };
    let mut saved = String::new();
    Read::by_ref(&mut marker)
        .take(512)
        .read_to_string(&mut saved)?;
    if let Some((name, expected)) = saved.split_once('\n')
        && Uuid::parse_str(name).is_ok()
    {
        let path = root.join(format!("discovery-{name}"));
        if identity(&path).is_ok_and(|v| v == expected) && fs::read_dir(&path)?.next().is_none() {
            return Ok(path);
        }
    }
    let id = Uuid::new_v4();
    let path = root.join(format!("discovery-{id}"));
    fs::create_dir(&path)?;
    marker.rewind()?;
    marker.set_len(0)?;
    write!(marker, "{id}\n{}", identity(&path)?)?;
    marker.sync_all()?;
    Ok(path)
}

pub(crate) fn verified(root: &Path, chat: &ManagedChat) -> Result<PathBuf, BackendError> {
    let path = checked_path(root, &chat.relative_path).map_err(local)?;
    if identity(&path).map_err(local)? != chat.identity {
        return Err(workspace_unavailable());
    }
    Ok(path)
}

pub(crate) fn resolve(
    pool: &RepositoryPool,
    root: &Path,
    id: &str,
) -> Result<Option<PathBuf>, BackendError> {
    SqliteWorkspaceRepository::new(pool.clone())
        .find_managed(id)
        .map_err(db)?
        .map(|chat| verified(root, &chat))
        .transpose()
}

fn size(path: &Path) -> Option<u64> {
    let mut pending = vec![path.to_owned()];
    let mut total = 0u64;
    let mut budget = 50_000usize;
    while let Some(dir) = pending.pop() {
        directory(&dir).ok()?;
        for entry in fs::read_dir(dir).ok()? {
            budget = budget.checked_sub(1)?;
            let p = entry.ok()?.path();
            let m = fs::symlink_metadata(&p).ok()?;
            if redirected(&m) {
                continue;
            }
            if m.is_dir() {
                pending.push(p)
            } else if m.is_file() {
                total = total.checked_add(m.len())?
            }
        }
    }
    Some(total)
}

pub(crate) fn info(root: &Path, chat: ManagedChat, measure: bool) -> ManagedChatInfo {
    use ManagedDirectoryState::*;
    let result = checked_path(root, &chat.relative_path).and_then(|p| identity(&p).map(|i| (p, i)));
    let (state, path, current) = match result {
        Ok((p, i)) if i == chat.identity => (Available, Some(p), Some(i)),
        Ok((p, i)) => (Changed, Some(p), Some(i)),
        Err(e) if e.kind() == io::ErrorKind::NotFound && directory(root).is_ok() => {
            (Missing, None, None)
        }
        Err(_) => (Unavailable, None, None),
    };
    let size = if measure && state == Available {
        path.as_deref().and_then(size)
    } else {
        None
    };
    ManagedChatInfo {
        workspace_id: chat.workspace_id,
        intent_id: chat.intent_id,
        delivery: chat.delivery,
        relative_path: chat.relative_path,
        session_id: chat.session_id,
        created_at: chat.created_at,
        updated_at: chat.updated_at,
        path: path.map(|p| p.to_string_lossy().into_owned()),
        size,
        state,
        identity: current,
    }
}

pub(crate) struct ManagedDirectories {
    pub(crate) root: PathBuf,
    pub(crate) base: PathBuf,
    pub(crate) admission: crate::worktree_admission::WorktreeAdmission,
}

pub(crate) fn start_lock(root: &Path, id: &str) -> io::Result<File> {
    let id = Uuid::parse_str(id).map_err(io::Error::other)?;
    let locks = root.join(".locks");
    directory(root)?;
    ensure(&locks)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(locks.join(format!("start-{id}")))?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn discovery_serializes_concurrent_agents() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("chats");
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let run = || {
                start.wait();
                discover(&root).unwrap()
            };
            let first = scope.spawn(run);
            assert_eq!(run(), first.join().unwrap());
        });
    }

    #[test]
    fn discovery_is_stable_until_contaminated_and_never_allocated_to_a_chat() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("chats");
        let original = discover(&root).unwrap();
        assert_eq!(original, discover(&root).unwrap());
        fs::write(original.join("user-file"), "keep").unwrap();
        let next = discover(&root).unwrap();
        assert_ne!(original, next);
        assert_eq!(fs::read(original.join("user-file")).unwrap(), b"keep");
        let (relative, _) = allocate(&root).unwrap();
        assert_ne!(root.join(relative), next);
        assert!(checked_path(&root, "../other/work").is_err());
    }

    #[test]
    fn id_lease_survives_directory_loss_and_prevents_recovery_until_every_user_stops() {
        let temp = TempDir::new().unwrap();
        let id = Uuid::new_v4().to_string();
        let root = temp.path();
        let (relative, _) = allocate(root).unwrap();
        let first = lock(root, &id, false).unwrap();
        let second = lock(root, &id, false).unwrap();
        fs::rename(root.join(relative), root.join("moved")).unwrap();
        drop(first);
        assert!(lock(root, &id, true).is_err());
        drop(second);
        let exclusive = lock(root, &id, true).unwrap();
        assert!(lock(root, &id, false).is_err());
        drop(exclusive);
        assert!(lock(root, &id, false).is_ok());
    }

    #[test]
    fn replaced_directory_requires_new_confirmation_and_retains_old_files() {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let (relative_path, identity) = allocate(root).unwrap();
        let chat = ManagedChat {
            workspace_id: Uuid::new_v4().to_string(),
            intent_id: "draft".into(),
            relative_path,
            identity,
            created_at: 0,
            updated_at: 0,
            session_id: None,
            delivery: "allocated".into(),
        };
        let path = verified(root, &chat).unwrap();
        fs::write(path.join("report"), "keep").unwrap();
        assert_eq!(info(root, chat.clone(), true).size, Some(4));
        fs::rename(&path, root.join("saved")).unwrap();
        assert_eq!(
            info(root, chat.clone(), false).state,
            ManagedDirectoryState::Missing
        );
        fs::create_dir(&path).unwrap();
        assert!(verified(root, &chat).is_err());
        assert_eq!(info(root, chat, true).state, ManagedDirectoryState::Changed);
        assert_eq!(fs::read(root.join("saved/report")).unwrap(), b"keep");
    }
}
