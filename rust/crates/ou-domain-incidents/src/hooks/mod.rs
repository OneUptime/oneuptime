//! The hooks of the models this crate owns - incidents, alerts, their episodes, on-call duty
//! and postmortems: what Node's `DatabaseService` subclasses for them override, run by
//! `PgService` where Node's `DatabaseService` runs them, so a write through the CRUD API does
//! what the same write does in Node.
//!
//! [`register_model_hooks`] registers every one of them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`. Each domain keeps
//! its hooks in its own module.

mod analytics;
mod calendar_feeds;
mod episode_roles;
mod escalation_rule_entries;
mod external_calendars;
mod feeds;
mod incident_roles;
mod incident_templates;
mod incidents;
mod lifecycle;
mod monitor_holds;
mod moved_together;
mod oncall;
mod paging;
mod postmortem_hooks;
mod public_notes;
mod records;
mod role_feed_text;
mod roles;
mod shift_reminder_logs;
mod state_lists;
mod state_on_update;
pub(crate) mod user_overrides;
mod video_calls;

pub use analytics::{
    FormFollowUpStateChangeNotifier, FormFollowUpStateChangeRelay, IncidentAnalyticsMilestone,
    MeasuredRecordKind, MeasurementAndAnalyticsSink, NoopMeasurementAndAnalyticsSink,
};
pub use calendar_feeds::CALENDAR_FEEDS_FROM_THE_API_MESSAGE;
pub use episode_roles::{
    ALREADY_HOLDS_EPISODE_ROLE_MESSAGE, ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE,
    EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE, EPISODE_ROLE_REQUIRED_MESSAGE,
    MOVE_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE, REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE,
};
pub use external_calendars::EXTERNAL_CALENDAR_LIMIT_MESSAGE;
pub(crate) use feeds::{
    actor_root_props, enqueue_episode_members_added_post, episode_members_added_post,
    raise_episode_severity_via_service, sync_episode_after_member_change,
    sync_episode_count_and_templates, write_feed_entry, FeedEntryWrite, FeedRecordKind,
};
pub use incident_roles::{
    ALREADY_HOLDS_INCIDENT_ROLE_MESSAGE, ALREADY_HOLDS_TARGET_ROLE_MESSAGE,
    MOVE_ONE_ROLE_AT_A_TIME_MESSAGE, NOT_A_PROJECT_MEMBER_ROLE_MESSAGE,
    REASSIGN_ONE_ROLE_AT_A_TIME_MESSAGE, ROLE_HOLDER_REQUIRED_MESSAGE, ROLE_REQUIRED_MESSAGE,
};
pub use incident_templates::unreadable_status_pages_message;
pub use incidents::PRIMARY_ROLE_TAKES_ONE_MESSAGE;
#[cfg(test)]
pub(crate) use lifecycle::TimelineStateLock;
pub use lifecycle::STATE_CHANGED_BY_EPISODE;
pub use monitor_holds::{register_monitor_pause_hooks, MONITOR_STATUS_LOCKED_AFTER_START_MESSAGE};
pub use oncall::{
    OnCallDutyPolicyCreateCarryForward, OnCallRunCreateCarryForward,
    LAST_ACTIVE_ON_CALL_POLICY_MESSAGE, ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE,
    ON_CALL_POLICY_REQUIRED_MESSAGE, ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE,
};
pub use postmortem_hooks::MAX_POSTMORTEM_VERSION_NAME_LENGTH;
pub(crate) use postmortem_hooks::TRACKED_FROM_NOTE_FLAG;
pub use public_notes::{
    APPROVAL_STEP_NEEDS_APPROVER_MESSAGE, ATTACHMENTS_OF_PUBLISHED_NOTE_MESSAGE,
    LAST_APPROVAL_STEP_WHILE_ON_MESSAGE, NOTE_CHANGED_MEANWHILE_MESSAGE,
    ONE_NOTE_AT_A_TIME_MESSAGE, PRIVATE_EPISODE_PUBLIC_NOTE_MESSAGE,
    PRIVATE_INCIDENT_PUBLIC_NOTE_MESSAGE,
};
pub(crate) use records::{follow_on_props, DECLARED_BY_ALERT_INCIDENT_RULE_KEY};
pub use records::{MISSING_ON_CALL_POLICY_MESSAGE, NO_POSTGRES_MESSAGE};
pub use shift_reminder_logs::SHIFT_REMINDER_LOGS_WORKER_ONLY_MESSAGE;
pub use state_on_update::{
    STATE_CHANGED_WITH_ALERT, STATE_CHANGED_WITH_EPISODE, STATE_CHANGED_WITH_INCIDENT,
};
pub use user_overrides::{
    GLOBAL_USER_OVERRIDE_ADD_REFUSAL, GLOBAL_USER_OVERRIDE_DELETE_REFUSAL,
    GLOBAL_USER_OVERRIDE_EDIT_REFUSAL, USER_OVERRIDE_CONFLICT_WHAT_TO_DO,
    USER_OVERRIDE_ENDED_REFUSAL, USER_OVERRIDE_END_IN_PAST_REFUSAL, USER_OVERRIDE_STARTED_REFUSAL,
    USER_OVERRIDE_START_IN_PAST_REFUSAL, USER_OVERRIDE_TEAM_AWAY_REFUSAL,
    USER_OVERRIDE_TEAM_COVER_REFUSAL, USER_OVERRIDE_TEAM_DELETE_REFUSAL,
    USER_OVERRIDE_TEAM_EDIT_REFUSAL, USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL,
    USER_OVERRIDE_TEAM_PERMISSION,
};

use crate::call_transcripts::CallTranscriptsRelay;
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::policy_runs::schedule_roster::ScheduleChangeTellerRelay;
use crate::policy_runs::undelivered_level::UndeliveredLevelsRelay;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessagingRelay, WorkspaceRecord};
use ou_db_pg::{
    DbError, HookContext, HookRegistryError, InteractionProps, OnCreate, PgHookRegistry, PgRow,
};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::{js, record_follow_up, DashboardUrl};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Shared Valkey cache-generation namespace for ongoing maintenance monitor suppression
/// (matches `ou_monitor::maintenance_suppression::MAINTENANCE_SUPPRESSION_NAMESPACE` and Node's
/// `MonitorMaintenanceSuppression.CACHE_NAMESPACE`).
pub const MAINTENANCE_SUPPRESSION_NAMESPACE: &str = "monitor-maintenance-suppression-generation";

/// Shared Valkey cache-generation namespace for "which on-call policies a user is on duty for"
/// (matches Node's `OnDutyPoliciesCache` namespace).
pub const ON_DUTY_POLICIES_CACHE_NAMESPACE: &str = "on-duty-policies-generation";

/// Valkey Pub/Sub channel matching `CacheGenerations.PUBSUB_CHANNEL`.
const CACHE_GENERATIONS_PUBSUB_CHANNEL: &str = "oneuptime:cache-generations:bump";

/// Default 24-hour TTL for per-project cache generation tokens (`GENERATION_TTL_SECONDS`).
const CACHE_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Burst bucket window (seconds) for deduplicating `NetworkSite:RecomputeDueRollups` jobs.
const NETWORK_SITE_ROLLUP_BURST_SECONDS: i64 = 15;

/// Worker job name for rolling up network sites (`NetworkSiteRollupDue`).
const NETWORK_SITE_ROLLUP_JOB: &str = "NetworkSite:RecomputeDueRollups";

/// Optional live collaborative postmortem Markdown reader supplied by the app layer
/// (reading live Yjs state + pending edits from `ou-realtime` before falling back to
/// `IncidentPostmortemDocument.writtenMarkdown` / `Incident.postmortemNote`).
pub type PostmortemMarkdownReader = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Option<String>, DbError>> + Send>>
        + Send
        + Sync,
>;

/// What takes a postmortem note written anywhere but in the postmortem editor - the API, a
/// template, a workflow, OneUptime AI - into the postmortem as people are editing it (Node's
/// `PostmortemCollaboration.onNoteWrittenElsewhere`; here `ou_realtime`'s
/// `publish_external_postmortem_change`): called with the project's id, the incident's id and
/// the note as it was written, empty when it was cleared.
///
/// It runs in the background and is never waited for: it takes the lock of the postmortem's
/// document, which the editor's own write-back holds while it waits for the incident's update.
/// So it says itself what went wrong, and a postmortem that could not take the note reads it
/// again when it is next opened.
pub type PostmortemExternalNoteChangeCallback =
    Arc<dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// The most rows Node reads of a project's list in one go (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// What these hooks need beside the service each write runs through.
#[derive(Clone)]
#[non_exhaustive]
pub struct IncidentsHookDeps {
    /// Whether this server bills its projects (`BILLING_ENABLED`, Node's `IsBillingEnabled`):
    /// only then do a plan's limits hold.
    pub billing_enabled: bool,
    /// The database the services' own statements run in: the numbers a new incident or
    /// alert takes from its project in one statement (`ProjectService.takeNextNumber`), and
    /// the "Created" notification a new one holds for its owners, let go once they are in.
    /// Without it, no incident or alert can be created.
    pub postgres: Option<PgPool>,
    /// Installation encryption secret for private-title episode grouping HMAC keys, and for
    /// the workspace tokens an on-call run's live chat message is edited with.
    pub encryption_secret: String,
    /// The secret it replaces during a rotation (`ENCRYPTION_SECRET_PREVIOUS`).
    pub previous_encryption_secret: Option<String>,
    /// Where the Dashboard is, for the links the on-call and role feed entries hold.
    pub dashboard_url: DashboardUrl,
    /// What tells a change of who is on call at once, once the server hands it over.
    pub schedule_change_teller: ScheduleChangeTellerRelay,
    /// What moves a run on from a level whose every page was reported undelivered, once the
    /// server hands it over.
    pub undelivered_levels: UndeliveredLevelsRelay,
    /// What pages the first level of the on-call runs the hooks write, once the server hands
    /// it over.
    pub run_starter: RunStarterRelay,
    /// Optional live collaborative postmortem Markdown reader (e.g. Yjs state + edit log).
    pub postmortem_markdown_reader: Option<PostmortemMarkdownReader>,
    /// What merges a postmortem note written outside its editor into the postmortem as people
    /// are editing it.
    pub postmortem_external_note_change: Option<PostmortemExternalNoteChangeCallback>,
    /// What the hooks post in a record's channels, invite people to them and set their topic
    /// through (Node's `WorkspaceNotificationRuleService`, `WorkspaceChannelTopic`): the app fills
    /// it with the workspace engine; until then it does nothing, and says so.
    pub workspace_messaging: WorkspaceMessagingRelay,
    /// The project's AI service, once the server hands it over. A new incident's or alert's
    /// automatic investigation asks it whether today's AI budget still lets one be queued.
    pub project_llm: ou_ai::ProjectLlmRelay,
    /// The work on incidents' call transcripts, once the server hands it over: an incident's
    /// call that is deleted takes back through it what was posted of its transcript.
    pub call_transcripts: CallTranscriptsRelay,
    /// Shared cache (Valkey) where failed initial on-call run feed entries are remembered for
    /// worker retry (`OnCallRunStartedFeedPending`, `#15932`).
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Live measurement recomputation & ClickHouse built-in analytics sink (`A4-T2-04`).
    /// Defaults to [`NoopMeasurementAndAnalyticsSink`].
    pub measurement_and_analytics_sink: Arc<dyn MeasurementAndAnalyticsSink>,
    /// Relay notifying public form followers when an incident, alert, or scheduled maintenance
    /// moves to a new current state (`FormFollowUp.tellOfStateChangeInBackground`, `A4-T3-02`).
    pub form_follow_up_state_changes: FormFollowUpStateChangeRelay,
}

impl Default for IncidentsHookDeps {
    fn default() -> Self {
        Self::new(false)
    }
}

impl fmt::Debug for IncidentsHookDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncidentsHookDeps")
            .field("billing_enabled", &self.billing_enabled)
            .field("has_postgres", &self.postgres.is_some())
            .field("has_cache", &self.cache.is_some())
            .field(
                "has_postmortem_markdown_reader",
                &self.postmortem_markdown_reader.is_some(),
            )
            .field(
                "has_postmortem_external_note_change",
                &self.postmortem_external_note_change.is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl IncidentsHookDeps {
    /// What the hooks need on a server that bills its projects or not.
    pub fn new(billing_enabled: bool) -> Self {
        Self {
            billing_enabled,
            postgres: None,
            encryption_secret: String::new(),
            previous_encryption_secret: None,
            dashboard_url: DashboardUrl::default(),
            schedule_change_teller: ScheduleChangeTellerRelay::default(),
            undelivered_levels: UndeliveredLevelsRelay::default(),
            run_starter: RunStarterRelay::default(),
            postmortem_markdown_reader: None,
            postmortem_external_note_change: None,
            workspace_messaging: WorkspaceMessagingRelay::new(),
            project_llm: ou_ai::ProjectLlmRelay::new(),
            call_transcripts: CallTranscriptsRelay::default(),
            cache: None,
            measurement_and_analytics_sink: Arc::new(NoopMeasurementAndAnalyticsSink),
            form_follow_up_state_changes: FormFollowUpStateChangeRelay::new(),
        }
    }

    /// What the hooks write records' feeds and tell their channels with.
    fn feeds(&self) -> RecordFeeds {
        RecordFeeds::new(
            self.dashboard_url.clone(),
            Arc::new(self.workspace_messaging.clone()),
        )
    }

    /// These deps, posting, inviting and setting topics through `workspace_messaging`.
    #[must_use]
    pub fn with_workspace_messaging(
        mut self,
        workspace_messaging: WorkspaceMessagingRelay,
    ) -> Self {
        self.workspace_messaging = workspace_messaging;
        self
    }

    /// These deps, with `pool` as the database the services' own statements run in: the
    /// pool of the `PgService` the hooks are registered in.
    #[must_use]
    pub fn with_postgres(mut self, pool: PgPool) -> Self {
        self.postgres = Some(pool);
        self
    }

    /// These deps, with `secret` used for private-record episode grouping HMAC keys.
    #[must_use]
    pub fn with_encryption_secret(mut self, secret: impl Into<String>) -> Self {
        self.encryption_secret = secret.into();
        self
    }

    /// These deps, with `secret` the encryption secret the current one replaces.
    #[must_use]
    pub fn with_previous_encryption_secret(mut self, secret: Option<String>) -> Self {
        self.previous_encryption_secret = secret;
        self
    }

    /// These deps, with the Dashboard at `dashboard_url`.
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_url: DashboardUrl) -> Self {
        self.dashboard_url = dashboard_url;
        self
    }

    /// These deps, telling a change of who is on call through the teller `relay` holds.
    #[must_use]
    pub fn with_schedule_change_teller(mut self, relay: ScheduleChangeTellerRelay) -> Self {
        self.schedule_change_teller = relay;
        self
    }

    /// These deps, looking at the level of a page reported undelivered again through what
    /// `relay` holds.
    #[must_use]
    pub fn with_undelivered_levels(mut self, relay: UndeliveredLevelsRelay) -> Self {
        self.undelivered_levels = relay;
        self
    }

    /// These deps, starting the on-call runs the hooks write through what `relay` holds.
    #[must_use]
    pub fn with_run_starter(mut self, relay: RunStarterRelay) -> Self {
        self.run_starter = relay;
        self
    }

    /// These deps, with `reader` providing live collaborative postmortem Markdown for
    /// `IncidentPostmortemVersion` snapshots.
    #[must_use]
    pub fn with_postmortem_markdown_reader(mut self, reader: PostmortemMarkdownReader) -> Self {
        self.postmortem_markdown_reader = Some(reader);
        self
    }

    /// These deps, merging a postmortem note written outside its editor into the postmortem as
    /// people are editing it through `callback`. The editor's own write-back says so on its props
    /// ([`WriteSource::PostmortemEditor`](ou_db_pg::WriteSource)) and is not handed back to it.
    #[must_use]
    pub fn with_postmortem_external_note_change(
        mut self,
        callback: PostmortemExternalNoteChangeCallback,
    ) -> Self {
        self.postmortem_external_note_change = Some(callback);
        self
    }

    /// These deps, asking the AI service `relay` holds before an automatic investigation is
    /// queued.
    #[must_use]
    pub fn with_project_llm(mut self, relay: ou_ai::ProjectLlmRelay) -> Self {
        self.project_llm = relay;
        self
    }

    /// These deps, taking back what was posted of a deleted call's transcript through the work on
    /// call transcripts `relay` holds.
    #[must_use]
    pub fn with_call_transcripts(mut self, relay: CallTranscriptsRelay) -> Self {
        self.call_transcripts = relay;
        self
    }

    /// These deps, remembering failed initial on-call run feed entries in `cache` for worker retry.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// These deps, emitting live measurement recomputation and ClickHouse analytics metric
    /// updates through `sink` (`A4-T2-04`).
    #[must_use]
    pub fn with_measurement_and_analytics_sink(
        mut self,
        sink: Arc<dyn MeasurementAndAnalyticsSink>,
    ) -> Self {
        self.measurement_and_analytics_sink = sink;
        self
    }

    /// These deps, notifying public form followers of current state moves through `relay`
    /// (`A4-T3-02`).
    #[must_use]
    pub fn with_form_follow_up_state_changes(
        mut self,
        relay: FormFollowUpStateChangeRelay,
    ) -> Self {
        self.form_follow_up_state_changes = relay;
        self
    }
}

/// Registers the hooks of every model this crate owns into `registry`.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    incident_templates::register(registry)?;
    incidents::register(registry)?;
    oncall::register(registry, deps)?;
    paging::register(registry, deps)?;
    user_overrides::register(registry, deps)?;
    records::register(registry, deps)?;
    calendar_feeds::register(registry)?;
    external_calendars::register(registry, deps)?;
    shift_reminder_logs::register(registry)?;
    state_lists::register(registry, deps.postgres.as_ref())?;
    feeds::register(registry, deps)?;
    lifecycle::register(registry, deps)?;
    monitor_holds::register(registry, deps)?;
    public_notes::register(registry, deps)?;
    postmortem_hooks::register(registry, deps)?;
    episode_roles::register(registry, &deps.workspace_messaging)?;
    incident_roles::register(registry, deps)?;
    video_calls::register(registry, deps)?;
    Ok(())
}

/// The table `name`, which a hook reads or writes beside its own.
fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// A query, select or record of `entries`.
fn object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// Whether `data` holds a value JavaScript reads as true under `column` (`if (data.column)`).
fn is_set(data: &PgRow, column: &str) -> bool {
    !js::is_falsy(data.get(column))
}

/// The project a write names: its `projectId`, else the project the request is made in
/// (`createBy.data.projectId || createBy.props.tenantId`).
fn project_of(data: &PgRow, tenant_id: Option<&str>) -> Option<String> {
    data.get("projectId")
        .and_then(ou_db_pg::relation_id::read)
        .or_else(|| tenant_id.map(str::to_string))
}

/// A whole number `value` holds, as Node reads one a client sent as a number or as text
/// (`typeof value === "string" && value.trim() !== "" ? Number(value) : value`, then
/// `Number.isInteger`): `None` for anything else.
fn whole_number(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
        _ => return None,
    };
    // An i64 holds every whole number Node's bounds let through.
    (number.is_finite() && number.fract() == 0.0 && number.abs() < 9e15).then_some(number as i64)
}

/// Whether `text` is a UUID as Node's `ObjectID.isValidUUID` reads one: eight, four, four,
/// four and twelve hex digits, of either case, joined by hyphens.
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A refusal in Node's words (`BadDataException`).
fn refuse<T>(message: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(message.into()))
}

/// The rows of `table_name` a read as OneUptime finds (`findBy` with `{ isRoot: true }`):
/// `select`'s columns of at most `limit` of them, sorted by `sort` (a column and `ASC` or
/// `DESC`).
async fn find_rows(
    ctx: HookContext<'_>,
    table_name: &str,
    query: Map<String, Value>,
    select: Map<String, Value>,
    sort: Option<(&str, &str)>,
    limit: u32,
) -> Result<Vec<PgRow>, DbError> {
    let sort = sort.map(|(column, direction)| object([(column, json!(direction))]));
    let found = ctx
        .service
        .find_by(
            table(table_name)?,
            query,
            Some(&select),
            sort.as_ref(),
            0,
            limit,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// The rows of `table_name` a read as OneUptime finds: `select`'s columns of the project's
/// list, at most `LIMIT_PER_PROJECT` of them, sorted by `sort`.
async fn read(
    ctx: HookContext<'_>,
    table_name: &str,
    query: Map<String, Value>,
    select: &[&str],
    sort: Option<(&str, &str)>,
) -> Result<Vec<PgRow>, DbError> {
    find_rows(
        ctx,
        table_name,
        query,
        columns(select),
        sort,
        LIMIT_PER_PROJECT,
    )
    .await
}

/// Runs `work` in the background where a Tokio runtime runs the write, else before it answers.
async fn in_the_background(work: impl std::future::Future<Output = ()> + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn(work);
        }
        Err(_) => work.await,
    }
}

/// Whether `user_id` is a member of the project `project_id` - one who accepted their
/// invitation (`TeamMemberService.isUserMemberOfProject`).
async fn is_project_member(
    ctx: HookContext<'_>,
    project_id: &str,
    user_id: &str,
) -> Result<bool, DbError> {
    let query = object([
        ("projectId", json!(project_id)),
        ("userId", json!(user_id)),
        ("hasAcceptedInvitation", json!(true)),
    ]);
    let members = ctx
        .service
        .count_by(
            table("TeamMember")?,
            query,
            None,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(members.count > 0)
}

/// A select of `columns`.
fn columns(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

/// Queues a new record's follow-up job with it, in one write. Should this server stop, the job goes
/// on with the create from what `handed_on` and the create itself hold.
fn queue_follow_up_with_record(
    on_create: &mut OnCreate,
    kind: WorkspaceEventType,
    handed_on: Value,
) {
    let create_by = &on_create.create_by;
    let project_id =
        project_of(&create_by.data, create_by.props.tenant_id.as_deref()).unwrap_or_default();
    let record = WorkspaceRecord::new(project_id, kind, id_of(&create_by.data, "_id"));
    on_create.job = record_follow_up::job_of_create(&record, create_by, handed_on);
}

/// The id `row` holds under `column`, "" for none.
fn id_of(row: &PgRow, column: &str) -> String {
    row.get(column)
        .and_then(ou_db_pg::relation_id::read)
        .unwrap_or_default()
}

/// The moment `at`, as Node writes a `Date`: to the millisecond.
fn millis_text(at: &DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Now (`OneUptimeDate.getCurrentDate()`).
fn now_text() -> String {
    millis_text(&Utc::now())
}

/// The moment `value` holds as Node's `OneUptimeDate.fromString` reads it: text, trimmed, with
/// its offset or, without one, in UTC (the server's clock), or a `Date`/`DateTime` on the
/// wire; `None` for anything else, as Node's invalid date.
pub(crate) fn moment_of(value: &Value) -> Option<DateTime<Utc>> {
    let text = match value {
        Value::String(text) => text.as_str(),
        Value::Object(wire)
            if matches!(
                wire.get("_type").and_then(Value::as_str),
                Some("Date" | "DateTime")
            ) =>
        {
            wire.get("value")?.as_str()?
        }
        _ => return None,
    };
    let text = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.with_timezone(&Utc));
    }
    [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .ok()
            .and_then(|day| day.and_hms_opt(0, 0, 0))
    })
    .map(|at| at.and_utc())
}

/// Bumps a deduplicated set of lowercase project cache-generation keys in `namespace` and
/// announces each new token on Valkey Pub/Sub when backed by Valkey (`CacheGenerations.bump`).
/// Never fails a committed write: cache errors are logged and ignored.
pub(crate) async fn bump_project_cache_generations<I, S>(
    cache: Option<&Arc<dyn CacheBackend>>,
    namespace: &str,
    project_ids: I,
) where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let Some(cache) = cache else {
        return;
    };
    let unique: BTreeSet<String> = project_ids
        .into_iter()
        .map(|id| id.as_ref().trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    for key in unique {
        let token = Uuid::new_v4().to_string();
        let full_key = format!("{namespace}-{key}");
        if let Err(err) = cache
            .set(&full_key, token.clone(), CACHE_GENERATION_TTL)
            .await
        {
            tracing::warn!(
                namespace,
                project_id = %key,
                error = %err,
                "Failed writing cache generation token"
            );
            continue;
        }
        if let Some(valkey) = cache.as_valkey() {
            let payload = json!([namespace, key, token]).to_string();
            if let Err(err) = valkey
                .publish(CACHE_GENERATIONS_PUBSUB_CHANNEL, payload)
                .await
            {
                tracing::debug!(
                    namespace,
                    project_id = %key,
                    error = %err,
                    "Failed publishing cache generation bump (polling fallback still applies)"
                );
            }
        }
    }
}

/// Invalidates `MonitorMaintenanceSuppression` caches for `project_ids` (`A4-T2-10`).
pub(crate) async fn invalidate_maintenance_suppression_projects<I, S>(
    cache: Option<&Arc<dyn CacheBackend>>,
    project_ids: I,
) where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    bump_project_cache_generations(cache, MAINTENANCE_SUPPRESSION_NAMESPACE, project_ids).await;
}

/// Invalidates `OnDutyPoliciesCache` for `project_ids` (`A4-T2-08`).
pub(crate) async fn invalidate_on_duty_policies_projects<I, S>(
    cache: Option<&Arc<dyn CacheBackend>>,
    project_ids: I,
) where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    bump_project_cache_generations(cache, ON_DUTY_POLICIES_CACHE_NAMESPACE, project_ids).await;
}

/// Marks `site_ids` and their ancestor network sites due for immediate health rollup and
/// enqueues `NetworkSite:RecomputeDueRollups` on `ou_jobs` (mirrors Node's
/// `NetworkSiteService.requestRollupsForSitesAndAncestors` and
/// `ScheduledMaintenanceStateTimelineService.recomputeNetworkSiteRollups`, `A4-T2-10`).
pub(crate) async fn request_network_site_rollups(
    pool: &PgPool,
    project_id: Uuid,
    site_ids: &[Uuid],
) {
    if site_ids.is_empty() {
        return;
    }
    let marked = sqlx::query(
        r#"WITH RECURSIVE chain AS (
               SELECT s."_id", s."parentSiteId", 0 AS "level" FROM "NetworkSite" s
               WHERE s."_id" = ANY($2) AND s."projectId" = $1 AND s."deletedAt" IS NULL
             UNION
               SELECT p."_id", p."parentSiteId", c."level" + 1 FROM "NetworkSite" p
               JOIN chain c ON p."_id" = c."parentSiteId"
               WHERE p."projectId" = $1 AND p."deletedAt" IS NULL AND c."level" < 64
           )
           UPDATE "NetworkSite" SET "nextRollupDueAt" = NOW()
           WHERE "_id" IN (SELECT "_id" FROM chain)
             AND ("nextRollupDueAt" IS NULL OR "nextRollupDueAt" > NOW())"#,
    )
    .bind(project_id)
    .bind(site_ids)
    .execute(pool)
    .await;
    if let Err(err) = marked {
        tracing::error!(
            project_id = %project_id,
            error = %err,
            "Failed marking NetworkSite rows due for rollup after ScheduledMaintenance change"
        );
        return;
    }
    let bucket = Utc::now().timestamp() / NETWORK_SITE_ROLLUP_BURST_SECONDS;
    let payload = json!({
        "jobName": NETWORK_SITE_ROLLUP_JOB,
        "data": { "projectId": project_id.to_string() },
    });
    let idempotency_key = format!("network-site-rollup:{project_id}:{bucket}");
    if let Err(err) = sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ('Worker', $1, 'queued', $2, NOW())
           ON CONFLICT DO NOTHING"#,
    )
    .bind(payload)
    .bind(&idempotency_key)
    .execute(pool)
    .await
    {
        tracing::debug!(
            project_id = %project_id,
            error = %err,
            "Could not enqueue NetworkSite:RecomputeDueRollups job; stale-rollup sweep will handle it"
        );
    }
}

/// Loads all `NetworkSite` IDs attached to `event_id` and requests rollups for them + ancestors.
pub(crate) async fn request_network_site_rollups_for_event(
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
) {
    let site_ids: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT "networkSiteId"
           FROM "ScheduledMaintenanceNetworkSite"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(event_id)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                event_id = %event_id,
                error = %err,
                "Failed reading ScheduledMaintenanceNetworkSite rows for rollup recomputation"
            );
            return;
        }
    };
    request_network_site_rollups(pool, project_id, &site_ids).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_moment_is_read_as_node_reads_one() {
        let at = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        };
        assert_eq!(
            moment_of(&json!(" 2026-01-05T10:00:00+01:00 ")),
            at("2026-01-05T09:00:00Z")
        );
        assert_eq!(
            moment_of(&json!("2026-01-05 10:00:00.250")),
            at("2026-01-05T10:00:00.250Z")
        );
        assert_eq!(
            moment_of(&json!("2026-01-05T10:00:00")),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(
            moment_of(&json!("2026-01-05T10:00")),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(moment_of(&json!("2026-01-05")), at("2026-01-05T00:00:00Z"));
        assert_eq!(
            moment_of(&json!({"_type": "DateTime", "value": "2026-01-05T10:00:00Z"})),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(
            moment_of(&json!({"_type": "Date", "value": "2026-01-05T10:00:00Z"})),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(
            moment_of(&json!({"_type": "Name", "value": "2026-01-05"})),
            None
        );
        assert_eq!(moment_of(&json!({"_type": "DateTime", "value": 5})), None);
        assert_eq!(moment_of(&json!({"_type": "DateTime"})), None);
        assert_eq!(moment_of(&json!("soon")), None);
        assert_eq!(moment_of(&json!(5)), None);
    }

    #[test]
    fn a_whole_number_is_one_node_reads_as_one() {
        assert_eq!(whole_number(Some(&json!(60))), Some(60));
        assert_eq!(whole_number(Some(&json!(60.0))), Some(60));
        assert_eq!(whole_number(Some(&json!("0x3C"))), Some(60));
        for value in [
            json!(60.5),
            json!(" "),
            json!(true),
            json!(null),
            json!([60]),
            json!("Infinity"),
            json!(1e300),
        ] {
            assert_eq!(whole_number(Some(&value)), None, "{value}");
        }
        assert_eq!(whole_number(None), None);
    }

    #[test]
    fn a_uuid_is_one_node_reads_as_one() {
        assert!(is_uuid("6F1B8C2E-3d4a-4b5c-8d6e-7f8091a2b3c4"));
        for text in [
            "6f1b8c2e3d4a4b5c8d6e7f8091a2b3c4",
            "{6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4}",
            "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3cg",
            "6f1b8c2e-3d4a-4b5c-8d6e_7f8091a2b3c4",
            "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4é",
        ] {
            assert!(!is_uuid(text), "{text}");
        }
    }

    #[test]
    fn a_table_is_one_the_schema_has() {
        assert!(table("Incident").is_ok());
        assert_eq!(
            table("Nowhere").err(),
            Some(DbError::Database("No table is named Nowhere.".to_string()))
        );
        let data = object([
            ("postedAt", json!("2026-01-05T00:00:00Z")),
            ("blank", json!("")),
        ]);
        assert!(is_set(&data, "postedAt"));
        assert!(!is_set(&data, "blank"));
        assert!(!is_set(&data, "missing"));
    }

    #[test]
    fn a_write_s_project_is_its_own_or_the_request_s() {
        let row = |value: Value| value.as_object().cloned().unwrap_or_default();
        assert_eq!(
            project_of(&row(json!({"projectId": "p1"})), Some("p2")),
            Some("p1".to_string())
        );
        assert_eq!(
            project_of(&row(json!({"projectId": null})), Some("p2")),
            Some("p2".to_string())
        );
        assert_eq!(project_of(&row(json!({})), None), None);
    }
}
