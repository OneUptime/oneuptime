//! An alert's on-call rules that ask who owns it run again when its owners change (Node's
//! `AlertOnCallRulesOnOwnerChange`): somebody becomes its owner by hand, in a workflow or from
//! Slack once it is there, and a rule it matches now pages as it would have had it been created
//! that way. No page is taken back for an owner who left, and a resolved alert pages nobody.

use super::rules::load_enabled_on_call_rules;
use super::{run_rules_on_change, RecordOnCallSpec};
use crate::escalation::TriggeredRecordKind;
use crate::paging_feed::PagingFeedDeps;
use crate::record_locks::{LockName, LockTimes, RecordLock};
use crate::state::DomainError;
use chrono::Utc;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;
use uuid::Uuid;

/// One change of an alert's owners has its rules run at a time: of two owners added one after the
/// other, the second finds on the alert what the first put there.
const LOCK_NAMESPACE: &str = "alert-on-call-rules-on-owner-change";
pub(super) const LOCK_TIMES: LockTimes = LockTimes {
    lasts: Duration::from_secs(2 * 60),
    wait: Duration::from_secs(60),
};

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

/// Notes that the owners of an alert changed, when this server is still creating it, and says
/// whether it is.
fn is_noted_in_create(alert_id: Uuid) -> bool {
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
/// owns it, and answers the runs they wrote, for the caller to start. A failure is logged, and the
/// change stands.
pub(crate) async fn alert_owners_changed(
    feed: PagingFeedDeps<'_>,
    project_id: Uuid,
    alert_id: Uuid,
) -> Vec<Uuid> {
    if is_noted_in_create(alert_id) {
        return Vec::new();
    }
    run_owner_rules(feed, project_id, alert_id)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(
                %project_id,
                %alert_id,
                %error,
                "An alert's on-call rules could not run again after its owners changed"
            );
            Vec::new()
        })
}

async fn run_owner_rules(
    feed: PagingFeedDeps<'_>,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(TriggeredRecordKind::Alert) else {
        return Ok(Vec::new());
    };
    let mut rules = load_enabled_on_call_rules(feed.pool, spec, project_id).await?;
    rules.retain(|rule| !rule.policy_ids.is_empty() && rule.asks_who_owns_it());
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let name = LockName::new(LOCK_NAMESPACE, alert_id.to_string());
    let lock = RecordLock::take(name, LOCK_TIMES).await;
    let record = (project_id, alert_id);
    let ran = run_rules_on_change(feed.pool, spec, record, &rules, Utc::now()).await;
    lock.release().await;
    let ran = ran?;
    ran.tell(feed, spec.kind, record, "its owners changed")
        .await;
    Ok(ran.execution_log_ids)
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
