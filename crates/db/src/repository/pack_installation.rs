use rusqlite::{OptionalExtension, params};

use crate::DatabaseError;
use crate::repository::RepositoryPool;

/// Whether the pack installation created this member or found it already installed.
///
/// Ownership records the install action, not membership alone: a member the pack named but
/// never touched starts as `PreExisting` and only inherits reclamation rights through adoption.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackMemberOwnership {
    /// A pack installation created this member.
    ManagedByPack,
    /// The member was already installed when the pack named it; the pack never touched it.
    PreExisting,
    /// The pack inherited reclamation rights from an uninstalled pack.
    Adopted,
}

impl PackMemberOwnership {
    /// Returns the persisted spelling of this ownership.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ManagedByPack => "managed_by_pack",
            Self::PreExisting => "pre_existing",
            Self::Adopted => "adopted",
        }
    }

    /// Parses the persisted spelling back into the closed ownership set.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "managed_by_pack" => Some(Self::ManagedByPack),
            "pre_existing" => Some(Self::PreExisting),
            "adopted" => Some(Self::Adopted),
            _ => None,
        }
    }
}

/// One member of a recorded pack installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackInstallationMemberRecord {
    /// Canonical `namespace/identifier` of the member package.
    pub member_id: String,
    /// The member version at the moment the pack relationship was established. An
    /// independently upgraded member no longer matches, which later reconciliation reports.
    pub version_at_install: String,
    /// Whether the pack installation created the member or found it already installed.
    pub ownership: PackMemberOwnership,
}

/// One recorded pack installation with its member relationships.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackInstallationRecord {
    /// Canonical `namespace/identifier` of the pack listing.
    pub pack_id: String,
    /// Canonical URL of the marketplace source the pack was installed from.
    pub source_url: String,
    /// The recorded members in stable identifier order.
    pub members: Vec<PackInstallationMemberRecord>,
}

/// Persists which packs were installed, which members each installation created, and which
/// members were already present when the pack named them.
#[derive(Clone, Debug)]
pub struct SqlitePackInstallationRepository {
    pool: RepositoryPool,
}

impl SqlitePackInstallationRepository {
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Inserts the pack row or refreshes its source attribution.
    pub fn upsert_pack(
        &self,
        pack_id: &str,
        source_url: &str,
        now_ms: i64,
    ) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                "INSERT INTO pack_installation (pack_id, source_url, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT(pack_id) DO UPDATE
                 SET source_url = excluded.source_url, updated_at = excluded.updated_at",
                params![pack_id, source_url, now_ms],
            )?;
            Ok(())
        })
    }

    /// Inserts one member relationship or refreshes its recorded version and ownership.
    pub fn upsert_member(
        &self,
        pack_id: &str,
        member: &PackInstallationMemberRecord,
        now_ms: i64,
    ) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                "INSERT INTO pack_installation_member (
                     pack_id, member_id, version_at_install, ownership, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(pack_id, member_id) DO UPDATE
                 SET version_at_install = excluded.version_at_install,
                     ownership = excluded.ownership,
                     updated_at = excluded.updated_at",
                params![
                    pack_id,
                    member.member_id.as_str(),
                    member.version_at_install.as_str(),
                    member.ownership.as_str(),
                    now_ms,
                ],
            )?;
            Ok(())
        })
    }

    /// Returns one recorded member relationship, absent when the pack never recorded it.
    pub fn load_member(
        &self,
        pack_id: &str,
        member_id: &str,
    ) -> Result<Option<PackInstallationMemberRecord>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let row: Option<(String, String)> = connection
                .query_row(
                    "SELECT version_at_install, ownership
                     FROM pack_installation_member
                     WHERE pack_id = ?1 AND member_id = ?2",
                    params![pack_id, member_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((version_at_install, ownership)) = row else {
                return Ok(None);
            };
            let ownership = PackMemberOwnership::parse(&ownership).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    format!("unknown pack member ownership {ownership:?}").into(),
                )
            })?;
            Ok(Some(PackInstallationMemberRecord {
                member_id: member_id.to_owned(),
                version_at_install,
                ownership,
            }))
        })
    }

    /// Returns one recorded pack installation with its members in identifier order, absent when
    /// the pack was never installed.
    pub fn load(&self, pack_id: &str) -> Result<Option<PackInstallationRecord>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let source_url = match connection
                .query_row(
                    "SELECT source_url FROM pack_installation WHERE pack_id = ?1",
                    params![pack_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                Some(source_url) => source_url,
                None => return Ok(None),
            };
            let mut statement = connection.prepare(
                "SELECT member_id, version_at_install, ownership
                 FROM pack_installation_member
                 WHERE pack_id = ?1
                 ORDER BY member_id",
            )?;
            let members = statement
                .query_map(params![pack_id], map_member_row)?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .map(
                    |(member_id, version_at_install, ownership)| PackInstallationMemberRecord {
                        member_id,
                        version_at_install,
                        ownership,
                    },
                )
                .collect::<Vec<_>>();
            Ok(Some(PackInstallationRecord {
                pack_id: pack_id.to_owned(),
                source_url,
                members,
            }))
        })
    }

    /// Returns every recorded pack installation with its members, ordered by pack id.
    pub fn list(&self) -> Result<Vec<PackInstallationRecord>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let mut statement =
                connection.prepare("SELECT pack_id FROM pack_installation ORDER BY pack_id")?;
            let pack_ids = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let mut records = Vec::with_capacity(pack_ids.len());
            for pack_id in pack_ids {
                match self.load(&pack_id)? {
                    Some(record) => records.push(record),
                    // A pack row without any member rows is still a recorded installation.
                    None => {
                        let source_url: String = connection.query_row(
                            "SELECT source_url FROM pack_installation WHERE pack_id = ?1",
                            params![pack_id],
                            |row| row.get(0),
                        )?;
                        records.push(PackInstallationRecord {
                            pack_id,
                            source_url,
                            members: Vec::new(),
                        });
                    }
                }
            }
            Ok(records)
        })
    }

    /// Removes one pack installation together with its member relationships, returning whether
    /// a record existed.
    pub fn remove(&self, pack_id: &str) -> Result<bool, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let transaction = connection.transaction()?;
            let deleted_members = transaction.execute(
                "DELETE FROM pack_installation_member WHERE pack_id = ?1",
                params![pack_id],
            )?;
            let deleted_pack = transaction.execute(
                "DELETE FROM pack_installation WHERE pack_id = ?1",
                params![pack_id],
            )?;
            transaction.commit()?;
            Ok(deleted_pack > 0 || deleted_members > 0)
        })
    }

    /// Releases the root only when every member relationship has already been released.
    pub fn remove_empty_pack(&self, pack_id: &str) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|connection| {
            Ok(connection.execute(
                "DELETE FROM pack_installation WHERE pack_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM pack_installation_member WHERE pack_id = ?1)",
                params![pack_id],
            )? > 0)
        })
    }

    /// Reports whether another installed pack retains a reference to this member.
    pub fn has_other_member_reference(
        &self,
        pack_id: &str,
        member_id: &str,
    ) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|connection| {
            Ok(connection.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM pack_installation_member
                    WHERE member_id = ?1 AND pack_id <> ?2
                )",
                params![member_id, pack_id],
                |row| row.get(0),
            )?)
        })
    }

    /// Releases an expected-and-present shared member and transfers reclamation rights
    /// to a single compatible surviving pack, if necessary, in the same transaction.
    /// The caller holds the plugin mutation guard and has verified the installed version.
    pub fn release_shared_member(
        &self,
        pack_id: &str,
        member_id: &str,
        installed_version: &str,
        now_ms: i64,
    ) -> Result<Option<String>, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let transaction = connection.transaction()?;
            let successor: Option<String> = transaction
                .query_row(
                    "SELECT candidate.pack_id FROM pack_installation_member candidate
                 WHERE candidate.member_id = ?1 AND candidate.pack_id <> ?2
                   AND candidate.version_at_install = ?3
                   AND candidate.ownership = 'pre_existing'
                   AND EXISTS (
                       SELECT 1 FROM pack_installation_member source
                       WHERE source.member_id = ?1 AND source.pack_id = ?2
                         AND source.version_at_install = ?3
                         AND source.ownership IN ('managed_by_pack', 'adopted')
                   )
                   AND NOT EXISTS (
                       SELECT 1 FROM pack_installation_member owner
                       WHERE owner.member_id = ?1 AND owner.pack_id <> ?2
                         AND owner.ownership IN ('managed_by_pack', 'adopted')
                   )
                 ORDER BY candidate.created_at, candidate.pack_id
                 LIMIT 1",
                    params![member_id, pack_id, installed_version],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(successor) = &successor {
                transaction.execute(
                    "UPDATE pack_installation_member SET ownership = 'adopted', updated_at = ?3
                     WHERE pack_id = ?1 AND member_id = ?2",
                    params![successor, member_id, now_ms],
                )?;
            }
            transaction.execute(
                "DELETE FROM pack_installation_member WHERE pack_id = ?1 AND member_id = ?2",
                params![pack_id, member_id],
            )?;
            transaction.commit()?;
            Ok(successor)
        })
    }

    /// Removes one member relationship, returning whether a row existed.
    pub fn remove_member(&self, pack_id: &str, member_id: &str) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|connection| {
            let deleted = connection.execute(
                "DELETE FROM pack_installation_member WHERE pack_id = ?1 AND member_id = ?2",
                params![pack_id, member_id],
            )?;
            Ok(deleted > 0)
        })
    }
}

/// Maps one member row onto its record parts.
fn map_member_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, PackMemberOwnership)> {
    let member_id: String = row.get(0)?;
    let version_at_install: String = row.get(1)?;
    let ownership: String = row.get(2)?;
    let ownership = PackMemberOwnership::parse(&ownership).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            format!("unknown pack member ownership {ownership:?}").into(),
        )
    })?;
    Ok((member_id, version_at_install, ownership))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DatabaseLocation, RepositoryPool};
    use pretty_assertions::assert_eq;

    /// Exercises the production repository with a real SQLite schema and deterministic tie-breaking.
    #[test]
    fn shared_release_adopts_one_matching_reference_and_preserves_history() {
        let pool = RepositoryPool::new(&DatabaseLocation::in_memory()).unwrap();
        pool.with_connection(|connection| {
            connection.execute_batch("
                CREATE TABLE pack_installation (
                    pack_id TEXT PRIMARY KEY, source_url TEXT NOT NULL,
                    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
                );
                CREATE TABLE pack_installation_member (
                    pack_id TEXT NOT NULL REFERENCES pack_installation(pack_id),
                    member_id TEXT NOT NULL, version_at_install TEXT NOT NULL,
                    ownership TEXT NOT NULL CHECK (ownership IN ('managed_by_pack','pre_existing','adopted')),
                    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                    PRIMARY KEY (pack_id, member_id)
                );
            ")?;
            Ok(())
        }).unwrap();
        let repository = SqlitePackInstallationRepository::new(pool.clone());
        let members = [
            ("source", "1", PackMemberOwnership::ManagedByPack, 1),
            ("old-drifted", "2", PackMemberOwnership::PreExisting, 2),
            ("b", "1", PackMemberOwnership::PreExisting, 3),
            ("a", "1", PackMemberOwnership::PreExisting, 3),
        ];
        for (pack, version, ownership, timestamp) in members {
            repository
                .upsert_pack(pack, "https://example.com", timestamp)
                .unwrap();
            repository
                .upsert_member(
                    pack,
                    &PackInstallationMemberRecord {
                        member_id: "member".into(),
                        version_at_install: version.into(),
                        ownership,
                    },
                    timestamp,
                )
                .unwrap();
        }

        // A failure after the ownership update but before deleting the source must roll both back.
        pool.with_connection(|connection| {
            connection.execute_batch(
                "
                CREATE TRIGGER fail_release BEFORE DELETE ON pack_installation_member
                WHEN OLD.pack_id = 'source'
                BEGIN SELECT RAISE(ABORT, 'simulated journal failure'); END;
            ",
            )?;
            Ok(())
        })
        .unwrap();
        assert!(
            repository
                .release_shared_member("source", "member", "1", 9)
                .is_err()
        );
        assert_eq!(
            repository
                .load_member("source", "member")
                .unwrap()
                .unwrap()
                .ownership,
            PackMemberOwnership::ManagedByPack,
        );
        assert_eq!(
            repository
                .load_member("a", "member")
                .unwrap()
                .unwrap()
                .ownership,
            PackMemberOwnership::PreExisting,
        );
        pool.with_connection(|connection| {
            connection.execute_batch("DROP TRIGGER fail_release")?;
            Ok(())
        })
        .unwrap();
        assert!(
            repository
                .has_other_member_reference("source", "member")
                .unwrap()
        );
        assert_eq!(
            repository
                .release_shared_member("source", "member", "1", 10)
                .unwrap(),
            Some("a".into())
        );
        assert_eq!(repository.load_member("source", "member").unwrap(), None);
        assert_eq!(
            repository.load_member("a", "member").unwrap(),
            Some(PackInstallationMemberRecord {
                member_id: "member".into(),
                version_at_install: "1".into(),
                ownership: PackMemberOwnership::Adopted,
            })
        );
        assert_eq!(
            repository
                .release_shared_member("a", "member", "1", 11)
                .unwrap(),
            Some("b".into())
        );
        assert_eq!(
            repository
                .release_shared_member("b", "member", "1", 12)
                .unwrap(),
            None
        );
        assert_eq!(
            repository.load_member("old-drifted", "member").unwrap(),
            Some(PackInstallationMemberRecord {
                member_id: "member".into(),
                version_at_install: "2".into(),
                ownership: PackMemberOwnership::PreExisting,
            })
        );
    }
}
