mod platform;
mod status_forms;

pub use platform::*;
pub use status_forms::*;

use super::*;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::page_addresses::CustomDomain;
use ou_db_pg::DbError;
use ou_notifications::another_try::NotSent;
#[cfg(any(test, feature = "testkit"))]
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
    /// Set up right, and not measured yet: nothing has checked its monitors so far.
    Waiting,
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
    /// Whether nothing monitored it then, so that the time does not count.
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
    /// The statuses of its monitors held in memory. An SLO read from the database has none here:
    /// whoever needs them asks for the time they need (`slo::monitored_time`).
    pub monitor_timelines: Vec<MonitorTimelineEntry>,
    /// Counted 5-minute steps of a request or Metric SLO held in memory. An SLO read from the
    /// database has none here: whoever needs them asks ClickHouse for the time they need.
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

/// A custom domain that a status page (a `StatusPageDomain` row) or a form (a `FormDomain` row) is
/// reached at.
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

impl From<&StatusPageDomainRecord> for CustomDomain {
    fn from(domain: &StatusPageDomainRecord) -> Self {
        Self {
            full_domain: domain.full_domain.clone(),
            is_ssl_provisioned: domain.is_ssl_provisioned,
            is_custom_certificate: domain.is_custom_certificate,
            is_cname_verified: domain.is_cname_verified,
        }
    }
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
    /// Label IDs attached to the status page (`StatusPageLabel`), used for label-scoped RBAC.
    #[serde(default)]
    pub label_ids: Vec<String>,
    /// Its images (favicon, logo, dark-theme-logo, cover-image) by key, for a store to keep. A page
    /// that is read comes without them (`PlatformStore::image_of` reads them).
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
    /// Link target URL string.
    pub link: String,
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

/// Whose file a status page's image is. The page's settings have no more of it than that
/// (`PlatformStore::image_of` reads the image itself).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageImage {
    /// File UUID (`_id`).
    pub id: String,
    /// Owning project UUID (used by `keepOwnStatusPageImages`, never serialized).
    pub project_id: Option<String>,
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
    /// Cover image file record (for the ownership check).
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
    /// Whether subscribers are limited to private users.
    pub limit_subscribers_to_private_users: bool,
    /// The reports it emails its subscribers, as its Subscribe pages tell of them: whether new
    /// subscribers get them, and their schedule, by the columns' names. None on a page that sends
    /// none.
    pub reports: Option<Value>,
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
            limit_subscribers_to_private_users: false,
            reports: None,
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
