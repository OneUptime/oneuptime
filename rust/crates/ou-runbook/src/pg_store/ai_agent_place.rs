//! One AI agent for each resource (Node's `admitReRegistration`). Another one that does not know
//! the agent's key is refused while the agent is online, and the refusal is kept on the agent.
//! Whatever the agent sends next answers it. One that stopped without signing off sends nothing,
//! and gives its place up.

use super::{AiAgentTable, PgRunbookStore, PgRunbookStoreError};
use chrono::{DateTime, Utc};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// Whether an agent was not heard from since another one was last refused its place.
const IS_UNANSWERED: &str = r#"("lastRefusedRegistrationReason" = 'previous_instance_online'
    AND "lastRefusedRegistrationAt" > COALESCE("lastAliveAt", '-infinity'))"#;

impl PgRunbookStore {
    /// Keeps that another agent was refused the place of `agent_id`, and answers since when this
    /// one has not been heard from after a refusal: asking again does not move that. None when
    /// the agent signed off or is gone, so that nobody has to answer.
    pub(crate) async fn refuse_place_of_agent(
        &self,
        table: AiAgentTable,
        agent_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, PgRunbookStoreError> {
        let unanswered_since = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"UPDATE "{}"
               SET "lastRefusedRegistrationAt" =
                     CASE WHEN {IS_UNANSWERED} THEN "lastRefusedRegistrationAt" ELSE $2 END,
                   "lastRefusedRegistrationReason" = 'previous_instance_online'
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "connectionStatus" = 'connected'
               RETURNING "lastRefusedRegistrationAt""#,
            table.name()
        )))
        .bind(agent_id)
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        Ok(unanswered_since)
    }

    /// The agent `agent_id` was heard from, which answers the last refusal of another one. A
    /// request of an agent whose place nobody asked for writes nothing.
    pub(crate) async fn agent_answers_for_its_place(
        &self,
        table: AiAgentTable,
        agent_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{}" SET "lastAliveAt" = GREATEST($2, "lastRefusedRegistrationAt")
               WHERE "_id" = $1 AND {IS_UNANSWERED}"#,
            table.name()
        )))
        .bind(agent_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
