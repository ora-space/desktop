//! Read-only distribution policy shared by standard and preconfigured builds.
use super::Rule;

pub(super) const RULES: &[Rule] = &[Rule {
    repository_sha256: "0b102c732dd4e302bbb90254ee8a5cb0fd637adc7f9e364a13ddd0ea9fd73f29",
    branch: "master",
    identifiers: &["ora-space.codeagent"],
}];
