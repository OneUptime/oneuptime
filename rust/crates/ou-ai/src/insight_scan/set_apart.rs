//! What an insight may tell of beside the service it is about (#18873).
//!
//! Whoever may read its service reads an insight, with its evidence and with what is made of it
//! later: an answer of OneUptime AI, a digest, an incident. An owner or a label can set another
//! service, an SLO, a RUM application or a cloud account apart from one of them. So an insight
//! tells of those that are set apart from nobody. The order that findings are filed and fixed in,
//! and which of them are one episode, still count everything.

use std::collections::HashSet;

use ou_db_pg::read_audience_reader::for_project_with_telemetry;
use ou_db_pg::DbError;
use sqlx::PgPool;
use uuid::Uuid;

/// The resources of a project that an owner or a label sets apart from somebody in it.
#[derive(Debug, Clone, Default)]
pub struct SetApart {
    ids: HashSet<String>,
}

impl SetApart {
    /// Those of `project_id`.
    pub async fn read(pool: &PgPool, project_id: Uuid) -> Result<Self, DbError> {
        let readers = for_project_with_telemetry(pool, project_id).await?;
        let telemetry = readers.telemetry_blocked_ids();
        Ok(Self::of(
            telemetry.iter().chain(&readers.cloud_account_blocked_ids),
        ))
    }

    /// These resources.
    pub fn of<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> Self {
        let ids = ids.into_iter().map(|id| normalized(id.as_ref()));
        Self {
            ids: ids.filter(|id| !id.is_empty()).collect(),
        }
    }

    /// Whether nothing is set apart: an insight may tell of everything.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Whether the resource `id` is set apart. What names no resource counts as set apart while
    /// anything is, as nothing says whose it is.
    pub fn has(&self, id: &str) -> bool {
        let id = normalized(id);
        self.ids.contains(&id) || (id.is_empty() && !self.is_empty())
    }

    /// Their ids, lower-cased and in order.
    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.ids.iter().cloned().collect();
        ids.sort_unstable();
        ids
    }
}

fn normalized(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_is_known_by_its_id_in_any_case() {
        let nothing = SetApart::default();
        assert!(nothing.is_empty());
        assert!(!nothing.has("5229aaaa-0000-4000-8000-000000000002"));
        assert!(!nothing.has(""));

        let one = SetApart::of([" 5229AAAA-0000-4000-8000-000000000002 ", ""]);
        assert_eq!(one.ids(), ["5229aaaa-0000-4000-8000-000000000002"]);
        assert!(!one.is_empty());
        assert!(one.has("5229Aaaa-0000-4000-8000-000000000002"));
        assert!(!one.has("5229aaaa-0000-4000-8000-000000000003"));
        // Nothing says whose this is.
        assert!(one.has(" "));
    }
}
