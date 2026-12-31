//! Project activation milestones (`ProjectMilestoneService.ts`, `ActivationMilestone.ts`,
//! `TelemetryMilestones.ts`, #14805).
//!
//! Records each of the 15 activation milestones at most once per project in `"ProjectMilestone"`:
//! - In-process bounded memo (6 h TTL, 100,000 entries) so hot paths (telemetry ingest, check
//!   results, notification status updates) pay a single map lookup once a milestone is known.
//! - Concurrent in-flight coalescing so bursts for a new project share a single `INSERT`.
//! - `ON CONFLICT ("projectId", "milestone") DO NOTHING RETURNING "_id"` guarantees every
//!   milestone is persisted and emitted once across all replicas.
//! - Foreign key violations (`23503`, deleted project) are memoized silently without error logs.
//! - When a telemetry milestone (`FirstLogsReceived`, `FirstTracesReceived`, `FirstMetricsReceived`,
//!   `FirstExceptionsReceived`, `FirstProfilesReceived`, `FirstLlmCallsReceived`) is first kept,
//!   announces [`AccessChange::ProjectUsageChanged`] so open Dashboard menus update immediately.
//! - When an analytics sink (PostHog on OneUptime Cloud) is configured, emits
//!   `activation/<milestone>` with a deterministic RFC 9562 UUIDv8 deduplication key.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use memchr::memmem::Finder;
use ou_wire::{ndjson_rows, text_of_row};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::access_changes::{AccessChange, AccessChangeAnnouncer, AccessChangeRelay};

/// How long this process remembers that `(projectId, milestone)` is kept (6 hours).
const REACHED_MEMO_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// Maximum number of `(projectId, milestone)` pairs kept in the in-process memo.
const REACHED_MEMO_MAX_ENTRIES: usize = 100_000;
/// Postgres SQLSTATE for a foreign-key violation (deleted project).
const FOREIGN_KEY_VIOLATION: &str = "23503";

/// The 15 activation milestones tracked per project (`ActivationMilestone.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivationMilestone {
    /// First monitor of the project created (any type, by anyone).
    FirstMonitorCreated,
    /// First evaluated monitor check result stored.
    FirstCheckResultReceived,
    /// First on-call notification accepted by a provider / answered.
    FirstNotificationDelivered,
    /// First on-call test page acknowledged by a member.
    FirstTestPageAcknowledged,
    /// First incident or alert acknowledged by a person.
    FirstIncidentOrAlertAcknowledged,
    /// Second distinct person accepted an invitation to the project.
    SecondMemberJoined,
    /// First status page resource linked to a monitor or monitor group.
    FirstStatusPageMonitorAdded,
    /// First confirmed, non-unsubscribed status page subscriber.
    FirstStatusPageSubscriberAdded,
    /// First non-archived, non-direct, non-test on-call policy run started.
    FirstOnCallPolicyExecuted,
    /// First log row accepted by ClickHouse.
    FirstLogsReceived,
    /// First span row accepted by ClickHouse.
    FirstTracesReceived,
    /// First metric row accepted by ClickHouse.
    FirstMetricsReceived,
    /// First exception row accepted by ClickHouse.
    FirstExceptionsReceived,
    /// First profile or profile sample row accepted by ClickHouse.
    FirstProfilesReceived,
    /// First GenAI/LLM span (`isLlmSpan = true`) accepted by ClickHouse.
    FirstLlmCallsReceived,
}

impl ActivationMilestone {
    /// Every activation milestone in canonical order.
    pub const ALL: &'static [Self] = &[
        Self::FirstMonitorCreated,
        Self::FirstCheckResultReceived,
        Self::FirstNotificationDelivered,
        Self::FirstTestPageAcknowledged,
        Self::FirstIncidentOrAlertAcknowledged,
        Self::SecondMemberJoined,
        Self::FirstStatusPageMonitorAdded,
        Self::FirstStatusPageSubscriberAdded,
        Self::FirstOnCallPolicyExecuted,
        Self::FirstLogsReceived,
        Self::FirstTracesReceived,
        Self::FirstMetricsReceived,
        Self::FirstExceptionsReceived,
        Self::FirstProfilesReceived,
        Self::FirstLlmCallsReceived,
    ];

    /// Stored string value in `"ProjectMilestone"."milestone"` and analytics suffix.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FirstMonitorCreated => "first_monitor_created",
            Self::FirstCheckResultReceived => "first_check_result_received",
            Self::FirstNotificationDelivered => "first_notification_delivered",
            Self::FirstTestPageAcknowledged => "first_test_page_acknowledged",
            Self::FirstIncidentOrAlertAcknowledged => "first_incident_or_alert_acknowledged",
            Self::SecondMemberJoined => "second_member_joined",
            Self::FirstStatusPageMonitorAdded => "first_status_page_monitor_added",
            Self::FirstStatusPageSubscriberAdded => "first_status_page_subscriber_added",
            Self::FirstOnCallPolicyExecuted => "first_on_call_policy_executed",
            Self::FirstLogsReceived => "first_logs_received",
            Self::FirstTracesReceived => "first_traces_received",
            Self::FirstMetricsReceived => "first_metrics_received",
            Self::FirstExceptionsReceived => "first_exceptions_received",
            Self::FirstProfilesReceived => "first_profiles_received",
            Self::FirstLlmCallsReceived => "first_llm_calls_received",
        }
    }

    /// Analytics event name (`activation/<milestone>`).
    pub fn event_name(self) -> String {
        format!("activation/{}", self.as_str())
    }

    /// Parses a stored milestone string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "first_monitor_created" => Some(Self::FirstMonitorCreated),
            "first_check_result_received" => Some(Self::FirstCheckResultReceived),
            "first_notification_delivered" => Some(Self::FirstNotificationDelivered),
            "first_test_page_acknowledged" => Some(Self::FirstTestPageAcknowledged),
            "first_incident_or_alert_acknowledged" => Some(Self::FirstIncidentOrAlertAcknowledged),
            "second_member_joined" => Some(Self::SecondMemberJoined),
            "first_status_page_monitor_added" => Some(Self::FirstStatusPageMonitorAdded),
            "first_status_page_subscriber_added" => Some(Self::FirstStatusPageSubscriberAdded),
            "first_on_call_policy_executed" => Some(Self::FirstOnCallPolicyExecuted),
            "first_logs_received" => Some(Self::FirstLogsReceived),
            "first_traces_received" => Some(Self::FirstTracesReceived),
            "first_metrics_received" => Some(Self::FirstMetricsReceived),
            "first_exceptions_received" => Some(Self::FirstExceptionsReceived),
            "first_profiles_received" => Some(Self::FirstProfilesReceived),
            "first_llm_calls_received" => Some(Self::FirstLlmCallsReceived),
            _ => None,
        }
    }

    /// Whether reaching this milestone changes a telemetry product's "Not set up" / "In use"
    /// standing (`PRODUCT_USAGE_MILESTONES`, #7465).
    pub const fn is_product_usage_milestone(self) -> bool {
        matches!(
            self,
            Self::FirstLogsReceived
                | Self::FirstTracesReceived
                | Self::FirstMetricsReceived
                | Self::FirstExceptionsReceived
                | Self::FirstProfilesReceived
                | Self::FirstLlmCallsReceived
        )
    }

    /// Maps a ClickHouse telemetry table name (with optional `db.` prefix and `Local` suffix)
    /// to its primary telemetry milestone (`TelemetryMilestones.ts`).
    pub fn of_clickhouse_table(table: &str) -> Option<Self> {
        let base = normalized_clickhouse_table(table);
        match base {
            "LogItemV3" => Some(Self::FirstLogsReceived),
            "SpanItemV3" => Some(Self::FirstTracesReceived),
            "MetricItemV3" => Some(Self::FirstMetricsReceived),
            "ExceptionItemV3" => Some(Self::FirstExceptionsReceived),
            "ProfileItemV3" | "ProfileSampleItemV3" => Some(Self::FirstProfilesReceived),
            _ => None,
        }
    }
}

/// Returns `true` for on-call notification delivery statuses that count as delivered
/// (`ActivationMilestone.ts`, `isNotificationDeliveredStatus`).
pub fn is_notification_delivered_status(status: &str) -> bool {
    matches!(
        status,
        "Sent" | "Acknowledged" | "Passed On" | "Not Answered" | "Sent in Summary"
    )
}

/// Deterministic RFC 9562 UUIDv8 from `key` (`ProductAnalytics.getDeterministicUuid`).
///
/// PostHog deduplicates events sharing `(uuid, event, distinct_id, timestamp)`.
pub fn deterministic_uuid_v8(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Analytics event emitted the first time a project reaches a milestone
/// (`ProjectMilestoneService.sendMilestoneEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MilestoneAnalyticsEvent {
    /// Event name (`activation/<milestone>`).
    pub event_name: String,
    /// Distinct ID (the project creator's email, `Project.createdOwnerEmail`).
    pub distinct_id: String,
    /// Project UUID string.
    pub project_id: String,
    /// Reached milestone.
    pub milestone: ActivationMilestone,
    /// Project plan name (`Project.planName`, empty string when absent).
    pub plan: String,
    /// Timestamp the milestone was reached.
    pub reached_at: DateTime<Utc>,
    /// Non-negative rounded seconds since `Project.createdAt`, when known.
    pub seconds_since_project_created: Option<i64>,
    /// Deduplication key (`activation:<projectId>:<milestone>`).
    pub deduplication_key: String,
}

/// Sink that forwards newly reached milestones to server-side product analytics (PostHog).
#[async_trait]
pub trait MilestoneAnalyticsSink: Send + Sync + fmt::Debug {
    /// Captures a single newly reached milestone event. Must never panic or fail the caller.
    async fn capture(&self, event: MilestoneAnalyticsEvent);
}

#[derive(Default)]
struct ReachedMemo {
    entries: HashMap<String, Instant>,
    order: VecDeque<String>,
}

impl ReachedMemo {
    fn contains_valid(&mut self, key: &str, now: Instant) -> bool {
        if let Some(&expires_at) = self.entries.get(key) {
            if expires_at > now {
                return true;
            }
            self.entries.remove(key);
        }
        false
    }

    fn insert(&mut self, key: String, now: Instant) {
        let expires_at = now + REACHED_MEMO_TTL;
        if self.entries.insert(key.clone(), expires_at).is_none() {
            self.order.push_back(key);
        }
        while self.entries.len() > REACHED_MEMO_MAX_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

/// Service recording per-project activation milestones in PostgreSQL (`ProjectMilestoneService`).
pub struct ProjectMilestones {
    pool: PgPool,
    access_changes: AccessChangeRelay,
    analytics: Option<Arc<dyn MilestoneAnalyticsSink>>,
    memo: Mutex<ReachedMemo>,
    in_flight: Mutex<HashMap<String, Arc<Notify>>>,
}

impl fmt::Debug for ProjectMilestones {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectMilestones")
            .field("has_analytics", &self.analytics.is_some())
            .finish()
    }
}

impl ProjectMilestones {
    /// Creates a new milestone recorder backed by `pool`.
    pub fn new(
        pool: PgPool,
        access_changes: AccessChangeRelay,
        analytics: Option<Arc<dyn MilestoneAnalyticsSink>>,
    ) -> Self {
        Self {
            pool,
            access_changes,
            analytics,
            memo: Mutex::new(ReachedMemo::default()),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    fn memo_key(project_id: &str, milestone: ActivationMilestone) -> String {
        format!("{}:{}", project_id.to_ascii_lowercase(), milestone.as_str())
    }

    /// Returns `true` when this process already knows `(project_id, milestone)` is persisted.
    pub fn is_known_reached(&self, project_id: &str, milestone: ActivationMilestone) -> bool {
        let key = Self::memo_key(project_id, milestone);
        self.memo.lock().contains_valid(&key, Instant::now())
    }

    /// Persists `(project_id, milestone)` if not already recorded, announces
    /// [`AccessChange::ProjectUsageChanged`] for telemetry milestones, and emits the analytics
    /// event once when inserted. Returns `true` iff this call inserted the row. Never panics.
    pub async fn reach(
        &self,
        project_id: &str,
        milestone: ActivationMilestone,
        reached_at: Option<DateTime<Utc>>,
    ) -> bool {
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return false;
        };
        let canonical_project_id = project_uuid.to_string();
        let key = Self::memo_key(&canonical_project_id, milestone);
        let now_inst = Instant::now();
        if self.memo.lock().contains_valid(&key, now_inst) {
            return false;
        }

        // Coalesce concurrent bursts for the same `(project, milestone)` into a single INSERT.
        let (notify, is_leader) = {
            let mut flights = self.in_flight.lock();
            if let Some(existing) = flights.get(&key) {
                (Arc::clone(existing), false)
            } else {
                let notify = Arc::new(Notify::new());
                flights.insert(key.clone(), Arc::clone(&notify));
                (notify, true)
            }
        };

        if !is_leader {
            notify.notified().await;
            return false;
        }

        let result = self
            .keep(
                project_uuid,
                &canonical_project_id,
                milestone,
                reached_at.unwrap_or_else(Utc::now),
                &key,
            )
            .await;

        self.in_flight.lock().remove(&key);
        notify.notify_waiters();
        result
    }

    /// Records `(project_id, milestone)` in a background task (`ProjectMilestoneService.reachInBackground`).
    ///
    /// Costs a single in-process memo lookup with zero task spawn once the milestone is known.
    pub fn reach_in_background(
        self: &Arc<Self>,
        project_id: impl Into<String>,
        milestone: ActivationMilestone,
        reached_at: Option<DateTime<Utc>>,
    ) {
        let project_id = project_id.into();
        if project_id.trim().is_empty() || self.is_known_reached(&project_id, milestone) {
            return;
        }
        let this = Arc::clone(self);
        ou_runtime::requests::spawn(async move {
            let _ = this.reach(&project_id, milestone, reached_at).await;
        });
    }

    /// Checks whether `project_id` has at least two distinct accepted team members and records
    /// [`ActivationMilestone::SecondMemberJoined`] if so (`TeamMemberService.noteSecondMemberJoined`).
    pub async fn note_second_member_joined(&self, project_id: &str) -> bool {
        if self.is_known_reached(project_id, ActivationMilestone::SecondMemberJoined) {
            return false;
        }
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return false;
        };
        let rows: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "hasAcceptedInvitation" = true
                 AND "userId" IS NOT NULL
                 AND "deletedAt" IS NULL
               LIMIT 2"#,
        )
        .bind(project_uuid)
        .fetch_all(&self.pool)
        .await;
        match rows {
            Ok(users) if users.len() >= 2 => {
                self.reach(project_id, ActivationMilestone::SecondMemberJoined, None)
                    .await
            }
            Ok(_) => false,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    error = %err,
                    "Could not check whether a project has a second member"
                );
                false
            }
        }
    }

    /// Spawns [`Self::note_second_member_joined`] in the background unless already known reached.
    pub fn note_second_member_joined_in_background(
        self: &Arc<Self>,
        project_id: impl Into<String>,
    ) {
        let project_id = project_id.into();
        if project_id.trim().is_empty()
            || self.is_known_reached(&project_id, ActivationMilestone::SecondMemberJoined)
        {
            return;
        }
        let this = Arc::clone(self);
        ou_runtime::requests::spawn(async move {
            let _ = this.note_second_member_joined(&project_id).await;
        });
    }

    /// Records, in the background, the first telemetry of each project in a batch somebody sent
    /// and ClickHouse took (`TelemetryMilestones.ts`): of the kind its table holds, and of LLM
    /// calls too for a `SpanItemV3` row with `isLlmSpan`. What OneUptime measures itself is not
    /// given to it.
    pub fn note_clickhouse_insert(self: &Arc<Self>, table: &str, ndjson_bytes: &[u8]) {
        let Some(milestone) = ActivationMilestone::of_clickhouse_table(table) else {
            return;
        };
        let are_spans = milestone == ActivationMilestone::FirstTracesReceived;
        for (project_id, has_llm_calls) in projects_of(ndjson_bytes, are_spans) {
            if has_llm_calls {
                let of_llm_calls = ActivationMilestone::FirstLlmCallsReceived;
                self.reach_in_background(&*project_id, of_llm_calls, None);
            }
            self.reach_in_background(project_id, milestone, None);
        }
    }

    async fn keep(
        &self,
        project_uuid: Uuid,
        canonical_project_id: &str,
        milestone: ActivationMilestone,
        reached_at: DateTime<Utc>,
        memo_key: &str,
    ) -> bool {
        let inserted: Option<Uuid> = match sqlx::query_scalar(
            r#"INSERT INTO "ProjectMilestone" ("projectId", "milestone", "reachedAt", "wasBackfilled", "version",
                   "createdByActorType")
               VALUES ($1, $2, $3, false, 1, 'System')
               ON CONFLICT ("projectId", "milestone") DO NOTHING
               RETURNING "_id""#,
        )
        .bind(project_uuid)
        .bind(milestone.as_str())
        .bind(reached_at)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(id) => id,
            Err(err) => {
                if is_foreign_key_violation(&err) {
                    // The project was deleted: nothing to keep, now or later.
                    self.memo
                        .lock()
                        .insert(memo_key.to_owned(), Instant::now());
                    return false;
                }
                tracing::error!(
                    project_id = %canonical_project_id,
                    milestone = milestone.as_str(),
                    error = %err,
                    "Could not keep a project milestone"
                );
                return false;
            }
        };

        self.memo.lock().insert(memo_key.to_owned(), Instant::now());

        if inserted.is_none() {
            return false;
        }

        if milestone.is_product_usage_milestone() {
            self.access_changes
                .announce(AccessChange::ProjectUsageChanged {
                    project_id: canonical_project_id.to_owned(),
                })
                .await;
        }

        if let Some(analytics) = self.analytics.as_ref() {
            self.send_milestone_event(
                analytics.as_ref(),
                project_uuid,
                canonical_project_id,
                milestone,
                reached_at,
            )
            .await;
        }

        true
    }

    async fn send_milestone_event(
        &self,
        analytics: &dyn MilestoneAnalyticsSink,
        project_uuid: Uuid,
        project_id: &str,
        milestone: ActivationMilestone,
        reached_at: DateTime<Utc>,
    ) {
        let row = match sqlx::query(
            r#"SELECT "createdAt", "planName", "createdOwnerEmail"
               FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    milestone = milestone.as_str(),
                    error = %err,
                    "Could not read project for milestone analytics event"
                );
                return;
            }
        };

        let created_owner_email: String = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .unwrap_or_default();
        if created_owner_email.trim().is_empty() {
            return;
        }
        let plan: String = row
            .try_get::<Option<String>, _>("planName")
            .ok()
            .flatten()
            .unwrap_or_default();
        let created_at: Option<DateTime<Utc>> = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten();
        let seconds_since_project_created = created_at.map(|created| {
            let ms = reached_at.signed_duration_since(created).num_milliseconds();
            let secs = (ms as f64 / 1000.0).round() as i64;
            secs.max(0)
        });

        analytics
            .capture(MilestoneAnalyticsEvent {
                event_name: milestone.event_name(),
                distinct_id: created_owner_email,
                project_id: project_id.to_owned(),
                milestone,
                plan,
                reached_at,
                seconds_since_project_created,
                deduplication_key: format!("activation:{project_id}:{}", milestone.as_str()),
            })
            .await;
    }
}

/// Relay handing milestone recordings to the live [`ProjectMilestones`] once initialized.
///
/// No-op when unfilled (such as standalone in-memory tests).
#[derive(Clone, Default)]
pub struct ProjectMilestonesRelay {
    target: Arc<OnceLock<Arc<ProjectMilestones>>>,
}

impl fmt::Debug for ProjectMilestonesRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectMilestonesRelay")
            .field("filled", &self.target.get().is_some())
            .finish()
    }
}

impl ProjectMilestonesRelay {
    /// Creates an unfilled relay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a relay already backed by `milestones`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn filled(milestones: Arc<ProjectMilestones>) -> Self {
        let relay = Self::new();
        relay.fill(milestones);
        relay
    }

    /// Fills the relay with `milestones` (first fill wins).
    pub fn fill(&self, milestones: Arc<ProjectMilestones>) -> bool {
        self.target.set(milestones).is_ok()
    }

    /// Returns the underlying [`ProjectMilestones`] if filled.
    pub fn get(&self) -> Option<&Arc<ProjectMilestones>> {
        self.target.get()
    }

    /// Records `(project_id, milestone)` in the background when filled.
    pub fn reach_in_background(
        &self,
        project_id: impl Into<String>,
        milestone: ActivationMilestone,
        reached_at: Option<DateTime<Utc>>,
    ) {
        if let Some(milestones) = self.target.get() {
            milestones.reach_in_background(project_id, milestone, reached_at);
        }
    }

    /// Checks and records [`ActivationMilestone::SecondMemberJoined`] in the background when filled.
    pub fn note_second_member_joined_in_background(&self, project_id: impl Into<String>) {
        if let Some(milestones) = self.target.get() {
            milestones.note_second_member_joined_in_background(project_id);
        }
    }
}

/// The name the schema gives the ClickHouse table an insert names: without its database, and
/// without the `Local` of a cluster's own part.
pub fn normalized_clickhouse_table(table: &str) -> &str {
    let unqualified = table.rsplit('.').next().unwrap_or(table);
    unqualified.strip_suffix("Local").unwrap_or(unqualified)
}

/// The projects of `rows`, lines of JSON, and whether one of a project's is a call of an LLM, as
/// spans can be.
fn projects_of(rows: &[u8], are_spans: bool) -> HashMap<String, bool> {
    let mut projects: HashMap<String, bool> = HashMap::new();
    for row in ndjson_rows(rows) {
        let Some(project_id) = text_of_row(row, "projectId") else {
            continue;
        };
        if let Some(has_llm_calls) = projects.get_mut(&*project_id) {
            *has_llm_calls = *has_llm_calls || (are_spans && is_llm_call(row));
        } else if !project_id.is_empty() {
            projects.insert(project_id.into_owned(), are_spans && is_llm_call(row));
        }
    }
    projects
}

/// Whether the span in `row` is a call of an LLM: its `isLlmSpan` is `true` or 1. Nearly every one
/// says `false`, behind all else it holds, and only the others are read whole.
fn is_llm_call(row: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Span {
        #[serde(default, rename = "isLlmSpan")]
        is_llm_call: Value,
    }
    static FIELD: LazyLock<Finder<'static>> = LazyLock::new(|| Finder::new(br#""isLlmSpan""#));
    let says_false = |at: usize| row[at + FIELD.needle().len()..].starts_with(b":false");
    if FIELD.find_iter(row).all(says_false) {
        return false;
    }
    serde_json::from_slice::<Span>(row)
        .is_ok_and(|span| span.is_llm_call == true || span.is_llm_call == 1)
}

fn is_foreign_key_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db_err| db_err.code())
        .is_some_and(|code| code == FOREIGN_KEY_VIOLATION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_uuid_v8_matches_rfc9562_and_is_stable() {
        let a = deterministic_uuid_v8("activation:proj-1:first_monitor_created");
        let b = deterministic_uuid_v8("activation:proj-1:first_monitor_created");
        let c = deterministic_uuid_v8("activation:proj-2:first_monitor_created");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 36);
        let parsed = Uuid::parse_str(&a);
        assert!(parsed.is_ok(), "must be valid UUID: {a}");
        // Version 8 nibble at index 14 ('8') and RFC 4122 variant at index 19 ('8'/'9'/'a'/'b').
        assert_eq!(a.as_bytes()[14], b'8', "version 8 nibble: {a}");
        assert!(
            matches!(a.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
            "RFC 4122 variant: {a}"
        );
    }

    #[test]
    fn milestone_round_trip_and_table_mapping() {
        for &m in ActivationMilestone::ALL {
            assert_eq!(ActivationMilestone::parse(m.as_str()), Some(m));
            assert_eq!(m.event_name(), format!("activation/{}", m.as_str()));
        }
        assert_eq!(
            ActivationMilestone::of_clickhouse_table("oneuptime.LogItemV3Local"),
            Some(ActivationMilestone::FirstLogsReceived)
        );
        assert_eq!(
            ActivationMilestone::of_clickhouse_table("SpanItemV3"),
            Some(ActivationMilestone::FirstTracesReceived)
        );
        assert_eq!(
            ActivationMilestone::of_clickhouse_table("MetricItemV3"),
            Some(ActivationMilestone::FirstMetricsReceived)
        );
        assert_eq!(
            ActivationMilestone::of_clickhouse_table("ExceptionItemV3"),
            Some(ActivationMilestone::FirstExceptionsReceived)
        );
        assert_eq!(
            ActivationMilestone::of_clickhouse_table("ProfileItemV3"),
            Some(ActivationMilestone::FirstProfilesReceived)
        );
        assert_eq!(
            ActivationMilestone::of_clickhouse_table("ProfileSampleItemV3"),
            Some(ActivationMilestone::FirstProfilesReceived)
        );
        assert_eq!(
            ActivationMilestone::of_clickhouse_table("MonitorLogV4"),
            None
        );
    }

    #[test]
    fn notification_delivered_status_matches_node() {
        for ok in [
            "Sent",
            "Acknowledged",
            "Passed On",
            "Not Answered",
            "Sent in Summary",
        ] {
            assert!(is_notification_delivered_status(ok), "{ok}");
        }
        for not_ok in ["Sending", "Held", "Error", "Skipped", ""] {
            assert!(!is_notification_delivered_status(not_ok), "{not_ok}");
        }
    }

    #[test]
    fn stored_rows_say_whose_they_are_and_whose_llm_was_called() {
        let rows = r#"
            {"name":"GET /","attributes":{"projectId":"not this","isLlmSpan":true},"projectId":"shop"}
            {"projectId":"bank","isLlmSpan":false}

            not a row
            {"projectId":"bank","isLlmSpan":1,"durationUnixNano":12}
            {"projectId":"bank","isLlmSpan":0}
            {"isLlmSpan":true,"projectId":"b\u0061kery"}
            {"projectId":"","isLlmSpan":true}
            {"projectId":7,"isLlmSpan":true}
            {"projectId":null}
            {"isLlmSpan":true}
            {"projectId":"farm","isLlmSpan":{"is":true}}
            {"projectId":"mill","events":[{"isLlmSpan":false}],"isLlmSpan": true}
            {"projectId":"dairy","body":nobody reads this}
            {"projectId":"broken","name":"#;
        let mut projects: Vec<_> = projects_of(rows.as_bytes(), true).into_iter().collect();
        projects.sort();
        let expected = [
            ("bakery", true),
            ("bank", true),
            ("dairy", false),
            ("farm", false),
            ("mill", true),
            ("shop", false),
        ];
        assert_eq!(
            projects,
            expected.map(|(id, called)| (id.to_string(), called))
        );
        assert!(projects_of(b"", true).is_empty());
    }

    #[test]
    fn reached_memo_expiry_parse_none_and_unfilled_relay() {
        assert_eq!(ActivationMilestone::parse("unknown_milestone"), None);
        assert!(ActivationMilestone::FirstLogsReceived.is_product_usage_milestone());
        assert!(!ActivationMilestone::FirstMonitorCreated.is_product_usage_milestone());

        // ReachedMemo expiry removes stale entry
        let mut memo = ReachedMemo::default();
        let now = Instant::now();
        memo.insert("p:m".to_string(), now);
        assert!(memo.contains_valid("p:m", now));
        let later = now + REACHED_MEMO_TTL + Duration::from_secs(1);
        assert!(!memo.contains_valid("p:m", later));
        assert!(!memo.entries.contains_key("p:m"));

        // Unfilled ProjectMilestonesRelay is a safe no-op and formats Debug
        let relay = ProjectMilestonesRelay::new();
        assert!(relay.get().is_none());
        assert!(format!("{relay:?}").contains("filled: false"));
        relay.reach_in_background("proj", ActivationMilestone::FirstMonitorCreated, None);
        relay.note_second_member_joined_in_background("proj");
    }
}
