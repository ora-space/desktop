//! Distribution policy is local. A registry entry cannot nominate itself for installation.
use ora_domain::PluginId;
use ora_plugin_manifest::{PluginKind, PluginManifest};
use ora_plugin_registry::{RegistryIndex, RegistrySource};
use ora_utils::hash::sha256_hex;
use std::sync::Arc;
use tokio::sync::watch;

pub(super) struct Rule {
    pub repository_sha256: &'static str,
    pub branch: &'static str,
    pub identifiers: &'static [&'static str],
}

mod distribution;
pub(super) const RULES: &[Rule] = distribution::RULES;

/// Preserve case-sensitive repository paths even though the namespace key folds case.
fn repository_key(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || raw.contains(['\\', '%'])
        || raw.split('/').any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    Some(sha256_hex(
        format!("{}{path}", url.origin().ascii_serialization()).as_bytes(),
    ))
}

pub(super) struct Candidate {
    pub id: PluginId,
    pub url: String,
    pub branch: String,
    pub manifest: PluginManifest,
}

/// A tracked symlink may point outside an otherwise clean Git checkout. Resolve the
/// user-selected profile root, but reject indirection anywhere below the checkout.
fn trusted_manifest(source: &RegistrySource, id: &PluginId) -> Option<PluginManifest> {
    let entry = RegistryIndex::resolve_entry_directory(source, id).ok()??;
    let relative = entry.strip_prefix(source.checkout_dir()).ok()?;
    let checkout =
        ora_utils::path::strip_verbatim_prefix(&std::fs::canonicalize(source.checkout_dir()).ok()?);
    let directory = checkout.join(relative);
    ora_utils::path::check_directory_without_symlinks(&directory).ok()?;
    let file = directory.join(ora_plugin_manager::MANIFEST_FILE_NAME);
    if !std::fs::symlink_metadata(file).ok()?.is_file() {
        return None;
    }
    RegistryIndex::resolve_manifest(source, id).ok().flatten()
}

impl Candidate {
    /// Refuse a changed release even when a later checkout reused the same version.
    pub fn matches(&self, source: &RegistrySource) -> bool {
        source.namespace().as_str() == self.id.namespace()
            && source.url() == self.url
            && source.branch().as_str() == self.branch
            && trusted_manifest(source, &self.id).as_ref() == Some(&self.manifest)
    }
}

/// An old checkout can share a namespace even if the configured URL later changes case.
/// Require the actual origin and clean tracked branch tip before trusting its contents.
fn verified_checkout(source: &RegistrySource, key: &str) -> bool {
    use gitlancer::{CliGitRunner, GitCommand, GitEnv, GitIntent, GitRunner};
    let read = |args: &[&str]| {
        CliGitRunner
            .run_bounded(
                &GitCommand::new(
                    source.checkout_dir().to_owned(),
                    args.iter().map(ToString::to_string).collect(),
                    GitEnv::default(),
                    GitIntent::ReadOnly,
                ),
                8192,
                8192,
            )
            .ok()
            .map(|out| out.stdout.trim().to_owned())
    };
    let branch = source.branch().as_str();
    let Some(head) = read(&["rev-parse", "HEAD"]) else {
        return false;
    };
    read(&["remote", "get-url", "origin"])
        .and_then(|raw| repository_key(&raw))
        .as_deref()
        == Some(key)
        && read(&["branch", "--show-current"]).as_deref() == Some(branch)
        && read(&["rev-parse", &format!("refs/remotes/origin/{branch}")]) == Some(head)
        && read(&[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
            "--",
            "registry",
        ])
        .as_deref()
            == Some("")
}

/// Take only fresh, host-compatible entries whose checked-out manifest matches this index.
pub(super) fn candidates(
    rules: &[Rule],
    sources: &[RegistrySource],
    index: &RegistryIndex,
) -> Vec<Candidate> {
    let mut result = Vec::new();
    for source in sources {
        let Some(key) = repository_key(source.url()) else {
            continue;
        };
        if index
            .source_failures()
            .iter()
            .any(|f| f.url() == source.canonical_url())
        {
            continue;
        }
        let branch = source.branch().as_str();
        let identifiers = rules
            .iter()
            .filter(|r| r.repository_sha256 == key && r.branch == branch)
            .flat_map(|r| r.identifiers.iter().copied())
            .collect::<std::collections::BTreeSet<_>>();
        if identifiers.is_empty() {
            continue;
        }
        if !verified_checkout(source, &key) {
            ora_logging::ora_warn!(
                "unverified marketplace checkout (check origin, Git URL rewrites, branch tip and working tree); skipping default installation"
            );
            continue;
        }
        for identifier in identifiers {
            let Some(entry) = index.plugins().iter().find(|entry| {
                entry.source_url() == source.canonical_url()
                    && entry.namespace() == source.namespace().as_str()
                    && entry.identifier() == identifier
                    && entry.is_compatible_with_host()
            }) else {
                ora_logging::ora_warn!(%identifier,"no compatible default plugin release");
                continue;
            };
            if let Some(manifest) = trusted_manifest(source, entry.id())
                && manifest.kind() == PluginKind::Agent
                && manifest.version() == entry.version()
            {
                result.push(Candidate {
                    id: entry.id().clone(),
                    url: source.url().to_owned(),
                    branch: branch.to_owned(),
                    manifest,
                });
            } else {
                ora_logging::ora_warn!(%identifier,"default release is not a valid agent");
            }
        }
    }
    result
}

#[derive(Default)]
pub(super) struct Batch {
    pub items: Vec<Candidate>,
}

/// A bounded latest-value queue. Replacing a batch revokes downloads still in flight.
pub(super) struct DefaultInstalls(pub watch::Sender<Arc<Batch>>);

impl Default for DefaultInstalls {
    fn default() -> Self {
        Self(watch::channel(Arc::default()).0)
    }
}

impl DefaultInstalls {
    /// Source edits and new rebuilds revoke all prior authorizations.
    pub fn invalidate(&self) -> Arc<Batch> {
        let generation = Arc::new(Batch::default());
        self.0.send_replace(generation.clone());
        generation
    }

    /// Discard the result if the source configuration changed during Git synchronization.
    pub fn publish(
        &self,
        generation: Arc<Batch>,
        rules: &[Rule],
        sources: &[RegistrySource],
        index: &RegistryIndex,
    ) {
        let items = candidates(rules, sources, index);
        if items.is_empty() {
            return;
        }
        self.0.send_if_modified(|current| {
            if !Arc::ptr_eq(current, &generation) {
                return false;
            }
            *current = Arc::new(Batch { items });
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn default_installs_preserve_paths_and_reject_ambiguous_repositories() {
        let key = repository_key("https://EXAMPLE.ORG:443/Team/market.git/");
        assert!(key.is_some());
        assert_eq!(key, repository_key("https://example.org/Team/market"));
        assert_ne!(key, repository_key("https://example.org/team/market"));
        for raw in [
            "http://example.org/market",
            "https://u@example.org/market",
            "https://example.org/market?a",
            "https://example.org/market#other",
            "https://example.org/a/../market",
            "https://example.org/%2e/market",
        ] {
            assert!(repository_key(raw).is_none());
        }
    }
}
