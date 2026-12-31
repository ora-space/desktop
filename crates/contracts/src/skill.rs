use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::PluginOrigin;

/// Reports whether a catalog skill still has a loadable on-disk package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "skill.ts")]
pub enum SkillAvailability {
    Available,
    Unavailable,
    /// The package could not be inspected (for example an unreadable directory), so its
    /// presence is undetermined. This is not a deletion: readers must not run removal or
    /// restore flows on it, and a retry may resolve it.
    Unknown,
}

/// Why a Skill cannot be used for projects on a server. The first reason found is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "skill.ts")]
pub enum ServerSkillExclusion {
    /// Its directory holds a link that leads out of it.
    OutsideLink,
    /// Its directory holds a broken link, or something else that cannot be copied.
    UnusableFile,
    /// Or too many directories.
    TooManyFiles,
    TooLarge,
    /// Its plugin has settings, which stay on this computer.
    NeedsConfiguration,
    /// Its directory, or the plugin it belongs to, cannot be looked through now.
    Unreadable,
}

/// Identifies whether a Skill is user-owned or supplied by an immutable plugin package.
///
/// A plugin Skill carries its plugin's origin so every list can label namesakes without a second
/// query; all Skills of one plugin share that origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "skill.ts")]
pub enum SkillSource {
    Local,
    Plugin {
        plugin_id: String,
        origin: PluginOrigin,
    },
}
/// Describes a public skill payload without persistence audit metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct Skill {
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub availability: SkillAvailability,
}

/// Describes one skill together with the Markdown body from its SKILL.md.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct SkillDetails {
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub description: String,
    pub content: String,
    pub source: SkillSource,
    pub availability: SkillAvailability,
}

/// Carries the public fields required to create a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct CreateSkillRequest {
    pub name: String,
    pub description: String,
    #[serde(default)]
    #[ts(optional)]
    pub content: Option<String>,
}

/// Returns one created skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct CreateSkillResponse {
    pub skill: Skill,
}

/// Identifies the visible skill requested by identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct GetSkillRequest {
    pub skill_id: String,
}

/// Returns one visible skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct GetSkillResponse {
    pub skill: SkillDetails,
}

/// Requests every visible skill in stable storage order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct ListSkillsRequest {}

/// Returns every visible skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct ListSkillsResponse {
    pub skills: Vec<Skill>,
    /// Reports whether the local skills root could be inspected.
    ///
    /// `false` means the storage root itself is unreachable (for example a disconnected network
    /// drive or revoked permissions), so local rows cannot be inspected for reasons unrelated
    /// to an individual package. A missing root is empty, not unreachable, and reports `true`.
    pub storage_root_reachable: bool,
    /// Portable names for local catalog IDs, including soft-deleted records, used only on export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_skill_names_for_export: Option<std::collections::BTreeMap<String, String>>,
    /// Retired exact identities must never resolve through a same-named visible entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub retired_skill_ids: Option<Vec<String>>,
}

/// Requests content digests of local Skills by name, as workflow files refer to them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct DigestLocalSkillsRequest {
    pub names: Vec<String>,
}

/// Returns `sha256:<hex>` content digests under the names they were requested by.
///
/// A name without a usable local Skill, or whose package cannot be digested, has no entry: the
/// digest only backs a reminder, so a missing one must not fail what it accompanies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct DigestLocalSkillsResponse {
    pub digests: std::collections::BTreeMap<String, String>,
}

/// Asks which Skills cannot be used for projects on a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct ListServerSkillExclusionsRequest {}

/// Returns the reason by Skill id. A Skill that can be used has no entry.
///
/// A Skill whose files cannot be read now has one too, with `Unreadable` as its reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct ListServerSkillExclusionsResponse {
    pub exclusions: std::collections::BTreeMap<String, ServerSkillExclusion>,
}

/// Replaces one skill located by its stable identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct UpdateSkillRequest {
    pub skill_id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    #[ts(optional)]
    pub content: Option<String>,
}

/// Returns the replacement skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct UpdateSkillResponse {
    pub skill: Skill,
}

/// Identifies the visible skill to soft-delete by identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct DeleteSkillRequest {
    pub skill_id: String,
}

/// Returns the identifier of the skill that was soft-deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "skill.ts")]
pub struct DeleteSkillResponse {
    pub skill_id: String,
}

/// Exports every TypeScript binding declared in this module into the target directory.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    SkillAvailability::export(config)?;
    ServerSkillExclusion::export(config)?;
    SkillSource::export(config)?;
    Skill::export(config)?;
    SkillDetails::export(config)?;
    CreateSkillRequest::export(config)?;
    CreateSkillResponse::export(config)?;
    GetSkillRequest::export(config)?;
    GetSkillResponse::export(config)?;
    ListSkillsRequest::export(config)?;
    ListSkillsResponse::export(config)?;
    DigestLocalSkillsRequest::export(config)?;
    DigestLocalSkillsResponse::export(config)?;
    ListServerSkillExclusionsRequest::export(config)?;
    ListServerSkillExclusionsResponse::export(config)?;
    UpdateSkillRequest::export(config)?;
    UpdateSkillResponse::export(config)?;
    DeleteSkillRequest::export(config)?;
    DeleteSkillResponse::export(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        CreateSkillRequest, CreateSkillResponse, DeleteSkillRequest, DeleteSkillResponse,
        DigestLocalSkillsRequest, DigestLocalSkillsResponse, GetSkillRequest, GetSkillResponse,
        ListSkillsRequest, ListSkillsResponse, Skill, SkillAvailability, SkillSource,
        UpdateSkillRequest, UpdateSkillResponse,
    };
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Verifies public skill payloads exclude persistence-owned audit fields.
    #[test]
    fn serializes_skill_contract_without_audit_fields() {
        let skill = Skill {
            id: "skill-1".to_string(),
            namespace: "local".to_string(),
            name: "review".to_string(),
            description: "Reviews implementation changes".to_string(),
            source: SkillSource::Local,
            availability: SkillAvailability::Available,
        };

        assert_eq!(
            serde_json::to_value(skill).unwrap(),
            json!({
                "id": "skill-1",
                "namespace": "local",
                "name": "review",
                "description": "Reviews implementation changes",
                "source": { "kind": "local" },
                "availability": "available",
            })
        );
    }

    /// Verifies a plugin Skill carries its plugin's origin beside the plugin id.
    #[test]
    fn serializes_plugin_skill_source_with_origin() {
        assert_eq!(
            serde_json::to_value(SkillSource::Plugin {
                plugin_id: "tools.1a2b3c4d/acme.review".to_string(),
                origin: crate::PluginOrigin::Marketplace {
                    source_url: Some("https://github.com/acme/tools".to_string()),
                    label: "tools".to_string(),
                },
            })
            .unwrap(),
            json!({
                "kind": "plugin",
                "pluginId": "tools.1a2b3c4d/acme.review",
                "origin": {
                    "kind": "marketplace",
                    "sourceUrl": "https://github.com/acme/tools",
                    "label": "tools",
                },
            })
        );
    }

    /// Verifies skill CRUD requests preserve the resource identifier separately from editable fields.
    #[test]
    fn serializes_skill_crud_contracts() {
        let skill = Skill {
            id: "skill-1".to_string(),
            namespace: "local".to_string(),
            name: "review".to_string(),
            description: "Reviews implementation changes".to_string(),
            source: SkillSource::Local,
            availability: SkillAvailability::Available,
        };

        assert_serialized_json(
            &CreateSkillRequest {
                name: skill.name.clone(),
                description: skill.description.clone(),
                content: Some("# Instructions".to_string()),
            },
            json!({ "name": "review", "description": "Reviews implementation changes", "content": "# Instructions" }),
        );
        assert_serialized_json(
            &CreateSkillResponse {
                skill: skill.clone(),
            },
            json!({ "skill": { "id": "skill-1", "namespace": "local", "name": "review", "description": "Reviews implementation changes", "source": { "kind": "local" }, "availability": "available" } }),
        );
        assert_serialized_json(
            &GetSkillRequest {
                skill_id: "skill-1".to_string(),
            },
            json!({ "skillId": "skill-1" }),
        );
        assert_serialized_json(
            &GetSkillResponse {
                skill: super::SkillDetails {
                    id: skill.id.clone(),
                    namespace: skill.namespace.clone(),
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    content: "# Instructions".to_string(),
                    source: SkillSource::Local,
                    availability: SkillAvailability::Available,
                },
            },
            json!({ "skill": { "id": "skill-1", "namespace": "local", "name": "review", "description": "Reviews implementation changes", "content": "# Instructions", "source": { "kind": "local" }, "availability": "available" } }),
        );
        assert_serialized_json(&ListSkillsRequest {}, json!({}));
        assert_serialized_json(
            &ListSkillsResponse {
                skills: vec![skill],
                storage_root_reachable: true,
                local_skill_names_for_export: Default::default(),
                retired_skill_ids: None,
            },
            json!({ "skills": [{ "id": "skill-1", "namespace": "local", "name": "review", "description": "Reviews implementation changes", "source": { "kind": "local" }, "availability": "available" }], "storageRootReachable": true }),
        );
        assert_serialized_json(
            &ListSkillsResponse {
                skills: Vec::new(),
                storage_root_reachable: false,
                local_skill_names_for_export: Default::default(),
                retired_skill_ids: None,
            },
            json!({ "skills": [], "storageRootReachable": false }),
        );
        assert_serialized_json(
            &DigestLocalSkillsRequest {
                names: vec!["review".to_string()],
            },
            json!({ "names": ["review"] }),
        );
        assert_serialized_json(
            &DigestLocalSkillsResponse {
                digests: [("review".to_string(), "sha256:00".to_string())].into(),
            },
            json!({ "digests": { "review": "sha256:00" } }),
        );
        assert_serialized_json(
            &UpdateSkillRequest {
                skill_id: "skill-1".to_string(),
                name: "code-review".to_string(),
                description: "Reviews code changes".to_string(),
                content: Some("Updated instructions".to_string()),
            },
            json!({ "skillId": "skill-1", "name": "code-review", "description": "Reviews code changes", "content": "Updated instructions" }),
        );
        let legacy_create: CreateSkillRequest = serde_json::from_value(json!({
            "name": "legacy",
            "description": "Legacy skill"
        }))
        .unwrap();
        assert_eq!(legacy_create.content, None);
        let legacy_update: UpdateSkillRequest = serde_json::from_value(json!({
            "skillId": "skill-1",
            "name": "legacy",
            "description": "Legacy skill"
        }))
        .unwrap();
        assert_eq!(legacy_update.content, None);
        assert_serialized_json(
            &UpdateSkillResponse {
                skill: Skill {
                    id: "skill-1".to_string(),
                    namespace: "local".to_string(),
                    name: "code-review".to_string(),
                    description: "Reviews code changes".to_string(),
                    source: SkillSource::Local,
                    availability: SkillAvailability::Available,
                },
            },
            json!({ "skill": { "id": "skill-1", "namespace": "local", "name": "code-review", "description": "Reviews code changes", "source": { "kind": "local" }, "availability": "available" } }),
        );
        assert_serialized_json(
            &DeleteSkillRequest {
                skill_id: "skill-1".to_string(),
            },
            json!({ "skillId": "skill-1" }),
        );
        assert_serialized_json(
            &DeleteSkillResponse {
                skill_id: "skill-1".to_string(),
            },
            json!({ "skillId": "skill-1" }),
        );
    }

    fn assert_serialized_json(value: &impl serde::Serialize, expected: serde_json::Value) {
        assert_eq!(serde_json::to_value(value).unwrap(), expected);
    }
}
