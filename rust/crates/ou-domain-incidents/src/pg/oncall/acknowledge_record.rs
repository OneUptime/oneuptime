//! The record a page is about, as an answer to the page finds it: taken already, or to be
//! acknowledged for whoever answered.

use super::*;
use crate::episode_causes::EPISODE_ACKNOWLEDGED_BY_USER;
use crate::policy_runs::acknowledgement_clocks::read_acknowledger;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::rules::load_state_definitions;
use ou_db_pg::{find_table, InteractionProps};
use serde_json::Map;

/// The state timeline of a kind of record: its table, the columns that name the record and its
/// state, and the table of the project's states.
struct StateTimeline {
    table: &'static str,
    record: &'static str,
    state: &'static str,
    states: &'static str,
}

const fn state_timeline_of(kind: TriggeredRecordKind) -> Option<StateTimeline> {
    Some(match kind {
        TriggeredRecordKind::Incident => StateTimeline {
            table: "IncidentStateTimeline",
            record: "incidentId",
            state: "incidentStateId",
            states: "IncidentState",
        },
        TriggeredRecordKind::Alert => StateTimeline {
            table: "AlertStateTimeline",
            record: "alertId",
            state: "alertStateId",
            states: "AlertState",
        },
        TriggeredRecordKind::IncidentEpisode => StateTimeline {
            table: "IncidentEpisodeStateTimeline",
            record: "incidentEpisodeId",
            state: "incidentStateId",
            states: "IncidentState",
        },
        TriggeredRecordKind::AlertEpisode => StateTimeline {
            table: "AlertEpisodeStateTimeline",
            record: "alertEpisodeId",
            state: "alertStateId",
            states: "AlertState",
        },
        TriggeredRecordKind::TestPage => return None,
    })
}

/// The kind of record as the runs' jobs name it. None for a test page, which has no record.
const fn pending_kind_of(kind: TriggeredRecordKind) -> Option<PendingRecordKind> {
    Some(match kind {
        TriggeredRecordKind::Incident => PendingRecordKind::Incident,
        TriggeredRecordKind::Alert => PendingRecordKind::Alert,
        TriggeredRecordKind::IncidentEpisode => PendingRecordKind::IncidentEpisode,
        TriggeredRecordKind::AlertEpisode => PendingRecordKind::AlertEpisode,
        TriggeredRecordKind::TestPage => return None,
    })
}

impl PgOnCallStore {
    /// Acknowledges the record a page is about, credited to whoever answered the page
    /// (`acknowledgeIncident`, `acknowledgeAlert`, both `acknowledgeEpisode`). It writes the state
    /// timeline row the Dashboard's Acknowledge writes, through the records' service, so all that
    /// follows an acknowledgement follows this one. A record that is acknowledged, moved on,
    /// resolved or gone already is left as it is: `false`.
    pub(super) async fn acknowledge_triggered_record_impl(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        let (Some(timeline), Some(project_uuid)) =
            (state_timeline_of(record_kind), uuid_of(project_id))
        else {
            return Ok(false);
        };
        if self
            .is_triggered_record_taken_impl(project_id, record_kind, record_id, false)
            .await?
        {
            return Ok(false);
        }
        let states = load_state_definitions(&self.pool, timeline.states, project_uuid).await?;
        let acknowledged = states
            .iter()
            .find(|state| state.is_acknowledged_state)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Acknowledged state not found for this project. Please add acknowledged state from settings."
                        .to_string(),
                )
            })?;
        let (Some(feed), Some(table)) = (&self.paging_feed, find_table(timeline.table)) else {
            return Err(DomainError::Internal(
                "The records' service is not set up on this server.".to_string(),
            ));
        };
        let mut row = Map::new();
        row.insert("projectId".to_string(), json!(project_id));
        row.insert(timeline.record.to_string(), json!(record_id));
        row.insert(timeline.state.to_string(), json!(acknowledged.id));
        row.insert("createdByUserId".to_string(), json!(user_id));
        if record_kind == TriggeredRecordKind::IncidentEpisode {
            row.insert("rootCause".to_string(), json!(EPISODE_ACKNOWLEDGED_BY_USER));
        }
        let written = feed
            .deps()
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await;
        if let Err(error) = written {
            // A colleague who was quicker acknowledged it: what they wrote stands.
            if self
                .is_triggered_record_taken_impl(project_id, record_kind, record_id, false)
                .await?
            {
                return Ok(false);
            }
            return Err(error.into());
        }
        Ok(true)
    }

    /// Whether a page about the record is over but for its answer: see
    /// [`OnCallStore::is_triggered_record_taken`].
    pub(super) async fn is_triggered_record_taken_impl(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        goes_on_until_answered: bool,
    ) -> Result<bool, DomainError> {
        let (Some(kind), Some(project_id), Some(record_id)) = (
            pending_kind_of(record_kind),
            uuid_of(project_id),
            uuid_of(record_id),
        ) else {
            return Ok(false);
        };
        let stage = read_record_lifecycle_state(&self.pool, project_id, kind, record_id).await?;
        Ok(match stage {
            RecordLifecycleState::Open => false,
            RecordLifecycleState::Acknowledged => !goes_on_until_answered,
            RecordLifecycleState::Resolved | RecordLifecycleState::Deleted => true,
        })
    }

    /// Whether the record was acknowledged or beyond at `since` or at any time after it, by its
    /// state timeline. A minute more is looked at: two servers' clocks differ.
    pub(super) async fn was_triggered_record_taken_since_impl(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        since: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let (Some(timeline), Some(project), Some(record)) = (
            state_timeline_of(record_kind),
            uuid_of(project_id),
            uuid_of(record_id),
        ) else {
            return Ok(true);
        };
        let StateTimeline {
            table,
            record: record_column,
            state,
            states,
        } = timeline;
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "{table}" moved
                   JOIN "{states}" state ON state."_id" = moved."{state}"
                   WHERE moved."{record_column}" = $1 AND moved."deletedAt" IS NULL
                     AND (moved."endsAt" IS NULL OR moved."endsAt" >= $3)
                     AND state."order" >= (SELECT MIN(first."order") FROM "{states}" first
                         WHERE first."projectId" = $2 AND first."isAcknowledgedState"
                         AND first."deletedAt" IS NULL))"#
        )))
        .bind(record)
        .bind(project)
        .bind(since - chrono::Duration::minutes(1))
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    /// See [`OnCallStore::read_acknowledger`].
    pub(super) async fn read_acknowledger_impl(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
    ) -> Result<Option<String>, DomainError> {
        let (Some(kind), Some(project_id), Some(record_id)) = (
            pending_kind_of(record_kind),
            uuid_of(project_id),
            uuid_of(record_id),
        ) else {
            return Ok(None);
        };
        let who = read_acknowledger(&self.pool, project_id, kind, record_id).await?;
        Ok(who.map(|who| who.to_string()))
    }
}
