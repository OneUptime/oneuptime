//! Who is out of a project once memberships of theirs are deleted.

use super::{leave_project, LeftProject};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::{DbError, PgService, PostgresErrorTranslator, StepsLeft};
use ou_model_hooks::ScheduleRosterRefresherRelay;
use ou_workers::after_a_change::settle;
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
    /// Who of them had a membership before the delete, and whether they had joined.
    had: Mutex<BTreeMap<PersonOfProject, bool>>,
    /// Once the delete is through, those of them who are out, each with the job that goes with it.
    left: Mutex<Vec<(LeftProject, JobWithRecord)>>,
}

impl WhoLeft {
    /// Who of `people`, each with the project a membership of theirs is deleted in, leaves it.
    pub(crate) fn of(people: impl IntoIterator<Item = PersonOfProject>) -> Self {
        Self {
            people: people.into_iter().collect(),
            had: Mutex::default(),
            left: Mutex::default(),
        }
    }

    /// Takes away what each of those who are out leaves behind ([`leave_project`]), once the
    /// delete is through. What could not be done is left to the job that went with the delete.
    pub(crate) async fn clean_up(
        &self,
        service: &PgService,
        rosters: &ScheduleRosterRefresherRelay,
    ) {
        let who_left = std::mem::take(&mut *self.left.lock());
        for (person, job) in who_left {
            let left = StepsLeft::default();
            leave_project(service, rosters, &person, &left).await;
            if let Some(pool) = service.primary_pool() {
                settle(pool, &job, &left).await;
            }
        }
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
        *self.had.lock() = had;
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let have = self.memberships(&mut *connection).await?;
        let had = std::mem::take(&mut *self.had.lock());
        let mut left = Vec::new();
        for (person, had_joined) in had {
            if !is_out(had_joined, have.get(&person).copied()) {
                continue;
            }
            let (user_id, project_id) = person;
            let person = LeftProject {
                user_id,
                project_id,
                had_joined,
                at: Utc::now(),
            };
            let job = person.job();
            job.queue_on(&mut *connection).await.map_err(read_error)?;
            left.push((person, job));
        }
        *self.left.lock() = left;
        Ok(())
    }
}
