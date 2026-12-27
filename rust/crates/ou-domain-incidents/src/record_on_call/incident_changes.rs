//! An incident's owner and on-call rules run again when its severity or its labels change while it
//! goes on (Node's `IncidentRulesOnChange`): one that is raised to the highest severity gets the
//! owners and the pages it would have had, had it been declared that way. No owner is taken off
//! and no page is taken back, and nothing else that changes about it runs them.

use super::changes::note_new_severity;
use super::rules::load_enabled_on_call_rules;
use super::{one_run_of_rules_at_a_time, run_rules_on_change, RecordOnCallSpec};
use crate::escalation::TriggeredRecordKind;
use crate::paging_feed::PagingFeedDeps;
use crate::policy_runs::execute_pending::{read_record_lifecycle_state, RecordLifecycleState};
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::rules::{apply_owner_rules_again, RuleRecordKind};
use crate::state::DomainError;
use chrono::Utc;
use uuid::Uuid;

/// Runs the rules of an incident that goes on, because of `what_changed` about it, in words, and
/// whether its severity did: one change of it at a time, so that of two in a row the second finds
/// what the first did. Hands `run_starter` the on-call runs they wrote. The error says that
/// something is left to do.
pub(super) async fn run_incident_rules_again(
    feed: PagingFeedDeps<'_>,
    incident: (Uuid, Uuid),
    (what_changed, is_new_severity): (&'static str, bool),
    run_starter: &RunStarterRelay,
) -> Result<(), DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(TriggeredRecordKind::Incident) else {
        return Ok(());
    };
    let (project_id, incident_id) = incident;
    let _until_all_is_written = one_run_of_rules_at_a_time(spec.kind, incident_id).await;
    let lifecycle =
        read_record_lifecycle_state(feed.pool, project_id, spec.pending_kind, incident_id).await?;
    if lifecycle == RecordLifecycleState::Resolved {
        return Ok(());
    }
    let kind = RuleRecordKind::Incident;
    let owners = apply_owner_rules_again(feed.pool, feed.service, kind, incident, what_changed)
        .await
        .map(|_| ());
    let changed = (what_changed, is_new_severity);
    let runs = run_on_call_rules(feed, spec, incident, changed, run_starter).await;
    runs.and(owners)
}

async fn run_on_call_rules(
    feed: PagingFeedDeps<'_>,
    spec: RecordOnCallSpec,
    incident: (Uuid, Uuid),
    (what_changed, is_new_severity): (&'static str, bool),
    run_starter: &RunStarterRelay,
) -> Result<(), DomainError> {
    let rules = load_enabled_on_call_rules(feed.pool, spec, incident.0).await?;
    if rules.is_empty() {
        return Ok(());
    }
    let ran = run_rules_on_change(feed.pool, spec, incident, &rules, Utc::now()).await?;
    if is_new_severity {
        note_new_severity(feed.pool, &ran.execution_log_ids).await;
    }
    ran.tell(feed, spec.kind, incident, what_changed).await;
    ran.start(run_starter)
}
