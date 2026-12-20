use super::*;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

// ============================================================================
// Wave 5 Models: SLOs, Status Pages, Scheduled Maintenance, Forms
// ============================================================================

/// SLI type for a Service Level Objective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SliType {
    /// Time-based monitor uptime SLI.
    #[serde(rename = "Monitor Uptime")]
    MonitorUptime,
    /// Span-based request success SLI.
    #[serde(rename = "Request Success")]
    RequestSuccess,
    /// Span-based request latency SLI.
    #[serde(rename = "Request Latency")]
    RequestLatency,
    /// Telemetry metric (Counter or Histogram) SLI.
    #[serde(rename = "Metric")]
    Metric,
}

impl SliType {
    /// Returns `true` for event-based SLIs (`RequestSuccess`, `RequestLatency`, `Metric`).
    pub const fn is_event_sli(self) -> bool {
        matches!(
            self,
            Self::RequestSuccess | Self::RequestLatency | Self::Metric
        )
    }

    /// Returns `true` for trace request SLIs (`RequestSuccess`, `RequestLatency`).
    pub const fn is_request_sli(self) -> bool {
        matches!(self, Self::RequestSuccess | Self::RequestLatency)
    }
}

/// How multi-monitor downtime is combined for Monitor Uptime SLIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SloMultiMonitorMode {
    /// Downtime when any attached monitor is down (interval union).
    #[default]
    AnyDown,
    /// Sum of downtime / sum of monitored seconds across attached monitors.
    MonitorSecondsAverage,
}

/// SLO compliance window kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SloWindowType {
    /// Rolling `window_days` ending at `now`.
    #[default]
    Rolling,
    /// Calendar month in an IANA timezone.
    CalendarMonth,
}

/// SLO health status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SloStatus {
    /// Within error budget.
    #[default]
    Healthy,
    /// Remaining error budget at or below at-risk threshold.
    #[serde(rename = "At Risk")]
    AtRisk,
    /// Error budget exhausted (`<= 0%`).
    #[serde(rename = "Budget Exhausted")]
    BudgetExhausted,
    /// Missing configuration or monitors.
    Misconfigured,
    /// Evaluation paused.
    Paused,
}

/// One monitor status timeline interval used by Monitor Uptime SLIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTimelineEntry {
    /// Monitor ID.
    pub monitor_id: String,
    /// Status ID (compared against downtime status IDs).
    pub status_id: String,
    /// Inclusive start instant.
    pub starts_at: DateTime<Utc>,
    /// Exclusive end instant (`None` = still ongoing at `now`).
    pub ends_at: Option<DateTime<Utc>>,
    /// True when monitoring was turned off or before the monitor's first check.
    pub is_monitoring_off: bool,
}

/// One 5-minute `SloHistory` bucket for request or metric event SLIs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloEventBucket {
    /// Start of the 5-minute bucket.
    pub bucket_start: DateTime<Utc>,
    /// Good event count.
    pub good_count: u64,
    /// Total event count.
    pub total_count: u64,
    /// Optional `resource.service.version` for canary release checks.
    pub service_version: Option<String>,
}

/// Metric SLI kind (`Counter` or `Histogram`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SloMetricKind {
    /// Monotonic counter delta matching `good_filter`.
    Counter,
    /// Explicit-bucket histogram with observations `le <= good_at_or_under`.
    Histogram,
}

/// Metric SLI configuration (`metricQueryConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloMetricQueryConfig {
    /// Metric name (must not start with `oneuptime.`).
    pub metric_name: String,
    /// Counter or Histogram.
    pub kind: SloMetricKind,
    /// Counter good-event attribute filter (e.g., `@http.response.status_code:<500`).
    pub good_filter: Option<String>,
    /// Histogram upper bound for good observations (must be > 0).
    pub good_at_or_under: Option<f64>,
    /// Optional series narrowing filter.
    pub filter: Option<String>,
}

/// Burn rate rule stored on an SLO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloBurnRateRuleRecord {
    /// Rule ID.
    pub id: String,
    /// Parent SLO ID.
    pub slo_id: String,
    /// Project ID.
    pub project_id: String,
    /// Rule name.
    pub name: String,
    /// Share of budget percentage (e.g. 2, 5, 10).
    pub budget_percentage: f64,
    /// Burn rate threshold.
    pub burn_rate_threshold: f64,
    /// Long window minutes.
    pub long_window_in_minutes: u32,
    /// Short window minutes.
    pub short_window_in_minutes: u32,
    /// Optional refire suppression minutes.
    pub refire_suppression_minutes: Option<u32>,
    /// Alert severity preference (`MostSevere` or `LeastSevere`).
    pub alert_severity: String,
    /// Whether rule is enabled.
    pub is_enabled: bool,
}

/// Error budget policy tier stored on an SLO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloErrorBudgetPolicyTierRecord {
    /// Tier ID.
    pub id: String,
    /// Parent SLO ID.
    pub slo_id: String,
    /// Project ID.
    pub project_id: String,
    /// Tier name (`Caution`, `Reliability first`, `Budget exhausted`).
    pub name: String,
    /// Remaining budget threshold percentage (`0..=100`).
    pub threshold_percentage: f64,
    /// Markdown policy agreement ("what we do").
    pub what_we_do: String,
    /// Whether entering this tier freezes deployments.
    pub freezes_deployments: bool,
}

/// Stored Service Level Objective record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloRecord {
    /// SLO UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Human-readable SLO name.
    pub name: String,
    /// SLI type.
    pub sli_type: SliType,
    /// Target percentage (`0 < target < 100`).
    pub target_percentage: f64,
    /// Rolling or CalendarMonth window.
    pub window_type: SloWindowType,
    /// Rolling window days (default 30).
    pub window_days: Option<u32>,
    /// IANA timezone (default `"UTC"`).
    pub timezone: Option<String>,
    /// Multi-monitor combination mode.
    pub multi_monitor_mode: SloMultiMonitorMode,
    /// Attached monitor IDs (for Monitor Uptime).
    pub monitor_ids: Vec<String>,
    /// Monitor ID -> display name mapping (for monthly reports).
    pub monitor_names: BTreeMap<String, String>,
    /// Monitor status IDs considered downtime.
    pub downtime_status_ids: Vec<String>,
    /// Monitor timelines for Monitor Uptime evaluation.
    pub monitor_timelines: Vec<MonitorTimelineEntry>,
    /// Optional `firstMeasuredAt` timestamp per monitor (time before is excluded).
    pub monitor_first_measured_at: BTreeMap<String, DateTime<Utc>>,
    /// 5-minute `SloHistory` event buckets (for Request/Metric SLIs).
    pub event_buckets: Vec<SloEventBucket>,
    /// Optional metric query configuration (for Metric SLIs).
    pub metric_query_config: Option<SloMetricQueryConfig>,
    /// Current status.
    pub status: SloStatus,
    /// At-risk remaining budget threshold percentage (default 25.0).
    pub at_risk_threshold_percentage: f64,
    /// Currently active policy tier ID.
    pub active_policy_tier_id: Option<String>,
    /// Currently active policy tier name.
    pub active_policy_tier_name: Option<String>,
    /// Deploy gate flag (`false` when frozen by policy tier).
    pub deployments_allowed: bool,
    /// Timestamp when deployments were first frozen across consecutive freezing tiers.
    pub deployments_frozen_at: Option<DateTime<Utc>>,
}

/// A custom domain a status page is reached at (a `StatusPageDomain` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageDomainRecord {
    /// The domain (`fullDomain`), e.g. `status.acme.com`.
    pub full_domain: String,
    /// The token its CNAME check looks for (`cnameVerificationToken`).
    pub cname_verification_token: String,
    /// Whether its CNAME points here (`isCnameVerified`).
    pub is_cname_verified: bool,
    /// Whether OneUptime's certificate for it is in (`isSslProvisioned`).
    pub is_ssl_provisioned: bool,
    /// Whether it has a certificate of its own (`isCustomCertificate`).
    pub is_custom_certificate: bool,
}

/// A secret Node keeps hashed (a `HashedString` column and its salt column).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HashedSecret {
    /// The stored hash (`scrypt$…`, or a legacy SHA-256).
    pub hash: String,
    /// Its salt, for a salted hash.
    pub salt: Option<String>,
}

/// A status page that shows its overall status badge (`enableEmbeddedOverallStatus`,
/// not archived), with the token a badge link must carry.
#[derive(Clone, PartialEq, Eq)]
pub struct StatusPageBadgeRecord {
    /// The page's project.
    pub project_id: String,
    /// `embeddedOverallStatusToken` as read (decrypted), when one is set.
    pub token: Option<String>,
}

impl fmt::Debug for StatusPageBadgeRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusPageBadgeRecord")
            .field("project_id", &self.project_id)
            .field("token", &self.token.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// A stored file (a `File` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredFile {
    /// File UUID.
    pub id: String,
    /// The project it was uploaded in, if any (`projectId`).
    pub project_id: Option<String>,
    /// Its name (`name`).
    pub name: String,
    /// Its type, as its uploader gave it (`fileType`).
    pub file_type: String,
    /// Its bytes (`file`).
    pub bytes: Vec<u8>,
}

/// Stored Status Page record: a `StatusPage` row with its domains, files,
/// sign-in providers and embedded forms.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageRecord {
    /// Status Page UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Public page title (`pageTitle`), preferred over internal `name` on public surfaces.
    #[serde(default)]
    pub page_title: Option<String>,
    /// Description / SEO summary.
    pub description: String,
    /// Public page description (`pageDescription`), preferred over internal `description`.
    #[serde(default)]
    pub page_description: Option<String>,
    /// Default language (`defaultLanguage`).
    #[serde(default)]
    pub default_language: Option<String>,
    /// Color theme (`Light`, `Dark`, `System`).
    #[serde(default)]
    pub theme: Option<String>,
    /// Visual theme (`Modern`, `Classic`, etc.).
    #[serde(default)]
    pub visual_theme: Option<String>,
    /// Its custom domains (`StatusPageDomain`).
    pub domains: Vec<StatusPageDomainRecord>,
    /// Whether publicly visible.
    pub is_public: bool,
    /// Whether archived / disabled.
    pub is_archived: bool,
    /// Whether the owning project is blocked.
    #[serde(default)]
    pub is_project_blocked: bool,
    /// The addresses and ranges that may read it, public or not (`ipWhitelist`); none
    /// lets every address in.
    #[serde(default)]
    pub ip_allowlist: Vec<String>,
    /// Whether its readers sign in with single sign-on only (`requireSsoForLogin`).
    #[serde(default)]
    pub require_sso_for_login: bool,
    /// Whether search engine indexing is enabled.
    pub is_search_engine_indexing_enabled: bool,
    /// Its master password, when one is turned on and set
    /// (`enableMasterPassword`, `masterPassword`, `masterPasswordSalt`).
    pub master_password: Option<HashedSecret>,
    /// Whether SSO is enabled.
    pub sso_enabled: bool,
    /// Whether OIDC is enabled.
    pub oidc_enabled: bool,
    /// Enabled SAML SSO providers (used by in-memory store; PostgreSQL reads `"StatusPageSSO"`).
    #[serde(default)]
    pub sso_providers: Vec<Value>,
    /// Enabled OIDC providers (used by in-memory store; PostgreSQL reads `"StatusPageOIDC"`).
    #[serde(default)]
    pub oidc_providers: Vec<Value>,
    /// Whether it shows announcements (`showAnnouncementsOnStatusPage`).
    pub show_announcements: bool,
    /// Whether it shows scheduled maintenance events
    /// (`showScheduledMaintenanceEventsOnStatusPage`).
    pub show_scheduled_maintenance_events: bool,
    /// Embedded form IDs attached to the status page.
    pub embedded_form_ids: Vec<String>,
    /// Its images (favicon, logo, dark-theme-logo, cover-image) by key.
    pub assets: BTreeMap<String, Vec<u8>>,
    /// MIME content types for `assets` keyed by asset name (`"logo"`, `"favicon"`, etc.).
    #[serde(default)]
    pub asset_file_types: BTreeMap<String, String>,
}

/// One header or footer link returned in a status page's master-page payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageLink {
    /// Link UUID (`_id`).
    pub id: String,
    /// Link display title.
    pub title: String,
    /// External target URL; absent for an internal navigation tab.
    pub link: Option<String>,
    /// Internal destination for a custom status page tab; absent for external links.
    #[serde(default)]
    pub navigation_path: Option<String>,
    /// Hidden links are kept for editing but never sent to visitors.
    #[serde(default)]
    pub is_hidden: bool,
    /// Sort order (`order ASC`).
    pub order: Option<i32>,
}

/// Minimal form metadata read by `StatusPageAPI.readMasterPage` to decide `hasForms`.
/// Never serialized into the response.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageForm {
    /// Form UUID.
    pub id: String,
    /// Project UUID owning the form.
    pub project_id: String,
    /// Whether the form is enabled.
    pub is_enabled: bool,
    /// Whether the form requires visitor sign-in.
    pub require_sign_in: bool,
}

/// Ownership metadata (and optional bytes for `POST /master-page`) of a status page image.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageImage {
    /// File UUID (`_id`).
    pub id: String,
    /// Owning project UUID (used by `keepOwnStatusPageImages`, never serialized).
    pub project_id: Option<String>,
    /// File name.
    pub name: String,
    /// File MIME type.
    pub file_type: String,
    /// Raw file bytes (populated only on `POST /master-page`).
    pub bytes: Option<Vec<u8>>,
}

/// Complete settings row and related metadata read by `GET|POST /status-page/master-page/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageRecord {
    /// Status Page UUID (`_id`).
    pub id: String,
    /// Owning project UUID (never serialized).
    pub project_id: String,
    /// Whether the owning project is blocked by a master admin.
    pub is_project_blocked: bool,
    /// Whether the owning project's billing plan includes Forms (`PlanType::Growth`).
    pub project_on_forms_plan: bool,
    /// Whether the status page is archived.
    pub is_archived: bool,
    /// Internal page name (fallback for `pageTitle`; never serialized as `name`).
    pub name: String,
    /// URL slug.
    pub slug: Option<String>,
    /// Cover image file UUID.
    pub cover_image_file_id: Option<String>,
    /// Logo file UUID.
    pub logo_file_id: Option<String>,
    /// Dark theme logo file UUID.
    pub dark_theme_logo_file_id: Option<String>,
    /// Favicon file UUID.
    pub favicon_file_id: Option<String>,
    /// Cover image file record (for ownership check and POST inlining).
    pub cover_image_file: Option<StatusPageMasterPageImage>,
    /// Logo file record.
    pub logo_file: Option<StatusPageMasterPageImage>,
    /// Dark theme logo file record.
    pub dark_theme_logo_file: Option<StatusPageMasterPageImage>,
    /// Favicon file record.
    pub favicon_file: Option<StatusPageMasterPageImage>,
    /// Logo alt text.
    pub logo_alt_text: Option<String>,
    /// Cover image alt text.
    pub cover_image_alt_text: Option<String>,
    /// Public page title.
    pub page_title: Option<String>,
    /// Public page description.
    pub page_description: Option<String>,
    /// Footer copyright text.
    pub copyright_text: Option<String>,
    /// Whether to hide "Powered by OneUptime" branding.
    pub hide_powered_by_oneuptime_branding: bool,
    /// Email subscribers enabled.
    pub enable_email_subscribers: bool,
    /// Slack subscribers enabled.
    pub enable_slack_subscribers: bool,
    /// Microsoft Teams subscribers enabled.
    pub enable_microsoft_teams_subscribers: bool,
    /// Webhook subscribers enabled.
    pub enable_webhook_subscribers: bool,
    /// SMS subscribers enabled.
    pub enable_sms_subscribers: bool,
    /// Whether the status page is public.
    pub is_public_status_page: bool,
    /// Raw `enableMasterPassword` switch stored on the row.
    pub enable_master_password: bool,
    /// Whether a non-empty `masterPassword` hash is stored (hash never leaves server).
    pub has_master_password: bool,
    /// Whether subscribers may choose specific resources.
    pub allow_subscribers_to_choose_resources: bool,
    /// Whether subscribers may choose specific event types.
    pub allow_subscribers_to_choose_event_types: bool,
    /// Whether visitors can select public incident categories.
    #[serde(default)]
    pub allow_subscribers_to_choose_incident_categories: bool,
    /// Whether subscribers are limited to private users.
    pub limit_subscribers_to_private_users: bool,
    /// Whether SSO is required for login.
    pub require_sso_for_login: bool,
    /// Raw `enableMagicLinkLogin` switch stored on the row.
    pub enable_magic_link_login: bool,
    /// Whether incidents tab is shown.
    pub show_incidents_on_status_page: bool,
    /// Whether announcements tab is shown.
    pub show_announcements_on_status_page: bool,
    /// Whether scheduled maintenance tab is shown.
    pub show_scheduled_maintenance_events_on_status_page: bool,
    /// Whether subscriber page is shown.
    pub show_subscriber_page_on_status_page: bool,
    /// Default language code.
    pub default_language: Option<String>,
    /// Enabled language codes JSON array.
    pub enabled_languages: Option<Value>,
    /// Color theme (`Light`, `Dark`, `System`).
    pub theme: Option<String>,
    /// Visual theme preset (`Modern`, `Bold`, `Minimal`, `Compact`).
    pub visual_theme: Option<String>,
    /// IP allowlist text (used only for `isOpenToEveryone`, never serialized).
    pub ip_whitelist: Option<String>,
    /// Custom CSS (populated ONLY when `allowStatusPageCustomizations == true`).
    pub custom_css: Option<String>,
    /// Custom JavaScript (populated ONLY when `allowStatusPageCustomizations == true`).
    pub custom_javascript: Option<String>,
    /// Custom header HTML (populated ONLY when `allowStatusPageCustomizations == true`).
    pub header_html: Option<String>,
    /// Custom footer HTML (populated ONLY when `allowStatusPageCustomizations == true`).
    pub footer_html: Option<String>,
    /// Header links ordered by `order ASC`.
    pub header_links: Vec<StatusPageMasterPageLink>,
    /// Footer links ordered by `order ASC`.
    pub footer_links: Vec<StatusPageMasterPageLink>,
    /// Count of enabled `StatusPageSSO` rows.
    pub has_enabled_sso: u64,
    /// Attached forms read solely to evaluate `hasForms`.
    pub forms: Vec<StatusPageMasterPageForm>,
}

impl Default for StatusPageMasterPageRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            is_project_blocked: false,
            project_on_forms_plan: true,
            is_archived: false,
            name: String::new(),
            slug: None,
            cover_image_file_id: None,
            logo_file_id: None,
            dark_theme_logo_file_id: None,
            favicon_file_id: None,
            cover_image_file: None,
            logo_file: None,
            dark_theme_logo_file: None,
            favicon_file: None,
            logo_alt_text: None,
            cover_image_alt_text: None,
            page_title: None,
            page_description: None,
            copyright_text: None,
            hide_powered_by_oneuptime_branding: false,
            enable_email_subscribers: true,
            enable_slack_subscribers: false,
            enable_microsoft_teams_subscribers: false,
            enable_webhook_subscribers: false,
            enable_sms_subscribers: false,
            is_public_status_page: true,
            enable_master_password: false,
            has_master_password: false,
            allow_subscribers_to_choose_resources: false,
            allow_subscribers_to_choose_event_types: false,
            allow_subscribers_to_choose_incident_categories: false,
            limit_subscribers_to_private_users: false,
            require_sso_for_login: false,
            enable_magic_link_login: true,
            show_incidents_on_status_page: true,
            show_announcements_on_status_page: true,
            show_scheduled_maintenance_events_on_status_page: true,
            show_subscriber_page_on_status_page: true,
            default_language: Some("en".to_string()),
            enabled_languages: None,
            theme: Some("Light".to_string()),
            visual_theme: Some("Modern".to_string()),
            ip_whitelist: None,
            custom_css: None,
            custom_javascript: None,
            header_html: None,
            footer_html: None,
            header_links: Vec::new(),
            footer_links: Vec::new(),
            has_enabled_sso: 0,
            forms: Vec::new(),
        }
    }
}

/// One `InventoryItem` row for Topology queries and in-memory / twin testing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopologyInventoryItemRecord {
    /// Item UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Unique entity key (`entityKey`).
    pub entity_key: String,
    /// Entity type (`entityType`, e.g. `"service"`, `"k8s.pod"`, `"network.device"`).
    pub entity_type: String,
    /// Human-readable display name (`displayName`).
    pub display_name: Option<String>,
    /// Lifecycle source (`"discovered"`, `"inventory"`, `"manual"`).
    pub source: String,
    /// First time observed (`firstSeenAt`).
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Most recent heartbeat (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Linked typed table name (`resourceType`).
    pub resource_type: Option<String>,
    /// Linked typed table UUID (`resourceId`).
    pub resource_id: Option<String>,
    /// Identifying resource attributes (`identifyingAttributes`).
    pub identifying_attributes: Option<Map<String, Value>>,
    /// Descriptive resource attributes (`descriptiveAttributes`).
    pub descriptive_attributes: Option<Map<String, Value>>,
    /// Whether archived (`isArchived`).
    pub is_archived: bool,
    /// Row creation instant (`createdAt`, used for duplicate-key tie-breaking).
    pub created_at: DateTime<Utc>,
}

/// One `InventoryItemRelationship` row for Topology queries and in-memory / twin testing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopologyInventoryRelationshipRecord {
    /// Relationship UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Source entity key (`fromEntityKey`).
    pub from_entity_key: String,
    /// Target entity key (`toEntityKey`).
    pub to_entity_key: String,
    /// Relationship type (`"depends-on"`, `"runs-on"`, `"hosted-on"`, `"part-of"`, `"member-of"`, ...).
    pub relationship_type: String,
    /// Observed call count (`callCount`).
    pub call_count: Option<i64>,
    /// Observed error count (`errorCount`).
    pub error_count: Option<i64>,
    /// Observed average latency in ms (`avgDurationMs`).
    pub avg_duration_ms: Option<i64>,
    /// Most recent observation (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Row creation instant (`createdAt`).
    pub created_at: DateTime<Utc>,
}

/// What a status page shows, as the overview routes here give it. Node
/// builds this from its monitors, incidents, episodes, events and
/// announcements; no store reads it from Node's tables yet, so only the
/// in-memory store holds it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageContent {
    /// Overall status label (e.g. `"Operational"`, `"Degraded"`).
    pub overall_status: String,
    /// Overall uptime percentage.
    pub uptime_percentage: f64,
    /// Listed resource IDs/names.
    pub resources: Vec<Value>,
    /// Public incidents shown on the status page.
    pub incidents: Vec<Value>,
    /// Public episodes shown on the status page.
    pub episodes: Vec<Value>,
    /// Public scheduled maintenance events shown on the status page.
    pub scheduled_maintenances: Vec<Value>,
    /// Public announcements shown on the status page.
    pub announcements: Vec<Value>,
}

/// What the in-memory store answers for a status page's contents, which
/// are read from Node's tables (#14031).
pub const CONTENTS_IN_POSTGRES_ONLY: &str =
    "A status page's contents are read from PostgreSQL, and this server keeps its records in memory.";

/// What files are attached to: the records the attachment routes serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentOwner {
    /// A `StatusPageAnnouncement` (its `StatusPageAnnouncementFile`s).
    StatusPageAnnouncement,
    /// A `ScheduledMaintenancePublicNote` (its `ScheduledMaintenancePublicNoteFile`s).
    ScheduledMaintenancePublicNote,
    /// A `ScheduledMaintenanceInternalNote` (its `ScheduledMaintenanceInternalNoteFile`s).
    ScheduledMaintenanceInternalNote,
}

/// A record files are attached to, as the attachment routes read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentHolder {
    /// Record UUID.
    pub id: String,
    /// What it is.
    pub owner: AttachmentOwner,
    /// Its project.
    pub project_id: String,
    /// Its attached files.
    pub file_ids: Vec<String>,
    /// An announcement's status pages (`AnnouncementStatusPage`).
    pub status_page_ids: Vec<String>,
    /// When an announcement starts showing (`showAnnouncementAt`).
    pub show_at: Option<DateTime<Utc>>,
    /// A note's scheduled maintenance event.
    pub scheduled_maintenance_id: Option<String>,
    /// Whether a public note is published (`isPublished`); one waiting for
    /// approval is shown nowhere.
    pub is_published: bool,
}

/// Status page subscriber record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSubscriberRecord {
    /// Subscriber UUID.
    pub id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Subscriber email/phone/webhook destination.
    pub subscriber_email: Option<String>,
    /// Secret unsubscribe/manage token (never exposed by legacy redirect!).
    pub unsubscribe_token: String,
    /// Whether confirmed.
    pub is_confirmed: bool,
    /// Whether unsubscribed.
    pub is_unsubscribed: bool,
    /// Subscribed resource IDs.
    pub subscribed_resource_ids: Vec<String>,
}

/// Full status page subscriber record covering all 5 contact channels,
/// confirmation codes, language, team-added provenance, and resource/event-type flags
/// (`StatusPageSubscriberService`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSubscriberFull {
    /// Core subscriber fields.
    pub record: StatusPageSubscriberRecord,
    /// SMS phone number (E.164).
    pub subscriber_phone: Option<String>,
    /// Slack incoming webhook URL (stored encrypted in PG).
    pub slack_incoming_webhook_url: Option<String>,
    /// Slack workspace name.
    pub slack_workspace_name: Option<String>,
    /// Microsoft Teams incoming webhook URL (stored encrypted in PG).
    pub microsoft_teams_incoming_webhook_url: Option<String>,
    /// Microsoft Teams workspace name.
    pub microsoft_teams_workspace_name: Option<String>,
    /// Generic webhook URL (stored encrypted in PG).
    pub subscriber_webhook: Option<String>,
    /// 64-hex confirmation code sent in the confirmation link.
    pub subscription_confirmation_token: Option<String>,
    /// Whether the team added this subscriber (dashboard/API/workflow) vs visitor sign-up.
    pub is_added_by_team: bool,
    /// Whether to send the "You have subscribed" welcome message.
    pub send_you_have_subscribed_message: bool,
    /// Normalized subscriber language code (e.g. `"en"`, `"de"`), or `None` for page default.
    pub language: Option<String>,
    /// Creation timestamp (used for 24h confirmation-link expiry & `holdsItsContact`).
    pub created_at: Option<DateTime<Utc>>,
    /// Timestamp when unsubscribed.
    pub unsubscribed_at: Option<DateTime<Utc>>,
    /// Teammate who added this subscriber (for `notifyTeamOfUnsubscribe`).
    pub created_by_user_id: Option<String>,
    /// Whether subscribed to all resources on the status page.
    pub is_subscribed_to_all_resources: bool,
    /// Whether subscribed to all status page event types.
    pub is_subscribed_to_all_event_types: bool,
    /// Specific event types when `is_subscribed_to_all_event_types == false`.
    pub status_page_event_types: Vec<String>,
    /// All categories by default, including categories added later.
    pub is_subscribed_to_all_incident_categories: bool,
    /// Public category IDs selected on this page.
    pub status_page_incident_category_ids: Vec<String>,
}

impl StatusPageSubscriberFull {
    /// Wraps a minimal [`StatusPageSubscriberRecord`] with Node's default extra fields.
    pub fn from_record(record: StatusPageSubscriberRecord) -> Self {
        let all_resources = record.subscribed_resource_ids.is_empty();
        Self {
            record,
            subscriber_phone: None,
            slack_incoming_webhook_url: None,
            slack_workspace_name: None,
            microsoft_teams_incoming_webhook_url: None,
            microsoft_teams_workspace_name: None,
            subscriber_webhook: None,
            subscription_confirmation_token: None,
            is_added_by_team: false,
            send_you_have_subscribed_message: true,
            language: None,
            created_at: None,
            unsubscribed_at: None,
            created_by_user_id: None,
            is_subscribed_to_all_resources: all_resources,
            is_subscribed_to_all_event_types: true,
            status_page_event_types: Vec::new(),
            is_subscribed_to_all_incident_categories: true,
            status_page_incident_category_ids: Vec::new(),
        }
    }
}

/// Page- and project-level subscriber settings read by `StatusPageSubscriberService`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageSubscriberPolicy {
    /// Status Page UUID.
    pub status_page_id: String,
    /// Owning Project UUID.
    pub project_id: String,
    /// Page display title (falls back to name).
    pub page_title: String,
    /// Public base URL of the status page (custom domain or empty to resolve from server config).
    pub status_page_url: String,
    /// Whether the status page is archived.
    pub is_archived: bool,
    /// Whether the owning project is blocked by a master admin.
    pub is_project_blocked: bool,
    /// Whether subscriptions are shown/enabled on the status page (`showSubscriberPageOnStatusPage`).
    pub show_subscriber_page_on_status_page: bool,
    /// Whether the status page is public (`isPublicStatusPage`).
    pub is_public_status_page: bool,
    /// Optional status page logo URL (`{statusPageUrl}/logo` or API logo URL).
    pub logo_url: Option<String>,
    /// Optional custom `ProjectSmtpConfig` ID configured on the status page (`smtpConfigId`).
    pub smtp_config_id: Option<String>,
    /// The page's own Call & SMS config (`callSmsConfigId`): its subscribers are texted through
    /// it, or through the server's settings without one.
    pub call_sms_config_id: Option<String>,
    /// Optional custom email footer text when `enableCustomSubscriberEmailNotificationFooterText` is enabled.
    pub custom_footer_text: Option<String>,
    /// The page's Default Language (`defaultLanguage`): a subscriber without a language of its
    /// own is written to in it (`SubscriberLanguage.getStatusPageLanguage`).
    pub default_language: Option<String>,
    /// Channel enablement flags.
    pub enable_email_subscribers: bool,
    pub enable_sms_subscribers: bool,
    pub enable_slack_subscribers: bool,
    pub enable_microsoft_teams_subscribers: bool,
    pub enable_webhook_subscribers: bool,
    /// Restricts subscribers to private users of the status page (email only).
    pub limit_subscribers_to_private_users: bool,
    /// Optional allowlist of email domains (lowercased, stripped of leading `@`).
    pub allowed_subscriber_email_domains: Vec<String>,
    /// Whether the project is on the Free billing plan.
    pub is_free_plan: bool,
    /// Whether the project's billing subscription is unpaid.
    pub is_subscription_unpaid: bool,
    /// Count of existing active subscribers in the project (for Free plan limit).
    pub project_subscriber_count: u64,
}

impl Default for StatusPageSubscriberPolicy {
    fn default() -> Self {
        Self {
            status_page_id: String::new(),
            project_id: String::new(),
            page_title: String::new(),
            status_page_url: String::new(),
            is_archived: false,
            is_project_blocked: false,
            show_subscriber_page_on_status_page: true,
            is_public_status_page: true,
            logo_url: None,
            smtp_config_id: None,
            call_sms_config_id: None,
            custom_footer_text: None,
            default_language: None,
            enable_email_subscribers: true,
            enable_sms_subscribers: true,
            enable_slack_subscribers: true,
            enable_microsoft_teams_subscribers: true,
            enable_webhook_subscribers: true,
            limit_subscribers_to_private_users: false,
            allowed_subscriber_email_domains: Vec::new(),
            is_free_plan: false,
            is_subscription_unpaid: false,
            project_subscriber_count: 0,
        }
    }
}

/// Outcome returned when `atomic_unsubscribe_subscriber` actually transitions a
/// row from `isUnsubscribed = false` to `true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsubscribedSubscriberOutcome {
    /// Unsubscribed subscriber UUID.
    pub subscriber_id: String,
    /// Owning Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
}

/// Kind of subscriber notification message sent by `StatusPageSubscriberService`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubscriberNotificationKind {
    /// Confirmation link (`confirm-subscription/{id}?verification-token={code}`).
    Confirmation,
    /// Welcome ("You have subscribed") notification.
    Subscribed,
    /// Manage-subscription link (`update-subscription/{id}-{token}`).
    ManageSubscriptionLink,
}

/// Outbound subscriber message dispatched by [`SubscriberNotifier`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberNotificationMessage {
    /// Message kind.
    pub kind: SubscriberNotificationKind,
    /// Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Subscriber UUID.
    pub subscriber_id: String,
    /// Status Page title.
    pub page_title: String,
    /// Channel (`email`, `sms`, `slack`, `microsoft-teams`, `webhook`).
    pub channel: String,
    /// Destination address/phone/webhook URL.
    pub destination: String,
    /// Action link (confirmation link, manage link, or unsubscribe link).
    pub action_url: String,
    /// Unsubscribe link (`{statusPageUrl}/unsubscribe/{id}-{token}`).
    pub unsubscribe_url: String,
    /// Language code if set.
    pub language: Option<String>,
    /// Public status page base URL (`https://...`).
    #[serde(default)]
    pub status_page_url: String,
    /// Optional status page logo URL for branded email templates.
    #[serde(default)]
    pub logo_url: Option<String>,
    /// Whether the status page is public (`isPublicStatusPage`).
    #[serde(default)]
    pub is_public_status_page: bool,
    /// Optional custom `ProjectSmtpConfig` ID (`smtpConfigId`).
    #[serde(default)]
    pub smtp_config_id: Option<String>,
    /// The page's own `ProjectCallSMSConfig` ID (`callSmsConfigId`), which a text goes out
    /// through; the server's settings send it without one.
    #[serde(default)]
    pub call_sms_config_id: Option<String>,
    /// Optional custom email footer text (`subscriberEmailNotificationFooterText`).
    #[serde(default)]
    pub footer_text: Option<String>,
    /// The page's own template of this message on its channel, when it has one that Node
    /// used (`StatusPageSubscriberNotificationTemplate`): an email's with the page's own SMTP
    /// config, a text's with its own Call & SMS config, and for the manage link Slack's and
    /// Microsoft Teams' too.
    #[serde(default)]
    pub template: Option<SubscriberMessageTemplate>,
    /// Whether the team added the subscriber (`isAddedByTeam`): its webhook is held to the
    /// rule for the team's own URLs, as Node's `StatusPageSubscriberWebhookUtil` held it.
    #[serde(default)]
    pub is_added_by_team: bool,
}

/// A status page's own template of a subscriber message
/// (`StatusPageSubscriberNotificationTemplate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberMessageTemplate {
    /// Its email subject (`emailSubject`), a template too; the default subject without one.
    #[serde(default)]
    pub email_subject: Option<String>,
    /// Its body (`templateBody`).
    pub template_body: String,
}

/// Team notification emitted when a team-added subscriber unsubscribes itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamUnsubscribeNotice {
    /// Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Subscriber UUID.
    pub subscriber_id: String,
    /// The status page's name, else its title, else `Status Page` (Node's
    /// `statusPage.name || statusPage.pageTitle || "Status Page"`).
    pub status_page_name: String,
    /// The subscriber's channel, as Node's `StatusPageSubscriberUnsubscribeChannel` names it
    /// (`Email`, `SMS`, `Slack`, `MicrosoftTeams`, `Webhook`).
    pub channel: String,
    /// Its contact on it: the email address, the phone number (not masked), the workspace's
    /// name, or the webhook's host.
    pub contact: String,
    /// Source of unsubscribe (`unsubscribe-link`, `manage-subscription`, etc.).
    pub source: String,
    /// Who is told: the page's owners and the subscriber's creator who are members of the
    /// project, each once.
    pub recipients: Vec<NoticeRecipient>,
    /// When the unsubscribe occurred.
    pub unsubscribed_at: DateTime<Utc>,
    /// Who added the subscriber: the teammate's name, else their email address.
    pub added_by_name: Option<String>,
    /// When the subscriber was added.
    pub added_at: Option<DateTime<Utc>>,
    /// The status page's list of subscribers on the subscriber's channel, in the Dashboard.
    pub subscriber_list_url: String,
}

/// A teammate told that a subscriber the team added unsubscribed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeRecipient {
    /// The teammate's user id.
    pub user_id: String,
    /// Their email address.
    pub email: String,
}

/// OneUptime AI's conversion of one query of a dashboard being imported to
/// PromQL (Node's `ImportQueryConversion`), for `DashboardAPI`'s
/// `/import/convert-query-with-ai`.
#[async_trait]
pub trait ImportQueryConverter: Send + Sync + fmt::Debug {
    /// Converts the query the import's preview sent in `body` (its `language`,
    /// `query` and `variableNames`) for a chart of `project_id`, asked by
    /// `user_id`. Answers `{ promQL, explanation }`.
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
    ) -> Result<Value, DbError>;
}

/// Asynchronous dispatcher for subscriber confirmation, welcome, manage-link,
/// and team unsubscribe notifications (#14032).
#[async_trait]
pub trait SubscriberNotifier: Send + Sync + fmt::Debug {
    /// Sends a confirmation, welcome, or manage-subscription notification.
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage);
    /// Notifies status page owners and the creator when a team-added subscriber unsubscribes.
    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice);
}

/// In-memory recording [`SubscriberNotifier`] used in unit and integration tests.
#[derive(Debug, Default)]
pub struct RecordingSubscriberNotifier {
    pub(super) messages: RwLock<Vec<SubscriberNotificationMessage>>,
    pub(super) team_notices: RwLock<Vec<TeamUnsubscribeNotice>>,
}

impl RecordingSubscriberNotifier {
    /// Snapshot of all dispatched subscriber messages.
    pub fn messages(&self) -> Vec<SubscriberNotificationMessage> {
        self.messages.read().clone()
    }

    /// Snapshot of all dispatched team unsubscribe notices.
    pub fn team_notices(&self) -> Vec<TeamUnsubscribeNotice> {
        self.team_notices.read().clone()
    }
}

#[async_trait]
impl SubscriberNotifier for RecordingSubscriberNotifier {
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage) {
        self.messages.write().push(message);
    }

    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice) {
        self.team_notices.write().push(notice);
    }
}

/// Stored Scheduled Maintenance event (a `ScheduledMaintenance` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledMaintenanceRecord {
    /// Maintenance UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Start instant.
    pub starts_at: DateTime<Utc>,
    /// End instant.
    pub ends_at: DateTime<Utc>,
    /// Its current state's name (`currentScheduledMaintenanceState.name`).
    pub current_state_name: String,
    /// The status pages it is on (`ScheduledMaintenanceStatusPage`).
    pub status_page_ids: Vec<String>,
    /// Whether status pages show it (`isVisibleOnStatusPage`).
    pub is_visible_on_status_page: bool,
    /// When status pages start showing it, if not at once (`publishOnStatusPageAt`).
    pub publish_on_status_page_at: Option<DateTime<Utc>>,
    /// Last modified timestamp (used for `.ics` DTSTAMP).
    pub updated_at: DateTime<Utc>,
}

/// Stored Form record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormRecord {
    /// Form UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Public share key UUID.
    pub share_key: String,
    /// Optional custom domain hostname.
    pub custom_domain: Option<String>,
    /// Optional CNAME verification token.
    pub cname_verification_token: Option<String>,
    /// Form title (`Form.name`).
    pub title: String,
    /// Form description.
    pub description: String,
    /// Questions schema (`Form.fields`).
    pub fields: Vec<Value>,
    /// Whether form is enabled.
    pub is_enabled: bool,
    /// Whether visitors must sign in.
    pub require_sign_in: bool,
    /// Allowed client IP CIDRs/addresses (empty = allow all).
    pub ip_allowlist: Vec<String>,
    /// Record kind created on submit (`Incident`, `ScheduledMaintenance`, `Alert`).
    #[serde(default = "default_form_target_type")]
    pub target_type: String,
    /// Target creation settings (`Form.targetSettings`).
    #[serde(default)]
    pub target_settings: Option<Value>,
    /// Prefill / field-setting templates (`Form.templates`).
    #[serde(default)]
    pub templates: Option<Value>,
    /// Markdown thank-you message shown after submit (`Form.successMessage`).
    #[serde(default)]
    pub success_message: Option<String>,
    /// Whether submitter follow-up links are enabled (`Form.enableFollowUps`).
    #[serde(default = "default_true")]
    pub enable_follow_ups: bool,
    /// Optional logo `File._id` (`Form.logoFileId`).
    #[serde(default)]
    pub logo_file_id: Option<String>,
    /// Optional logo alt text (`Form.logoAltText`).
    #[serde(default)]
    pub logo_alt_text: Option<String>,
    /// Optional favicon `File._id` (`Form.faviconFileId`).
    #[serde(default)]
    pub favicon_file_id: Option<String>,
    /// Owned branding logo `(fileType, bytes)` loaded only when `File.projectId == form.projectId`.
    #[serde(default)]
    pub branding_logo: Option<(String, Vec<u8>)>,
    /// Owned branding favicon `(fileType, bytes)` loaded only when `File.projectId == form.projectId`.
    #[serde(default)]
    pub branding_favicon: Option<(String, Vec<u8>)>,
}

pub(super) fn default_form_target_type() -> String {
    "Incident".to_string()
}

pub(super) fn default_true() -> bool {
    true
}

impl Default for FormRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            share_key: String::new(),
            custom_domain: None,
            cname_verification_token: None,
            title: String::new(),
            description: String::new(),
            fields: Vec::new(),
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: Vec::new(),
            target_type: default_form_target_type(),
            target_settings: None,
            templates: None,
            success_message: None,
            enable_follow_ups: true,
            logo_file_id: None,
            logo_alt_text: None,
            favicon_file_id: None,
            branding_logo: None,
            branding_favicon: None,
        }
    }
}

/// Stored Form follow-up record (submitted request + replies + followers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFollowUpRecord {
    /// Record ID (created incident/alert/request ID).
    pub record_id: String,
    /// Record type (`incident`, `alert`, `request`).
    pub record_type: String,
    /// Form ID.
    pub form_id: String,
    /// Project ID.
    pub project_id: String,
    /// Submitter email.
    pub submitter_email: String,
    /// Submitted answers.
    pub answers: Value,
    /// Replies timeline.
    pub replies: Vec<Value>,
    /// Follower list (`id` -> email).
    pub followers: BTreeMap<String, String>,
    /// Whether submitter stopped following.
    pub stopped_emails: HashSet<String>,
}

/// Additional form sign-in & follow-up flags stored on `"Form"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormSecuritySettings {
    /// Whether only SSO/OIDC sessions count for sign-in (`Form.requireSsoForLogin`).
    pub require_sso_for_login: bool,
    /// Whether follow-ups are enabled on the form (`Form.enableFollowUps`).
    pub enable_follow_ups: bool,
    /// Whether signed-in visitors can view all requests of this form
    /// (`Form.allowSignedInVisitorsToSeeAllRequests`).
    pub allow_signed_in_visitors_to_see_all_requests: bool,
}

impl Default for FormSecuritySettings {
    fn default() -> Self {
        Self {
            require_sso_for_login: false,
            enable_follow_ups: true,
            allow_signed_in_visitors_to_see_all_requests: false,
        }
    }
}

/// Verified live form private-user session (`FormPrivateUserSession` + `FormPrivateUser`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveFormPrivateUserSession {
    /// `FormPrivateUserSession._id`.
    pub session_id: String,
    /// `FormPrivateUser._id`.
    pub private_user_id: String,
    /// Verified private user email (lowercase trimmed).
    pub email: String,
}

/// In-memory seed record for a form private-user session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormPrivateUserSessionRecord {
    /// `FormPrivateUserSession._id`.
    pub session_id: String,
    /// `Form._id`.
    pub form_id: String,
    /// `FormPrivateUser._id`.
    pub private_user_id: String,
    /// `FormPrivateUser.email`.
    pub email: String,
    /// Whether the session is revoked.
    pub is_revoked: bool,
    /// When the session's refresh token expires.
    pub refresh_token_expires_at: DateTime<Utc>,
    /// Whether this row is an unexchanged SSO login-code placeholder.
    pub is_login_code: bool,
    /// Whether the session was created via an active SSO/OIDC provider.
    pub is_sso_session: bool,
}

/// One active follower of a form submission, including its server-side access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFollowerRecord {
    /// `FormSubmissionFollower._id`.
    pub id: String,
    /// Follower email address.
    pub email: String,
    /// Optional follower display name.
    pub name: Option<String>,
    /// Whether this follower is the original submitter.
    pub is_submitter: bool,
    /// Decrypted 64-char hex access token (`FormSubmissionFollower.accessToken`).
    pub access_token: Option<String>,
    /// When the follower was added.
    pub created_at: DateTime<Utc>,
}

/// Detailed form follow-up view for public/custom-domain follow-up routes.
#[derive(Debug, Clone, PartialEq)]
pub struct FormFollowUpDetail {
    /// `FormSubmission._id`.
    pub submission_id: String,
    /// Underlying follow-up record (compatible with `upsert_follow_up`).
    pub record: FormFollowUpRecord,
    /// Active followers with decrypted server-side access tokens (never sent raw in views).
    pub followers: Vec<FormFollowerRecord>,
    /// When the submission was created.
    pub created_at: DateTime<Utc>,
}

// ============================================================================
// Wave 6 Models: Security, Data Observability/Security/Sources, Dashboards,
// Integrations, Topology
// ============================================================================

/// Status of a Security Playbook Run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybookRunStatus {
    /// Queued for execution.
    Queued,
    /// Actively running.
    Running,
    /// Paused awaiting two-person approval.
    #[serde(rename = "Waiting for Approval")]
    WaitingForApproval,
    /// Completed successfully.
    Completed,
    /// Rejected by approver.
    Rejected,
    /// Failed during execution.
    Failed,
}

/// State of a contained target within a playbook step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookStepTarget {
    /// Target identifier (IP, username, host ID).
    pub value: String,
    /// Target kind (`ip`, `user`, `host`).
    pub kind: String,
    /// State (`Pending`, `Contained`, `Skipped`, `Undone`).
    pub state: String,
}

/// One step result inside a Security Playbook Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookStepResult {
    /// Step ID.
    pub step_id: String,
    /// Step index.
    pub step_index: usize,
    /// Step title.
    pub title: String,
    /// Proposed / contained targets.
    pub targets: Vec<PlaybookStepTarget>,
    /// Approval decision (`Approved` / `Rejected`).
    pub decision: Option<String>,
    /// User ID who decided.
    pub decided_by_user_id: Option<String>,
    /// Comment left by approver.
    pub decision_comment: Option<String>,
    /// Kept target values on approval.
    pub kept_targets: Vec<String>,
}

/// Stored Security Playbook Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityPlaybookRunRecord {
    /// Run UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Linked Security Case UUID.
    pub security_case_id: Option<String>,
    /// Playbook display name.
    pub playbook_name: String,
    /// Current status.
    pub status: PlaybookRunStatus,
    /// User ID who started the run (cannot self-approve!).
    pub triggered_by_user_id: String,
    /// Active step index.
    pub current_step_index: usize,
    /// Step results.
    pub step_results: Vec<PlaybookStepResult>,
    /// Monotonic version for atomic compare-and-set.
    pub version: u64,
}

/// Stored Security Case record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseRecord {
    /// Case UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Title.
    pub title: String,
    /// Severity.
    pub severity: String,
    /// Status.
    pub status: String,
    /// Linked incident ID once declared.
    pub declared_incident_id: Option<String>,
    /// AI triage status.
    pub ai_triage_status: String,
    /// AI response status (`Idle`, `Running`, `TakenOver`, `Paged`).
    pub ai_response_status: String,
    /// AI response action statuses (`actionId` -> `Pending` | `Approved` | `Declined`).
    pub ai_response_actions: BTreeMap<String, String>,
    /// Evidence files (`evidenceId` -> `(file_name, bytes)`).
    pub evidence_files: BTreeMap<String, (String, Vec<u8>)>,
    /// Attached event IDs.
    pub attached_events: Vec<Value>,
}

/// Entry served by a Security Blocklist Feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlocklistFeedEntry {
    /// IP address or CIDR (e.g. `"203.0.113.5"` or `"198.51.100.0/24"` or `"2001:db8::/32"`).
    pub address: String,
    /// Whether this entry is IPv6 (`false` = IPv4).
    pub is_ipv6: bool,
    /// Optional comment explaining why it is blocked.
    pub comment: Option<String>,
    /// Whether currently active (non-expired, non-lifted).
    pub active: bool,
}

/// Stored Security Blocklist Feed record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityBlocklistFeedRecord {
    /// Feed UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Feed name.
    pub name: String,
    /// SHA-256 hex digest of current secret (`None` when revoked).
    pub secret_hash: Option<String>,
    /// SHA-256 hex digest of previous secret during 24h rotation grace.
    pub previous_secret_hash: Option<String>,
    /// Expiration instant of the previous secret (24h after rotation).
    pub previous_secret_expires_at: Option<DateTime<Utc>>,
    /// Allowed source firewall IPs (empty = allow any IP).
    pub source_ip_allowlist: Vec<String>,
    /// Active blocked entries for this feed.
    pub entries: Vec<BlocklistFeedEntry>,
    /// Protected addresses and ranges that MUST NEVER appear in the served blocklist, as
    /// [`PlatformStore::hold_blocklist_feed_to_protections`] reads them.
    pub protected_addresses: HashSet<String>,
    /// What would protect an entry could not be read: the feed serves nothing new (HTTP 503 with
    /// Retry-After).
    pub protection_check_unavailable: bool,
    /// Total successful fetches recorded (non-HEAD 200/304).
    pub fetch_count: u64,
    /// Last fetched timestamp.
    pub last_fetched_at: Option<DateTime<Utc>>,
}

/// Stored Data Source record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSourceRecord {
    /// Data source UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Name.
    pub name: String,
    /// Connector type (e.g., `"Prometheus"`, `"Loki"`, `"ClickHouse"`, `"PostgreSQL"`).
    pub data_source_type: String,
    /// Connection endpoint URL (HTTP sources, or `host:port` fallback for DB sources).
    pub endpoint: String,
    /// Database host (PostgreSQL, MySQL, SQL Server, ClickHouse).
    #[serde(default)]
    pub database_host: Option<String>,
    /// Database port.
    #[serde(default)]
    pub database_port: Option<u16>,
    /// Database name.
    #[serde(default)]
    pub database_name: Option<String>,
    /// Username (database or HTTP basic auth).
    #[serde(default)]
    pub username: Option<String>,
    /// Decrypted password (database or HTTP basic auth; never serialize to API responses).
    #[serde(default)]
    pub password: Option<String>,
    /// Decrypted API Bearer token (never serialize to API responses).
    #[serde(default)]
    pub api_token: Option<String>,
    /// Decrypted custom HTTP headers (never serialize to API responses).
    #[serde(default)]
    pub custom_headers: BTreeMap<String, String>,
    /// Additional per-connector options JSON (`sslEnabled`, `elasticsearchIndex`, etc.).
    #[serde(default)]
    pub additional_options: Option<Value>,
}

/// Stored Dashboard record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRecord {
    /// Dashboard UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Title.
    pub name: String,
    /// Description.
    pub description: String,
    /// Public page title (`Dashboard.pageTitle`).
    #[serde(default)]
    pub page_title: String,
    /// Public page description (`Dashboard.pageDescription`).
    #[serde(default)]
    pub page_description: String,
    /// Public theme (`Light`, `Dark`, `System`).
    #[serde(default)]
    pub theme: Option<String>,
    /// Custom domain hostname.
    pub custom_domain: Option<String>,
    /// Whether publicly shared.
    pub is_public: bool,
    /// Whether archived.
    pub is_archived: bool,
    /// Whether master-password protection is enabled (`Dashboard.enableMasterPassword`).
    #[serde(default)]
    pub enable_master_password: bool,
    /// Optional master password hash and salt (when `enableMasterPassword` is true).
    pub master_password: Option<HashedSecret>,
    /// Allowed client IP CIDRs/addresses (empty = allow all).
    #[serde(default)]
    pub ip_whitelist: Vec<String>,
    /// Whether private-user sign-in is required on the public link (`Dashboard.requireSignIn`).
    #[serde(default)]
    pub require_sign_in: bool,
    /// Whether its private users sign in with single sign-on only (`requireSsoForLogin`).
    #[serde(default)]
    pub require_sso_for_login: bool,
    /// Whether the owning project is blocked: its public link then answers no one.
    #[serde(default)]
    pub is_project_blocked: bool,
    /// Owned favicon `File._id`.
    #[serde(default)]
    pub favicon_file_id: Option<String>,
    /// Owned light-theme logo `File._id`.
    #[serde(default)]
    pub logo_file_id: Option<String>,
    /// Owned dark-theme logo `File._id`.
    #[serde(default)]
    pub dark_theme_logo_file_id: Option<String>,
    /// Stored PromQL widget queries (`widgetId` -> PromQL expression).
    pub stored_promql_queries: BTreeMap<String, String>,
    /// Widget config JSON.
    pub view_config: Value,
    /// Asset bytes (favicon, logo, dark-theme-logo).
    pub assets: BTreeMap<String, Vec<u8>>,
    /// Asset MIME types (`favicon`, `logo`, `dark-theme-logo`).
    #[serde(default)]
    pub asset_file_types: BTreeMap<String, String>,
}

impl Default for DashboardRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            name: String::new(),
            description: String::new(),
            page_title: String::new(),
            page_description: String::new(),
            theme: None,
            custom_domain: None,
            is_public: false,
            is_archived: false,
            enable_master_password: false,
            master_password: None,
            ip_whitelist: Vec::new(),
            require_sign_in: false,
            require_sso_for_login: false,
            is_project_blocked: false,
            favicon_file_id: None,
            logo_file_id: None,
            dark_theme_logo_file_id: None,
            stored_promql_queries: BTreeMap::new(),
            view_config: Value::Object(Map::new()),
            assets: BTreeMap::new(),
            asset_file_types: BTreeMap::new(),
        }
    }
}

/// Verifies a presented master password against `stored` using the current
/// encryption secret (or `previous_encryption_secret` during rotation),
/// matching Node's `DatabaseService.verifyHashedColumnValue`.
///
/// - Returns `None` when the password does not match.
/// - Returns `Some(None)` when valid under the current secret and already at
///   current scrypt parameters (`!ou_crypto::password_needs_upgrade`).
/// - Returns `Some(Some(upgraded))` when valid AND the hash was verified under
///   `previous_encryption_secret` OR `ou_crypto::password_needs_upgrade` is true,
///   providing a freshly salted current-scrypt `HashedSecret` to persist.
pub fn verify_and_upgrade_master_password(
    supplied: &str,
    stored: &HashedSecret,
    config: &PlatformConfig,
) -> Option<Option<HashedSecret>> {
    if supplied.is_empty() || stored.hash.is_empty() {
        return None;
    }
    let valid_current = ou_crypto::verify_password(
        supplied,
        &stored.hash,
        stored.salt.as_deref(),
        &config.encryption_secret,
    )
    .unwrap_or(false);

    let valid_previous = !valid_current
        && config
            .previous_encryption_secret
            .as_deref()
            .filter(|prev| !prev.is_empty() && *prev != config.encryption_secret)
            .is_some_and(|prev| {
                ou_crypto::verify_password(supplied, &stored.hash, stored.salt.as_deref(), prev)
                    .unwrap_or(false)
            });

    if !valid_current && !valid_previous {
        return None;
    }

    if valid_previous || ou_crypto::password_needs_upgrade(&stored.hash) {
        let new_salt = ou_crypto::generate_password_salt();
        match ou_crypto::hash_password(supplied, &new_salt, &config.encryption_secret) {
            Ok(new_hash) if !new_hash.is_empty() => Some(Some(HashedSecret {
                hash: new_hash,
                salt: Some(new_salt),
            })),
            _ => Some(None),
        }
    } else {
        Some(None)
    }
}

// ============================================================================
// Phase 5.9 Models: Calendar Feeds, ShortLinks, ToolImport
// ============================================================================

/// Scope of an `.ics` calendar feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CalendarFeedKind {
    /// Personal user shifts (`/on-call-calendar/user/:token/shifts.ics`).
    OnCallUser,
    /// Single schedule shifts (`/on-call-calendar/schedule/:token/schedule.ics`).
    OnCallSchedule,
    /// Project-wide shifts (`/on-call-calendar/project/:token/project.ics`).
    OnCallProject,
    /// Project-wide scheduled maintenance (`/scheduled-maintenance-calendar/project/:token/maintenance.ics`).
    ScheduledMaintenanceProject,
}

/// A schedule someone can hold a shift on, as `/my-shifts` reads it: the schedule and its
/// project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserShiftSchedule {
    /// The project.
    pub project_id: String,
    /// Its name, when it has one and still exists (`loadProjectNames`).
    pub project_name: Option<String>,
    /// The schedule.
    pub schedule: CalendarFeedSchedule,
}

/// Stored capability-token calendar feed row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarFeedRecord {
    /// Feed row UUID.
    pub id: String,
    /// Feed kind.
    pub kind: CalendarFeedKind,
    /// Project UUID.
    pub project_id: String,
    /// Owner user UUID (for `OnCallUser`).
    pub user_id: Option<String>,
    /// Target schedule UUID (for `OnCallSchedule`).
    pub schedule_id: Option<String>,
    /// Calendar display name.
    pub calendar_name: String,
    /// Whether the feed is enabled (`false` -> 200 empty VCALENDAR).
    pub is_enabled: bool,
    /// Whether the project's plan includes calendar feeds (`false` -> 200 empty VCALENDAR).
    pub plan_enabled: bool,
    /// Whether the personal feed owner is still an active project member (`false` -> 200 empty VCALENDAR).
    pub owner_is_project_member: bool,
    /// Whether a personal feed shows the shifts its owner covers for others through an override
    /// (`includeCoveringShifts`, on unless turned off); `true` for every other feed.
    pub include_covering_shifts: bool,
    /// Whether a schedule or project feed shows where nobody is on call though a layer means
    /// to cover (`includeCoverageGaps`); `false` for every other feed.
    pub include_coverage_gaps: bool,
    /// The shortest such gap it shows, in minutes (`minimumGapMinutes`, 60 by default).
    pub minimum_gap_minutes: i64,
    /// Whether a schedule or project feed's link is regenerated when a member leaves the
    /// project (`rotateWhenMemberLeaves`); `false` for every other feed.
    #[serde(default)]
    pub rotate_when_member_leaves: bool,
    /// Encrypted plaintext token (read ONLY by `/current`, never by public `.ics` routes).
    pub encrypted_token: String,
    /// Unkeyed SHA-256 hex digest of the active 43-char base64url token.
    pub token_hash: String,
    /// Last 4 characters of token for UI display.
    pub token_hint: String,
    /// When last rotated.
    pub rotated_at: DateTime<Utc>,
    /// Previous token's unkeyed SHA-256 hex digest (30-day grace returning 200 empty VCALENDAR).
    pub previous_token_hash: Option<String>,
    /// End of 30-day grace period for `previous_token_hash`.
    pub previous_token_expires_at: Option<DateTime<Utc>>,
    /// Past window days (default 2, max 60).
    pub past_days: u32,
    /// Future window days (default 90, 7..=180).
    pub future_days: u32,
    /// Refresh interval ISO 8601 duration (default `"PT1H"`).
    pub refresh_interval: String,
    /// Last modified instant of schedule/maintenance inputs.
    pub last_modified: DateTime<Utc>,
    /// Total fetches served.
    pub fetch_count: u64,
    /// Last fetched timestamp.
    pub last_fetched_at: Option<DateTime<Utc>>,
    /// Last fetched User-Agent classification.
    pub last_fetched_client: Option<String>,
    /// Whether last render truncated `future_days` due to `MAX_EVENTS = 5000`.
    pub last_render_truncated: bool,
    /// Optional simulated render error (triggers stale-while-error `Warning: 110` or 503).
    pub simulate_render_error: bool,
    /// Optional simulated render delay in ms (for testing concurrency cap = 4).
    pub simulate_render_delay_ms: u64,
}

/// One schedule an on-call feed is rendered from (`ScheduleInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarFeedSchedule {
    /// Schedule UUID.
    pub id: String,
    /// Its `shiftConfigVersion`, which moves on with every change to who is on call in it.
    pub shift_config_version: i64,
    /// Its name.
    pub name: String,
    /// The zone it is set in, when it has one.
    pub timezone: Option<String>,
}

/// What an on-call feed's render is decided from, read on every fetch before any cache
/// (`OnCallCalendarFeedRenderer.resolveContext`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarFeedFacts {
    /// Whether a personal feed's owner still exists.
    pub owner_exists: bool,
    /// The zone they chose.
    pub owner_timezone: Option<String>,
    /// Whether the feed's project still exists.
    pub project_exists: bool,
    /// Its name.
    pub project_name: Option<String>,
    /// The name of the schedule a personal feed's `?schedule=` names, when it is one of the
    /// feed's project's: no other project's schedule is ever named.
    pub filter_schedule_name: Option<String>,
    /// The schedules it is rendered from, each of the feed's project and not deleted: a
    /// personal feed's owner's (`getCandidateScheduleIdsForUser`: those whose layers have
    /// them and, unless the feed leaves them out, those of the people they cover for through
    /// an override overlapping the window), narrowed to its `?schedule=`; a schedule feed's
    /// schedule; a project feed's every schedule, by name. A maintenance feed has none.
    pub schedules: Vec<CalendarFeedSchedule>,
}

/// Stored ShortLink record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortLinkRecord {
    /// ShortLink UUID.
    pub id: String,
    /// 8-character random short ID.
    pub short_id: String,
    /// Destination URL.
    pub link: String,
    /// Creation timestamp (subject to 3-day TTL when billing is enabled).
    pub created_at: DateTime<Utc>,
}
