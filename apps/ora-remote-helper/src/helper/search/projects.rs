//! Finding directories that look like projects.

use crate::helper::error::remote_path;
use crate::helper::search::result_limit;
use crate::helper::stop::{Budget, Cancellation};
use ora_remote_protocol::{FindProjects, FindProjectsReply, RemoteError, StopCause};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Instant;

/// A directory still to be looked at.
struct Candidate {
    path: PathBuf,
    /// Levels below the root it was found under.
    depth: u32,
    /// The root's file system; mounted ones may be huge or slow.
    device: u64,
}

/// Looks level by level, so that a time limit cuts off the deepest directories first. Directories
/// inside a found project belong to it; only a root that is a project itself is looked into, since
/// home directories are often under version control.
pub fn projects(
    request: &FindProjects,
    cancellation: &Cancellation,
) -> Result<FindProjectsReply, RemoteError> {
    let budget = Budget {
        cancellation,
        deadline: Instant::now() + request.time_limit(),
    };
    let limit = result_limit(request.limit)?;
    let mut waiting: VecDeque<Candidate> = request
        .roots
        .iter()
        .filter_map(|root| {
            let path = fs::canonicalize(root.as_str()).ok()?;
            let device = fs::metadata(&path).ok()?.dev();
            Some(Candidate {
                path,
                depth: 0,
                device,
            })
        })
        .collect();
    let mut seen = HashSet::new();
    let mut projects = Vec::new();
    while let Some(candidate) = waiting.pop_front() {
        if budget.is_spent()? {
            return Ok(FindProjectsReply {
                projects,
                stopped: Some(StopCause::TimeLimit),
            });
        }
        // One root may lie inside another.
        if !seen.insert(candidate.path.clone()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&candidate.path) else {
            continue;
        };
        let mut is_project = false;
        let mut children = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            is_project |= request.markers.iter().any(|marker| name == marker.as_str());
            let hidden = name.as_encoded_bytes().starts_with(b".");
            if !hidden
                && name != "node_modules"
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                children.push(entry.path());
            }
        }
        if is_project && let Ok(path) = remote_path(&candidate.path) {
            if projects.len() == limit {
                return Ok(FindProjectsReply {
                    projects,
                    stopped: Some(StopCause::Limit),
                });
            }
            projects.push(path);
        }
        if candidate.depth == request.max_depth || (is_project && candidate.depth > 0) {
            continue;
        }
        children.sort();
        waiting.extend(children.into_iter().filter_map(|path| {
            let same_device =
                fs::metadata(&path).is_ok_and(|child| child.dev() == candidate.device);
            same_device.then_some(Candidate {
                path,
                depth: candidate.depth + 1,
                device: candidate.device,
            })
        }));
    }
    Ok(FindProjectsReply {
        projects,
        stopped: None,
    })
}
