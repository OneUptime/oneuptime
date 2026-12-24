//! An alert's on-call rules that ask who owns it run again when its owners change (Node's
//! `AlertOnCallRulesOnOwnerChange`): somebody becomes its owner by hand, in a workflow or from
//! Slack once it is there, and a rule it matches now pages as it would have had it been created
//! that way. No page is taken back for an owner who left, and a resolved alert pages nobody.

use super::rules::load_enabled_on_call_rules;
use super::{one_run_of_rules_at_a_time, run_rules_on_change, RecordOnCallSpec};
use crate::escalation::TriggeredRecordKind;
use crate::paging_feed::PagingFeedDeps;
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::state::DomainError;
use chrono::Utc;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::LazyLock;
use uuid::Uuid;

/// The alerts this server is creating.
static NEW_ALERTS: LazyLock<Mutex<HashMap<Uuid, OwnersOfNewAlert>>> = LazyLock::new(Mutex::default);

/// How far the create of an alert is with its owners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnersOfNewAlert {
    /// Its on-call rules are still to read them.
    Awaited,
    /// They have read them, or are about to.
    Read,
    /// They changed since.
    Changed,
}

/// An alert while it is created. The owners its create adds are in before its on-call rules run,
/// so these do not run for them again; for one somebody else adds meanwhile they do, once its
/// pages are out.
#[derive(Debug)]
pub(crate) struct NewAlert(Uuid);

impl NewAlert {
    /// The alert is there, and nothing is done about it yet.
    pub(crate) fn start(alert_id: Uuid) -> Self {
        NEW_ALERTS
            .lock()
            .insert(alert_id, OwnersOfNewAlert::Awaited);
        Self(alert_id)
    }

    /// Its on-call rules read its owners from here on.
    pub(crate) fn rules_read_owners(&self) {
        NEW_ALERTS.lock().insert(self.0, OwnersOfNewAlert::Read);
    }

    /// Its on-call rules have run: whether its owners changed since they read them.
    pub(crate) fn finish(self) -> bool {
        let owners = NEW_ALERTS.lock().remove(&self.0);
        owners == Some(OwnersOfNewAlert::Changed)
    }
}

impl Drop for NewAlert {
    fn drop(&mut self) {
        NEW_ALERTS.lock().remove(&self.0);
    }
}

/// Whether this server is still creating the alert: its create pages for its owners.
pub(crate) fn is_being_created(alert_id: Uuid) -> bool {
    NEW_ALERTS.lock().contains_key(&alert_id)
}

/// Notes that the owners of an alert changed, when this server is still creating it, and says
/// whether it is.
pub(crate) fn is_noted_in_create(alert_id: Uuid) -> bool {
    let mut alerts = NEW_ALERTS.lock();
    let Some(owners) = alerts.get_mut(&alert_id) else {
        return false;
    };
    if *owners == OwnersOfNewAlert::Read {
        *owners = OwnersOfNewAlert::Changed;
    }
    true
}

/// Somebody was added to an alert's owners, or taken off them: runs its on-call rules that ask who
/// owns it, and hands `run_starter` the runs they wrote. The error says that a policy is still to
/// be paged.
pub(super) async fn run_owner_rules(
    feed: PagingFeedDeps<'_>,
    alert: (Uuid, Uuid),
    run_starter: &RunStarterRelay,
) -> Result<(), DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(TriggeredRecordKind::Alert) else {
        return Ok(());
    };
    let (project_id, alert_id) = alert;
    let mut rules = load_enabled_on_call_rules(feed.pool, spec, project_id).await?;
    rules.retain(|rule| !rule.policy_ids.is_empty() && rule.asks_who_owns_it());
    if rules.is_empty() {
        return Ok(());
    }
    let _until_all_is_written = one_run_of_rules_at_a_time(spec.kind, alert_id).await;
    let ran = run_rules_on_change(feed.pool, spec, alert, &rules, Utc::now()).await?;
    ran.tell(feed, spec.kind, alert, "its owners changed").await;
    ran.start(run_starter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_added_while_the_alert_is_created_waits_for_its_pages() {
        let alert_id = Uuid::new_v4();
        assert!(!is_noted_in_create(alert_id));
        let alert = NewAlert::start(alert_id);
        // The create's own owners: its rules see them.
        assert!(is_noted_in_create(alert_id));
        alert.rules_read_owners();
        assert!(!alert.finish());

        let alert = NewAlert::start(alert_id);
        alert.rules_read_owners();
        assert!(is_noted_in_create(alert_id));
        assert!(alert.finish());
        assert!(!is_noted_in_create(alert_id));

        // One whose create ended half way is not new for good.
        drop(NewAlert::start(alert_id));
        assert!(!is_noted_in_create(alert_id));
    }
}
