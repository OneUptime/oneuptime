//! A way to be paged that its owner verifies after they joined a project: a number, an address, a
//! device or a chat account. No page reaches it before it has the project's default rules.
//!
//! They are written as soon as it is verified. The transaction that verifies it also queues a job
//! ([`GIVE_RULES_JOB`]): where the server stops in between, or the database fails, the job writes
//! them as soon as that works.

use crate::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method_with_options, DefaultLadderSource,
    VerifiedNotificationMethod,
};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{DbError, PgService};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use std::time::Duration;
use uuid::Uuid;

/// The job that gives a [`WayToBePaged`] its rules, which is its data. It is tried again until it
/// is done.
pub const GIVE_RULES_JOB: &str = "OnCallDutyPolicy:GiveDefaultRules";

/// How long the job waits for whoever verified the method to write the rules themselves.
const FOR_WHO_VERIFIED_IT: Duration = Duration::from_secs(60);

/// A verified notification method of a member of a project, which gets the project's default rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WayToBePaged {
    /// The project whose pages it gets.
    pub project_id: Uuid,
    /// Its owner.
    pub user_id: Uuid,
    /// Its row.
    pub method: VerifiedNotificationMethod,
}

impl WayToBePaged {
    /// Queues the job in `conn`'s transaction, which verifies the method.
    pub async fn queue_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        self.job().queue_until_done_on(conn).await
    }

    /// Writes the default rules it has not got yet, through `service` where there is one, and takes
    /// the job back. Answers how many it added.
    pub async fn give_rules(
        &self,
        pool: &PgPool,
        service: Option<&PgService>,
    ) -> Result<u32, DbError> {
        let added = add_default_notification_rules_for_verified_method_with_options(
            pool,
            service,
            self.project_id,
            self.user_id,
            self.method,
            DefaultLadderSource::ReadFromProject,
        )
        .await?;
        let taken_back = self.job().take_back(pool).await;
        taken_back.map_err(|error| DbError::Database(error.to_string()))?;
        Ok(added)
    }

    /// [`Self::give_rules`] for the job: a method that is gone by now, or no longer verified, and
    /// one whose owner has left the project, get none.
    pub async fn give_rules_later(
        &self,
        pool: &PgPool,
        service: Option<&PgService>,
    ) -> Result<(), DbError> {
        let table = self.method.table();
        let is_verified = match self.method {
            // One needs no code: it pages from the moment it is added.
            VerifiedNotificationMethod::Webhook(_) => "TRUE",
            _ => r#"m."isVerified" = TRUE"#,
        };
        let is_there: bool = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "{table}" m
                   JOIN "TeamMember" t ON t."projectId" = m."projectId" AND t."userId" = m."userId"
                   WHERE m."_id" = $1 AND m."projectId" = $2 AND m."userId" = $3
                     AND {is_verified} AND m."deletedAt" IS NULL
                     AND t."hasAcceptedInvitation" = TRUE AND t."deletedAt" IS NULL)"#
        )))
        .bind(self.method.id())
        .bind(self.project_id)
        .bind(self.user_id)
        .fetch_one(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        if is_there {
            self.give_rules(pool, service).await?;
        }
        Ok(())
    }

    fn job(&self) -> JobWithRecord {
        let (table, id) = (self.method.table(), self.method.id());
        JobWithRecord {
            queue: "Worker",
            idempotency_key: format!("{GIVE_RULES_JOB}:{table}:{id}"),
            payload: json!({ "jobName": GIVE_RULES_JOB, "data": self }),
            held_for: FOR_WHO_VERIFIED_IT,
        }
    }
}
