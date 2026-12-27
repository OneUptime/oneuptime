//! What an application's session replay may record: Node's
//! `SessionReplayGateCache` and the settings it reads, from the project's
//! switch and plan and the application's `RumApplication` row.
//!
//! A policy is kept a minute (`POLICY_CACHE_TTL_MS`), whatever it said. A
//! change is felt sooner (`ou_model_hooks::rum_application::replay_gate`): a
//! process that hears of it forgets the project's policies, and one that does
//! not still reads the project's kill key, which an application switched off
//! sets, at most every five seconds.

use crate::replay_artifacts::js_number;
use crate::replay_valkey::ReplayValkey;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::generations::{register_listener, GenerationBumpListener};
use ou_config::js::{trim as trim_js, utf16_len as js_length};
use ou_db_pg::Slug;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use ou_model_hooks::rum_application::normalize_user_property_keys;
use ou_model_hooks::rum_application::replay_gate::{kill_key, REPLAY_SETTINGS_NAMESPACE};
use ou_model_hooks::rum_application::replay_plan::ReplayPlans;
use ou_model_hooks::rum_application::replay_settings::{
    read_allowed_origins, read_capture_trigger, read_consent_mode, read_masking_mode, StoredTexts,
};
use ou_telemetry::ttl_cache::{CacheClock, TtlCache};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

/// How long a policy is kept (`POLICY_CACHE_TTL_MS`).
pub const POLICY_CACHE_TTL: Duration = Duration::from_secs(60);
/// How long a kill key's reading is kept (`KILL_KEY_CACHE_TTL_MS`).
pub const KILL_KEY_CACHE_TTL: Duration = Duration::from_secs(5);
/// How many policies, and kill keys, a process keeps (`MAX_POLICY_CACHE_ENTRIES`).
pub const MAX_POLICY_CACHE_ENTRIES: usize = 10_000;
/// An application's sample percentage when its row has none.
pub const DEFAULT_SESSION_REPLAY_SAMPLE_PERCENTAGE: f64 = 100.0;
/// An application's retention when it asks for none (`DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS`).
pub const DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS: i64 = 7;
/// The retentions a replay may be kept for (`SESSION_REPLAY_ALLOWED_RETENTION_DAYS`).
pub const SESSION_REPLAY_ALLOWED_RETENTION_DAYS: [i64; 5] = [1, 7, 14, 30, 90];

/// Why an application has no policy (`SessionReplayPolicyRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionReplayPolicyRefusal {
    /// The project does not allow replay, or there is no such project.
    ProjectNotAllowed,
    /// The application has replay switched off.
    ApplicationNotEnabled,
    /// No application could be found or made.
    ApplicationUnknown,
    /// The project's kill key is set.
    ProjectKilled,
    /// The project's plan does not include recordings: nobody in it could open one.
    PlanNotIncluded,
    /// The request named no application.
    IdentifierMissing,
}

impl SessionReplayPolicyRefusal {
    /// The refusal as recorders are told it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProjectNotAllowed => "project-not-allowed",
            Self::ApplicationNotEnabled => "application-not-enabled",
            Self::ApplicationUnknown => "application-unknown",
            Self::ProjectKilled => "project-killed",
            Self::PlanNotIncluded => "plan-not-included",
            Self::IdentifierMissing => "app-identifier-missing",
        }
    }
}

/// A read or write of session replay's rows that failed.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct PolicyReadError(pub String);

impl From<sqlx::Error> for PolicyReadError {
    fn from(err: sqlx::Error) -> Self {
        Self(err.to_string())
    }
}

/// The pages an application records (`SessionReplayPageRules`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReplayPageRules {
    /// Only these, when there are any.
    pub record_only: Vec<String>,
    /// Never these.
    pub never_record: Vec<String>,
}

impl SessionReplayPageRules {
    /// The rules that record no page.
    fn no_page() -> Self {
        Self {
            record_only: Vec::new(),
            never_record: vec!["*".to_string()],
        }
    }
}

/// A rage click as the recorder detects it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RageClickRule {
    /// Whether it is detected.
    pub is_enabled: bool,
    /// Clicks it takes.
    pub click_count: i64,
    /// Within how long.
    pub window_ms: i64,
    /// Within how far.
    pub radius_px: i64,
    /// Elements whose clicks never count.
    pub ignore_selectors: Vec<String>,
}

/// A dead click as the recorder detects it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadClickRule {
    /// Whether it is detected.
    pub is_enabled: bool,
    /// How long nothing happens after it.
    pub timeout_ms: i64,
    /// Elements whose clicks never count.
    pub ignore_selectors: Vec<String>,
}

/// A click followed by an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorClickRule {
    /// Whether it is detected.
    pub is_enabled: bool,
    /// Within how long the error follows.
    pub window_ms: i64,
}

/// Reloads in anger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshRageRule {
    /// Whether it is detected.
    pub is_enabled: bool,
    /// Reloads it takes.
    pub reload_count: i64,
    /// Within how many seconds.
    pub window_seconds: i64,
}

/// A signal a customer defined, as saved (`SessionReplayCustomSignal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomSignal {
    /// Its id, or empty.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it watches.
    pub trigger: &'static str,
    /// What it matches.
    pub r#match: String,
    /// Whether it is a frustration.
    pub is_frustration: bool,
    /// Whether it is on.
    pub is_enabled: bool,
}

/// A signal a recorder is told to watch for (`SessionReplayCustomSignalConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomSignalConfig {
    /// Its name.
    pub name: String,
    /// What it watches.
    pub trigger: &'static str,
    /// What it matches.
    pub r#match: String,
    /// Whether it is a frustration.
    pub is_frustration: bool,
}

/// An application's frustration rules, as saved (`SessionReplayFrustrationSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrustrationSettings {
    /// Rage clicks.
    pub rage_click: RageClickRule,
    /// Dead clicks.
    pub dead_click: DeadClickRule,
    /// Error clicks.
    pub error_click: ErrorClickRule,
    /// Refresh rage.
    pub refresh_rage: RefreshRageRule,
    /// Its own signals.
    pub custom_signals: Vec<CustomSignal>,
}

/// The frustration rules a recorder is told (`SessionReplayFrustrationSignalsConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrustrationSignalsConfig {
    /// Rage clicks.
    pub rage_click: RageClickRule,
    /// Dead clicks.
    pub dead_click: DeadClickRule,
    /// Error clicks.
    pub error_click: ErrorClickRule,
    /// Refresh rage.
    pub refresh_rage: RefreshRageRule,
    /// The signals that are on.
    pub custom_signals: Vec<CustomSignalConfig>,
}

/// An application's session replay policy (`SessionReplayGatePolicy`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionReplayGatePolicy {
    /// Its project.
    pub project_id: String,
    /// Its `RumApplication` row.
    pub rum_application_id: String,
    /// The origins its replays may come from; none is any.
    pub allowed_origins: Vec<String>,
    /// How much the recorder masks.
    pub masking_mode: &'static str,
    /// Whether the visitor must consent.
    pub consent_mode: &'static str,
    /// When the recorder uploads.
    pub capture_trigger: &'static str,
    /// The share of sessions recorded.
    pub sample_percentage: f64,
    /// Elements masked.
    pub mask_selectors: Vec<String>,
    /// Elements never recorded.
    pub block_selectors: Vec<String>,
    /// The pages recorded.
    pub page_rules: SessionReplayPageRules,
    /// Event properties shown as they are.
    pub readable_event_property_keys: Vec<String>,
    /// Whether canvases are recorded.
    pub record_canvas: bool,
    /// Whether the visitor's identity is kept.
    pub capture_user_identity: bool,
    /// Whether the visitor's country is kept.
    pub capture_geo: bool,
    /// How many days a replay is kept.
    pub retention_in_days: i64,
    /// The application's monthly budget, if it has one.
    pub monthly_budget_in_gb: Option<f64>,
    /// Errors not counted.
    pub ignore_error_patterns: Vec<String>,
    /// Origins traces are propagated to.
    pub trace_propagation_origins: Vec<String>,
    /// Whether traces are propagated to the page's own origin.
    pub same_origin_trace_propagation: bool,
    /// The largest contentful paint budget.
    pub lcp_budget_ms: f64,
    /// The long task budget.
    pub long_task_budget_ms: f64,
    /// The slow request budget.
    pub slow_request_budget_ms: f64,
    /// The frustration rules.
    pub frustration_signals: FrustrationSignalsConfig,
    /// The id of each signal of the application's own, on or off, by its name
    /// in lower case ([`signal_ids_by_name`]).
    pub custom_signal_ids: BTreeMap<String, String>,
    /// Whether product analytics is on.
    pub is_product_analytics_enabled: bool,
    /// The user properties product analytics keeps.
    pub product_analytics_user_property_keys: Vec<String>,
    /// The row's last change, as the recorder's epoch.
    pub config_epoch: i64,
}

/// An application's policy, or why it has none (`SessionReplayPolicyResolution`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionReplayPolicyResolution {
    /// The policy.
    pub policy: Option<Arc<SessionReplayGatePolicy>>,
    /// Why there is none.
    pub refusal: Option<SessionReplayPolicyRefusal>,
    /// The policy of an application that is not recorded because its project's plan does not
    /// include recordings ([`SessionReplayPolicyRefusal::PlanNotIncluded`]). Its product
    /// analytics events go on by it: every plan reads what is counted of them.
    pub unrecorded: Option<Arc<SessionReplayGatePolicy>>,
}

impl SessionReplayPolicyResolution {
    fn refused(refusal: SessionReplayPolicyRefusal) -> Self {
        Self {
            policy: None,
            refusal: Some(refusal),
            unrecorded: None,
        }
    }

    /// The policy the application's product analytics events go by, recorded or not.
    pub fn events_policy(&self) -> Option<&Arc<SessionReplayGatePolicy>> {
        self.policy.as_ref().or(self.unrecorded.as_ref())
    }
}

/// An application's row as the policy reads it: its id, its last change in
/// milliseconds, and its policy's columns by name, as Node's `appView` has them.
#[derive(Debug, Clone, PartialEq)]
pub struct RumApplicationRow {
    /// Its id.
    pub id: String,
    /// `updatedAt`, in milliseconds.
    pub updated_at_ms: Option<i64>,
    /// The policy's columns.
    pub view: Map<String, Value>,
}

/// What a project lets its applications record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectReplay {
    /// Its switch (`isSessionReplayAllowed`).
    pub is_allowed: bool,
    /// Whether its plan includes recordings.
    pub is_in_plan: bool,
}

/// What `loadPolicy` reads.
#[async_trait]
pub trait SessionReplayPolicySource: Send + Sync + fmt::Debug {
    /// What the project lets its applications record; none for no such project.
    async fn project_replay(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectReplay>, PolicyReadError>;
    /// The project's application of this identifier, whatever its case.
    async fn find_application(
        &self,
        project_id: &str,
        app_identifier: &str,
    ) -> Result<Option<RumApplicationRow>, PolicyReadError>;
    /// Finds or makes the application (`findOrCreateByAppIdentifier`).
    async fn create_application(
        &self,
        project_id: &str,
        app_identifier: &str,
    ) -> Result<(), PolicyReadError>;
}

/// The policy of `app_identifier` in the project, read as Node's `loadPolicy`
/// reads it: an application of a project that allows replay is made on
/// first sight.
pub async fn load_policy(
    source: &dyn SessionReplayPolicySource,
    project_id: &str,
    app_identifier: &str,
) -> Result<SessionReplayPolicyResolution, PolicyReadError> {
    let Some(project) = source.project_replay(project_id).await? else {
        return Ok(SessionReplayPolicyResolution::refused(
            SessionReplayPolicyRefusal::ProjectNotAllowed,
        ));
    };
    let mut app = source.find_application(project_id, app_identifier).await?;
    if app.is_none() {
        if !project.is_allowed {
            return Ok(SessionReplayPolicyResolution::refused(
                SessionReplayPolicyRefusal::ProjectNotAllowed,
            ));
        }
        source
            .create_application(project_id, app_identifier)
            .await?;
        app = source.find_application(project_id, app_identifier).await?;
    }
    let Some(app) = app else {
        return Ok(SessionReplayPolicyResolution::refused(
            SessionReplayPolicyRefusal::ApplicationUnknown,
        ));
    };
    if !project.is_allowed {
        return Ok(SessionReplayPolicyResolution::refused(
            SessionReplayPolicyRefusal::ProjectNotAllowed,
        ));
    }
    if app.view.get("isSessionReplayEnabled") != Some(&Value::Bool(true)) {
        return Ok(SessionReplayPolicyResolution::refused(
            SessionReplayPolicyRefusal::ApplicationNotEnabled,
        ));
    }
    let policy = Some(Arc::new(policy_of(project_id, &app)));
    Ok(if project.is_in_plan {
        SessionReplayPolicyResolution {
            policy,
            refusal: None,
            unrecorded: None,
        }
    } else {
        SessionReplayPolicyResolution {
            unrecorded: policy,
            ..SessionReplayPolicyResolution::refused(SessionReplayPolicyRefusal::PlanNotIncluded)
        }
    })
}

/// The policy an enabled application's row makes.
pub fn policy_of(project_id: &str, app: &RumApplicationRow) -> SessionReplayGatePolicy {
    let view = &app.view;
    let column = |name: &str| view.get(name);
    let is_true = |name: &str| column(name) == Some(&Value::Bool(true));
    let text = |name: &str| column(name).and_then(Value::as_str);
    let mask_selectors = StoredTexts::read(column("sessionReplayMaskSelectors"));
    let block_selectors = StoredTexts::read(column("sessionReplayBlockSelectors"));
    let frustration = normalize_frustration_settings(column("sessionReplayFrustrationSignals"));
    SessionReplayGatePolicy {
        project_id: project_id.to_string(),
        rum_application_id: app.id.clone(),
        allowed_origins: read_allowed_origins(column("sessionReplayAllowedOrigins")),
        masking_mode: read_masking_mode(text("sessionReplayMaskingMode"), &mask_selectors),
        consent_mode: read_consent_mode(text("sessionReplayConsentMode")),
        capture_trigger: read_capture_trigger(text("sessionReplayCaptureTrigger")),
        sample_percentage: read_number(
            column("sessionReplaySamplePercentage"),
            DEFAULT_SESSION_REPLAY_SAMPLE_PERCENTAGE,
        ),
        // What cannot be told may lie in an element that the page itself shows in full.
        mask_selectors: if mask_selectors.is_whole {
            mask_selectors.texts
        } else {
            vec!["*".to_string()]
        },
        block_selectors: block_selectors.texts,
        // Any page may show what cannot be told to be left out.
        page_rules: if block_selectors.is_whole {
            read_page_rules(
                column("sessionReplayRecordOnlyPages"),
                column("sessionReplayNeverRecordPages"),
            )
        } else {
            SessionReplayPageRules::no_page()
        },
        readable_event_property_keys: normalize_user_property_keys(column(
            "sessionReplayReadableEventProperties",
        )),
        record_canvas: is_true("sessionReplayRecordCanvas"),
        capture_user_identity: is_true("sessionReplayCaptureUserIdentity"),
        capture_geo: is_true("sessionReplayCaptureGeo"),
        retention_in_days: application_retention_in_days(read_number(
            column("sessionReplayRetentionInDays"),
            DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS as f64,
        )),
        monthly_budget_in_gb: read_nullable_number(column("sessionReplayMonthlyBudgetInGB")),
        ignore_error_patterns: StoredTexts::read(column("sessionReplayIgnoreErrorPatterns")).texts,
        trace_propagation_origins: StoredTexts::read(column(
            "sessionReplayTracePropagationOrigins",
        ))
        .texts,
        same_origin_trace_propagation: column("sessionReplaySameOriginTracePropagation")
            != Some(&Value::Bool(false)),
        lcp_budget_ms: read_number(column("sessionReplayLcpBudgetMs"), 0.0),
        long_task_budget_ms: read_number(column("sessionReplayLongTaskBudgetMs"), 0.0),
        slow_request_budget_ms: read_number(column("sessionReplaySlowRequestBudgetMs"), 0.0),
        frustration_signals: frustration_signals_config(&frustration),
        custom_signal_ids: signal_ids_by_name(&frustration.custom_signals),
        is_product_analytics_enabled: is_true("isProductAnalyticsEnabled"),
        product_analytics_user_property_keys: normalize_user_property_keys(column(
            "productAnalyticsUserPropertyKeys",
        )),
        config_epoch: app.updated_at_ms.unwrap_or(0),
    }
}

/// How a signal the recorders report by name is filed under the one it is,
/// so an alert on it keeps counting it after a rename
/// (`getSessionReplaySignalIdsByName`): the first of a name has it.
fn signal_ids_by_name(signals: &[CustomSignal]) -> BTreeMap<String, String> {
    let mut ids = BTreeMap::new();
    for signal in signals {
        let name = ou_config::js::trim(&signal.name).to_lowercase();
        if !name.is_empty() && !signal.id.is_empty() {
            ids.entry(name).or_insert_with(|| signal.id.clone());
        }
    }
    ids
}

/// What a process keeps of the projects' policies and kill keys, until it hears that a
/// project's settings changed.
struct Kept {
    policies: Mutex<TtlCache<SessionReplayPolicyResolution>>,
    kills: Mutex<TtlCache<bool>>,
    // Moves on with every change: a policy read before one is not kept after it.
    changes: AtomicU64,
}

impl GenerationBumpListener for Kept {
    fn namespace(&self) -> &str {
        REPLAY_SETTINGS_NAMESPACE
    }

    /// Forgets the project's policies and its kill key (`clearCache`).
    fn apply_remote_bump(&self, project_id: &str, _token: &str) {
        self.changes.fetch_add(1, Ordering::SeqCst);
        self.policies
            .lock()
            .delete_prefix(&policy_key(project_id, ""));
        self.kills.lock().delete(project_id);
    }

    /// Nothing is kept for longer because changes are heard of.
    fn clear_shared(&self) {}
}

/// What a policy is kept under.
fn policy_key(project_id: &str, app_identifier: &str) -> String {
    format!("{project_id}:{}", app_identifier.to_lowercase())
}

/// Session replay's policies, kept as Node's `SessionReplayGateCache` keeps them.
pub struct SessionReplayGate {
    source: Arc<dyn SessionReplayPolicySource>,
    valkey: Option<Arc<dyn ReplayValkey>>,
    clock: Arc<dyn CacheClock>,
    kept: Arc<Kept>,
}

impl fmt::Debug for SessionReplayGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionReplayGate")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl SessionReplayGate {
    /// The policies `source` reads, killed by the keys in `valkey` (none
    /// reads no project as killed, as Node without Valkey does).
    pub fn new(
        source: Arc<dyn SessionReplayPolicySource>,
        valkey: Option<Arc<dyn ReplayValkey>>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        let kept = Arc::new(Kept {
            policies: Mutex::new(TtlCache::new(MAX_POLICY_CACHE_ENTRIES)),
            kills: Mutex::new(TtlCache::new(MAX_POLICY_CACHE_ENTRIES)),
            changes: AtomicU64::new(0),
        });
        let listener: Weak<dyn GenerationBumpListener> = Arc::<Kept>::downgrade(&kept);
        register_listener(listener);
        Self {
            source,
            valkey,
            clock,
            kept,
        }
    }

    /// The policy of `app_identifier` in the project (`resolvePolicy`); an
    /// error when its rows could not be read.
    pub async fn resolve_policy(
        &self,
        project_id: &str,
        app_identifier: &str,
    ) -> Result<SessionReplayPolicyResolution, PolicyReadError> {
        let app_identifier = trim_js(app_identifier);
        if app_identifier.is_empty() {
            return Ok(SessionReplayPolicyResolution::refused(
                SessionReplayPolicyRefusal::IdentifierMissing,
            ));
        }
        let cache_key = policy_key(project_id, app_identifier);
        let cached = self.kept.policies.lock().get(&cache_key, self.clock.now());
        let resolution = match cached {
            Some(cached) => cached,
            None => {
                let changes = self.kept.changes.load(Ordering::SeqCst);
                let loaded = load_policy(self.source.as_ref(), project_id, app_identifier).await?;
                let mut policies = self.kept.policies.lock();
                if changes == self.kept.changes.load(Ordering::SeqCst) {
                    let now = self.clock.now();
                    policies.set(&cache_key, loaded.clone(), POLICY_CACHE_TTL, now);
                }
                loaded
            }
        };
        if resolution.events_policy().is_some() && self.is_project_killed(project_id).await {
            return Ok(SessionReplayPolicyResolution::refused(
                SessionReplayPolicyRefusal::ProjectKilled,
            ));
        }
        Ok(resolution)
    }

    /// Whether the project's kill key is set (`isProjectKilled`): read at
    /// most every five seconds, and not set when it cannot be read.
    async fn is_project_killed(&self, project_id: &str) -> bool {
        if let Some(killed) = self.kept.kills.lock().get(project_id, self.clock.now()) {
            return killed;
        }
        let killed = match &self.valkey {
            None => false,
            Some(valkey) => match valkey.get(&kill_key(project_id)).await {
                Ok(value) => value.is_some(),
                Err(err) => {
                    tracing::warn!("SessionReplayGateCacheStore: could not read the kill key for project {project_id}: {err}");
                    false
                }
            },
        };
        self.kept
            .kills
            .lock()
            .set(project_id, killed, KILL_KEY_CACHE_TTL, self.clock.now());
        killed
    }
}

/// The policy's columns of a `RumApplication` row (`RUM_APPLICATION_POLICY_COLUMNS`).
pub const RUM_APPLICATION_POLICY_COLUMNS: [&str; 25] = [
    "isSessionReplayEnabled",
    "sessionReplayMaskingMode",
    "sessionReplayMaskSelectors",
    "sessionReplayBlockSelectors",
    "sessionReplayRecordOnlyPages",
    "sessionReplayNeverRecordPages",
    "sessionReplayReadableEventProperties",
    "sessionReplayAllowedOrigins",
    "sessionReplayConsentMode",
    "sessionReplayCaptureTrigger",
    "sessionReplaySamplePercentage",
    "sessionReplayCaptureUserIdentity",
    "sessionReplayCaptureGeo",
    "sessionReplayRecordCanvas",
    "sessionReplayRetentionInDays",
    "sessionReplayMonthlyBudgetInGB",
    "sessionReplayIgnoreErrorPatterns",
    "sessionReplayTracePropagationOrigins",
    "sessionReplaySameOriginTracePropagation",
    "sessionReplayLcpBudgetMs",
    "sessionReplayLongTaskBudgetMs",
    "sessionReplaySlowRequestBudgetMs",
    "sessionReplayFrustrationSignals",
    "isProductAnalyticsEnabled",
    "productAnalyticsUserPropertyKeys",
];

/// The longest name, identifier and slug a `RumApplication` row holds.
const RUM_APPLICATION_TEXT_MAX_LENGTH: usize = 100;

/// `ProjectService.findOneBy`: the project's replay switch, and the price of its plan.
const PROJECT_SQL: &str = r#"SELECT "isSessionReplayAllowed", "paymentProviderPlanId" FROM "Project" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#;

/// `RumApplicationService.create`'s insert of an application first seen
/// (`findOrCreateByAppIdentifier`), with the defaults Node gives it.
const CREATE_APPLICATION_SQL: &str = r#"INSERT INTO "RumApplication" ("projectId", name, slug, "appIdentifier", "otelCollectorStatus", "lastSeenAt", "isProductAnalyticsEnabled", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $2, 'connected', $4, true, 1, 'System') RETURNING "_id""#;

/// `RumApplicationService.findOneBy` of the project's application of an
/// identifier, whatever its case (`QueryHelper.findWithSameText`), newest
/// first as Node sorts a read that names no order.
fn find_application_sql() -> String {
    let view: Vec<String> = RUM_APPLICATION_POLICY_COLUMNS
        .iter()
        .map(|column| format!(r#"'{column}', "{column}""#))
        .collect();
    format!(
        r#"SELECT "_id"::text, "updatedAt", jsonb_build_object({}) FROM "RumApplication" WHERE "projectId" = $1::uuid AND LOWER("appIdentifier") = $2 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC, "_id" ASC LIMIT 1"#,
        view.join(", ")
    )
}

/// The policies' rows on PostgreSQL, read and made as Node's services read
/// and make them.
#[derive(Debug, Clone)]
pub struct PgSessionReplayPolicySource {
    pool: PgPool,
    find_sql: String,
    plans: ReplayPlans,
}

impl PgSessionReplayPolicySource {
    /// The rows in `pool`, of a server without billing.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            find_sql: find_application_sql(),
            plans: ReplayPlans::default(),
        }
    }

    /// The same on a server that sells `plans`.
    #[must_use]
    pub fn on_plans(mut self, plans: ReplayPlans) -> Self {
        self.plans = plans;
        self
    }
}

#[async_trait]
impl SessionReplayPolicySource for PgSessionReplayPolicySource {
    async fn project_replay(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectReplay>, PolicyReadError> {
        let project: Option<(Option<bool>, Option<String>)> = sqlx::query_as(PROJECT_SQL)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(project.map(|(is_allowed, plan_id)| ProjectReplay {
            is_allowed: is_allowed == Some(true),
            is_in_plan: self.plans.include_replay(plan_id.as_deref()),
        }))
    }

    async fn find_application(
        &self,
        project_id: &str,
        app_identifier: &str,
    ) -> Result<Option<RumApplicationRow>, PolicyReadError> {
        let row: Option<(String, Option<DateTime<Utc>>, Json<Map<String, Value>>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(self.find_sql.as_str()))
                .bind(project_id)
                .bind(trim_js(&app_identifier.to_lowercase()))
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(id, updated_at, Json(view))| RumApplicationRow {
            id,
            updated_at_ms: updated_at.map(|at| at.timestamp_millis()),
            view,
        }))
    }

    async fn create_application(
        &self,
        project_id: &str,
        app_identifier: &str,
    ) -> Result<(), PolicyReadError> {
        if self
            .find_application(project_id, app_identifier)
            .await?
            .is_some()
        {
            return Ok(());
        }
        // `checkMaxLengthOfFields` refuses what the columns cannot hold, as
        // JavaScript counts it; the refusal is caught as a failed insert.
        let created: Option<Uuid> = if js_length(app_identifier) > RUM_APPLICATION_TEXT_MAX_LENGTH {
            None
        } else {
            let slug = Slug::get_slug(app_identifier, Some(RUM_APPLICATION_TEXT_MAX_LENGTH));
            let create = async {
                let mut transaction = self.pool.begin().await?;
                let id: Uuid = sqlx::query_scalar(CREATE_APPLICATION_SQL)
                    .bind(project_id)
                    .bind(app_identifier)
                    .bind(slug)
                    .bind(chrono::SubsecRound::trunc_subsecs(Utc::now(), 3))
                    .fetch_one(&mut *transaction)
                    .await?;
                queue_rules_of_discovered_resource(
                    &mut transaction,
                    "RumApplication",
                    project_id,
                    &id.to_string(),
                )
                .await?;
                transaction.commit().await?;
                Ok::<_, sqlx::Error>(id)
            };
            create.await.ok()
        };
        if let Some(id) = created {
            // Made through `RumApplicationService.create`, it took its project's label and owner
            // rules (`onCreateSuccess`).
            apply_rules_to_discovered_resource(
                &self.pool,
                "RumApplication",
                project_id,
                &id.to_string(),
            )
            .await;
            return Ok(());
        }
        // Another process may have made it first: it is found then.
        if self
            .find_application(project_id, app_identifier)
            .await?
            .is_some()
        {
            return Ok(());
        }
        Err(PolicyReadError(format!(
            "Failed to create or find RUM application: {app_identifier}"
        )))
    }
}

/// The policy's columns of an application made on first sight, as
/// PostgreSQL makes the row: its columns' defaults, and the product
/// analytics Node switches on for a new application
/// (`applyNewApplicationDefaults`).
pub fn new_application_view() -> Map<String, Value> {
    use serde_json::json;
    let none: [&str; 0] = [];
    [
        ("isSessionReplayEnabled", json!(true)),
        ("sessionReplayMaskingMode", json!("MaskSensitiveInputsOnly")),
        ("sessionReplayMaskSelectors", json!(none)),
        ("sessionReplayBlockSelectors", json!(none)),
        ("sessionReplayRecordOnlyPages", json!(none)),
        ("sessionReplayNeverRecordPages", json!(none)),
        ("sessionReplayReadableEventProperties", json!(none)),
        ("sessionReplayAllowedOrigins", json!(none)),
        ("sessionReplayConsentMode", json!("NotRequired")),
        ("sessionReplayCaptureTrigger", json!("Always")),
        ("sessionReplaySamplePercentage", json!(100)),
        ("sessionReplayCaptureUserIdentity", json!(true)),
        ("sessionReplayCaptureGeo", json!(true)),
        ("sessionReplayRecordCanvas", json!(false)),
        ("sessionReplayRetentionInDays", json!(7)),
        ("sessionReplayMonthlyBudgetInGB", Value::Null),
        ("sessionReplayIgnoreErrorPatterns", json!(none)),
        ("sessionReplayTracePropagationOrigins", json!(none)),
        ("sessionReplaySameOriginTracePropagation", json!(true)),
        ("sessionReplayLcpBudgetMs", json!(0)),
        ("sessionReplayLongTaskBudgetMs", json!(0)),
        ("sessionReplaySlowRequestBudgetMs", json!(0)),
        ("sessionReplayFrustrationSignals", Value::Null),
        ("isProductAnalyticsEnabled", json!(true)),
        ("productAnalyticsUserPropertyKeys", json!(none)),
    ]
    .into_iter()
    .map(|(column, value)| (column.to_string(), value))
    .collect()
}

/// An application's row held in memory.
#[derive(Debug)]
struct HeldApplication {
    project_id: String,
    app_identifier: String,
    row: RumApplicationRow,
}

/// The policies' rows held in memory, for an ingest without PostgreSQL and
/// for tests: projects and applications as they are put, and an application
/// first seen made as PostgreSQL makes it ([`new_application_view`]).
#[derive(Debug, Default)]
pub struct InMemorySessionReplayPolicySource {
    projects: Mutex<Vec<(String, ProjectReplay)>>,
    applications: Mutex<Vec<HeldApplication>>,
}

impl InMemorySessionReplayPolicySource {
    /// No projects and no applications.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the project's `isSessionReplayAllowed`, on a plan that includes recordings.
    pub fn put_project(&self, project_id: &str, allows_replay: bool) {
        self.put_project_replay(
            project_id,
            ProjectReplay {
                is_allowed: allows_replay,
                is_in_plan: true,
            },
        );
    }

    /// Sets what the project lets its applications record.
    pub fn put_project_replay(&self, project_id: &str, replay: ProjectReplay) {
        let mut projects = self.projects.lock();
        projects.retain(|(id, _)| id != project_id);
        projects.push((project_id.to_string(), replay));
    }

    /// Puts the project's application of `app_identifier`, replacing one of
    /// the same identifier.
    pub fn put_application(&self, project_id: &str, app_identifier: &str, row: RumApplicationRow) {
        let mut applications = self.applications.lock();
        applications
            .retain(|held| held.project_id != project_id || held.app_identifier != app_identifier);
        applications.push(HeldApplication {
            project_id: project_id.to_string(),
            app_identifier: app_identifier.to_string(),
            row,
        });
    }
}

#[async_trait]
impl SessionReplayPolicySource for InMemorySessionReplayPolicySource {
    async fn project_replay(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectReplay>, PolicyReadError> {
        Ok(self
            .projects
            .lock()
            .iter()
            .find(|(id, _)| id == project_id)
            .map(|(_, replay)| *replay))
    }

    async fn find_application(
        &self,
        project_id: &str,
        app_identifier: &str,
    ) -> Result<Option<RumApplicationRow>, PolicyReadError> {
        let wanted = trim_js(&app_identifier.to_lowercase()).to_string();
        Ok(self
            .applications
            .lock()
            .iter()
            .rev()
            .find(|held| {
                held.project_id == project_id && held.app_identifier.to_lowercase() == wanted
            })
            .map(|held| held.row.clone()))
    }

    async fn create_application(
        &self,
        project_id: &str,
        app_identifier: &str,
    ) -> Result<(), PolicyReadError> {
        if self
            .find_application(project_id, app_identifier)
            .await?
            .is_none()
        {
            let row = RumApplicationRow {
                id: uuid::Uuid::new_v4().to_string(),
                updated_at_ms: Some(Utc::now().timestamp_millis()),
                view: new_application_view(),
            };
            self.put_application(project_id, app_identifier, row);
        }
        Ok(())
    }
}

/// Whether `origin` may send the application's replays (`isOriginAllowed`).
pub fn is_origin_allowed(policy: &SessionReplayGatePolicy, origin: Option<&str>) -> bool {
    policy.allowed_origins.is_empty()
        || ou_telemetry::auth::OriginAllowList::matches(
            origin.unwrap_or(""),
            &policy.allowed_origins,
        )
}

/// Whether a session falls in the sample (`SessionSampling.isSampled`): its
/// id's FNV-1a bucket of 10,000 under the percentage's share.
pub fn is_sampled(session_id: &str, sample_percentage: f64) -> bool {
    let clamped = if sample_percentage.is_finite() {
        sample_percentage.clamp(0.0, 100.0)
    } else {
        0.0
    };
    if clamped <= 0.0 {
        return false;
    }
    if clamped >= 100.0 {
        return true;
    }
    let mut hash: u32 = 0x811c_9dc5;
    for unit in session_id.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let threshold = (clamped * 100.0).round();
    f64::from(hash % 10_000) < threshold
}

// ============================================================================
// The settings' readers, as Node's Common/Types/Rum reads them.
// ============================================================================

/// A number as `readNumber` takes it: a finite number, or text that is one,
/// else `fallback`.
pub fn read_number(value: Option<&Value>, fallback: f64) -> f64 {
    read_nullable_number(value).unwrap_or(fallback)
}

/// A number as `readNullableNumber` takes it: none for anything else.
pub fn read_nullable_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => Some(js_number(text)).filter(|n| n.is_finite()),
        _ => None,
    }
}

/// `getApplicationSessionReplayRetentionInDays`: the smallest allowed
/// retention at least as long as asked for, at most the longest, and the
/// default for none.
pub fn application_retention_in_days(requested: f64) -> i64 {
    if !requested.is_finite() || requested <= 0.0 {
        return DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS;
    }
    SESSION_REPLAY_ALLOWED_RETENTION_DAYS
        .iter()
        .copied()
        .find(|allowed| requested <= *allowed as f64)
        .unwrap_or(90)
}

/// `readSessionReplayPagePatterns`: none is an empty list; anything but a
/// list of text cannot be read.
fn read_page_patterns(value: Option<&Value>) -> Option<Vec<String>> {
    let entries = match value {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return None,
    };
    let mut patterns: Vec<String> = Vec::new();
    for entry in entries {
        let pattern = trim_js(entry.as_str()?);
        if !pattern.is_empty() && !patterns.iter().any(|p| p == pattern) {
            patterns.push(pattern.to_string());
        }
    }
    Some(patterns)
}

/// `readSessionReplayPageRules`: rules that cannot be read record no page.
pub fn read_page_rules(
    record_only: Option<&Value>,
    never_record: Option<&Value>,
) -> SessionReplayPageRules {
    match (
        read_page_patterns(record_only),
        read_page_patterns(never_record),
    ) {
        (Some(record_only), Some(never_record)) => SessionReplayPageRules {
            record_only,
            never_record,
        },
        _ => SessionReplayPageRules::no_page(),
    }
}

/// An object's fields, or none for anything else (`asRecord`).
fn as_record(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// `readLimitedNumber`: a finite number rounded into `[min, max]`, else `default`.
fn read_limited_number(value: Option<&Value>, (min, max, default): (i64, i64, i64)) -> i64 {
    match value.and_then(Value::as_f64) {
        Some(number) => (number.round() as i64).clamp(min, max),
        None => default,
    }
}

/// `readSelectorList`: at most 20 distinct trimmed selectors of at most 200 units.
fn read_selector_list(value: Option<&Value>) -> Vec<String> {
    let mut selectors: Vec<String> = Vec::new();
    for entry in value.and_then(Value::as_array).into_iter().flatten() {
        let Some(entry) = entry.as_str() else {
            continue;
        };
        let selector = trim_js(entry);
        if selector.is_empty()
            || js_length(selector) > 200
            || selectors.iter().any(|s| s == selector)
        {
            continue;
        }
        selectors.push(selector.to_string());
        if selectors.len() >= 20 {
            break;
        }
    }
    selectors
}

/// The triggers a custom signal may have.
const CUSTOM_SIGNAL_TRIGGERS: [&str; 5] = ["click", "tap", "page", "event", "error"];

/// `readCustomSignal`: none for a signal that cannot be used.
fn read_custom_signal(value: &Value) -> Option<CustomSignal> {
    let record = as_record(Some(value));
    let text = |name: &str| record.get(name).and_then(Value::as_str).map_or("", trim_js);
    let name = text("name");
    let trigger = record
        .get("trigger")
        .and_then(Value::as_str)
        .and_then(|t| {
            CUSTOM_SIGNAL_TRIGGERS
                .iter()
                .copied()
                .find(|known| *known == t)
        })?;
    let matched = text("match");
    let match_max = if trigger == "event" { 64 } else { 200 };
    let anchored = matched.starts_with('/') || matched.starts_with('*');
    let tap_usable = match matched.find('*') {
        None => true,
        Some(star) => star > 0 && star == matched.len() - 1,
    };
    if name.is_empty()
        || js_length(name) > 40
        || matched.is_empty()
        || js_length(matched) > match_max
        || (trigger == "page" && !anchored)
        || (trigger == "tap" && !tap_usable)
    {
        return None;
    }
    Some(CustomSignal {
        id: record
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| js_length(id) <= 64)
            .unwrap_or("")
            .to_string(),
        name: name.to_string(),
        trigger,
        r#match: matched.to_string(),
        is_frustration: record.get("isFrustration") != Some(&Value::Bool(false)),
        is_enabled: record.get("isEnabled") != Some(&Value::Bool(false)),
    })
}

/// `normalizeSessionReplayFrustrationSettings`: the defaults, bounded, for
/// anything missing or out of range, and at most 20 signals, each name once.
pub fn normalize_frustration_settings(value: Option<&Value>) -> FrustrationSettings {
    let record = as_record(value);
    let part = |name: &str| as_record(record.get(name));
    let (rage, dead, error_click, refresh) = (
        part("rageClick"),
        part("deadClick"),
        part("errorClick"),
        part("refreshRage"),
    );
    let enabled = |rule: &Map<String, Value>| rule.get("isEnabled") != Some(&Value::Bool(false));
    let mut custom_signals: Vec<CustomSignal> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for entry in record
        .get("customSignals")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(signal) = read_custom_signal(entry) else {
            continue;
        };
        let key = signal.name.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        custom_signals.push(signal);
        if custom_signals.len() >= 20 {
            break;
        }
    }
    FrustrationSettings {
        rage_click: RageClickRule {
            is_enabled: enabled(&rage),
            click_count: read_limited_number(rage.get("clickCount"), (3, 10, 3)),
            window_ms: read_limited_number(rage.get("windowMs"), (300, 5000, 1000)),
            radius_px: read_limited_number(rage.get("radiusPx"), (5, 200, 30)),
            ignore_selectors: read_selector_list(rage.get("ignoreSelectors")),
        },
        dead_click: DeadClickRule {
            is_enabled: enabled(&dead),
            timeout_ms: read_limited_number(dead.get("timeoutMs"), (500, 10000, 3000)),
            ignore_selectors: read_selector_list(dead.get("ignoreSelectors")),
        },
        error_click: ErrorClickRule {
            is_enabled: enabled(&error_click),
            window_ms: read_limited_number(error_click.get("windowMs"), (100, 5000, 1000)),
        },
        refresh_rage: RefreshRageRule {
            is_enabled: enabled(&refresh),
            reload_count: read_limited_number(refresh.get("reloadCount"), (2, 10, 3)),
            window_seconds: read_limited_number(refresh.get("windowSeconds"), (10, 600, 60)),
        },
        custom_signals,
    }
}

/// `toSessionReplayFrustrationSignalsConfig`: the rules, and the signals that are on.
pub fn frustration_signals_config(settings: &FrustrationSettings) -> FrustrationSignalsConfig {
    FrustrationSignalsConfig {
        rage_click: settings.rage_click.clone(),
        dead_click: settings.dead_click.clone(),
        error_click: settings.error_click.clone(),
        refresh_rage: settings.refresh_rage.clone(),
        custom_signals: settings
            .custom_signals
            .iter()
            .filter(|signal| signal.is_enabled)
            .map(|signal| CustomSignalConfig {
                name: signal.name.clone(),
                trigger: signal.trigger,
                r#match: signal.r#match.clone(),
                is_frustration: signal.is_frustration,
            })
            .collect(),
    }
}
