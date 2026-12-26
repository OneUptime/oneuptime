//! What an SLO's evaluation tells people away from its page: the Slack, Microsoft Teams and
//! Mattermost channels of the project's Service Level Objective rules
//! (`SloWorkspaceNotifications`, `SloStatusPosts`), and the SLO's owners when it becomes
//! At Risk or its budget is exhausted (`sendStatusChangeNotification` of `Slo:EvaluateSlos`).
//!
//! Nothing here fails the evaluation: a workspace or a notification that fails is logged,
//! and the evaluation goes on.

use crate::slo_feed::{
    format_js_number, format_request_budget, js_round, SloFeedRequestBudget, AT_RISK,
    BUDGET_EXHAUSTED, HEALTHY, MISCONFIGURED, PAUSED, WAITING,
};
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{
    SloChanges, WorkspaceEventType, WorkspaceMessage, WorkspaceRecord,
};
use ou_markdown::MarkdownText;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_workers::executors::owner_notifications::resolve_resource_owners;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_SLO_OWNER_STATUS_CHANGE,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::time::Duration;
use uuid::Uuid;

/// Where what the channels last heard of each SLO's status is kept.
pub const SLO_STATUS_POSTS_CACHE_NAMESPACE: &str = "slo-status-posts";
/// How long it is kept: 30 days, long past any interval.
pub const SLO_STATUS_POSTS_CACHE_SECONDS: u64 = 30 * 24 * 60 * 60;
/// The channels hear of an SLO's status at most once in this many minutes, but for an
/// exhausted budget (`SLO_STATUS_POST_MIN_INTERVAL_MINUTES`).
pub const SLO_STATUS_POST_MIN_INTERVAL_MINUTES: i64 = 60;

/// `SloStatusChange.BecameAtRisk`.
pub const BECAME_AT_RISK: &str = "Became At Risk";
/// `SloStatusChange.BudgetExhausted`.
pub const BUDGET_EXHAUSTED_CHANGE: &str = "Budget exhausted";
/// `SloStatusChange.HealthyAgain`.
pub const HEALTHY_AGAIN: &str = "Healthy again";

/// `SloErrorBudgetPolicyChange.EnteredMoreSevereTier`.
pub const ENTERED_MORE_SEVERE_TIER: &str = "Entered a more severe tier";
/// `SloErrorBudgetPolicyChange.RecoveredToLessSevereTier`.
pub const RECOVERED_TO_LESS_SEVERE_TIER: &str = "Recovered to a less severe tier";
/// `SloErrorBudgetPolicyChange.LeftEveryTier`.
pub const LEFT_EVERY_TIER: &str = "Left every tier";
/// `SloErrorBudgetPolicyChange.DeploymentsFrozen`.
pub const DEPLOYMENTS_FROZEN: &str = "Deployments frozen";
/// `SloErrorBudgetPolicyChange.DeploymentsAllowed`.
pub const DEPLOYMENTS_ALLOWED: &str = "Deployments allowed again";

/// How an evaluation moved the deploy gate (`SloDeploymentGateTransition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentGateTransition {
    /// Deployments were allowed, and are frozen now.
    Frozen,
    /// Deployments were frozen, and are allowed again.
    Allowed,
}

/// How a status changed, as the rules' SLO Status Change condition picks it
/// (`getSloStatusChange`): `None` for no change a channel hears of.
pub fn slo_status_change(from: Option<&str>, to: &str) -> Option<&'static str> {
    if from == Some(to) {
        return None;
    }
    match to {
        AT_RISK => Some(BECAME_AT_RISK),
        BUDGET_EXHAUSTED => Some(BUDGET_EXHAUSTED_CHANGE),
        HEALTHY if matches!(from, Some(AT_RISK) | Some(BUDGET_EXHAUSTED)) => Some(HEALTHY_AGAIN),
        _ => None,
    }
}

/// What the channels were last told of an SLO's status, and when (`SloStatusPost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloStatusPost {
    /// The status.
    pub status: String,
    /// When they were told.
    pub posted_at: DateTime<Utc>,
}

/// A change to say now, and the status it is said against (`SloStatusPostDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloStatusPostDecision {
    /// The change (`SloStatusChange`).
    pub change: &'static str,
    /// The status it is said against: what the channels last heard.
    pub from: Option<String>,
}

/// Whether to tell the channels of the SLO's status now (`decideSloStatusPost`): a measured
/// status that differs from what they last heard (or, with nothing remembered, from the
/// status the evaluation started from), at most once an interval, but an exhausted budget
/// at once.
pub fn decide_slo_status_post(
    last_post: Option<&SloStatusPost>,
    previous_status: Option<&str>,
    new_status: &str,
    now: DateTime<Utc>,
) -> Option<SloStatusPostDecision> {
    if matches!(new_status, WAITING | MISCONFIGURED | PAUSED) {
        return None;
    }
    let heard = match last_post {
        Some(post) => Some(post.status.as_str()),
        None => previous_status.filter(|s| !s.is_empty()),
    };
    let change = slo_status_change(heard, new_status)?;
    if let Some(post) = last_post {
        if change != BUDGET_EXHAUSTED_CHANGE
            && (now - post.posted_at).num_minutes() < SLO_STATUS_POST_MIN_INTERVAL_MINUTES
        {
            return None;
        }
    }
    Some(SloStatusPostDecision {
        change,
        from: heard.map(str::to_string),
    })
}

/// What a remembered post holds, read defensively (`readSloStatusPost`): anything that is
/// not a status and a time is nothing remembered.
pub fn read_slo_status_post(stored: &str) -> Option<SloStatusPost> {
    let value: Value = serde_json::from_str(stored).ok()?;
    let status = value.get("status")?.as_str()?;
    if !matches!(
        status,
        HEALTHY | AT_RISK | BUDGET_EXHAUSTED | WAITING | MISCONFIGURED | PAUSED
    ) {
        return None;
    }
    let posted_at = DateTime::parse_from_rfc3339(value.get("postedAt")?.as_str()?)
        .ok()?
        .with_timezone(&Utc);
    Some(SloStatusPost {
        status: status.to_string(),
        posted_at,
    })
}

/// What one evaluation's policy change moved, as the rules' Error Budget Policy Change
/// condition matches it (`getSloErrorBudgetPolicyChanges`).
pub fn error_budget_policy_changes(
    is_tier_change: bool,
    is_in_tier: bool,
    is_escalation: bool,
    deployment_gate_transition: Option<DeploymentGateTransition>,
) -> Vec<&'static str> {
    let mut changes = Vec::new();
    if is_tier_change {
        changes.push(if !is_in_tier {
            LEFT_EVERY_TIER
        } else if is_escalation {
            ENTERED_MORE_SEVERE_TIER
        } else {
            RECOVERED_TO_LESS_SEVERE_TIER
        });
    }
    match deployment_gate_transition {
        Some(DeploymentGateTransition::Frozen) => changes.push(DEPLOYMENTS_FROZEN),
        Some(DeploymentGateTransition::Allowed) => changes.push(DEPLOYMENTS_ALLOWED),
        None => {}
    }
    changes
}

fn slo_record(project_id: Uuid, slo_id: Uuid, changes: SloChanges) -> WorkspaceRecord {
    WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::ServiceLevelObjective,
        slo_id.to_string(),
    )
    .with_slo_changes(changes)
}

/// Posts one error budget policy change to every matching Service Level Objective rule's
/// channels and chats (`SloWorkspaceNotifications.postPolicyChange`). Nothing moved, nothing
/// posted.
pub async fn post_slo_policy_change(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    changes: &[&'static str],
    markdown: &MarkdownText,
) {
    if changes.is_empty() {
        return;
    }
    let record = slo_record(
        project_id,
        slo_id,
        SloChanges {
            policy_changes: changes.iter().map(|c| (*c).to_string()).collect(),
            status_change: None,
        },
    );
    deps.workspace_messaging
        .post_message(&WorkspaceMessage::new(record, markdown.as_str()))
        .await;
}

fn status_posts_key(slo_id: Uuid) -> String {
    format!("{SLO_STATUS_POSTS_CACHE_NAMESPACE}-{slo_id}")
}

/// After an evaluation that measured the SLO: posts its status change to the rules that
/// pick status changes, when there is one to say now - this evaluation's transition, or
/// one held back for the interval - in the words `build_markdown` gives for the status it
/// is said against, and remembers what the channels heard
/// (`SloWorkspaceNotifications.postStatusChange`). Says which change was posted.
pub async fn post_slo_status_change<F>(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    previous_status: Option<&str>,
    new_status: &str,
    now: DateTime<Utc>,
    build_markdown: F,
) -> Option<SloStatusPostDecision>
where
    F: FnOnce(Option<&str>) -> MarkdownText,
{
    let key = status_posts_key(slo_id);
    let last_post = match deps.cache.get(&key).await {
        Ok(stored) => stored.as_deref().and_then(read_slo_status_post),
        Err(err) => {
            tracing::error!(
                slo_id = %slo_id,
                project_id = %project_id,
                "SloWorkspaceNotifications: could not read which status of SLO {slo_id} the channels last heard; going by its last evaluation: {err}"
            );
            None
        }
    };
    let decision = decide_slo_status_post(last_post.as_ref(), previous_status, new_status, now)?;
    let markdown = build_markdown(decision.from.as_deref());
    let record = slo_record(
        project_id,
        slo_id,
        SloChanges {
            policy_changes: Vec::new(),
            status_change: Some(decision.change.to_string()),
        },
    );
    deps.workspace_messaging
        .post_message(&WorkspaceMessage::new(record, markdown.as_str()))
        .await;
    let remembered = json!({ "status": new_status, "postedAt": now.to_rfc3339() }).to_string();
    if let Err(err) = deps
        .cache
        .set(
            &key,
            remembered,
            Duration::from_secs(SLO_STATUS_POSTS_CACHE_SECONDS),
        )
        .await
    {
        tracing::error!(
            slo_id = %slo_id,
            project_id = %project_id,
            "SloWorkspaceNotifications: could not remember the status of SLO {slo_id} the channels were told: {err}"
        );
    }
    Some(decision)
}

/// `roundToTwoDecimals`, as JavaScript prints the result.
fn two_decimals(value: f64) -> String {
    format_js_number(js_round(value * 100.0) / 100.0)
}

/// What the owners are told of an SLO that became At Risk or exhausted its budget.
#[derive(Debug, Clone)]
pub struct SloStatusChangeNotice<'a> {
    /// The SLO's project.
    pub project_id: Uuid,
    /// The SLO.
    pub slo_id: Uuid,
    /// Its name.
    pub slo_name: &'a str,
    /// Its status now.
    pub new_status: &'a str,
    /// Its SLI.
    pub sli_percentage: f64,
    /// Its target.
    pub target_percentage: f64,
    /// The budget left, in percent.
    pub error_budget_remaining_percentage: f64,
    /// The budget left, in seconds (a time-based SLI).
    pub error_budget_remaining_seconds: f64,
    /// A request SLO's budget, said in requests.
    pub request_budget: Option<&'a SloFeedRequestBudget>,
    /// The SLO's page.
    pub slo_view_link: &'a str,
}

/// Tells the SLO's owners - or, when it has none, the project's owners - that it became At
/// Risk or exhausted its budget, by every channel each chose for the event, as Node's
/// `sendStatusChangeNotification` does: an email, a text, a call and a push, no WhatsApp
/// (no approved template). Says whether any owner was reached, which is what stamps the
/// rate limit; one owner failing costs the others nothing.
pub async fn send_slo_status_change_notification(
    deps: &ExecutorDeps,
    notice: &SloStatusChangeNotice<'_>,
) -> bool {
    let owners = match resolve_resource_owners(
        &deps.pool,
        notice.project_id,
        "ServiceLevelObjectiveOwnerUser",
        "ServiceLevelObjectiveOwnerTeam",
        "serviceLevelObjectiveId",
        notice.slo_id,
        true,
    )
    .await
    {
        Ok((owners, _)) => owners,
        Err(err) => {
            tracing::error!(
                slo_id = %notice.slo_id,
                project_id = %notice.project_id,
                "Slo:EvaluateSlos - Error sending status change notification for SLO {}: {err}",
                notice.slo_id
            );
            return false;
        }
    };
    if owners.is_empty() {
        return false;
    }
    let project_name: String = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(notice.project_id)
    .fetch_optional(&deps.pool)
    .await
    .ok()
    .flatten()
    .filter(|name: &String| !name.is_empty())
    .unwrap_or_else(|| "OneUptime".to_string());
    let slo_name = if notice.slo_name.is_empty() {
        "SLO"
    } else {
        notice.slo_name
    };
    let new_status = notice.new_status;
    let subject = format!("[SLO {new_status}] {slo_name}");
    let current_sli = two_decimals(notice.sli_percentage);
    let budget_percentage = two_decimals(notice.error_budget_remaining_percentage);
    // The budget left in the SLI's own words: "12.5 minutes", or "1,234 failed requests"
    // ("-12 slow requests" once spent).
    let request_budget_text = notice.request_budget.map(|budget| {
        let sign = if js_round(budget.remaining_events) < 0.0 {
            "-"
        } else {
            ""
        };
        format!("{sign}{}", format_request_budget(budget))
    });
    let budget_minutes = two_decimals(notice.error_budget_remaining_seconds / 60.0);
    let budget_left_text = request_budget_text
        .clone()
        .unwrap_or_else(|| format!("{budget_minutes} minutes"));

    let mut vars = Map::new();
    for (key, value) in [
        ("sloName", slo_name.to_string()),
        ("projectName", project_name.clone()),
        ("sloStatus", new_status.to_string()),
        ("targetPercentage", two_decimals(notice.target_percentage)),
        ("currentSliPercentage", current_sli.clone()),
        ("errorBudgetRemainingPercentage", budget_percentage.clone()),
        ("sloViewLink", notice.slo_view_link.to_string()),
        ("subject", subject.clone()),
    ] {
        vars.insert(key.to_string(), Value::String(value));
    }
    match &request_budget_text {
        Some(requests) => {
            vars.insert(
                "errorBudgetRemainingRequests".to_string(),
                Value::String(requests.clone()),
            );
        }
        None => {
            vars.insert(
                "errorBudgetRemainingMinutes".to_string(),
                Value::String(budget_minutes.clone()),
            );
        }
    }
    let news = format!(
        "SLO {new_status}: \"{slo_name}\" in {project_name}. Error budget remaining: {budget_percentage}% ({budget_left_text}). View: {}",
        notice.slo_view_link
    );
    let service = UserNotificationService::from_executor_deps(deps);
    let mut dispatched = false;
    for user_id in owners {
        let request = SendUserNotificationRequest {
            project_id: notice.project_id,
            user_id,
            event_type: EVENT_SLO_OWNER_STATUS_CHANGE.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("SloOwnerStatusChanged.hbs".to_string()),
                vars: vars.clone(),
                body: None,
                language: None,
            },
            sms_message: build_notification_sms(&news),
            call_message: format!(
                "This is an alert from OneUptime. The service level objective {slo_name} is now {new_status}. Error budget remaining is {budget_percentage} percent. Please check the OneUptime Dashboard."
            ),
            push_title: format!("SLO {new_status}"),
            push_body: format!(
                "SLO \"{slo_name}\" is now {new_status}. Error budget remaining: {budget_percentage}%. Click to view details."
            ),
            push_url: Some(notice.slo_view_link.to_string()),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(notice.project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        };
        let sent = match UserNotificationService::ensure_default_email_notification_setting(
            &deps.pool,
            notice.project_id,
            user_id,
            EVENT_SLO_OWNER_STATUS_CHANGE,
        )
        .await
        {
            Ok(()) => service.start_user_notification(&request).await.map(|_| ()),
            Err(err) => Err(err),
        };
        match sent {
            Ok(()) => dispatched = true,
            Err(err) => tracing::error!(
                slo_id = %notice.slo_id,
                project_id = %notice.project_id,
                "Slo:EvaluateSlos - Error notifying owner {user_id} of SLO {} status change: {err}",
                notice.slo_id
            ),
        }
    }
    if dispatched {
        tracing::info!(
            slo_id = %notice.slo_id,
            project_id = %notice.project_id,
            "Slo:EvaluateSlos - Sent SLO status change notification for SLO {} (now {new_status}).",
            notice.slo_id
        );
    }
    dispatched
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or_default()
            + ChronoDuration::minutes(minutes)
    }

    #[test]
    fn a_status_change_is_one_a_channel_hears_of() {
        assert_eq!(
            slo_status_change(Some(HEALTHY), AT_RISK),
            Some(BECAME_AT_RISK)
        );
        assert_eq!(
            slo_status_change(Some(AT_RISK), BUDGET_EXHAUSTED),
            Some(BUDGET_EXHAUSTED_CHANGE)
        );
        assert_eq!(
            slo_status_change(Some(AT_RISK), HEALTHY),
            Some(HEALTHY_AGAIN)
        );
        assert_eq!(slo_status_change(Some(WAITING), HEALTHY), None);
        assert_eq!(slo_status_change(Some(HEALTHY), HEALTHY), None);
    }

    #[test]
    fn the_channels_hear_a_change_once_an_interval_but_an_exhausted_budget_at_once() {
        let heard = SloStatusPost {
            status: AT_RISK.to_string(),
            posted_at: at(0),
        };
        // Within the interval, Healthy again waits...
        assert_eq!(
            decide_slo_status_post(Some(&heard), Some(AT_RISK), HEALTHY, at(10)),
            None
        );
        // ... and is said by the first evaluation after it.
        assert_eq!(
            decide_slo_status_post(Some(&heard), Some(HEALTHY), HEALTHY, at(61)),
            Some(SloStatusPostDecision {
                change: HEALTHY_AGAIN,
                from: Some(AT_RISK.to_string()),
            })
        );
        // An exhausted budget is said at once.
        assert_eq!(
            decide_slo_status_post(Some(&heard), Some(AT_RISK), BUDGET_EXHAUSTED, at(1))
                .map(|d| d.change),
            Some(BUDGET_EXHAUSTED_CHANGE)
        );
        // With nothing remembered, the evaluation's own transition stands in.
        assert_eq!(
            decide_slo_status_post(None, Some(HEALTHY), AT_RISK, at(0)).map(|d| d.change),
            Some(BECAME_AT_RISK)
        );
        // A status that measures nothing says nothing.
        assert_eq!(
            decide_slo_status_post(None, Some(HEALTHY), PAUSED, at(0)),
            None
        );
    }

    #[test]
    fn a_remembered_post_is_read_defensively() {
        let stored = json!({ "status": "At Risk", "postedAt": "2026-12-16T10:00:00.000Z" });
        assert_eq!(
            read_slo_status_post(&stored.to_string()).map(|p| p.status),
            Some(AT_RISK.to_string())
        );
        assert_eq!(
            read_slo_status_post(r#"{"status":"Nope","postedAt":"2026-12-16T10:00:00Z"}"#),
            None
        );
        assert_eq!(read_slo_status_post("not json"), None);
    }

    #[test]
    fn a_policy_change_names_what_moved() {
        assert_eq!(
            error_budget_policy_changes(true, true, true, Some(DeploymentGateTransition::Frozen)),
            [ENTERED_MORE_SEVERE_TIER, DEPLOYMENTS_FROZEN]
        );
        assert_eq!(
            error_budget_policy_changes(
                true,
                false,
                false,
                Some(DeploymentGateTransition::Allowed)
            ),
            [LEFT_EVERY_TIER, DEPLOYMENTS_ALLOWED]
        );
        assert_eq!(
            error_budget_policy_changes(true, true, false, None),
            [RECOVERED_TO_LESS_SEVERE_TIER]
        );
        assert!(error_budget_policy_changes(false, true, false, None).is_empty());
    }

    #[test]
    fn numbers_round_to_two_decimals_as_javascript_prints_them() {
        assert_eq!(two_decimals(95.833_33), "95.83");
        assert_eq!(two_decimals(99.0), "99");
        assert_eq!(two_decimals(-45.6), "-45.6");
    }

    #[tokio::test]
    async fn post_slo_policy_and_status_changes_and_owner_notice_run_live(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = std::sync::Arc::new(ou_db_pg::PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(
            pool.clone(),
            service,
            std::sync::Arc::new(ou_cache::LocalCacheBackend::new(64)),
        );

        let project_id = Uuid::new_v4();
        let slo_id = Uuid::new_v4();
        let slug = format!("slo-notif-{}", project_id.simple());
        let p_ins = sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'SLO Notif Project', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(&slug)
        .execute(&pool)
        .await;
        assert!(p_ins.is_ok(), "insert Project failed: {p_ins:?}");

        let msg = ou_markdown::FeedMarkdown::template(&["SLO tier changed"], &[]);
        // Empty changes is a no-op; non-empty posts cleanly via workspace_messaging.
        post_slo_policy_change(&deps, project_id, slo_id, &[], &msg).await;
        post_slo_policy_change(
            &deps,
            project_id,
            slo_id,
            &[ENTERED_MORE_SEVERE_TIER, DEPLOYMENTS_FROZEN],
            &msg,
        )
        .await;

        let now = Utc::now();
        // First status change posts and caches remembered status.
        let first = post_slo_status_change(
            &deps,
            project_id,
            slo_id,
            Some(HEALTHY),
            AT_RISK,
            now,
            |from| {
                assert_eq!(from, Some(HEALTHY));
                ou_markdown::FeedMarkdown::template(&["SLO at risk"], &[])
            },
        )
        .await;
        assert_eq!(first.as_ref().map(|d| d.change), Some(BECAME_AT_RISK));

        // Healthy within 60 minutes is suppressed by interval.
        let suppressed = post_slo_status_change(
            &deps,
            project_id,
            slo_id,
            Some(AT_RISK),
            HEALTHY,
            now + chrono::Duration::minutes(10),
            |_| ou_markdown::FeedMarkdown::template(&["should not build"], &[]),
        )
        .await;
        assert!(suppressed.is_none());

        // Budget exhausted bypasses interval immediately.
        let exhausted = post_slo_status_change(
            &deps,
            project_id,
            slo_id,
            Some(AT_RISK),
            BUDGET_EXHAUSTED,
            now + chrono::Duration::minutes(15),
            |from| {
                assert_eq!(from, Some(AT_RISK));
                ou_markdown::FeedMarkdown::template(&["SLO budget exhausted"], &[])
            },
        )
        .await;
        assert_eq!(
            exhausted.as_ref().map(|d| d.change),
            Some(BUDGET_EXHAUSTED_CHANGE)
        );

        // No owners on SLO or project -> returns false cleanly.
        let req_budget = SloFeedRequestBudget {
            remaining_events: -12.0,
            sli_type: "RequestAvailability".to_string(),
        };
        let notice = SloStatusChangeNotice {
            project_id,
            slo_id,
            slo_name: "",
            new_status: BUDGET_EXHAUSTED,
            sli_percentage: 98.5,
            target_percentage: 99.9,
            error_budget_remaining_percentage: -5.0,
            error_budget_remaining_seconds: -120.0,
            request_budget: Some(&req_budget),
            slo_view_link: "https://oneuptime.test/slo",
        };
        let sent_no_owner = send_slo_status_change_notification(&deps, &notice).await;
        assert!(!sent_no_owner);

        // Add an SLO owner user and verify send_slo_status_change_notification resolves owner & runs.
        let user_id = Uuid::new_v4();
        let slo_ins = sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective"
                 ("_id", "version", "projectId", "name", "slug", "targetPercentage", "windowDays", "windowType", "sliType", "sloStatus", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Checkout SLO', $3, 99.9, 30, 'Rolling', 'Monitor Uptime', 'Healthy', NOW(), NOW())"#,
        )
        .bind(slo_id)
        .bind(project_id)
        .bind(format!("checkout-{}", slo_id.simple()))
        .execute(&pool)
        .await;
        assert!(slo_ins.is_ok(), "insert SLO failed: {slo_ins:?}");

        let user_ins = sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "slug", "email", "isEmailVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Owner User', $2, $3, true, NOW(), NOW())"#,
        )
        .bind(user_id)
        .bind(format!("slo-owner-{}", user_id.simple()))
        .bind(format!("slo-owner-{}@example.test", user_id.simple()))
        .execute(&pool)
        .await;
        assert!(user_ins.is_ok(), "insert User failed: {user_ins:?}");

        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'SLO Owners', $3, NOW(), NOW())"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("slo-team-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        let owner_ins = sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveOwnerUser"
                 ("_id", "version", "projectId", "serviceLevelObjectiveId", "userId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(slo_id)
        .bind(user_id)
        .execute(&pool)
        .await;
        assert!(owner_ins.is_ok(), "insert owner failed: {owner_ins:?}");

        let _ = send_slo_status_change_notification(&deps, &notice).await;
        let req_budget = SloFeedRequestBudget {
            sli_type: "Request Latency".to_string(),
            remaining_events: -12.0,
        };
        let req_notice = SloStatusChangeNotice {
            slo_name: "",
            request_budget: Some(&req_budget),
            ..notice
        };
        let _ = send_slo_status_change_notification(&deps, &req_notice).await;

        // Cleanup.
        let _ = sqlx::query(
            r#"DELETE FROM "ServiceLevelObjectiveOwnerUser" WHERE "serviceLevelObjectiveId" = $1"#,
        )
        .bind(slo_id)
        .execute(&pool)
        .await;
        let _ = sqlx::query(r#"DELETE FROM "TeamMember" WHERE "teamId" = $1"#)
            .bind(team_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Team" WHERE "_id" = $1"#)
            .bind(team_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "ServiceLevelObjective" WHERE "_id" = $1"#)
            .bind(slo_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
            .bind(user_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        Ok(())
    }
}
