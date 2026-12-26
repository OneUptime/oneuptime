//! An incident's owner and on-call rules run again when its severity or its labels change while it
//! goes on (Node's `IncidentRulesOnChange`): one that is raised to the highest severity gets the
//! owners and the pages it would have had, had it been declared that way. No owner is taken off
//! and no page is taken back, and nothing else that changes about it runs them.

use super::owner_changes::LOCK_TIMES;
use super::rules::load_enabled_on_call_rules;
use super::{run_rules_on_change, RecordOnCallSpec};
use crate::escalation::TriggeredRecordKind;
use crate::paging_feed::PagingFeedDeps;
use crate::record_locks::{LockName, RecordLock};
use crate::rules::{apply_owner_rules_again, RuleRecordKind};
use crate::state::DomainError;
use chrono::Utc;
use uuid::Uuid;

const LOCK_NAMESPACE: &str = "incident-rules-on-change";

/// Runs the rules of an incident that goes on, because of `what_changed` about it: one change of
/// it at a time, so that of two in a row the second finds what the first did. Answers the on-call
/// runs they wrote, for the caller to start. A failure is logged, and the change stands.
pub(crate) async fn run_incident_rules_again(
    feed: PagingFeedDeps<'_>,
    incident: (Uuid, Uuid),
    what_changed: &'static str,
) -> Vec<Uuid> {
    let (project_id, incident_id) = incident;
    let name = LockName::new(LOCK_NAMESPACE, incident_id.to_string());
    let lock = RecordLock::take(name, LOCK_TIMES).await;
    let kind = RuleRecordKind::Incident;
    let owners = apply_owner_rules_again(feed.pool, feed.service, kind, incident, what_changed);
    if let Err(error) = owners.await {
        tracing::error!(
            %project_id,
            %incident_id,
            %error,
            "An incident's owner rules could not run again after it changed"
        );
    }
    let runs = run_on_call_rules(feed, incident, what_changed).await;
    lock.release().await;
    runs.unwrap_or_else(|error| {
        tracing::error!(
            %project_id,
            %incident_id,
            %error,
            "An incident's on-call rules could not run again after it changed"
        );
        Vec::new()
    })
}

async fn run_on_call_rules(
    feed: PagingFeedDeps<'_>,
    incident: (Uuid, Uuid),
    what_changed: &'static str,
) -> Result<Vec<Uuid>, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(TriggeredRecordKind::Incident) else {
        return Ok(Vec::new());
    };
    let rules = load_enabled_on_call_rules(feed.pool, spec, incident.0).await?;
    let ran = run_rules_on_change(feed.pool, spec, incident, &rules, Utc::now()).await?;
    ran.tell(feed, spec.kind, incident, what_changed).await;
    Ok(ran.execution_log_ids)
}
