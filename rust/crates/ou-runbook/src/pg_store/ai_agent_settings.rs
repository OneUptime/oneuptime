//! What AI may do in a cluster or on a resource, kept as its AI agent was told. What decides, and
//! what the feed says of it, is in [`crate::agent_ai_settings`].

use super::*;
use crate::agent_ai_settings::{AgentInPlace, Allowed, Line, Settled};
use ou_db_pg::{announce_update, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use ou_model_hooks::resource_ai_access::fix_again::{decide_again, Cause, FixTarget};
use ou_model_hooks::resource_ai_access::settings::{FixesMode, Place};
use sqlx::AssertSqlSafe;

/// How often a place is read again whose settings somebody else wrote meanwhile.
const MAX_READS: usize = 3;

/// A place with its agent, as PostgreSQL holds them.
struct Found {
    id: Uuid,
    project_id: Uuid,
    /// The mode of its fixes, word for word.
    fixes: String,
    agent: AgentInPlace,
}

impl PgRunbookStore {
    /// Lets the agent `agent_id` decide what AI may do in its `place`, as far as its stored
    /// posture says, and tells the place's feed what changed, or that it `is_first` seen there.
    /// An agent whose place OneUptime has not seen yet changes nothing.
    ///
    /// Never an error: the agent is registered, or its check-in taken, by the time this runs. Its
    /// next check-in tries again.
    pub(crate) async fn settle_ai_access(&self, place: Place, agent_id: Uuid, is_first: bool) {
        if let Err(error) = self.settle(place, agent_id, is_first).await {
            tracing::error!(
                %agent_id,
                %error,
                "could not apply what an AI agent was told AI may do; its next check-in tries again"
            );
        }
    }

    async fn settle(
        &self,
        place: Place,
        agent_id: Uuid,
        is_first: bool,
    ) -> Result<(), PgRunbookStoreError> {
        for _ in 0..MAX_READS {
            let Some(found) = self.agent_in_place(place, agent_id).await? else {
                return Ok(());
            };
            let settled = found.agent.settle();
            let is_new = settled.allowed != found.agent.allowed;
            if is_new && !self.allow(place, &found, &settled).await? {
                continue;
            }
            let line = if is_first {
                Some(settled.connected())
            } else {
                settled.changed()
            };
            if let Some(line) = line {
                self.tell_the_feed(place, found.project_id, found.id, line)
                    .await;
            }
            return Ok(());
        }
        Ok(())
    }

    /// The agent `agent_id` and its place, both in one project and not deleted.
    async fn agent_in_place(
        &self,
        place: Place,
        agent_id: Uuid,
    ) -> Result<Option<Found>, PgRunbookStoreError> {
        let table = place.table();
        let (agents, place_column) = match place {
            Place::KubernetesCluster => ("KubernetesAiAgent", "kubernetesClusterId"),
            Place::Resource(_) => ("ResourceAiAgent", "resourceId"),
        };
        let row = sqlx::query(AssertSqlSafe(format!(
            r#"
            SELECT place."_id", place."projectId", place."isAiInvestigationEnabled",
                   place."aiRemediationMode",
                   place."aiAccessConfiguredAt" IS NOT NULL AS "isChosen",
                   agent."agentVersion", agent."posture"
            FROM "{agents}" agent
            JOIN "{table}" place
              ON place."_id" = agent."{place_column}"
             AND place."projectId" = agent."projectId"
             AND place."deletedAt" IS NULL
            WHERE agent."_id" = $1 AND agent."deletedAt" IS NULL
            "#
        )))
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let fixes: String = row.try_get("aiRemediationMode")?;
        let posture: Option<Value> = row.try_get("posture")?;
        let agent = AgentInPlace {
            place,
            id: agent_id,
            version: row.try_get("agentVersion")?,
            posture: posture.unwrap_or_default(),
            allowed: Allowed {
                investigation: row.try_get("isAiInvestigationEnabled")?,
                fixes: FixesMode::read_stored(Some(&json!(fixes))),
            },
            is_chosen: row.try_get("isChosen")?,
        };
        Ok(Some(Found {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            fixes,
            agent,
        }))
    }

    /// Writes what AI may do in the place `found`; false when somebody wrote it since it was
    /// read, or chose it in OneUptime, which an agent's defaults never take back.
    async fn allow(
        &self,
        place: Place,
        found: &Found,
        settled: &Settled<'_>,
    ) -> Result<bool, PgRunbookStoreError> {
        let table = place.table();
        let written = sqlx::query(AssertSqlSafe(format!(
            r#"
            UPDATE "{table}"
            SET "isAiInvestigationEnabled" = $2, "aiRemediationMode" = $3,
                "updatedAt" = NOW(), "version" = "version" + 1
            WHERE "_id" = $1 AND "deletedAt" IS NULL
              AND "isAiInvestigationEnabled" = $4 AND "aiRemediationMode" = $5
              AND ($6 OR "aiAccessConfiguredAt" IS NULL)
            "#
        )))
        .bind(found.id)
        .bind(settled.allowed.investigation)
        .bind(settled.allowed.fixes.name())
        .bind(found.agent.allowed.investigation)
        .bind(&found.fixes)
        .bind(settled.outweighs_a_choice())
        .execute(&self.pool)
        .await?;
        if written.rows_affected() == 0 {
            return Ok(false);
        }
        let (now, before) = (settled.allowed, found.agent.allowed);
        let changed: Vec<&str> = [
            (
                "isAiInvestigationEnabled",
                now.investigation != before.investigation,
            ),
            ("aiRemediationMode", now.fixes != before.fixes),
        ]
        .into_iter()
        .filter_map(|(column, is_new)| is_new.then_some(column))
        .collect();
        announce_update(table, &[found.id], &changed).await;
        if now.fixes != before.fixes && now.fixes != FixesMode::Disabled {
            let target = FixTarget::in_place(place, found.id);
            decide_again(&self.pool, found.project_id, Cause::FixesTurnedOn(target)).await;
        }
        Ok(true)
    }

    /// Has OneUptime AI decide again how to fix what waited for the agent `agent_id` in its
    /// `place`, now that it is connected (`decideAgainOnceConnected`). Nothing waits for one whose
    /// place OneUptime has not seen yet.
    ///
    /// Never an error: the agent is registered, or its check-in taken, by the time this runs.
    pub(crate) async fn agent_connected(&self, place: Place, agent_id: Uuid) {
        match self.agent_in_place(place, agent_id).await {
            Ok(Some(found)) => {
                let target = FixTarget::in_place(place, found.id);
                decide_again(&self.pool, found.project_id, Cause::AgentConnected(target)).await;
            }
            Ok(None) => {}
            Err(error) => tracing::error!(
                %agent_id,
                %error,
                "could not have OneUptime AI decide again about what waited for an AI agent"
            ),
        }
    }

    /// Adds `line` to the feed of a place. Best-effort, like every feed.
    pub(super) async fn tell_the_feed(
        &self,
        place: Place,
        project_id: Uuid,
        place_id: Uuid,
        line: Line,
    ) {
        let Some(feed) = place.feed() else {
            return;
        };
        let item = FeedItem {
            record_id: place_id.to_string(),
            project_id: project_id.to_string(),
            event_type: format!("{}Updated", place.table()),
            feed_info_in_markdown: line.says,
            more_information_in_markdown: line.details,
            display_color: Some(line.colour.to_string()),
            user_id: None,
            posted_at: None,
            extra: Map::new(),
        };
        create_feed_item(&self.feeds(), feed, item).await;
    }

    /// What the feeds are written with.
    pub(super) fn feeds(&self) -> PgService {
        PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        )
    }
}
