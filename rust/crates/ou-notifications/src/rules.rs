use crate::tzif;
use chrono::{DateTime, Datelike, NaiveDateTime, SecondsFormat, Timelike, Utc, Weekday};
use ou_cache::CacheBackend;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

pub const NO_NOTIFICATION_REPEAT: u32 = 0;
pub const REPEAT_EVERY_MINUTES_OPTIONS: &[u32] = &[1, 2, 3, 5, 10, 15, 30];
pub const MAX_NOTIFICATION_REPEATS: u32 = 10;
pub const FALLBACK_CLAIM_KEY: &str = "__fallback__";
pub const ON_CALL_RULE_CLAIM_CACHE_NAMESPACE: &str = "on-call-rule-claims-in-flight";
pub const ON_CALL_RULE_CLAIM_CACHE_TTL_SECS: u64 = 6 * 60 * 60;
pub const ON_CALL_RULE_CLAIM_SETTLE_AFTER_SECS: i64 = 2 * 60;

pub const RESTRICTION_TYPE_KEY: &str = "restrictionType";
pub const LEGACY_RESTRICTION_TYPE_KEY: &str = "restictionType";
pub const ON_CALL_PAGE_MERGE_UNNAMED_POLICY: &str = "another on-call policy";

#[derive(Debug, Error)]
pub enum RuleError {
    #[error("validation error: {0}")]
    Validation(String),
    #[error("permission error: {0}")]
    Permission(String),
    #[error("cache error: {0}")]
    Cache(String),
}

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

/// Push DND sound behavior per notification rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PushNotificationLevel {
    #[default]
    Critical,
    Standard,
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
    pub destination: String,
    pub is_verified: bool,
    pub added_by_admin: bool,
    pub is_critical_alert_enabled: bool,
}

/// A single configured rule in `UserNotificationRule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserNotificationRule {
    pub id: String,
    pub project_id: String,
    pub user_id: String,
    pub event_type: UserNotificationEventType,
    pub severity_id: Option<String>,
    pub method_id: String,
    pub channel: NotificationChannel,
    pub start_after_minutes: u32,
    pub repeat_every_minutes: u32,
    pub push_notification_level: Option<PushNotificationLevel>,
    /// Three-state opt-out: `Some(true)` opts out; `None` and `Some(false)` do not.
    pub is_opt_out: Option<bool>,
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

/// Validate that repeats are only enabled on push rules with a supported cadence.
pub fn validate_repeat_for_channel(
    repeat_every_minutes: u32,
    channel: NotificationChannel,
) -> Result<(), RuleError> {
    if !is_repeat_every_minutes(repeat_every_minutes) {
        return Err(RuleError::Validation(format!(
            "unsupported repeat_every_minutes: {repeat_every_minutes}"
        )));
    }
    if repeat_every_minutes > NO_NOTIFICATION_REPEAT && channel != NotificationChannel::Push {
        return Err(RuleError::Validation(
            "repeat_every_minutes is only supported for Push notification rules".to_owned(),
        ));
    }
    Ok(())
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

/// Whether a push notification goes out at critical DND bypass level.
/// The rule can only lower what the device opted into, never raise it.
pub fn is_critical_push_notification(
    push_notification_level: Option<PushNotificationLevel>,
    is_device_critical_alert_enabled: bool,
) -> bool {
    if !is_device_critical_alert_enabled {
        return false;
    }
    push_notification_level != Some(PushNotificationLevel::Standard)
}

/// Validate project membership and notification-method ownership before delivery or rule write.
pub fn validate_membership_and_method_owner(
    project_id: &str,
    user_id: &str,
    project_members: &HashSet<String>,
    method: &UserNotificationMethod,
) -> Result<(), RuleError> {
    if !project_members.contains(user_id) {
        return Err(RuleError::Permission(format!(
            "user {user_id} is not a member of project {project_id}"
        )));
    }
    if method.project_id != project_id || method.user_id != user_id {
        return Err(RuleError::Permission(format!(
            "notification method {} does not belong to user {user_id} in project {project_id}",
            method.id
        )));
    }
    Ok(())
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

/// A planned single delivery produced by `UserNotificationRuleEngine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedUserDelivery {
    pub rule_id: Option<String>,
    pub claim_key: String,
    pub execution_number: u32,
    pub method: UserNotificationMethod,
    pub is_critical_push: bool,
    pub is_fallback: bool,
}

/// An in-flight rule claim kept across crashes / failed give-backs.
///
/// Serialized exactly as Node keeps it in Redis (`OnCallRuleClaims.toCacheValue` in
/// `Common/Server/Utils/OnCall/OnCallRuleClaimsInFlight.ts`):
/// `{"claimKey", "ruleId", "claimedAt": <ms since epoch>, "owed"}`, with a missing
/// `owed` read as `false`, so Node and Rust workers sharing one Valkey settle each
/// other's claims.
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

/// Result of settling an in-flight claim on a subsequent worker tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallRuleClaimSettlement {
    NotYet,
    GivenBack,
    Settled,
}

/// Atomic claim store tracking `executedNotificationRules` per user on-call log,
/// plus crash-recovery in-flight claims optionally backed by `ou-cache`.
pub struct OnCallRuleClaimStore {
    claims: Mutex<HashMap<String, HashMap<String, i64>>>,
    in_flight_local: Mutex<HashMap<String, OnCallRuleClaimInFlight>>,
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for OnCallRuleClaimStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnCallRuleClaimStore")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for OnCallRuleClaimStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl OnCallRuleClaimStore {
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            claims: Mutex::new(HashMap::new()),
            in_flight_local: Mutex::new(HashMap::new()),
            cache,
        }
    }

    /// The Redis key Node keeps a log's claim under: `GlobalCache.formatKey` joins
    /// namespace and key with `-`.
    fn cache_key(log_id: &str) -> String {
        format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_id}")
    }

    /// Atomically claim `(log_id, claim_key)` at `claimed_at`. Returns `true` if newly claimed.
    pub fn try_claim(&self, log_id: &str, claim_key: &str, claimed_at: DateTime<Utc>) -> bool {
        let mut guard = self.claims.lock();
        let entry = guard.entry(log_id.to_owned()).or_default();
        if entry.contains_key(claim_key) {
            return false;
        }
        entry.insert(claim_key.to_owned(), claimed_at.timestamp_millis());
        true
    }

    /// Give back a claim only if it still carries the exact `claimed_at_ms` timestamp.
    pub fn release_claim(&self, log_id: &str, claim_key: &str, claimed_at_ms: i64) -> bool {
        let mut guard = self.claims.lock();
        let Some(entry) = guard.get_mut(log_id) else {
            return false;
        };
        if entry.get(claim_key) == Some(&claimed_at_ms) {
            entry.remove(claim_key);
            true
        } else {
            false
        }
    }

    /// Import existing claims into `log_id` (used when a merged page takes over).
    pub fn seed_claims(&self, log_id: &str, existing: &HashMap<String, i64>) {
        let mut guard = self.claims.lock();
        let entry = guard.entry(log_id.to_owned()).or_default();
        for (k, v) in existing {
            entry.entry(k.clone()).or_insert(*v);
        }
    }

    /// Snapshot claim keys currently held on `log_id`.
    pub fn claim_keys(&self, log_id: &str) -> HashSet<String> {
        let guard = self.claims.lock();
        guard
            .get(log_id)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Snapshot full `(claim_key -> claimed_at_ms)` map for `log_id`.
    pub fn claims_map(&self, log_id: &str) -> HashMap<String, i64> {
        let guard = self.claims.lock();
        guard.get(log_id).cloned().unwrap_or_default()
    }

    /// Keep an in-flight claim marker (best-effort Redis/cache + local mirror).
    pub async fn keep_in_flight(&self, log_id: &str, claim: OnCallRuleClaimInFlight) {
        if let Some(cache) = &self.cache {
            // Node's `OnCallRuleClaims.toCacheValue`. A cache that is down keeps nothing,
            // as in Node: the local mirror still has it.
            let kept = json!({
                "claimKey": claim.claim_key,
                "ruleId": claim.rule_id,
                "claimedAt": claim.claimed_at_ms,
                "owed": claim.owed,
            });
            let _ = cache
                .set(
                    &Self::cache_key(log_id),
                    kept.to_string(),
                    Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS),
                )
                .await;
        }
        self.in_flight_local.lock().insert(log_id.to_owned(), claim);
    }

    /// Read an in-flight claim marker if present: the cache's, else the local mirror's.
    pub async fn read_in_flight(&self, log_id: &str) -> Option<OnCallRuleClaimInFlight> {
        if let Some(cache) = &self.cache {
            let kept = cache.get(&Self::cache_key(log_id)).await.ok().flatten();
            if let Some(claim) = kept.as_deref().and_then(Self::from_cache_value) {
                return Some(claim);
            }
        }
        self.in_flight_local.lock().get(log_id).cloned()
    }

    /// Node's `OnCallRuleClaims.fromCacheValue`: the kept claim, or `None` for anything
    /// that is not one (no claim key, no positive claim moment, not JSON).
    fn from_cache_value(value: &str) -> Option<OnCallRuleClaimInFlight> {
        serde_json::from_str::<OnCallRuleClaimInFlight>(value)
            .ok()
            .filter(|claim| !claim.claim_key.is_empty() && claim.claimed_at_ms > 0)
    }

    /// Forget an in-flight claim marker after send handoff or give-back.
    pub async fn forget_in_flight(&self, log_id: &str) {
        self.in_flight_local.lock().remove(log_id);
        if let Some(cache) = &self.cache {
            let _ = cache.delete(&Self::cache_key(log_id)).await;
        }
    }

    /// Settle a potentially orphaned in-flight claim on a subsequent tick, as Node's
    /// `UserOnCallLogService.settleRuleClaimInFlight` does:
    ///
    /// - a claim younger than the settle window and not owed back may still be on its way
    ///   (it is kept *before* the claim is taken): left alone, `NotYet`;
    /// - one whose rule wrote a notification since it was taken may have been sent: it
    ///   stands, `Settled`;
    /// - any other is given back when the log still holds it at the same moment
    ///   (`GivenBack`, so the rule is sent again), and stands when it does not (`Settled`).
    pub async fn settle_in_flight_claim(
        &self,
        log_id: &str,
        now: DateTime<Utc>,
        notification_row_exists_since_claim: bool,
    ) -> OnCallRuleClaimSettlement {
        let Some(claim) = self.read_in_flight(log_id).await else {
            return OnCallRuleClaimSettlement::Settled;
        };

        if !claim.owed {
            let elapsed_ms = now.timestamp_millis() - claim.claimed_at_ms;
            if elapsed_ms < ON_CALL_RULE_CLAIM_SETTLE_AFTER_SECS * 1_000 {
                return OnCallRuleClaimSettlement::NotYet;
            }
            if notification_row_exists_since_claim {
                self.forget_in_flight(log_id).await;
                return OnCallRuleClaimSettlement::Settled;
            }
        }

        // `release_claim` gives the claim back only while the log holds it at the very
        // moment it was taken: Node's `isClaimTakenAt` and `releaseNotificationRuleClaim`.
        let released = self.release_claim(log_id, &claim.claim_key, claim.claimed_at_ms);
        self.forget_in_flight(log_id).await;
        if released {
            OnCallRuleClaimSettlement::GivenBack
        } else {
            OnCallRuleClaimSettlement::Settled
        }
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

/// Take over a merged page by seeding the cover's sent claims into `merged_log_id`.
pub fn take_over_merged_page(
    claim_store: &OnCallRuleClaimStore,
    merged_log_id: &str,
    reading: &OnCallMergedPageReading,
) -> bool {
    if reading.standing != OnCallMergedPageStanding::TakesOver {
        return false;
    }
    claim_store.seed_claims(merged_log_id, &reading.claims_to_import);
    true
}

/// Inputs for evaluating a single user's due notifications on an on-call tick.
#[derive(Debug, Clone)]
pub struct UserNotificationTickInput<'a> {
    pub log_id: &'a str,
    pub project_id: &'a str,
    pub user_id: &'a str,
    pub event_type: UserNotificationEventType,
    pub severity_id: Option<&'a str>,
    pub minutes_since_start: i64,
    pub is_acknowledged: bool,
    pub now: DateTime<Utc>,
    pub project_members: &'a HashSet<String>,
    pub rules: &'a [UserNotificationRule],
    pub methods: &'a [UserNotificationMethod],
    pub fallback_account_email: Option<&'a str>,
    pub policy: UserRuleEvaluationPolicy,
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

/// Chooses fallback methods for a responder with no matching notification rule,
/// matching Node's `UserNotificationRuleService.chooseFallbackChannels`:
///
/// 1. Every available free channel first:
///    - `Push` (unless `push_notifications_turned_off`),
///    - `Email`,
///    - `Slack`, `MicrosoftTeams`, `Mattermost` (each only when its workspace is working),
///    - every eligible `CustomChannel`.
///
///    If at least one free channel is available, return all of them without touching paid channels.
/// 2. Otherwise, a single project-enabled paid channel in strict order:
///    `Sms` -> `Call` -> `WhatsApp` -> `Telegram` (preferring verified, then
///    admin-added phone when `eval_policy.allow_unverified_admin_added_phone`).
/// 3. Otherwise, a single `Webhook` method.
/// 4. Never falls back to the user's unconfigured account email.
pub fn choose_fallback_methods(
    project_id: &str,
    user_id: &str,
    methods: &[UserNotificationMethod],
    eval_policy: UserRuleEvaluationPolicy,
    fallback_policy: &FallbackChannelPolicy,
) -> Vec<UserNotificationMethod> {
    let belongs = |m: &&UserNotificationMethod| -> bool {
        m.project_id == project_id && m.user_id == user_id
    };
    let find_verified = |channel: NotificationChannel| -> Option<UserNotificationMethod> {
        methods
            .iter()
            .find(|m| belongs(m) && m.channel == channel && m.is_verified)
            .cloned()
    };
    let find_phone = |channel: NotificationChannel| -> Option<UserNotificationMethod> {
        find_verified(channel).or_else(|| {
            if !eval_policy.allow_unverified_admin_added_phone {
                return None;
            }
            methods
                .iter()
                .find(|m| {
                    belongs(m)
                        && m.channel == channel
                        && is_method_eligible_for_delivery(m, eval_policy)
                })
                .cloned()
        })
    };

    let mut chosen: Vec<UserNotificationMethod> = Vec::new();

    if !fallback_policy.push_notifications_turned_off {
        if let Some(m) = find_verified(NotificationChannel::Push) {
            chosen.push(m);
        }
    }
    if let Some(m) = find_verified(NotificationChannel::Email) {
        chosen.push(m);
    }
    if !fallback_policy
        .not_working_workspaces
        .contains(&WorkspacePlatform::Slack)
    {
        if let Some(m) = find_verified(NotificationChannel::Slack) {
            chosen.push(m);
        }
    }
    if !fallback_policy
        .not_working_workspaces
        .contains(&WorkspacePlatform::MicrosoftTeams)
    {
        if let Some(m) = find_verified(NotificationChannel::MicrosoftTeams) {
            chosen.push(m);
        }
    }
    if !fallback_policy
        .not_working_workspaces
        .contains(&WorkspacePlatform::Mattermost)
    {
        if let Some(m) = find_verified(NotificationChannel::Mattermost) {
            chosen.push(m);
        }
    }
    for m in methods.iter().filter(|m| {
        belongs(m)
            && m.channel == NotificationChannel::CustomChannel
            && is_method_eligible_for_delivery(m, eval_policy)
    }) {
        chosen.push(m.clone());
    }

    if !chosen.is_empty() {
        return chosen;
    }

    if fallback_policy.enable_sms_notifications {
        if let Some(m) = find_phone(NotificationChannel::Sms) {
            return vec![m];
        }
    }
    if fallback_policy.enable_call_notifications {
        if let Some(m) = find_phone(NotificationChannel::Call) {
            return vec![m];
        }
    }
    if fallback_policy.enable_whatsapp_notifications {
        if let Some(m) = find_verified(NotificationChannel::WhatsApp) {
            return vec![m];
        }
    }
    if fallback_policy.enable_telegram_notifications {
        if let Some(m) = find_verified(NotificationChannel::Telegram) {
            return vec![m];
        }
    }
    if let Some(m) = find_verified(NotificationChannel::Webhook) {
        return vec![m];
    }

    Vec::new()
}

/// Engine evaluating `UserNotificationRule` rows, opt-outs, ownership guards,
/// push repeats, atomic claims, and zero-rule fallbacks.
#[derive(Debug, Default)]
pub struct UserNotificationRuleEngine;

impl UserNotificationRuleEngine {
    /// Plan and atomically claim all notifications due on this tick using the
    /// default [`FallbackChannelPolicy`].
    pub fn plan_due_deliveries(
        input: &UserNotificationTickInput<'_>,
        claim_store: &OnCallRuleClaimStore,
    ) -> Vec<PlannedUserDelivery> {
        Self::plan_due_deliveries_with_fallback_policy(
            input,
            claim_store,
            &FallbackChannelPolicy::default(),
        )
    }

    /// Plan and atomically claim all notifications due on this tick with explicit
    /// project/server [`FallbackChannelPolicy`] settings.
    pub fn plan_due_deliveries_with_fallback_policy(
        input: &UserNotificationTickInput<'_>,
        claim_store: &OnCallRuleClaimStore,
        fallback_policy: &FallbackChannelPolicy,
    ) -> Vec<PlannedUserDelivery> {
        if input.is_acknowledged || !input.project_members.contains(input.user_id) {
            return Vec::new();
        }

        let methods_by_id: HashMap<&str, &UserNotificationMethod> =
            input.methods.iter().map(|m| (m.id.as_str(), m)).collect();

        // Scope rules to this user, project and event type and, when the event has a
        // severity, to the rules of exactly that severity. Node's `getPagingRulesQuery`
        // (and its opt-out lookup) filters `incidentSeverityId` / `alertSeverityId` by
        // equality, which a rule without one never meets, and filters nothing when the
        // event has no severity.
        let scoped_rules: Vec<&UserNotificationRule> = input
            .rules
            .iter()
            .filter(|r| {
                r.project_id == input.project_id
                    && r.user_id == input.user_id
                    && r.event_type == input.event_type
                    && input
                        .severity_id
                        .is_none_or(|event_sev| r.severity_id.as_deref() == Some(event_sev))
            })
            .collect();

        // Explicit opt-out on any matching rule suppresses both that rule AND zero-rule fallback.
        let explicitly_opted_out = scoped_rules.iter().any(|r| is_opted_out(r.is_opt_out));
        let active_rules: Vec<&UserNotificationRule> = scoped_rules
            .into_iter()
            .filter(|r| !is_opted_out(r.is_opt_out))
            .collect();

        let executed_keys = claim_store.claim_keys(input.log_id);

        if active_rules.is_empty() {
            if explicitly_opted_out {
                return Vec::new();
            }
            return Self::plan_zero_rule_fallback(input, claim_store, fallback_policy);
        }

        let mut planned = Vec::new();
        for rule in active_rules {
            let Some(method) = methods_by_id.get(rule.method_id.as_str()).copied() else {
                continue;
            };
            if validate_membership_and_method_owner(
                input.project_id,
                input.user_id,
                input.project_members,
                method,
            )
            .is_err()
            {
                continue;
            }
            if !is_method_eligible_for_delivery(method, input.policy) {
                continue;
            }

            let effective_repeat = if rule.channel == NotificationChannel::Push {
                rule.repeat_every_minutes
            } else {
                NO_NOTIFICATION_REPEAT
            };

            let Some(exec_num) = get_due_rule_execution(
                &executed_keys,
                &rule.id,
                rule.start_after_minutes,
                effective_repeat,
                input.minutes_since_start,
                input.is_acknowledged,
            ) else {
                continue;
            };

            let claim_key = if exec_num == 0 {
                rule.id.clone()
            } else {
                get_repeat_claim_key(&rule.id, exec_num)
            };

            if !claim_store.try_claim(input.log_id, &claim_key, input.now) {
                continue;
            }

            let is_critical_push = if method.channel == NotificationChannel::Push {
                is_critical_push_notification(
                    rule.push_notification_level,
                    method.is_critical_alert_enabled,
                )
            } else {
                false
            };

            planned.push(PlannedUserDelivery {
                rule_id: Some(rule.id.clone()),
                claim_key,
                execution_number: exec_num,
                method: method.clone(),
                is_critical_push,
                is_fallback: false,
            });
        }

        planned
    }

    /// The fallback for a person with no rule for the page (`chooseFallbackChannels`):
    /// pages every eligible free channel, or else one permitted paid channel
    /// (`SMS -> Call -> WhatsApp -> Telegram`), or else one webhook (never account email),
    /// claimed once per log under [`FALLBACK_CLAIM_KEY`].
    fn plan_zero_rule_fallback(
        input: &UserNotificationTickInput<'_>,
        claim_store: &OnCallRuleClaimStore,
        fallback_policy: &FallbackChannelPolicy,
    ) -> Vec<PlannedUserDelivery> {
        let chosen = choose_fallback_methods(
            input.project_id,
            input.user_id,
            input.methods,
            input.policy,
            fallback_policy,
        );
        if chosen.is_empty() {
            return Vec::new();
        }
        if !claim_store.try_claim(input.log_id, FALLBACK_CLAIM_KEY, input.now) {
            return Vec::new();
        }

        chosen
            .into_iter()
            .map(|method| {
                let is_critical_push = method.channel == NotificationChannel::Push
                    && is_critical_push_notification(None, method.is_critical_alert_enabled);
                PlannedUserDelivery {
                    rule_id: None,
                    claim_key: FALLBACK_CLAIM_KEY.to_owned(),
                    execution_number: 0,
                    method,
                    is_critical_push,
                    is_fallback: true,
                }
            })
            .collect()
    }
}

// ============================================================================
// RestrictionTimes (supports both `restrictionType` and legacy `restictionType`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RestrictionType {
    #[default]
    None,
    Daily,
    Weekly,
}

impl RestrictionType {
    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "None" => Some(Self::None),
            "Daily" => Some(Self::Daily),
            "Weekly" => Some(Self::Weekly),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyRestrictionWindow {
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DayOfWeek {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}

impl DayOfWeek {
    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "Sunday" => Some(Self::Sunday),
            "Monday" => Some(Self::Monday),
            "Tuesday" => Some(Self::Tuesday),
            "Wednesday" => Some(Self::Wednesday),
            "Thursday" => Some(Self::Thursday),
            "Friday" => Some(Self::Friday),
            "Saturday" => Some(Self::Saturday),
            _ => None,
        }
    }

    pub fn index_from_sunday(&self) -> u32 {
        match self {
            Self::Sunday => 0,
            Self::Monday => 1,
            Self::Tuesday => 2,
            Self::Wednesday => 3,
            Self::Thursday => 4,
            Self::Friday => 5,
            Self::Saturday => 6,
        }
    }

    pub fn from_chrono(day: Weekday) -> Self {
        match day {
            Weekday::Sun => Self::Sunday,
            Weekday::Mon => Self::Monday,
            Weekday::Tue => Self::Tuesday,
            Weekday::Wed => Self::Wednesday,
            Weekday::Thu => Self::Thursday,
            Weekday::Fri => Self::Friday,
            Weekday::Sat => Self::Saturday,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeeklyRestrictionWindow {
    pub start_day: DayOfWeek,
    pub end_day: DayOfWeek,
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestrictionTimes {
    pub restriction_type: RestrictionType,
    pub day_restriction_times: Option<DailyRestrictionWindow>,
    pub weekly_restriction_times: Vec<WeeklyRestrictionWindow>,
}

fn utc_second_of_day(dt: DateTime<Utc>) -> u32 {
    dt.hour() * 3_600 + dt.minute() * 60 + dt.second()
}

fn utc_second_of_week(day: DayOfWeek, dt: DateTime<Utc>) -> u32 {
    day.index_from_sunday() * 86_400 + utc_second_of_day(dt)
}

fn parse_moment_value(val: &Value, field: &str) -> Result<DateTime<Utc>, RuleError> {
    if let Some(s) = val.as_str() {
        return DateTime::parse_from_rfc3339(s)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| RuleError::Validation(format!("{field} must be an ISO-8601 DateTime")));
    }
    if let Some(obj) = val.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("DateTime") {
            if let Some(s) = obj.get("value").and_then(Value::as_str) {
                return DateTime::parse_from_rfc3339(s)
                    .map(|dt| dt.with_timezone(&Utc))
                    .map_err(|_| {
                        RuleError::Validation(format!("{field} must be an ISO-8601 DateTime"))
                    });
            }
        }
    }
    Err(RuleError::Validation(format!(
        "{field} must be an ISO-8601 DateTime or DateTime wrapper"
    )))
}

fn unwrap_start_and_end_time(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if obj.get("_type").and_then(Value::as_str) == Some("StartAndEndTime") {
        obj.get("value").and_then(Value::as_object)
    } else {
        Some(obj)
    }
}

fn is_usable_day_window_json(val: Option<&Value>) -> bool {
    let Some(day) = val.and_then(unwrap_start_and_end_time) else {
        return false;
    };
    let (Ok(start), Ok(end)) = (
        parse_moment_value(
            day.get("startTime").unwrap_or(&Value::Null),
            "dayRestrictionTimes.startTime",
        ),
        parse_moment_value(
            day.get("endTime").unwrap_or(&Value::Null),
            "dayRestrictionTimes.endTime",
        ),
    ) else {
        return false;
    };
    utc_second_of_day(start) != utc_second_of_day(end)
}

fn is_usable_weekly_window_json(val: &Value) -> bool {
    let Some(w) = val.as_object() else {
        return false;
    };
    let (Ok(start), Ok(end)) = (
        parse_moment_value(
            w.get("startTime").unwrap_or(&Value::Null),
            "weeklyRestrictionTimes.startTime",
        ),
        parse_moment_value(
            w.get("endTime").unwrap_or(&Value::Null),
            "weeklyRestrictionTimes.endTime",
        ),
    ) else {
        return false;
    };
    let start_day = w
        .get("startDay")
        .and_then(Value::as_str)
        .and_then(DayOfWeek::parse_str)
        .unwrap_or_else(|| DayOfWeek::from_chrono(start.weekday()));
    let end_day = w
        .get("endDay")
        .and_then(Value::as_str)
        .and_then(DayOfWeek::parse_str)
        .unwrap_or_else(|| DayOfWeek::from_chrono(end.weekday()));
    utc_second_of_week(start_day, start) != utc_second_of_week(end_day, end)
}

/// The keys a restriction's `value` object holds (`RestrictionTimes.RESTRICTION_TIMES_VALUE_KEYS`).
const RESTRICTION_TIMES_VALUE_KEYS: [&str; 4] = [
    RESTRICTION_TYPE_KEY,
    LEGACY_RESTRICTION_TYPE_KEY,
    "dayRestrictionTimes",
    "weeklyRestrictionTimes",
];

const SPELLED_RESTRICTION_TYPES: &str = "None (on call around the clock), Daily or Weekly";

fn date_time_wrapper_json(dt: DateTime<Utc>) -> Value {
    json!({
        "_type": "DateTime",
        "value": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

fn local_second_of_day(dt: NaiveDateTime) -> u32 {
    dt.hour() * 3600 + dt.minute() * 60 + dt.second()
}

fn local_second_of_week(day: DayOfWeek, dt: NaiveDateTime) -> u32 {
    day.index_from_sunday() * 86_400 + local_second_of_day(dt)
}

fn format_refused_value(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl RestrictionTimes {
    /// Infers the restriction type of a stored record missing both `restrictionType`
    /// and `restictionType` (`RestrictionTimes.inferRestrictionType`): usable weekly
    /// windows -> `Weekly`, usable daily window -> `Daily`, else `None`.
    pub fn infer_restriction_type(value_obj: &Map<String, Value>) -> RestrictionType {
        if let Some(arr) = value_obj
            .get("weeklyRestrictionTimes")
            .and_then(Value::as_array)
        {
            if arr.iter().any(is_usable_weekly_window_json) {
                return RestrictionType::Weekly;
            }
        }
        if is_usable_day_window_json(value_obj.get("dayRestrictionTimes")) {
            return RestrictionType::Daily;
        }
        RestrictionType::None
    }

    /// Reads a stored `RestrictionTimes` JSON record (`RestrictionTimes.fromJSON`),
    /// accepting wrapped `{"_type": "RestrictionTimes", "value": ...}` or plain objects,
    /// unwrapping `StartAndEndTime` and `DateTime` wrappers, and inferring the restriction
    /// type for legacy stored records missing the key.
    pub fn from_stored_json(raw: &Value) -> Result<Self, RuleError> {
        let obj = raw
            .as_object()
            .ok_or_else(|| RuleError::Validation("Invalid Restriction Times".to_owned()))?;
        let value_obj = if obj.get("_type").and_then(Value::as_str) == Some("RestrictionTimes") {
            obj.get("value")
                .and_then(Value::as_object)
                .ok_or_else(|| RuleError::Validation("Invalid Restriction Times".to_owned()))?
        } else {
            obj
        };
        let explicit = value_obj
            .get(RESTRICTION_TYPE_KEY)
            .and_then(Value::as_str)
            .and_then(RestrictionType::parse_str)
            .or_else(|| {
                value_obj
                    .get(LEGACY_RESTRICTION_TYPE_KEY)
                    .and_then(Value::as_str)
                    .and_then(RestrictionType::parse_str)
            });
        let restriction_type = explicit.unwrap_or_else(|| Self::infer_restriction_type(value_obj));
        let day_restriction_times = value_obj
            .get("dayRestrictionTimes")
            .and_then(unwrap_start_and_end_time)
            .and_then(|day| {
                let start_time = parse_moment_value(
                    day.get("startTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.startTime",
                )
                .ok()?;
                let end_time = parse_moment_value(
                    day.get("endTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.endTime",
                )
                .ok()?;
                Some(DailyRestrictionWindow {
                    start_time,
                    end_time,
                })
            });
        let weekly_restriction_times = value_obj
            .get("weeklyRestrictionTimes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let w = item.as_object()?;
                        let start_time = parse_moment_value(
                            w.get("startTime").unwrap_or(&Value::Null),
                            "weeklyRestrictionTimes.startTime",
                        )
                        .ok()?;
                        let end_time = parse_moment_value(
                            w.get("endTime").unwrap_or(&Value::Null),
                            "weeklyRestrictionTimes.endTime",
                        )
                        .ok()?;
                        let start_day = w
                            .get("startDay")
                            .and_then(Value::as_str)
                            .and_then(DayOfWeek::parse_str)
                            .unwrap_or_else(|| DayOfWeek::from_chrono(start_time.weekday()));
                        let end_day = w
                            .get("endDay")
                            .and_then(Value::as_str)
                            .and_then(DayOfWeek::parse_str)
                            .unwrap_or_else(|| DayOfWeek::from_chrono(end_time.weekday()));
                        Some(WeeklyRestrictionWindow {
                            start_day,
                            end_day,
                            start_time,
                            end_time,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            restriction_type,
            day_restriction_times,
            weekly_restriction_times,
        })
    }
    /// Serialize for API responses (includes both `restrictionType` and legacy `restictionType`).
    pub fn to_api_json(&self) -> Value {
        self.to_json(&[RESTRICTION_TYPE_KEY, LEGACY_RESTRICTION_TYPE_KEY])
    }

    /// Serialize for database storage (canonical `restrictionType` key alone).
    pub fn to_database_json(&self) -> Value {
        self.to_json(&[RESTRICTION_TYPE_KEY])
    }

    /// The wrapped value, with the type under each of `type_keys` and Node's
    /// `{"_type": "DateTime", "value": "<ISO-8601-ms>"}` moment wrappers (`#14111`).
    fn to_json(&self, type_keys: &[&str]) -> Value {
        let mut inner = Map::new();
        for key in type_keys {
            inner.insert(
                (*key).to_owned(),
                Value::String(self.restriction_type.as_str().to_owned()),
            );
        }
        inner.insert(
            "dayRestrictionTimes".to_owned(),
            match &self.day_restriction_times {
                Some(w) => json!({
                    "startTime": date_time_wrapper_json(w.start_time),
                    "endTime": date_time_wrapper_json(w.end_time),
                }),
                None => Value::Null,
            },
        );
        inner.insert(
            "weeklyRestrictionTimes".to_owned(),
            Value::Array(
                self.weekly_restriction_times
                    .iter()
                    .map(|w| {
                        json!({
                            "startDay": format!("{:?}", w.start_day),
                            "endDay": format!("{:?}", w.end_day),
                            "startTime": date_time_wrapper_json(w.start_time),
                            "endTime": date_time_wrapper_json(w.end_time),
                        })
                    })
                    .collect(),
            ),
        );
        json!({
            "_type": "RestrictionTimes",
            "value": Value::Object(inner),
        })
    }

    /// Parse and strictly validate a written `RestrictionTimes` JSON payload,
    /// matching Node's `RestrictionTimes.fromWrittenJSON` (`#11269`, `#14111`):
    ///
    /// - requires `{"_type": "RestrictionTimes", "value": { ... }}`;
    /// - reads both `restrictionType` and legacy `restictionType`, naming unread/typo
    ///   keys when neither is present;
    /// - resolves conflicting spellings via `current_type` when updating an existing record;
    /// - rejects bare `"09:00"` times and zero-duration windows.
    pub fn from_written_json(
        raw: &Value,
        current_type: Option<RestrictionType>,
    ) -> Result<Self, RuleError> {
        let Some(obj) = raw.as_object() else {
            return Err(RuleError::Validation(format!(
                r#"restrictionTimes must be {{"_type": "RestrictionTimes", "value": {{"{RESTRICTION_TYPE_KEY}": "None"}}}}, with {RESTRICTION_TYPE_KEY} {SPELLED_RESTRICTION_TYPES}."#
            )));
        };
        if obj.get("_type").and_then(Value::as_str) != Some("RestrictionTimes") {
            return Err(RuleError::Validation(format!(
                r#"restrictionTimes must be {{"_type": "RestrictionTimes", "value": {{"{RESTRICTION_TYPE_KEY}": "None"}}}}, with {RESTRICTION_TYPE_KEY} {SPELLED_RESTRICTION_TYPES}."#
            )));
        }
        let Some(value_obj) = obj.get("value").and_then(Value::as_object) else {
            return Err(RuleError::Validation(format!(
                "restrictionTimes.value must be an object with {RESTRICTION_TYPE_KEY}: {SPELLED_RESTRICTION_TYPES}."
            )));
        };

        let named_raw = value_obj.get(RESTRICTION_TYPE_KEY).filter(|v| !v.is_null());
        let legacy_raw = value_obj
            .get(LEGACY_RESTRICTION_TYPE_KEY)
            .filter(|v| !v.is_null());

        if named_raw.is_none() && legacy_raw.is_none() {
            let mut unread: Vec<&str> = value_obj
                .keys()
                .map(String::as_str)
                .filter(|k| !RESTRICTION_TIMES_VALUE_KEYS.contains(k))
                .collect();
            unread.sort_unstable();
            let mut msg = format!(
                "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is missing. Set it to {SPELLED_RESTRICTION_TYPES}."
            );
            if !unread.is_empty() {
                let quoted: Vec<String> = unread.iter().map(|k| format!("\"{k}\"")).collect();
                let verb = if unread.len() == 1 {
                    "is not a key"
                } else {
                    "are not keys"
                };
                msg.push_str(&format!(
                    " {} {verb} OneUptime reads: a restriction's keys are {RESTRICTION_TYPE_KEY}, dayRestrictionTimes and weeklyRestrictionTimes.",
                    quoted.join(", ")
                ));
            }
            return Err(RuleError::Validation(msg));
        }

        let named = match named_raw {
            Some(v) => Some(v.as_str().and_then(RestrictionType::parse_str).ok_or_else(
                || {
                    RuleError::Validation(format!(
                        "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is \"{}\", which is not a restriction type. Set it to {SPELLED_RESTRICTION_TYPES}.",
                        format_refused_value(v)
                    ))
                },
            )?),
            None => None,
        };

        let legacy = match legacy_raw {
            Some(v) => Some(v.as_str().and_then(RestrictionType::parse_str).ok_or_else(
                || {
                    RuleError::Validation(format!(
                        "restrictionTimes.value.{LEGACY_RESTRICTION_TYPE_KEY} is \"{}\", which is not a restriction type. Set it to {SPELLED_RESTRICTION_TYPES}.",
                        format_refused_value(v)
                    ))
                },
            )?),
            None => None,
        };

        let resolved_type = match (named, legacy) {
            (Some(n), Some(l)) if n != l => {
                if current_type == Some(l) {
                    n
                } else if current_type == Some(n) {
                    l
                } else {
                    return Err(RuleError::Validation(format!(
                        "restrictionTimes.value names two restriction types: {RESTRICTION_TYPE_KEY} is \"{}\" and {LEGACY_RESTRICTION_TYPE_KEY} is \"{}\". Send {RESTRICTION_TYPE_KEY} alone: {LEGACY_RESTRICTION_TYPE_KEY} is its older spelling.",
                        n.as_str(),
                        l.as_str()
                    )));
                }
            }
            (Some(n), _) => n,
            (None, Some(l)) => l,
            (None, None) => {
                return Err(RuleError::Validation(format!(
                    "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is missing. Set it to {SPELLED_RESTRICTION_TYPES}."
                )));
            }
        };

        let mut day_restriction_times = None;
        let mut weekly_restriction_times = Vec::new();

        match resolved_type {
            RestrictionType::None => {}
            RestrictionType::Daily => {
                let day = value_obj
                    .get("dayRestrictionTimes")
                    .and_then(unwrap_start_and_end_time)
                    .ok_or_else(|| {
                        RuleError::Validation(format!(
                            "A Daily restriction needs restrictionTimes.value.dayRestrictionTimes: {{\"startTime\": ..., \"endTime\": ...}}, the window the layer is on call each day. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
                        ))
                    })?;
                let start = parse_moment_value(
                    day.get("startTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.startTime",
                )?;
                let end = parse_moment_value(
                    day.get("endTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.endTime",
                )?;
                if utc_second_of_day(start) == utc_second_of_day(end) {
                    return Err(RuleError::Validation(
                        "Daily restriction 'From' and 'To' times cannot be the same. Choose a window with a positive duration, or set restrictions to None for 24/7 coverage."
                            .to_owned(),
                    ));
                }
                day_restriction_times = Some(DailyRestrictionWindow {
                    start_time: start,
                    end_time: end,
                });
            }
            RestrictionType::Weekly => {
                let arr = value_obj
                    .get("weeklyRestrictionTimes")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| {
                        RuleError::Validation(format!(
                            "A Weekly restriction needs restrictionTimes.value.weeklyRestrictionTimes: a list of windows, each {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
                        ))
                    })?;
                for (idx, item) in arr.iter().enumerate() {
                    let w = item.as_object().ok_or_else(|| {
                        RuleError::Validation(format!(
                            "restrictionTimes.value.weeklyRestrictionTimes[{idx}] must be a window: {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}."
                        ))
                    })?;
                    let start_day = w
                        .get("startDay")
                        .and_then(Value::as_str)
                        .and_then(DayOfWeek::parse_str)
                        .ok_or_else(|| {
                            RuleError::Validation(format!(
                                "weeklyRestrictionTimes[{idx}].startDay is invalid"
                            ))
                        })?;
                    let end_day = w
                        .get("endDay")
                        .and_then(Value::as_str)
                        .and_then(DayOfWeek::parse_str)
                        .ok_or_else(|| {
                            RuleError::Validation(format!(
                                "weeklyRestrictionTimes[{idx}].endDay is invalid"
                            ))
                        })?;
                    let start_time = parse_moment_value(
                        w.get("startTime").unwrap_or(&Value::Null),
                        &format!("weeklyRestrictionTimes[{idx}].startTime"),
                    )?;
                    let end_time = parse_moment_value(
                        w.get("endTime").unwrap_or(&Value::Null),
                        &format!("weeklyRestrictionTimes[{idx}].endTime"),
                    )?;
                    if utc_second_of_week(start_day, start_time)
                        == utc_second_of_week(end_day, end_time)
                    {
                        return Err(RuleError::Validation(format!(
                            "restrictionTimes.value.weeklyRestrictionTimes[{idx}] opens and closes at the same moment of the week, so it is never open. Give it an end after its start, or set {RESTRICTION_TYPE_KEY} to None for on call around the clock."
                        )));
                    }
                    weekly_restriction_times.push(WeeklyRestrictionWindow {
                        start_day,
                        end_day,
                        start_time,
                        end_time,
                    });
                }
            }
        }

        Ok(Self {
            restriction_type: resolved_type,
            day_restriction_times,
            weekly_restriction_times,
        })
    }

    /// Check whether `timestamp` falls inside the configured restriction window on the
    /// wall clock of `timezone` (an IANA time zone such as `"America/New_York"`,
    /// `"Europe/London"`, `"Asia/Kolkata"`, or `None` for UTC), with full DST handling
    /// matching Node's `WorkingHours.isWithin` (`#14111`).
    ///
    /// Returns `Err(RuleError::Validation)` when `timezone` is `Some` and does not name
    /// a known IANA time zone.
    pub fn is_within_in_timezone(
        &self,
        timestamp: DateTime<Utc>,
        timezone: Option<&str>,
    ) -> Result<bool, RuleError> {
        let tz = match timezone {
            None => "UTC",
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || !tzif::is_known_iana_timezone(trimmed) {
                    return Err(RuleError::Validation(format!(
                        "Unknown IANA time zone: \"{trimmed}\""
                    )));
                }
                trimmed
            }
        };

        let to_local = |dt: DateTime<Utc>| -> Result<NaiveDateTime, RuleError> {
            tzif::to_local_wall_clock(tz, dt).ok_or_else(|| {
                RuleError::Validation(format!("Failed to convert instant in time zone \"{tz}\""))
            })
        };

        match self.restriction_type {
            RestrictionType::None => Ok(true),
            RestrictionType::Daily => {
                let Some(window) = &self.day_restriction_times else {
                    return Ok(false);
                };
                let now_sec = local_second_of_day(to_local(timestamp)?);
                let start_sec = local_second_of_day(to_local(window.start_time)?);
                let end_sec = local_second_of_day(to_local(window.end_time)?);
                if start_sec == end_sec {
                    return Ok(false);
                }
                Ok(if start_sec < end_sec {
                    now_sec >= start_sec && now_sec < end_sec
                } else {
                    // Overnight window (e.g. 22:00 -> 06:00 local).
                    now_sec >= start_sec || now_sec < end_sec
                })
            }
            RestrictionType::Weekly => {
                let local_now = to_local(timestamp)?;
                let now_day = DayOfWeek::from_chrono(local_now.weekday());
                let now_sec = local_second_of_week(now_day, local_now);
                for w in &self.weekly_restriction_times {
                    let start_local = to_local(w.start_time)?;
                    let end_local = to_local(w.end_time)?;
                    let start_sec = local_second_of_week(w.start_day, start_local);
                    let end_sec = local_second_of_week(w.end_day, end_local);
                    if start_sec == end_sec {
                        continue;
                    }
                    let inside = if start_sec < end_sec {
                        now_sec >= start_sec && now_sec < end_sec
                    } else {
                        // Week-wrapping window (e.g. Friday 18:00 -> Monday 08:00 local).
                        now_sec >= start_sec || now_sec < end_sec
                    };
                    if inside {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    /// Check whether `timestamp` falls inside the configured restriction window in UTC.
    /// For IANA time-zone and DST evaluation, use [`Self::is_within_in_timezone`].
    pub fn is_within(&self, timestamp: DateTime<Utc>) -> bool {
        self.is_within_in_timezone(timestamp, None).unwrap_or(false)
    }
}

// ============================================================================
// WorkspaceNotificationRuleEngine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WorkspacePlatform {
    Slack,
    MicrosoftTeams,
    Mattermost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkspaceResourceType {
    Incident,
    Alert,
    Monitor,
    ScheduledMaintenance,
    OnCallDutyPolicy,
    AlertEpisode,
    IncidentEpisode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkspaceEventKind {
    Created,
    StateChanged,
    NotePosted,
    SeverityChanged,
    Resolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterMatchMode {
    All,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConditionType {
    EqualTo,
    NotEqualTo,
    GreaterThan,
    LessThan,
    GreaterThanOrEqualTo,
    LessThanOrEqualTo,
    Contains,
    ContainsAny,
    ContainsAll,
    NotContains,
    StartsWith,
    EndsWith,
    IsEmpty,
    IsNotEmpty,
    True,
    False,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConditionField {
    Title,
    Description,
    SeverityId,
    StateId,
    LabelIds,
    MonitorIds,
    OnCallPolicyIds,
    IsPrivate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleCondition {
    pub field: ConditionField,
    pub condition: ConditionType,
    pub values: Vec<String>,
}

/// Event context against which workspace notification rules are evaluated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceEventContext {
    pub project_id: String,
    pub resource_type: WorkspaceResourceType,
    pub resource_id: String,
    pub event_kind: WorkspaceEventKind,
    pub occurred_at: DateTime<Utc>,
    pub title: String,
    pub description: String,
    pub severity_id: Option<String>,
    pub state_id: Option<String>,
    pub label_ids: Vec<String>,
    pub monitor_ids: Vec<String>,
    pub on_call_policy_ids: Vec<String>,
    pub is_private: bool,
    /// Existing channel -> thread root message ID for threading updates.
    pub existing_threads: HashMap<(WorkspacePlatform, String), String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceNotificationRule {
    pub id: String,
    pub project_id: String,
    pub platform: WorkspacePlatform,
    pub resource_type: WorkspaceResourceType,
    pub enabled_events: Vec<WorkspaceEventKind>,
    pub match_mode: FilterMatchMode,
    pub conditions: Vec<RuleCondition>,
    pub target_channel_ids: Vec<String>,
    pub create_new_channel: bool,
    pub new_channel_prefix: Option<String>,
    pub post_updates_in_thread: bool,
    /// Optional quiet/working-hours restriction (when set, rule fires only inside the window).
    pub restriction_times: Option<RestrictionTimesJson>,
}

/// Serializable wrapper for optional `RestrictionTimes` on a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestrictionTimesJson(pub Value);

/// Single planned workspace fan-out action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedWorkspaceAction {
    pub platform: WorkspacePlatform,
    pub channel_id: Option<String>,
    pub create_channel_name: Option<String>,
    pub thread_ts: Option<String>,
    pub matched_rule_ids: Vec<String>,
}

/// Whether JavaScript reads a JSON value as true: anything but `false`, `0`, `""` and
/// `null`.
pub(crate) fn is_js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A text as Node's `Number(text)` reads it, `None` where that is `NaN`, so that the two
/// compare as numbers exactly where `doesConditionMatch` does: a blank text is 0,
/// `Infinity` is a number, and so are `0x`, `0o` and `0b` integers.
pub(crate) fn js_number(text: &str) -> Option<f64> {
    // JavaScript's white space and line ends: Unicode's, less U+0085 and with U+FEFF.
    let trimmed =
        text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    if trimmed.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            return digits.chars().try_fold(0.0, |number: f64, digit| {
                digit
                    .to_digit(radix)
                    .map(|d| number * f64::from(radix) + f64::from(d))
            });
        }
    }
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    if unsigned == "Infinity" {
        return Some(if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    // Rust also reads `inf`, `infinity` and `NaN` in any case, which Node does not.
    if !unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    trimmed.parse().ok()
}

/// A record's value or a condition's, as Node's `doesConditionMatch` takes it: one
/// text (a title, a severity's id) or a list of them (label ids). A value that is
/// missing is `None` where one is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConditionValue {
    /// One text.
    Text(String),
    /// A list of texts.
    List(Vec<String>),
}

impl ConditionValue {
    /// An empty list, or an empty text.
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::List(list) => list.is_empty(),
        }
    }

    fn texts(&self) -> &[String] {
        match self {
            Self::Text(text) => std::slice::from_ref(text),
            Self::List(list) => list,
        }
    }
}

/// Whether a condition holds, as Node's `doesConditionMatch`
/// (`NotificationRuleConditionMatch.ts`) decides: nothing holds of a missing
/// value or against a missing condition value; two numbers compare as numbers
/// and anything else as text; a comparison must hold for every value against
/// every condition value (so it holds of no values at all); `Contains`,
/// `StartsWith` and `EndsWith` for some pair; `NotEqualTo` of two lists when
/// some value is not among the condition's, and otherwise when the two differ
/// (a list never equals a text); `IsEmpty` of an empty list or text; `True` and
/// `False` only of the text `true` or `false`; `ContainsAll` when each condition
/// value is in some value.
pub fn does_condition_value_match(
    value: Option<&ConditionValue>,
    condition: ConditionType,
    filter_value: Option<&ConditionValue>,
) -> bool {
    let (Some(value), Some(filter_value)) = (value, filter_value) else {
        return false;
    };
    let (values, filters) = (value.texts(), filter_value.texts());
    let compare =
        |a: &str, b: &str, by_num: fn(f64, f64) -> bool, by_text: fn(&str, &str) -> bool| match (
            js_number(a),
            js_number(b),
        ) {
            (Some(a), Some(b)) => by_num(a, b),
            _ => by_text(a, b),
        };
    let every_pair = |by_num: fn(f64, f64) -> bool, by_text: fn(&str, &str) -> bool| {
        values
            .iter()
            .all(|v| filters.iter().all(|f| compare(v, f, by_num, by_text)))
    };
    let some_pair =
        |test: fn(&str, &str) -> bool| values.iter().any(|v| filters.iter().any(|f| test(v, f)));
    match condition {
        ConditionType::EqualTo => every_pair(|a, b| a == b, |a, b| a == b),
        ConditionType::NotEqualTo => match (value, filter_value) {
            (ConditionValue::List(list), ConditionValue::List(of)) => {
                !list.iter().all(|v| of.contains(v))
            }
            (ConditionValue::Text(a), ConditionValue::Text(b)) => a != b,
            _ => true,
        },
        ConditionType::GreaterThan => every_pair(|a, b| a > b, |a, b| a > b),
        ConditionType::LessThan => every_pair(|a, b| a < b, |a, b| a < b),
        ConditionType::GreaterThanOrEqualTo => every_pair(|a, b| a >= b, |a, b| a >= b),
        ConditionType::LessThanOrEqualTo => every_pair(|a, b| a <= b, |a, b| a <= b),
        ConditionType::Contains | ConditionType::ContainsAny => some_pair(|v, f| v.contains(f)),
        ConditionType::NotContains => !some_pair(|v, f| v.contains(f)),
        ConditionType::StartsWith => some_pair(|v, f| v.starts_with(f)),
        ConditionType::EndsWith => some_pair(|v, f| v.ends_with(f)),
        ConditionType::IsEmpty => value.is_empty(),
        ConditionType::IsNotEmpty => !value.is_empty(),
        ConditionType::True => *value == ConditionValue::Text("true".to_owned()),
        ConditionType::False => *value == ConditionValue::Text("false".to_owned()),
        ConditionType::ContainsAll => filters
            .iter()
            .all(|f| values.iter().any(|v| v.contains(f.as_str()))),
    }
}

/// [`does_condition_value_match`] of a list of values against a list of condition
/// values.
pub fn does_condition_match(
    record_values: &[String],
    condition: ConditionType,
    filter_values: &[String],
) -> bool {
    does_condition_value_match(
        Some(&ConditionValue::List(record_values.to_vec())),
        condition,
        Some(&ConditionValue::List(filter_values.to_vec())),
    )
}

/// A record's value for `field` as Node's rules read it: a text field one text, a
/// severity or state its id (missing when it has none), ids a list, and whether
/// it is private `true` or `false`.
fn extract_field_value(
    ctx: &WorkspaceEventContext,
    field: ConditionField,
) -> Option<ConditionValue> {
    let text = |value: &str| Some(ConditionValue::Text(value.to_owned()));
    match field {
        ConditionField::Title => text(&ctx.title),
        ConditionField::Description => text(&ctx.description),
        ConditionField::SeverityId => ctx.severity_id.as_deref().and_then(text),
        ConditionField::StateId => ctx.state_id.as_deref().and_then(text),
        ConditionField::LabelIds => Some(ConditionValue::List(ctx.label_ids.clone())),
        ConditionField::MonitorIds => Some(ConditionValue::List(ctx.monitor_ids.clone())),
        ConditionField::OnCallPolicyIds => {
            Some(ConditionValue::List(ctx.on_call_policy_ids.clone()))
        }
        ConditionField::IsPrivate => text(if ctx.is_private { "true" } else { "false" }),
    }
}

/// A condition's value as Node's rule editor keeps it: one text for a title or a
/// description, a list of ids otherwise.
fn condition_filter_value(condition: &RuleCondition) -> ConditionValue {
    match (condition.field, condition.values.as_slice()) {
        (ConditionField::Title | ConditionField::Description, [one]) => {
            ConditionValue::Text(one.clone())
        }
        _ => ConditionValue::List(condition.values.clone()),
    }
}

/// Engine evaluating `WorkspaceNotificationRule` matching, `RestrictionTimes` quiet/working hours,
/// channel fan-out deduplication, and reply threading.
#[derive(Debug, Default)]
pub struct WorkspaceNotificationRuleEngine;

impl WorkspaceNotificationRuleEngine {
    /// Check whether `rule` matches `ctx` (project, resource type, event kind, restriction
    /// hours in UTC, conditions).
    pub fn matches_rule(
        rule: &WorkspaceNotificationRule,
        ctx: &WorkspaceEventContext,
    ) -> Result<bool, RuleError> {
        Self::matches_rule_in_timezone(rule, ctx, None)
    }

    /// Check whether `rule` matches `ctx`, evaluating any `restriction_times` in `timezone`
    /// (IANA time zone with DST handling, or UTC when `None`).
    pub fn matches_rule_in_timezone(
        rule: &WorkspaceNotificationRule,
        ctx: &WorkspaceEventContext,
        timezone: Option<&str>,
    ) -> Result<bool, RuleError> {
        if rule.project_id != ctx.project_id || rule.resource_type != ctx.resource_type {
            return Ok(false);
        }
        if !rule.enabled_events.contains(&ctx.event_kind) {
            return Ok(false);
        }
        if let Some(rt_json) = &rule.restriction_times {
            let rt = RestrictionTimes::from_written_json(&rt_json.0, None)?;
            if !rt.is_within_in_timezone(ctx.occurred_at, timezone)? {
                return Ok(false);
            }
        }
        if rule.conditions.is_empty() {
            return Ok(true);
        }

        let eval = |cond: &RuleCondition| -> bool {
            does_condition_value_match(
                extract_field_value(ctx, cond.field).as_ref(),
                cond.condition,
                Some(&condition_filter_value(cond)),
            )
        };

        let matched = match rule.match_mode {
            FilterMatchMode::All => rule.conditions.iter().all(eval),
            FilterMatchMode::Any => rule.conditions.iter().any(eval),
        };
        Ok(matched)
    }

    /// Plan deduplicated channel deliveries & threading across all matching workspace rules.
    pub fn plan_actions(
        rules: &[WorkspaceNotificationRule],
        ctx: &WorkspaceEventContext,
    ) -> Result<Vec<PlannedWorkspaceAction>, RuleError> {
        // Deduplicate existing channels per (platform, channel_id) preserving deterministic order.
        let mut channel_rules: BTreeMap<(u8, WorkspacePlatform, String), (bool, Vec<String>)> =
            BTreeMap::new();
        let mut create_channels: BTreeSet<(u8, WorkspacePlatform, String)> = BTreeSet::new();
        let mut create_channel_rules: HashMap<(WorkspacePlatform, String), Vec<String>> =
            HashMap::new();

        let platform_ord = |p: WorkspacePlatform| -> u8 {
            match p {
                WorkspacePlatform::Slack => 0,
                WorkspacePlatform::MicrosoftTeams => 1,
                WorkspacePlatform::Mattermost => 2,
            }
        };

        for rule in rules {
            if !Self::matches_rule(rule, ctx)? {
                continue;
            }
            for channel_id in &rule.target_channel_ids {
                let entry = channel_rules
                    .entry((
                        platform_ord(rule.platform),
                        rule.platform,
                        channel_id.clone(),
                    ))
                    .or_insert_with(|| (false, Vec::new()));
                entry.0 |= rule.post_updates_in_thread;
                entry.1.push(rule.id.clone());
            }
            if rule.create_new_channel && ctx.event_kind == WorkspaceEventKind::Created {
                let prefix = rule
                    .new_channel_prefix
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("oneuptime");
                let slug = format!(
                    "{}-{}",
                    prefix.to_ascii_lowercase(),
                    ctx.resource_id.to_ascii_lowercase()
                );
                create_channels.insert((platform_ord(rule.platform), rule.platform, slug.clone()));
                create_channel_rules
                    .entry((rule.platform, slug))
                    .or_default()
                    .push(rule.id.clone());
            }
        }

        let mut actions = Vec::new();
        for ((_, platform, channel_id), (wants_thread, rule_ids)) in channel_rules {
            let thread_ts = if wants_thread && ctx.event_kind != WorkspaceEventKind::Created {
                ctx.existing_threads
                    .get(&(platform, channel_id.clone()))
                    .cloned()
            } else {
                None
            };
            actions.push(PlannedWorkspaceAction {
                platform,
                channel_id: Some(channel_id),
                create_channel_name: None,
                thread_ts,
                matched_rule_ids: rule_ids,
            });
        }

        for (_, platform, name) in create_channels {
            let matched_rule_ids = create_channel_rules
                .remove(&(platform, name.clone()))
                .unwrap_or_default();
            actions.push(PlannedWorkspaceAction {
                platform,
                channel_id: None,
                create_channel_name: Some(name),
                thread_ts: None,
                matched_rule_ids,
            });
        }

        Ok(actions)
    }
}
