//! The cloud accounts Cloud AI agents connect, in PostgreSQL: what a registration reads and
//! writes. Which account an agent connects is decided in [`crate::cloud_account_agent`].

use super::agents_and_secrets::save_resource_ai_agent;
use super::*;
use crate::cloud_account_agent::{
    CloudAccount, CloudAgent, NewKey, Refused, Saved, REFUSED_LINE, REFUSED_PREFIX,
};
use ou_db_pg::announce_update;
use ou_markdown::MarkdownText;
use ou_model_hooks::feed::user_markdown;
use ou_model_hooks::resource_ai_access::agent_keys::{AccountAgentKeys, Connected};
use ou_model_hooks::resource_ai_access::settings::Place;
use ou_model_hooks::resource_ai_access::AiResourceType;

/// How many refusals the feed of an account tells at most until its agent connects.
const MAX_REFUSALS_TOLD: i64 = 20;

impl PgRunbookStore {
    /// The accounts of its project that `agent` names: the one it runs in and the one it was
    /// meant for.
    pub(crate) async fn accounts_of_cloud_agent(
        &self,
        agent: &CloudAgent<'_>,
    ) -> Result<Vec<CloudAccount>, PgRunbookStoreError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "provider", "accountId", "aiAgentKeys"
               FROM "CloudAccount"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("_id" = $2 OR (LOWER("provider") = $3 AND LOWER("accountId") = LOWER($4)))"#,
        )
        .bind(agent.project_id)
        .bind(agent.meant_for)
        .bind(agent.cloud.key())
        .bind(agent.runs_in)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let keys: Option<Value> = row.try_get("aiAgentKeys")?;
                Ok(CloudAccount {
                    id: row.try_get("_id")?,
                    name: row.try_get("name")?,
                    provider: row.try_get("provider")?,
                    account_id: row.try_get("accountId")?,
                    keys: AccountAgentKeys::read(keys.as_ref()),
                })
            })
            .collect()
    }

    /// Saves the registration of `agent` for the cloud account `account_id`, unless the account
    /// no longer lets it in. That is asked again here, with the account's row held, because its
    /// keys may have been replaced or revoked meanwhile: the key with the hash `own_key` must
    /// still work, or, without one, no key be required of the agent that came with the project's
    /// ingestion key `ingestion_key_id`.
    ///
    /// A key that connects for the first time is the agent's from now on, and the account forgets
    /// why its agent could not connect.
    pub(crate) async fn save_cloud_agent(
        &self,
        agent: &RegisteredResourceAiAgent,
        account_id: Uuid,
        own_key: Option<&str>,
        ingestion_key_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Saved, PgRunbookStoreError> {
        let mut tx = self.pool.begin().await?;
        let account = sqlx::query(
            r#"SELECT "aiAgentKeys", "aiAccessLastError" FROM "CloudAccount"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL FOR UPDATE"#,
        )
        .bind(account_id)
        .bind(agent.project_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(account) = account else {
            return Ok(Saved::Refused);
        };
        let last_came_with: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "registeredWithIngestionKeyId" FROM "ResourceAiAgent" WHERE "_id" = $1"#,
        )
        .bind(agent.id)
        .fetch_optional(&mut *tx)
        .await?;
        let keys: Option<Value> = account.try_get("aiAgentKeys")?;
        let keys = AccountAgentKeys::read(keys.as_ref());
        let (new_keys, new_key) = match (own_key, keys) {
            (Some(hash), Some(before)) => match before.connect(hash, now) {
                Some(Connected::WithTheSameKey) => (None, None),
                Some(Connected::WithANewKey {
                    keys,
                    made_by_user_id,
                }) => {
                    let new_key = NewKey::taken(&before, made_by_user_id, last_came_with);
                    (Some(keys.to_stored()), new_key)
                }
                None => return Ok(Saved::Refused),
            },
            (Some(_), None) => return Ok(Saved::Refused),
            (None, Some(keys)) if keys.is_own_key_required() => return Ok(Saved::Refused),
            (None, _) => (None, None),
        };
        let error: Option<String> = account.try_get("aiAccessLastError")?;
        let was_refused = error.is_some_and(|error| error.starts_with(REFUSED_PREFIX));
        if new_keys.is_some() || was_refused {
            sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAgentKeys" = COALESCE($2, "aiAgentKeys"),
                       "aiAccessLastError" = CASE WHEN $3 THEN NULL ELSE "aiAccessLastError" END,
                       "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(account_id)
            .bind(new_keys)
            .bind(was_refused)
            .execute(&mut *tx)
            .await?;
        }
        save_resource_ai_agent(&mut tx, agent, account_id, ingestion_key_id).await?;
        tx.commit().await?;
        if was_refused {
            announce_update("CloudAccount", &[account_id], &["aiAccessLastError"]).await;
        }
        Ok(Saved::Connected(new_key))
    }

    /// Tells the feed of the cloud account `account_id` that its `agent` connects with `key` from
    /// now on. Best-effort: the agent is connected by then, and a name that cannot be read is
    /// left out.
    pub(crate) async fn tell_new_agent_key(
        &self,
        agent: &RegisteredResourceAiAgent,
        account_id: Uuid,
        key: NewKey,
    ) {
        let Some(kind) = AiResourceType::from_name(&agent.resource_type) else {
            return;
        };
        let unread = |error: &dyn fmt::Display| {
            tracing::error!(
                %account_id,
                %error,
                "could not read a name for the feed line about the new key of a cloud account's AI agent"
            );
        };
        let made_by = match &key.made_by_user_id {
            Some(user_id) => {
                let project_id = agent.project_id.to_string();
                let project = Some(project_id.as_str());
                user_markdown(&self.feeds(), &self.dashboard, user_id, project)
                    .await
                    .inspect_err(|error| unread(error))
                    .unwrap_or_default()
            }
            None => MarkdownText::default(),
        };
        let left_behind = match key.ingestion_key_id {
            Some(key_id) => sqlx::query_scalar::<_, String>(
                r#"SELECT BTRIM("name") FROM "TelemetryIngestionKey"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                     AND BTRIM("name") <> ''"#,
            )
            .bind(key_id)
            .bind(agent.project_id)
            .fetch_optional(&self.pool)
            .await
            .inspect_err(|error| unread(error))
            .unwrap_or_default(),
            None => None,
        };
        let line = key.line(&made_by, left_behind.as_deref());
        self.tell_the_feed(Place::Resource(kind), agent.project_id, account_id, line)
            .await;
    }

    /// Keeps on the account `agent` was meant for why it was refused, and says so on its feed:
    /// once for each reason until the account's agent connects, however often this one tries.
    /// Best-effort: the agent is refused either way.
    pub(crate) async fn note_refused_cloud_agent(&self, agent: &CloudAgent<'_>, refused: &Refused) {
        let Some(account_id) = refused.told_on else {
            return;
        };
        if let Err(error) = self.note_refusal(agent, account_id, refused).await {
            tracing::error!(
                %account_id,
                %error,
                "could not keep on a cloud account why its AI agent was refused"
            );
        }
    }

    async fn note_refusal(
        &self,
        agent: &CloudAgent<'_>,
        account_id: Uuid,
        refused: &Refused,
    ) -> Result<(), PgRunbookStoreError> {
        let kept = sqlx::query(
            r#"UPDATE "CloudAccount"
               SET "aiAccessLastError" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND "aiAccessLastError" IS DISTINCT FROM $2"#,
        )
        .bind(account_id)
        .bind(format!("{REFUSED_PREFIX}{}", refused.message))
        .execute(&self.pool)
        .await?;
        if kept.rows_affected() == 0 {
            return Ok(());
        }
        announce_update("CloudAccount", &[account_id], &["aiAccessLastError"]).await;
        let line = agent.refused_line(&refused.message);
        // Two agents that are refused for different reasons take turns with the reason above.
        let is_told: bool = sqlx::query_scalar(
            r#"SELECT COUNT(*) FILTER (WHERE told."feedInfoInMarkdown" = $2) > 0 OR COUNT(*) >= $4
               FROM "CloudAccountFeed" told
               WHERE told."cloudAccountId" = $1 AND told."deletedAt" IS NULL
                 AND starts_with(told."feedInfoInMarkdown", $3)
                 AND told."createdAt" >= COALESCE(
                       (SELECT MAX(connected."lastRegisteredAt")
                        FROM "ResourceAiAgent" connected
                        WHERE connected."resourceId" = $1 AND connected."deletedAt" IS NULL),
                       '-infinity')"#,
        )
        .bind(account_id)
        .bind(&line.says)
        .bind(REFUSED_LINE)
        .bind(MAX_REFUSALS_TOLD)
        .fetch_one(&self.pool)
        .await?;
        let kind = AiResourceType::from_name(agent.kind.info().wire_name);
        if let Some(kind) = kind.filter(|_| !is_told) {
            self.tell_the_feed(Place::Resource(kind), agent.project_id, account_id, line)
                .await;
        }
        Ok(())
    }
}
