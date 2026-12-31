//! The programs Ora can upload to a server, one per processor architecture.

use std::borrow::Cow;
use std::sync::Arc;

use sha2::{Digest as _, Sha256};

/// One build of `ora-remote-helper` that came with this Ora.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperPackage {
    /// The architecture as `uname -m` spells it.
    architecture: String,
    directory: String,
    digest: String,
    program: Arc<Cow<'static, [u8]>>,
}

impl HelperPackage {
    /// `version` names Ora's release. The content decides whether an installed copy is used, so two
    /// builds of the same version live side by side.
    pub fn new(
        architecture: impl Into<String>,
        version: &str,
        program: impl Into<Cow<'static, [u8]>>,
    ) -> Self {
        let program = program.into();
        let digest: String = Sha256::digest(&program)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        // The name is sent as one word of a line, whatever the version contains.
        let version: String = version
            .chars()
            .map(|character| match character {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '_' => character,
                _ => '_',
            })
            .collect();
        Self {
            architecture: architecture.into(),
            directory: format!("{version}-{}", digest.get(..12).unwrap_or(&digest)),
            digest,
            program: Arc::new(program),
        }
    }

    /// Name of its directory among the installed versions.
    pub fn directory(&self) -> &str {
        &self.directory
    }

    pub(crate) fn digest(&self) -> &str {
        &self.digest
    }

    pub(crate) fn program(&self) -> &[u8] {
        &self.program
    }
}

/// Every helper this Ora carries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelperPackages(Vec<HelperPackage>);

impl FromIterator<HelperPackage> for HelperPackages {
    fn from_iter<I: IntoIterator<Item = HelperPackage>>(packages: I) -> Self {
        Self(packages.into_iter().collect())
    }
}

impl HelperPackages {
    pub(crate) fn for_system(&self, system: &str, architecture: &str) -> Option<&HelperPackage> {
        self.0
            .iter()
            .find(|package| system == "Linux" && package.architecture == architecture)
    }
}
