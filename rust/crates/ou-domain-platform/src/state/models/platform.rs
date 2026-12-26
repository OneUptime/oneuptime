//! Security, data-source, dashboard, calendar-feed, and short-link state models.

use super::*;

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
    /// What a list with comments says of it: its case, and until when it is blocked
    /// (`security_blocklist_reconciler::types::entry_comment`). Never the block's reason, which
    /// is a note for the team.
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
    /// Active blocked entries for this feed, as
    /// [`PlatformStore::hold_blocklist_feed_to_protections`] reads them.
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
    /// Its images (favicon, logo, dark-theme-logo) by key, for a store to keep. A dashboard that is
    /// read comes without them (`PlatformStore::images_of` reads them).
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

impl CalendarFeedKind {
    /// The table that keeps its link.
    pub(crate) const fn table_name(self) -> &'static str {
        match self {
            Self::OnCallUser => "UserOnCallCalendarFeed",
            Self::OnCallSchedule => "OnCallDutyPolicyScheduleCalendarFeed",
            Self::OnCallProject => "ProjectOnCallCalendarFeed",
            Self::ScheduledMaintenanceProject => "ScheduledMaintenanceCalendarFeed",
        }
    }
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
    /// The clock they chose ("12-hour").
    pub owner_clock_format: Option<String>,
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
