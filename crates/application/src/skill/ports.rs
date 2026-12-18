use crate::RepositoryError;
use ora_domain::{Namespace, Skill, SkillId};
use thiserror::Error;

/// Signals that another visible Skill claimed the target name before the catalog write.
///
/// The active-name unique index arbitrates same-namespace claims. Guarded imports also
/// check cross-source plugin claims as part of their write. Adapters must surface either
/// rejection through this error so callers can roll back the promoted package.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("another visible skill already claims the target name `{namespace}/{name}`")]
pub struct SkillNameClaimedError {
    pub namespace: String,
    pub name: String,
}

/// Defines catalog persistence required by skill CRUD and import sessions.
pub trait SkillRepository {
    /// Persists a new visible skill snapshot.
    ///
    /// A name already owned by another visible skill must be reported as
    /// [`SkillNameClaimedError`], including when a concurrent writer claims it after the caller's
    /// last lookup.
    fn create_skill(&self, skill: Skill) -> Result<Skill, RepositoryError>;

    /// Loads one visible skill by its stable identifier.
    fn find_skill(&self, skill_id: &SkillId) -> Result<Option<Skill>, RepositoryError>;

    /// Loads one visible skill by namespace and ASCII case-insensitive name.
    fn find_skill_by_name(
        &self,
        namespace: &Namespace,
        name: &str,
    ) -> Result<Option<Skill>, RepositoryError>;

    /// Lists visible skills in deterministic storage order.
    fn list_skills(&self) -> Result<Vec<Skill>, RepositoryError>;

    /// Replaces a visible skill identified by its stable identifier.
    fn update_skill(&self, skill: Skill) -> Result<Skill, RepositoryError>;

    /// Marks a visible skill deleted at the supplied timestamp.
    fn soft_delete_skill(
        &self,
        skill_id: &SkillId,
        deleted_at: i64,
    ) -> Result<bool, RepositoryError>;
}

/// Supplies opaque identifiers for newly created skills.
pub trait SkillIdGenerator {
    /// Produces an identifier that does not reveal a filesystem path.
    fn generate_skill_id(&self) -> SkillId;
}
