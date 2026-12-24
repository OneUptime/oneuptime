//! Who is out of a project once memberships of theirs are deleted.

use async_trait::async_trait;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::{DbError, PostgresErrorTranslator};
use parking_lot::Mutex;
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Somebody, and a project.
type PersonOfProject = (Uuid, Uuid);

/// Whether somebody is out of a project, by the memberships of it they have now: none, or whether
/// one of them is accepted. Who had joined it is out once none they accepted is left; who never
/// did, once no invitation waits for them either.
pub(super) fn is_out(had_joined: bool, has_joined: Option<bool>) -> bool {
    match has_joined {
        None => true,
        Some(has_joined) => had_joined && !has_joined,
    }
}

/// Who a delete of memberships takes out of a project, found out in the delete's transaction. A
/// delete of other memberships of the same person waits for it there, so of two at the same
/// moment one finds that they left, and only one.
#[derive(Debug)]
pub(crate) struct WhoLeft {
    people: BTreeSet<PersonOfProject>,
    /// Who of them had a membership before the delete, and whether they had joined; once it is
    /// through, those of them alone who are out.
    found: Mutex<BTreeMap<PersonOfProject, bool>>,
}

impl WhoLeft {
    /// Who of `people`, each with the project a membership of theirs is deleted in, leaves it.
    pub(crate) fn of(people: impl IntoIterator<Item = PersonOfProject>) -> Self {
        Self {
            people: people.into_iter().collect(),
            found: Mutex::default(),
        }
    }

    /// Who left which project, and whether they had joined it: nobody before the delete is done.
    pub(crate) fn take(&self) -> BTreeMap<PersonOfProject, bool> {
        std::mem::take(&mut *self.found.lock())
    }

    fn people_and_projects(&self) -> (Vec<Uuid>, Vec<Uuid>) {
        self.people.iter().copied().unzip()
    }

    /// Who of them has a membership now, and whether one of theirs is accepted.
    async fn memberships(
        &self,
        connection: &mut PgConnection,
    ) -> Result<BTreeMap<PersonOfProject, bool>, DbError> {
        let (people, projects) = self.people_and_projects();
        let found: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
            r#"SELECT "userId", "projectId", bool_or("hasAcceptedInvitation")
                 FROM "TeamMember"
                WHERE ("userId", "projectId") IN (SELECT * FROM UNNEST($1::uuid[], $2::uuid[]))
                  AND "deletedAt" IS NULL
                GROUP BY "userId", "projectId""#,
        )
        .bind(people)
        .bind(projects)
        .fetch_all(connection)
        .await
        .map_err(read_error)?;
        Ok(found
            .into_iter()
            .map(|(person, project, has_joined)| ((person, project), has_joined))
            .collect())
    }
}

fn read_error(error: sqlx::Error) -> DbError {
    PostgresErrorTranslator::translate_sqlx(&error, Some("TeamMember"))
}

#[async_trait]
impl ReadsWithDelete for WhoLeft {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let (people, projects) = self.people_and_projects();
        // Always in one order, so that no two deletes wait for each other in a circle.
        sqlx::query(
            r#"SELECT 1 FROM "TeamMember"
                WHERE ("userId", "projectId") IN (SELECT * FROM UNNEST($1::uuid[], $2::uuid[]))
                ORDER BY "_id" FOR UPDATE"#,
        )
        .bind(people)
        .bind(projects)
        .execute(&mut *connection)
        .await
        .map_err(read_error)?;
        let had = self.memberships(connection).await?;
        *self.found.lock() = had;
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let have = self.memberships(connection).await?;
        self.found
            .lock()
            .retain(|person, had_joined| is_out(*had_joined, have.get(person).copied()));
        Ok(())
    }
}
