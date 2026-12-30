//! What an SLO's evaluation tells people away from its page: the Slack, Microsoft Teams and
//! Mattermost channels of the project's Service Level Objective rules
//! (`SloWorkspaceNotifications`, `SloStatusPosts`), and the SLO's owners when it becomes
//! At Risk or its budget is exhausted (`sendStatusChangeNotification` of `Slo:EvaluateSlos`).
//!
//! What a status tells is owed with the status itself ([`ou_db_pg::owed_notices`]) and told by
//! jobs of its own, as long as the SLO has the status. A policy change is posted by the evaluation:
//! a workspace that fails is logged, and the evaluation goes on.

use crate::slo_feed::{
    format_js_number, format_request_budget, js_round, SloFeedRequestBudget, AT_RISK,
    BUDGET_EXHAUSTED, HEALTHY, MISCONFIGURED, PAUSED, WAITING,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::workspace_messaging::{
    SloChanges, WorkspaceEventType, WorkspaceMessage, WorkspaceRecord, BECAME_AT_RISK,
    BUDGET_EXHAUSTED_CHANGE, DEPLOYMENTS_ALLOWED, DEPLOYMENTS_FROZEN, ENTERED_MORE_SEVERE_TIER,
    HEALTHY_AGAIN, LEFT_EVERY_TIER, RECOVERED_TO_LESS_SEVERE_TIER,
};
use ou_markdown::MarkdownText;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_workers::catalog::{DomainExecutorRegistry, JobDomain};
use ou_workers::cron::HandlerError;
use ou_workers::executors::owner_notifications::resolve_resource_owners;
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{register_notice, Notice, Telling, CHANNELS};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_SLO_OWNER_STATUS_CHANGE,
};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Where what the channels last heard of each SLO's status is kept.
pub const SLO_STATUS_POSTS_CACHE_NAMESPACE: &str = "slo-status-posts";
/// How long it is kept: 30 days, long past any interval.
pub const SLO_STATUS_POSTS_CACHE_SECONDS: u64 = 30 * 24 * 60 * 60;
/// The channels hear of an SLO's status at most once in this many minutes, but for an
/// exhausted budget (`SLO_STATUS_POST_MIN_INTERVAL_MINUTES`).
pub const SLO_STATUS_POST_MIN_INTERVAL_MINUTES: i64 = 60;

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

/// After an evaluation that measured the SLO: the message to the rules that pick status changes,
/// when there is one to say now - this evaluation's transition, or one held back for the
/// interval - in the words `build_markdown` gives for the status it is said against
/// (`SloWorkspaceNotifications.postStatusChange`). It is one message however often it is owed,
/// until the channels heard it.
pub async fn slo_status_message<F>(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    previous_status: Option<&str>,
    new_status: &str,
    now: DateTime<Utc>,
    build_markdown: F,
) -> Option<OwedNotice>
where
    F: FnOnce(Option<&str>) -> MarkdownText,
{
    let last_post = match deps.cache.get(&status_posts_key(slo_id)).await {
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
    let message = SloStatusMessage {
        project_id,
        slo_id,
        status: new_status.to_string(),
        change: decision.change.to_string(),
        markdown: build_markdown(decision.from.as_deref())
            .as_str()
            .to_string(),
    };
    let heard_at = last_post.map_or(now, |post| post.posted_at);
    Some(message.owed(format!(
        "slo-channels:{slo_id}:{new_status}:{}",
        heard_at.timestamp_millis()
    )))
}

/// A status of an SLO that the project's channels are to hear of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloStatusMessage {
    project_id: Uuid,
    slo_id: Uuid,
    status: String,
    /// The change (`SloStatusChange`), as the rules pick it.
    change: String,
    markdown: String,
}

#[async_trait]
impl Notice for SloStatusMessage {
    const JOB: &'static str = "Slo:PostStatusInChannels";
    const DOMAIN: JobDomain = JobDomain::Slo;

    /// Posts it, and remembers what the channels heard.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let slo_id = self.slo_id;
        if !is_status_still(&deps.pool, slo_id, &self.status).await? {
            return Ok(());
        }
        let changes = SloChanges {
            policy_changes: Vec::new(),
            status_change: Some(self.change.clone()),
        };
        let record = slo_record(self.project_id, slo_id, changes);
        let message = WorkspaceMessage::new(record, self.markdown.as_str());
        let messaging = Arc::clone(&deps.workspace_messaging);
        let post = async move {
            messaging.post_message(&message).await;
            Ok(())
        };
        if !telling.tell(CHANNELS, post).await {
            return Ok(());
        }
        let heard = json!({ "status": self.status, "postedAt": Utc::now().to_rfc3339() });
        let kept_for = Duration::from_secs(SLO_STATUS_POSTS_CACHE_SECONDS);
        let key = status_posts_key(slo_id);
        if let Err(err) = deps.cache.set(&key, heard.to_string(), kept_for).await {
            tracing::error!(
                slo_id = %slo_id,
                project_id = %self.project_id,
                "SloWorkspaceNotifications: could not remember the status of SLO {slo_id} the channels were told: {err}"
            );
        }
        Ok(())
    }
}

/// Whether the SLO is still evaluated, and `status` is still its status.
async fn is_status_still(pool: &PgPool, slo_id: Uuid, status: &str) -> Result<bool, HandlerError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "ServiceLevelObjective"
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "isEnabled" AND NOT "isArchived"
                 AND "sloStatus" = $2
           )"#,
    )
    .bind(slo_id)
    .bind(status)
    .fetch_one(pool)
    .await
    .map_err(failed)
}

/// Registers the jobs that tell people of an SLO's status.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<SloStatusMessage>(registry, deps);
    register_notice::<SloStatusChangeNotice>(registry, deps);
}

/// `roundToTwoDecimals`, as JavaScript prints the result.
fn two_decimals(value: f64) -> String {
    format_js_number(js_round(value * 100.0) / 100.0)
}

/// What the owners are told of an SLO that became At Risk or exhausted its budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloStatusChangeNotice {
    /// The SLO's project.
    pub project_id: Uuid,
    /// The SLO.
    pub slo_id: Uuid,
    /// Its name.
    pub slo_name: String,
    /// Its status now.
    pub new_status: String,
    /// Its SLI.
    pub sli_percentage: f64,
    /// Its target.
    pub target_percentage: f64,
    /// The budget left, in percent.
    pub error_budget_remaining_percentage: f64,
    /// The budget left, in seconds (a time-based SLI).
    pub error_budget_remaining_seconds: f64,
    /// A request SLO's budget, said in requests.
    pub request_budget: Option<SloFeedRequestBudget>,
    /// The SLO's page.
    pub slo_view_link: String,
}

impl SloStatusChangeNotice {
    /// The notice of what became so at `now`. While one of the same status waits, that one is
    /// the notice.
    pub fn owed_at(&self, now: DateTime<Utc>) -> OwedNotice {
        let of_status = format!("slo-owners:{}:{}", self.slo_id, self.new_status);
        let name = format!("{of_status}:{}", now.timestamp_millis());
        self.owed(name).unless_owed(of_status)
    }

    /// What `user_id` is told, by every channel they chose for the event, as Node's
    /// `sendStatusChangeNotification` says it: an email, a text, a call and a push, no WhatsApp
    /// (no approved template). `is_project_owner`: they are told as one of the project's owners,
    /// the SLO having none of its own.
    fn request(
        &self,
        user_id: Uuid,
        is_project_owner: bool,
        project_name: &str,
    ) -> SendUserNotificationRequest {
        let slo_name = if self.slo_name.is_empty() {
            "SLO"
        } else {
            &self.slo_name
        };
        let new_status = &self.new_status;
        let subject = format!("[SLO {new_status}] {slo_name}");
        let budget_percentage = two_decimals(self.error_budget_remaining_percentage);
        // The budget left in the SLI's own words: "12.5 minutes", or "1,234 failed requests"
        // ("-12 slow requests" once spent).
        let request_budget_text = self.request_budget.as_ref().map(|budget| {
            let sign = if js_round(budget.remaining_events) < 0.0 {
                "-"
            } else {
                ""
            };
            format!("{sign}{}", format_request_budget(budget))
        });
        let budget_minutes = two_decimals(self.error_budget_remaining_seconds / 60.0);
        let budget_left_text = request_budget_text
            .clone()
            .unwrap_or_else(|| format!("{budget_minutes} minutes"));
        let (budget_left, budget_left_name) = match request_budget_text {
            Some(requests) => (requests, "errorBudgetRemainingRequests"),
            None => (budget_minutes, "errorBudgetRemainingMinutes"),
        };
        let is_owner = (!is_project_owner).then(|| ("isOwner", "true".to_string()));
        let vars: Map<String, Value> = [
            ("sloName", slo_name.to_string()),
            ("projectName", project_name.to_string()),
            ("sloStatus", new_status.clone()),
            ("targetPercentage", two_decimals(self.target_percentage)),
            ("currentSliPercentage", two_decimals(self.sli_percentage)),
            ("errorBudgetRemainingPercentage", budget_percentage.clone()),
            (budget_left_name, budget_left),
            ("sloViewLink", self.slo_view_link.clone()),
            ("subject", subject.clone()),
        ]
        .into_iter()
        .chain(is_owner)
        .map(|(name, value)| (name.to_string(), Value::String(value)))
        .collect();
        let news = format!(
            "SLO {new_status}: \"{slo_name}\" in {project_name}. Error budget remaining: {budget_percentage}% ({budget_left_text}). View: {}",
            self.slo_view_link
        );
        SendUserNotificationRequest {
            project_id: self.project_id,
            user_id,
            event_type: EVENT_SLO_OWNER_STATUS_CHANGE.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some("SloOwnerStatusChanged.hbs".to_string()),
                vars,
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
            push_url: Some(self.slo_view_link.clone()),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(self.project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        }
    }
}

#[async_trait]
impl Notice for SloStatusChangeNotice {
    const JOB: &'static str = "Slo:TellOwnersOfStatus";
    const DOMAIN: JobDomain = JobDomain::Slo;

    /// Tells the SLO's owners - or, when it has none, the project's owners - while the SLO has
    /// the status, and notes when they were told.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        if !is_status_still(&deps.pool, self.slo_id, &self.new_status).await? {
            return Ok(());
        }
        let (owners, are_project_owners) = resolve_resource_owners(
            &deps.pool,
            self.project_id,
            "ServiceLevelObjectiveOwnerUser",
            "ServiceLevelObjectiveOwnerTeam",
            "serviceLevelObjectiveId",
            self.slo_id,
            true,
        )
        .await
        .map_err(failed)?;
        let project_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?
        .flatten();
        let project_name = project_name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "OneUptime".to_string());
        let service = UserNotificationService::from_executor_deps(deps);
        let requests = owners
            .into_iter()
            .map(|user_id| self.request(user_id, are_project_owners, &project_name))
            .collect();
        telling.tell_people(&service, requests, true).await;
        if telling.has_told_somebody().await? {
            stamp_status_notification(&deps.pool, self.slo_id).await?;
        }
        Ok(())
    }
}

/// Notes that the owners of an SLO were told of its status now: how long they are left alone while
/// it goes back and forth counts from here.
async fn stamp_status_notification(pool: &PgPool, slo_id: Uuid) -> Result<(), HandlerError> {
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective" SET "statusChangeNotificationSentAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_db_pg::writes_with_record::WritesWithRecord;
    use ou_db_pg::DbError;
    use ou_notifications::test_mail::TestMail;
    use ou_workers::testing::{run_owed_notices, seed, seed_project};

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

    /// The project Acme, which Ada and Ben own, with an SLO of Ada's whose status is `status`.
    struct World {
        _db: ou_testkit::TestPgDatabase,
        pool: PgPool,
        deps: ExecutorDeps,
        mail: TestMail,
        project_id: Uuid,
        ben: Uuid,
        slo_id: Uuid,
    }

    impl World {
        async fn new(status: &str) -> Result<Option<Self>, Box<dyn std::error::Error>> {
            let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
                return Ok(None);
            };
            let service = Arc::new(ou_db_pg::PgService::new(
                Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
                ou_db_pg::PgServiceConfig::default(),
            ));
            let mail = TestMail::default();
            let mail_service = mail.service(Arc::clone(&service));
            let cache = Arc::new(ou_cache::LocalCacheBackend::new(64));
            let deps =
                ExecutorDeps::new(pool.clone(), service, cache).with_mail_service(mail_service);
            let (project_id, owners) = seed_project(&pool, &["ada", "ben"]).await?;
            let slo = json!({ "name": "Checkout", "sloStatus": status });
            let slo_id = seed(&pool, project_id, "ServiceLevelObjective", slo).await?;
            let owner = json!({ "serviceLevelObjectiveId": slo_id, "userId": owners[0] });
            seed(&pool, project_id, "ServiceLevelObjectiveOwnerUser", owner).await?;
            Ok(Some(Self {
                _db: db,
                pool,
                deps,
                mail,
                project_id,
                ben: owners[1],
                slo_id,
            }))
        }

        fn notice(&self, status: &str) -> SloStatusChangeNotice {
            SloStatusChangeNotice {
                project_id: self.project_id,
                slo_id: self.slo_id,
                slo_name: "Checkout".to_string(),
                new_status: status.to_string(),
                sli_percentage: 98.5,
                target_percentage: 99.9,
                error_budget_remaining_percentage: 12.0,
                error_budget_remaining_seconds: 750.0,
                request_budget: None,
                slo_view_link: "https://oneuptime.example.com/slo".to_string(),
            }
        }

        /// Has the SLO move to `status`, as the evaluation writes it, with what is owed for it.
        async fn move_to(&self, status: &str, owed: OwedNotice) -> Result<(), DbError> {
            let columns = [("sloStatus", json!(status))];
            let owed: Vec<Arc<dyn WritesWithRecord>> = vec![Arc::new(owed)];
            let service = &self.deps.service;
            let written = service
                .write_columns_with("ServiceLevelObjective", self.slo_id, columns, owed)
                .await?;
            assert!(written);
            Ok(())
        }

        /// What the notices that are owed now failed with.
        async fn tell(&self) -> Result<Vec<String>, String> {
            let mut registry = DomainExecutorRegistry::ported_only();
            register_executors(&mut registry, &self.deps);
            run_owed_notices(&registry, &self.pool).await
        }

        /// Whom the move to `status` is told to, and the email each of them gets.
        async fn emails_of(
            &self,
            status: &str,
        ) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
            let before = self.mail.taken().len();
            let owed = self.notice(status).owed_at(Utc::now());
            self.move_to(status, owed).await?;
            assert_eq!(self.tell().await?, Vec::<String>::new());
            let to = self.mail.taken().into_iter().map(|(to, _)| to);
            let mut emails: Vec<(String, String)> =
                to.zip(self.mail.bodies()).skip(before).collect();
            emails.sort();
            Ok(emails)
        }

        async fn told_at(&self) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
            let told = r#"SELECT "statusChangeNotificationSentAt" FROM "ServiceLevelObjective"
                          WHERE "_id" = $1"#;
            let told = sqlx::query_scalar(told).bind(self.slo_id);
            told.fetch_one(&self.pool).await
        }
    }

    #[tokio::test]
    async fn owners_who_could_not_be_told_of_a_status_are_told_by_the_next_run(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let world = ou_testkit::or_skip!(World::new(HEALTHY).await?);
        let notice = world.notice(AT_RISK);
        world.move_to(AT_RISK, notice.owed_at(Utc::now())).await?;

        world.mail.refuse(1);
        assert_eq!(world.tell().await?.len(), 1);
        assert!(world.mail.taken().is_empty());
        assert_eq!(world.told_at().await?, None);

        // While that one waits, the same status is not owed a second time.
        let again = notice.owed_at(Utc::now() + ChronoDuration::minutes(5));
        again.write_down(&world.pool).await?;
        assert!(world.tell().await?.is_empty());
        let told = [("ada@example.com", "[SLO At Risk] Checkout")]
            .map(|(to, subject)| (to.to_string(), subject.to_string()));
        assert_eq!(world.mail.taken(), told);
        assert!(world.told_at().await?.is_some());

        assert!(world.tell().await?.is_empty());
        assert_eq!(world.mail.taken().len(), 1);
        Ok(())
    }

    /// Owners of an SLO read that they are, and a project's owners that it has none. Each email
    /// names the two statuses that they hear of, and does not promise word of a recovery.
    #[tokio::test]
    async fn an_email_says_why_its_reader_gets_it_and_what_they_hear_of_next(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let world = ou_testkit::or_skip!(World::new(HEALTHY).await?);
        let (pool, project) = (&world.pool, world.project_id);
        let own_it = "because you are the owner of this resource";
        let has_none = "because no owners have been added to this resource";

        let by_name = world.emails_of(AT_RISK).await?;

        // Its owner is a team of Ben's.
        let taken_off = sqlx::query(r#"DELETE FROM "ServiceLevelObjectiveOwnerUser""#);
        taken_off.execute(pool).await?;
        let team: Uuid =
            sqlx::query_scalar(r#"SELECT "teamId" FROM "TeamMember" WHERE "userId" = $1"#)
                .bind(world.ben)
                .fetch_one(pool)
                .await?;
        let owner = json!({ "serviceLevelObjectiveId": world.slo_id, "teamId": team });
        seed(pool, project, "ServiceLevelObjectiveOwnerTeam", owner).await?;
        let by_team = world.emails_of(BUDGET_EXHAUSTED).await?;

        let taken_off = sqlx::query(r#"DELETE FROM "ServiceLevelObjectiveOwnerTeam""#);
        taken_off.execute(pool).await?;
        let of_nobody = world.emails_of(AT_RISK).await?;

        let (ada, ben) = ("ada@example.com", "ben@example.com");
        for (emails, readers, why, not) in [
            (by_name, vec![ada], own_it, has_none),
            (by_team, vec![ben], own_it, has_none),
            (of_nobody, vec![ada, ben], has_none, own_it),
        ] {
            let to: Vec<&str> = emails.iter().map(|(to, _)| to.as_str()).collect();
            assert_eq!(to, readers);
            for (to, html) in &emails {
                assert!(html.contains(why), "{to}: {html}");
                assert!(!html.contains(not), "{to}: {html}");
                let hears_of =
                    "when this SLO becomes At Risk and when its error budget is exhausted";
                assert!(html.contains(hears_of), "{to}: {html}");
                assert!(!html.contains("when the status of this SLO changes"));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_owner_whose_email_is_not_answered_holds_up_no_other_and_is_told_all_the_same(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let world = ou_testkit::or_skip!(World::new(HEALTHY).await?);
        let ben = json!({ "serviceLevelObjectiveId": world.slo_id, "userId": world.ben });
        let owners = "ServiceLevelObjectiveOwnerUser";
        seed(&world.pool, world.project_id, owners, ben).await?;
        let notice = world.notice(AT_RISK).owed_at(Utc::now());
        world.move_to(AT_RISK, notice).await?;

        world.mail.hold("ada@example.com");
        let ben_has_it = async {
            while world.mail.taken().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            ended = world.tell() => return Err(format!("the run ended: {ended:?}").into()),
            () = ben_has_it => {}
        }
        assert_eq!(world.mail.taken()[0].0, "ben@example.com");

        // The run was cut off. Ada's email goes on, and the next run tells nobody twice.
        world.mail.answer();
        ou_workers::notices_on_their_way::finish().await;
        assert_eq!(world.mail.taken()[1].0, "ada@example.com");
        assert!(world.tell().await?.is_empty());
        assert_eq!(world.mail.taken().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn owners_are_not_told_of_a_status_that_the_slo_has_no_longer(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let world = ou_testkit::or_skip!(World::new(HEALTHY).await?);
        let notice = world.notice(AT_RISK).owed_at(Utc::now());
        world.move_to(AT_RISK, notice).await?;
        world.mail.refuse(1);
        assert_eq!(world.tell().await?.len(), 1);

        sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "sloStatus" = 'Healthy'"#)
            .execute(&world.pool)
            .await?;
        assert!(world.tell().await?.is_empty());
        assert!(world.mail.taken().is_empty());
        assert_eq!(world.told_at().await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn the_channels_hear_of_a_status_once_and_of_the_next_after_the_interval(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let world = ou_testkit::or_skip!(World::new(HEALTHY).await?);
        let message = async |from: &'static str, to: &'static str, now: DateTime<Utc>| {
            let words = move |heard: Option<&str>| {
                assert_eq!(heard, Some(from));
                ou_markdown::FeedMarkdown::template(&["The status changed"], &[])
            };
            let (project, slo) = (world.project_id, world.slo_id);
            slo_status_message(&world.deps, project, slo, Some(from), to, now, words).await
        };
        let now = Utc::now();
        let at_risk = message(HEALTHY, AT_RISK, now).await;
        let at_risk = at_risk.ok_or("the channels hear that it is at risk")?;
        world.move_to(AT_RISK, at_risk).await?;
        assert!(world.tell().await?.is_empty());

        // Said already; and healthy again waits for the interval, an exhausted budget does not.
        assert_eq!(message(AT_RISK, AT_RISK, now).await, None);
        let soon = now + ChronoDuration::minutes(10);
        assert_eq!(message(AT_RISK, HEALTHY, soon).await, None);
        assert!(message(AT_RISK, BUDGET_EXHAUSTED, soon).await.is_some());

        // It is one message until the channels heard it, whichever evaluation finds it.
        let later = now + ChronoDuration::minutes(61);
        let healthy = message(AT_RISK, HEALTHY, later).await;
        let next = message(AT_RISK, HEALTHY, later + ChronoDuration::minutes(5)).await;
        assert!(healthy.is_some());
        assert_eq!(healthy, next);
        Ok(())
    }

    #[test]
    fn a_request_budget_is_said_in_requests() {
        let notice = SloStatusChangeNotice {
            project_id: Uuid::nil(),
            slo_id: Uuid::nil(),
            slo_name: String::new(),
            new_status: BUDGET_EXHAUSTED.to_string(),
            sli_percentage: 98.5,
            target_percentage: 99.9,
            error_budget_remaining_percentage: -5.0,
            error_budget_remaining_seconds: -120.0,
            request_budget: Some(SloFeedRequestBudget {
                sli_type: "Request Latency".to_string(),
                remaining_events: -12.0,
            }),
            slo_view_link: "https://oneuptime.example.com/slo".to_string(),
        };
        let request = notice.request(Uuid::nil(), false, "Acme");
        let vars = &request.email_envelope.vars;
        assert_eq!(vars["sloName"], "SLO");
        assert_eq!(vars["errorBudgetRemainingRequests"], "-12 slow requests");
        assert!(!vars.contains_key("errorBudgetRemainingMinutes"));
        assert!(request.sms_message.contains("-5% (-12 slow requests)"));
    }
}
