use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

mod conditions;

pub use conditions::{does_condition_value_match, Condition, ConditionValue};
pub(crate) use conditions::{is_js_truthy, js_number};
pub use ou_model_hooks::workspace_conditions::ConditionType;

pub const NO_NOTIFICATION_REPEAT: u32 = 0;
pub const REPEAT_EVERY_MINUTES_OPTIONS: &[u32] = &[1, 2, 3, 5, 10, 15, 30];
pub const MAX_NOTIFICATION_REPEATS: u32 = 10;
pub const FALLBACK_CLAIM_KEY: &str = "__fallback__";
pub const ON_CALL_RULE_CLAIM_CACHE_NAMESPACE: &str = "on-call-rule-claims-in-flight";
pub const ON_CALL_RULE_CLAIM_CACHE_TTL_SECS: u64 = 6 * 60 * 60;
pub const ON_CALL_RULE_CLAIM_SETTLE_AFTER_SECS: i64 = 2 * 60;

pub const ON_CALL_PAGE_MERGE_UNNAMED_POLICY: &str = "another on-call policy";

/// Delivery channels a user notification rule may target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NotificationChannel {
    Email,
    Sms,
    Call,
    Push,
    WhatsApp,
    Telegram,
    Slack,
    MicrosoftTeams,
    Mattermost,
    Webhook,
    CustomChannel,
}

/// Rule trigger type for user notification rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UserNotificationEventType {
    IncidentCreated,
    AlertCreated,
    AlertEpisodeCreated,
    IncidentEpisodeCreated,
    Test,
}

/// A user's registered contact / notification method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserNotificationMethod {
    pub id: String,
    pub project_id: String,
    pub user_id: String,
    pub channel: NotificationChannel,
    pub is_verified: bool,
    pub added_by_admin: bool,
}

/// Policy knobs for evaluating user notification rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRuleEvaluationPolicy {
    pub allow_unverified_admin_added_phone: bool,
}

impl Default for UserRuleEvaluationPolicy {
    fn default() -> Self {
        Self {
            allow_unverified_admin_added_phone: true,
        }
    }
}

/// Check NULL-safe opt-out (`isOptOut != true OR isOptOut IS NULL`).
pub fn is_opted_out(is_opt_out: Option<bool>) -> bool {
    is_opt_out == Some(true)
}

/// Whether a person's rule goes for a page: those of exactly the page's severity, and all of
/// them when the page has none. A rule that names no severity goes for no page that has one.
/// Every pass over a person's rules asks this, so that none pages by a rule another left out.
pub fn is_rule_for_severity<T: PartialEq>(
    page_severity: Option<T>,
    rule_severity: Option<T>,
) -> bool {
    page_severity.is_none() || page_severity == rule_severity
}

/// Whether `repeat_every_minutes` is a supported repeat interval.
pub fn is_repeat_every_minutes(value: u32) -> bool {
    value == NO_NOTIFICATION_REPEAT || REPEAT_EVERY_MINUTES_OPTIONS.contains(&value)
}

/// Normalize an unknown repeat value to `0` (no repeat).
pub fn get_repeat_every_minutes(value: u32) -> u32 {
    if is_repeat_every_minutes(value) {
        value
    } else {
        NO_NOTIFICATION_REPEAT
    }
}

/// Claim key for repeat `n` of `rule_id`.
pub fn get_repeat_claim_key(rule_id: &str, repeat_number: u32) -> String {
    format!("{rule_id}:repeat:{repeat_number}")
}

/// Latest due repeat number (0 while none is due), capped at `MAX_NOTIFICATION_REPEATS`.
pub fn get_due_repeat_number(
    minutes_since_start: i64,
    notify_after_minutes: u32,
    repeat_every_minutes: u32,
) -> u32 {
    let interval = get_repeat_every_minutes(repeat_every_minutes);
    if interval == NO_NOTIFICATION_REPEAT {
        return 0;
    }
    let since_first = minutes_since_start - i64::from(notify_after_minutes);
    if since_first < 0 {
        return 0;
    }
    let repeats = (since_first / i64::from(interval)).min(i64::from(MAX_NOTIFICATION_REPEATS));
    u32::try_from(repeats).unwrap_or(MAX_NOTIFICATION_REPEATS)
}

/// Determine what execution of a rule is due right now:
/// - `None`: nothing due
/// - `Some(0)`: initial notification
/// - `Some(n)`: repeat `n` (coalesced to latest due repeat if multiple elapsed)
pub fn get_due_rule_execution(
    executed_claim_keys: &HashSet<String>,
    rule_id: &str,
    notify_after_minutes: u32,
    repeat_every_minutes: u32,
    minutes_since_start: i64,
    is_acknowledged: bool,
) -> Option<u32> {
    if is_acknowledged {
        return None;
    }
    if !executed_claim_keys.contains(rule_id) {
        return if i64::from(notify_after_minutes) <= minutes_since_start {
            Some(0)
        } else {
            None
        };
    }

    let repeat_number = get_due_repeat_number(
        minutes_since_start,
        notify_after_minutes,
        repeat_every_minutes,
    );
    if repeat_number == 0 {
        return None;
    }

    let key = get_repeat_claim_key(rule_id, repeat_number);
    if executed_claim_keys.contains(&key) {
        None
    } else {
        Some(repeat_number)
    }
}

/// Whether a rule has sent its initial delivery and (if repeating) its final repeat.
pub fn is_rule_fully_executed(
    executed_claim_keys: &HashSet<String>,
    rule_id: &str,
    repeat_every_minutes: u32,
) -> bool {
    if !executed_claim_keys.contains(rule_id) {
        return false;
    }
    if get_repeat_every_minutes(repeat_every_minutes) == NO_NOTIFICATION_REPEAT {
        return true;
    }
    executed_claim_keys.contains(&get_repeat_claim_key(rule_id, MAX_NOTIFICATION_REPEATS))
}

/// Minutes after log start at which `execution_number` was due.
pub fn get_rule_execution_due_after_minutes(
    notify_after_minutes: u32,
    repeat_every_minutes: u32,
    execution_number: u32,
) -> u32 {
    let repeats = execution_number.min(MAX_NOTIFICATION_REPEATS);
    notify_after_minutes
        .saturating_add(repeats.saturating_mul(get_repeat_every_minutes(repeat_every_minutes)))
}

/// Earliest missed repeat that `execution_number` stands in for when coalescing.
pub fn get_first_owed_rule_execution(
    executed_claim_keys: &HashSet<String>,
    rule_id: &str,
    execution_number: u32,
) -> u32 {
    let exec = execution_number.min(MAX_NOTIFICATION_REPEATS);
    if exec == 0 {
        return 0;
    }
    for repeat in (1..exec).rev() {
        if executed_claim_keys.contains(&get_repeat_claim_key(rule_id, repeat)) {
            return repeat + 1;
        }
    }
    1
}

/// Check whether a notification method is eligible for delivery under verification policy.
pub fn is_method_eligible_for_delivery(
    method: &UserNotificationMethod,
    policy: UserRuleEvaluationPolicy,
) -> bool {
    if method.is_verified {
        return true;
    }
    policy.allow_unverified_admin_added_phone
        && method.added_by_admin
        && matches!(
            method.channel,
            NotificationChannel::Sms | NotificationChannel::Call
        )
}

/// A claim whose notifications may not have been written, kept beside the page for whoever runs
/// its rules next.
///
/// It is kept as servers of the Node release keep it (`OnCallRuleClaims.toCacheValue`), with a
/// missing `owed` read as `false`: during an update either settles what the other kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallRuleClaimInFlight {
    pub claim_key: String,
    pub rule_id: String,
    #[serde(rename = "claimedAt")]
    pub claimed_at_ms: i64,
    #[serde(default)]
    pub owed: bool,
}

impl OnCallRuleClaimInFlight {
    /// The key under which the claim of the page `log_id` is kept.
    pub fn cache_key(log_id: Uuid) -> String {
        format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_id}")
    }

    /// Keeps the claim for the page `log_id`. A cache that is down keeps nothing: the claim then
    /// stands, as if its notifications had been written.
    pub async fn keep(&self, cache: &dyn CacheBackend, log_id: Uuid) {
        let kept = json!(self).to_string();
        let ttl = Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS);
        let _ = cache.set(&Self::cache_key(log_id), kept, ttl).await;
    }
}

/// On-call run metadata used for cross-policy page merging (`OnCallPageMerge`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnCallRunDescriptor {
    pub execution_log_id: String,
    pub policy_id: Option<String>,
    pub policy_name: Option<String>,
    pub page_again_number: u32,
    pub triggered_by_user_id: Option<String>,
    pub triggered_by_user_name: Option<String>,
    pub triggered_by_workflow_id: Option<String>,
    pub triggered_by_workflow_name: Option<String>,
    pub is_observer_page: bool,
    pub event_type: UserNotificationEventType,
}

impl OnCallRunDescriptor {
    pub fn is_test_page(&self) -> bool {
        self.event_type == UserNotificationEventType::Test
    }

    pub fn is_direct_page(&self) -> bool {
        self.policy_id.is_none()
    }

    /// Whether a person sent this page from a chat (Node's `isOnCallPersonPage`): a direct
    /// page started by a person with no workflow behind it. A workflow's direct page
    /// records who ran the workflow too, and is the workflow's page.
    pub fn is_person_page(&self) -> bool {
        self.is_direct_page()
            && self.triggered_by_user_id.is_some()
            && self.triggered_by_workflow_id.is_none()
    }

    /// Whether a person started this policy by hand (Node's `isOnCallPolicyStartedByHand`):
    /// a policy run started by a person with no workflow behind it, that is not a page
    /// again, an observer's page or a test page.
    pub fn is_started_by_hand(&self) -> bool {
        !self.is_direct_page()
            && self.triggered_by_user_id.is_some()
            && self.triggered_by_workflow_id.is_none()
            && self.page_again_number == 0
            && !self.is_observer_page
            && !self.is_test_page()
    }

    pub fn is_ended_only_by_answer(&self) -> bool {
        self.page_again_number > 0
            || self.is_started_by_hand()
            || self.is_person_page()
            || self.is_observer_page
    }
}

/// Kind of page that another page is merged into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallPageCoverKind {
    Policy,
    PersonPage,
    WorkflowPage,
}

/// Naming descriptor for a covering page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnCallPageCoverName {
    pub kind: OnCallPageCoverKind,
    pub name: Option<String>,
}

/// Lifecycle status of a user on-call page (`UserNotificationExecutionStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserOnCallPageStatus {
    Scheduled,
    Started,
    Executing,
    Completed,
    Acknowledged,
    #[serde(rename = "Passed On")]
    PassedOn,
    Escalated,
    Error,
    #[serde(rename = "Already Paged")]
    AlreadyPaged,
}

impl UserOnCallPageStatus {
    /// Wire/database string stored in `UserOnCallLog.userNotificationExecutionStatus`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "Scheduled",
            Self::Started => "Started",
            Self::Executing => "Executing",
            Self::Completed => "Completed",
            Self::Acknowledged => "Acknowledged",
            Self::PassedOn => "Passed On",
            Self::Escalated => "Escalated",
            Self::Error => "Error",
            Self::AlreadyPaged => "Already Paged",
        }
    }
}

/// Lifecycle status of the owning policy execution run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolicyRunStatus {
    Scheduled,
    Started,
    Executing,
    Completed,
    Acknowledged,
    Error,
}

/// Candidate user page used to determine whether another run already covers this user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserOnCallPageRecord {
    pub user_on_call_log_id: String,
    pub user_id: String,
    pub record_key: String,
    pub status: UserOnCallPageStatus,
    pub run_status: PolicyRunStatus,
    pub created_at: DateTime<Utc>,
    pub acknowledged_at: Option<DateTime<Utc>>,
    pub run: OnCallRunDescriptor,
    pub executed_claims: HashMap<String, i64>,
}

/// Resulting cover page when merging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnCallPageCover {
    pub user_on_call_log_id: String,
    pub execution_log_id: String,
    pub by: OnCallPageCoverName,
    pub message: String,
}

/// Standing of a covering page when checked by the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallMergedPageStanding {
    Waits,
    Answered,
    TakesOver,
}

/// Result of reading a covering page for a merged page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnCallMergedPageReading {
    pub standing: OnCallMergedPageStanding,
    pub acknowledged_at: Option<DateTime<Utc>>,
    pub claims_to_import: HashMap<String, i64>,
    pub take_over_message: Option<String>,
}

pub fn is_on_call_page_mergeable(run: &OnCallRunDescriptor) -> bool {
    !run.is_test_page() && !run.is_ended_only_by_answer()
}

pub fn is_on_call_page_a_cover(run: &OnCallRunDescriptor) -> bool {
    !run.is_test_page() && !run.is_observer_page
}

pub fn get_on_call_page_cover_name(run: &OnCallRunDescriptor) -> OnCallPageCoverName {
    if !run.is_direct_page() {
        return OnCallPageCoverName {
            kind: OnCallPageCoverKind::Policy,
            name: run
                .policy_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        };
    }
    if run.is_person_page() {
        return OnCallPageCoverName {
            kind: OnCallPageCoverKind::PersonPage,
            name: run
                .triggered_by_user_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        };
    }
    OnCallPageCoverName {
        kind: OnCallPageCoverKind::WorkflowPage,
        name: run
            .triggered_by_workflow_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }
}

pub fn get_on_call_page_merged_line(cover: &OnCallPageCoverName) -> String {
    let name = cover.name.as_deref().map(str::trim).unwrap_or("");
    if !name.is_empty() && cover.kind == OnCallPageCoverKind::PersonPage {
        return format!("Already paged directly about this by {name}, so not paged again.");
    }
    if !name.is_empty() && cover.kind == OnCallPageCoverKind::WorkflowPage {
        return format!(
            "Already paged about this through the workflow {name}, so not paged again."
        );
    }
    let policy_name = if cover.kind == OnCallPageCoverKind::Policy && !name.is_empty() {
        name
    } else {
        ON_CALL_PAGE_MERGE_UNNAMED_POLICY
    };
    format!("Already paged about this by {policy_name}, so not paged again.")
}

pub fn get_on_call_page_merge_taken_over_message(
    cover_name: Option<&str>,
    is_direct_page: bool,
) -> String {
    let label = cover_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ON_CALL_PAGE_MERGE_UNNAMED_POLICY);
    if is_direct_page {
        format!("Their page from {label} is over, so they are paged directly now.")
    } else {
        format!("Their page from {label} is over, so this policy pages them now.")
    }
}

/// Whether a person's page is open (Node's `OnCallPageMerge.isOpen`): not answered, and
/// its notifications still going out, or all sent while its run is still paging.
fn is_page_open(page: &UserOnCallPageRecord) -> bool {
    let sending = matches!(
        page.status,
        UserOnCallPageStatus::Scheduled
            | UserOnCallPageStatus::Started
            | UserOnCallPageStatus::Executing
    );
    let run_paging = matches!(
        page.run_status,
        PolicyRunStatus::Scheduled | PolicyRunStatus::Started | PolicyRunStatus::Executing
    );
    page.acknowledged_at.is_none()
        && (sending || (page.status == UserOnCallPageStatus::Completed && run_paging))
}

/// Find the earliest open cover page from another run about the same record & event type
/// (Node's `OnCallPageMerge.findCovers`, for one person).
pub fn find_cover_page(
    incoming_run: &OnCallRunDescriptor,
    user_id: &str,
    record_key: &str,
    existing_pages: &[UserOnCallPageRecord],
) -> Option<OnCallPageCover> {
    if !is_on_call_page_mergeable(incoming_run) {
        return None;
    }

    // Another run's page about the same record: Node compares user and run ids lower-cased.
    let mut candidates: Vec<&UserOnCallPageRecord> = existing_pages
        .iter()
        .filter(|page| {
            page.user_id.eq_ignore_ascii_case(user_id)
                && page.record_key == record_key
                && !page
                    .run
                    .execution_log_id
                    .eq_ignore_ascii_case(&incoming_run.execution_log_id)
                && page.run.event_type == incoming_run.event_type
                && is_on_call_page_a_cover(&page.run)
                && is_page_open(page)
        })
        .filter(|page| {
            let cover = get_on_call_page_cover_name(&page.run);
            // Direct pages must name who started them to serve as a cover.
            !page.run.is_direct_page() || cover.name.is_some()
        })
        .collect();

    candidates.sort_by_key(|p| p.created_at);
    let best = candidates.first()?;
    let by = get_on_call_page_cover_name(&best.run);
    let message = get_on_call_page_merged_line(&by);
    Some(OnCallPageCover {
        user_on_call_log_id: best.user_on_call_log_id.clone(),
        execution_log_id: best.run.execution_log_id.clone(),
        by,
        message,
    })
}

/// Evaluate the standing of a covering page and decide whether a merged page waits,
/// acknowledges alongside it, or takes over paging.
pub fn evaluate_merged_page_standing(
    cover_page: Option<&UserOnCallPageRecord>,
    merged_page_is_direct: bool,
) -> OnCallMergedPageReading {
    let Some(cover) = cover_page else {
        return OnCallMergedPageReading {
            standing: OnCallMergedPageStanding::TakesOver,
            acknowledged_at: None,
            claims_to_import: HashMap::new(),
            take_over_message: Some(get_on_call_page_merge_taken_over_message(
                None,
                merged_page_is_direct,
            )),
        };
    };

    if cover.acknowledged_at.is_some() || cover.status == UserOnCallPageStatus::Acknowledged {
        return OnCallMergedPageReading {
            standing: OnCallMergedPageStanding::Answered,
            acknowledged_at: cover.acknowledged_at,
            claims_to_import: HashMap::new(),
            take_over_message: None,
        };
    }

    if is_page_open(cover) {
        return OnCallMergedPageReading {
            standing: OnCallMergedPageStanding::Waits,
            acknowledged_at: None,
            claims_to_import: HashMap::new(),
            take_over_message: None,
        };
    }

    let cover_name = get_on_call_page_cover_name(&cover.run);
    // When the cover PAGE failed, import NO claims so every rule goes out fresh. A page
    // that sent its notifications counts them as sent even when its run failed later
    // (Node's `OnCallPageMerge.readMergedPage`), so nobody is paged twice for them.
    let claims_to_import = if cover.status == UserOnCallPageStatus::Error {
        HashMap::new()
    } else {
        cover.executed_claims.clone()
    };

    OnCallMergedPageReading {
        standing: OnCallMergedPageStanding::TakesOver,
        acknowledged_at: None,
        claims_to_import,
        take_over_message: Some(get_on_call_page_merge_taken_over_message(
            cover_name.name.as_deref(),
            merged_page_is_direct,
        )),
    }
}

/// The chats a person can be paged in through their project's connection to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkspacePlatform {
    Slack,
    MicrosoftTeams,
    Mattermost,
}

/// Project & server settings governing Node's `UserNotificationRuleService.chooseFallbackChannels`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackChannelPolicy {
    /// Server-wide switch (`GlobalConfig.pushNotificationsTurnedOff`): skips Push when `true`.
    pub push_notifications_turned_off: bool,
    /// Workspaces whose project connection is currently broken (Slack/Teams/Mattermost skipped).
    pub not_working_workspaces: HashSet<WorkspacePlatform>,
    /// `Project.enableSmsNotifications`.
    pub enable_sms_notifications: bool,
    /// `Project.enableCallNotifications`.
    pub enable_call_notifications: bool,
    /// `Project.enableWhatsAppNotifications`.
    pub enable_whatsapp_notifications: bool,
    /// `Project.enableTelegramNotifications`.
    pub enable_telegram_notifications: bool,
}

impl Default for FallbackChannelPolicy {
    fn default() -> Self {
        Self {
            push_notifications_turned_off: false,
            not_working_workspaces: HashSet::new(),
            enable_sms_notifications: true,
            enable_call_notifications: true,
            enable_whatsapp_notifications: true,
            enable_telegram_notifications: true,
        }
    }
}

/// Chooses fallback methods for a responder with no matching notification rule, of `methods` in
/// the order they were added:
///
/// 1. Every free method they have, as which of two phones they carry is not known:
///    - each push device (unless `push_notifications_turned_off`),
///    - each email address,
///    - each Slack, Microsoft Teams and Mattermost account (while its workspace is working),
///    - every eligible custom channel.
/// 2. With none of those, a single paid method, on the first channel the project has on:
///    `Sms` -> `Call` -> `WhatsApp` -> `Telegram`. Of several on that channel it is the one added
///    last: a verified one, else a phone an administrator added when
///    `eval_policy.allow_unverified_admin_added_phone`.
/// 3. Otherwise, a single `Webhook` method.
/// 4. Never the user's unconfigured account email.
pub fn choose_fallback_methods(
    project_id: &str,
    user_id: &str,
    methods: &[UserNotificationMethod],
    eval_policy: UserRuleEvaluationPolicy,
    fallback_policy: &FallbackChannelPolicy,
) -> Vec<UserNotificationMethod> {
    let theirs: Vec<&UserNotificationMethod> = methods
        .iter()
        .filter(|m| m.project_id == project_id && m.user_id == user_id)
        .collect();
    let verified = |channel: NotificationChannel| {
        let of_channel = theirs.iter().copied().filter(move |m| m.channel == channel);
        of_channel.filter(|m| m.is_verified)
    };
    let is_working =
        |platform: WorkspacePlatform| !fallback_policy.not_working_workspaces.contains(&platform);
    let free = [
        (
            NotificationChannel::Push,
            !fallback_policy.push_notifications_turned_off,
        ),
        (NotificationChannel::Email, true),
        (
            NotificationChannel::Slack,
            is_working(WorkspacePlatform::Slack),
        ),
        (
            NotificationChannel::MicrosoftTeams,
            is_working(WorkspacePlatform::MicrosoftTeams),
        ),
        (
            NotificationChannel::Mattermost,
            is_working(WorkspacePlatform::Mattermost),
        ),
    ];
    let mut chosen: Vec<&UserNotificationMethod> = free
        .into_iter()
        .filter(|(_, is_on)| *is_on)
        .flat_map(|(channel, _)| verified(channel))
        .collect();
    chosen.extend(theirs.iter().copied().filter(|m| {
        m.channel == NotificationChannel::CustomChannel
            && is_method_eligible_for_delivery(m, eval_policy)
    }));

    if chosen.is_empty() {
        let phone = |channel: NotificationChannel| {
            verified(channel).next_back().or_else(|| {
                theirs.iter().copied().rfind(|m| {
                    eval_policy.allow_unverified_admin_added_phone
                        && m.channel == channel
                        && is_method_eligible_for_delivery(m, eval_policy)
                })
            })
        };
        let one = [
            (
                fallback_policy.enable_sms_notifications,
                phone(NotificationChannel::Sms),
            ),
            (
                fallback_policy.enable_call_notifications,
                phone(NotificationChannel::Call),
            ),
            (
                fallback_policy.enable_whatsapp_notifications,
                verified(NotificationChannel::WhatsApp).next_back(),
            ),
            (
                fallback_policy.enable_telegram_notifications,
                verified(NotificationChannel::Telegram).next_back(),
            ),
            (true, verified(NotificationChannel::Webhook).next_back()),
        ];
        let first = one
            .into_iter()
            .find_map(|(is_on, method)| method.filter(|_| is_on));
        chosen.extend(first);
    }
    chosen.into_iter().cloned().collect()
}
