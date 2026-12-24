//! An alert's on-call rules that ask who owns it run again when its owners change (Node's
//! `AlertOnCallRulesOnOwnerChange`): somebody becomes its owner by hand, in a workflow or from
//! Slack once it is there, and a rule it matches now pages as it would have had it been created
//! that way. No page is taken back for an owner who left, and a resolved alert pages nobody.

use super::rules::load_enabled_on_call_rules;
use super::{run_rules_on_change, RecordOnCallSpec};
use crate::escalation::TriggeredRecordKind;
use crate::hooks::{write_feed_entry, FeedEntryWrite, FeedRecordKind};
use crate::paging_feed::runs::tell_runs_created;
use crate::paging_feed::PagingFeedDeps;
use crate::pg::pg_err;
use crate::record_locks::{LockName, LockTimes, RecordLock};
use crate::state::DomainError;
use chrono::Utc;
use ou_db_pg::InteractionProps;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::feed::INDIGO_500;
use ou_model_hooks::resource_rules::executed_line;
use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;
use uuid::Uuid;

/// One change of an alert's owners has its rules run at a time: of two owners added one after the
/// other, the second finds on the alert what the first put there.
const LOCK_NAMESPACE: &str = "alert-on-call-rules-on-owner-change";
const LOCK_TIMES: LockTimes = LockTimes {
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
    rules.reverse();
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let name = LockName::new(LOCK_NAMESPACE, alert_id.to_string());
    let lock = RecordLock::take(name, LOCK_TIMES).await;
    let record = (project_id, alert_id);
    let ran = run_rules_on_change(feed.pool, spec, record, &rules, Utc::now()).await;
    lock.release().await;
    let ran = ran?;
    if ran.attached_policy_ids.is_empty() && ran.observer_policy_ids.is_empty() {
        return Ok(ran.execution_log_ids);
    }
    let entry = policies_entry(
        &ran.rule_names,
        &policy_names(feed.pool, &ran.attached_policy_ids).await?,
        &policy_names(feed.pool, &ran.observer_policy_ids).await?,
    );
    write_feed_entry(
        feed.service,
        FeedEntryWrite {
            kind: FeedRecordKind::Alert,
            project_id: &project_id.to_string(),
            record_id: &alert_id.to_string(),
            event_type: AlertFeedEventType::ON_CALL_RULE_EXECUTED.as_str(),
            markdown: entry.into_string(),
            more_info: None,
            display_color: Some(INDIGO_500.to_string()),
        },
        &InteractionProps::root(),
    )
    .await;
    tell_runs_created(feed, &ran.execution_log_ids).await;
    Ok(ran.execution_log_ids)
}

/// The names of `policies` that have one, in their order.
async fn policy_names(pool: &PgPool, policies: &[Uuid]) -> Result<Vec<String>, DomainError> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "OnCallDutyPolicy" WHERE "_id" = ANY($1) AND "name" <> ''"#,
    )
    .bind(policies)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    Ok(policies
        .iter()
        .filter_map(|id| rows.iter().find(|(policy, _)| policy == id))
        .map(|(_, name)| name.clone())
        .collect())
}

/// What the alert's feed says (`createRuleExecutedFeedItem`): the rules it matches now, why they
/// ran, and the policies they put on it or page as observers.
fn policies_entry(rules: &[String], attached: &[String], observers: &[String]) -> MarkdownText {
    let rules: Vec<String> = rules
        .iter()
        .map(|name| {
            if name.is_empty() {
                "Unnamed Rule"
            } else {
                name
            }
        })
        .map(str::to_string)
        .collect();
    let line = executed_line("📞", "Alert On-Call Rule", &rules);
    let them = if rules.len() > 1 { "them" } else { "it" };
    let why = format!("\n\nThe alert now matches {them}: its owners changed.");
    let list = |opening: &str, names: &[String], closing: &str| {
        let noun = if names.len() == 1 {
            "policy"
        } else {
            "policies"
        };
        let opening = format!("\n\n{opening} the following on-call {noun} {closing}:\n");
        let names: Vec<MarkdownArg<'_>> =
            names.iter().map(|name| MarkdownArg::Text(name)).collect();
        let list = FeedMarkdown::bullet_list(&names, Some("(no named policies)"));
        FeedMarkdown::template(&[&opening, ""], &[MarkdownArg::Markdown(&list)])
    };
    let mut did: Vec<MarkdownText> = Vec::new();
    if !attached.is_empty() || observers.is_empty() {
        did.push(list("Attached", attached, "to the alert"));
    }
    if !observers.is_empty() {
        let closing = "as observers - kept informed, while the people responding stay on the alert";
        did.push(list("Paging", observers, closing));
    }
    let did: Vec<MarkdownArg<'_>> = did.iter().map(MarkdownArg::Markdown).collect();
    let did = FeedMarkdown::join(&did, "");
    FeedMarkdown::template(
        &["", &why, ""],
        &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(&did)],
    )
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

    #[test]
    fn the_feed_says_which_rule_the_alert_matches_now_and_whom_it_pages() {
        let names =
            |names: &[&str]| -> Vec<String> { names.iter().map(ToString::to_string).collect() };
        assert_eq!(
            policies_entry(&names(&["Platform *owns* it"]), &names(&["Pol"]), &[]).as_str(),
            "📞 **Alert On-Call Rule executed:** **Platform \\*owns\\* it**\n\n\
             The alert now matches it: its owners changed.\n\n\
             Attached the following on-call policy to the alert:\n- Pol"
        );
        assert_eq!(
            policies_entry(
                &names(&["Leads look on", ""]),
                &names(&["A", "B"]),
                &names(&["Leads"])
            )
            .as_str(),
            "📞 **Alert On-Call Rules executed:** **Leads look on**, **Unnamed Rule**\n\n\
             The alert now matches them: its owners changed.\n\n\
             Attached the following on-call policies to the alert:\n- A\n- B\n\n\
             Paging the following on-call policy as observers - kept informed, while the people \
             responding stay on the alert:\n- Leads"
        );
        assert_eq!(
            policies_entry(&names(&["Any"]), &[], &[]).as_str(),
            "📞 **Alert On-Call Rule executed:** **Any**\n\n\
             The alert now matches it: its owners changed.\n\n\
             Attached the following on-call policies to the alert:\n- (no named policies)"
        );
    }
}
