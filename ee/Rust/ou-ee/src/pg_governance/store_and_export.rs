//! PostgreSQL/ClickHouse governance store and audit log export runner.

use super::routes::parse_ch_datetime;
use super::*;
use crate::admin_health_clickhouse::DEFAULT_CLICKHOUSE_CLUSTER_NAME;
use crate::audit_export::{
    decrypt_json_secrets, deliver_audit_export_batch_with_retries, export_backoff_minutes,
    format_export_record,
};
use crate::governance::{
    BrandingSettings, AUDIT_LOG_EXPORT_SETTLE_SECS, AUDIT_LOG_FAILING_ALERT_MINS,
    AUDIT_LOG_OBJECT_FLUSH_AGE_SECS, AUDIT_LOG_RETENTION_ALERT_HOURS,
};
use crate::help_and_support::{
    build_help_and_support_answer, read_help_and_support_seed, to_seeded_help_and_support_json,
    HelpAndSupportAnswerJson,
};
use crate::pg_billing::BillingMailer;
use crate::session_length_change::{past_length_conditions, LIVE_SESSIONS_SQL};
use crate::team_compliance::{evaluate_team_compliance_pg, TeamComplianceStatusJson};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::StreamExt;
use ou_auth::session_length::{SessionLengthRule, SessionLengths};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{project_people, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::SsrfPolicy;
use ou_notifications::custom_channel::{
    record_custom_channel_health, send_custom_channel, webhook_ssrf_policy_from_process_env,
    CustomChannelConfig, MqttChannelConfig, DEFAULT_MQTT_CLIENT_ID_PREFIX, DEFAULT_MQTT_QOS,
    DEFAULT_MQTT_TOPIC_TEMPLATE,
};
use ou_workers::executors::instance_capacity::load_master_admins;
use ou_workers::user_notifications::record_timeline_send_result;
use parking_lot::RwLock;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// PgGovernanceStore (Branding, Help & Support, TeamCompliance, SessionLength,
// AuditLogExport, Backup, CustomNotificationChannels, AdminHealth)
// ============================================================================

/// Evaluated team compliance status returned by `PgGovernanceStore`
/// (Node's `TeamComplianceStatusJSON`).
pub type PgTeamComplianceStatus = TeamComplianceStatusJson;

/// PostgreSQL & ClickHouse store backing all Enterprise governance domains.
pub struct PgGovernanceStore {
    pub(super) pool: PgPool,
    pub(super) clickhouse: ClickHouseClient,
    cache: Option<Arc<dyn CacheBackend>>,
    branding_cache: RwLock<Option<BrandingSettings>>,
    help_cache: RwLock<Option<serde_json::Value>>,
    pub(super) ssrf_policy: RwLock<SsrfPolicy>,
    backup_env: RwLock<EnvSource>,
    mailer: RwLock<Option<Arc<dyn BillingMailer>>>,
}

impl fmt::Debug for PgGovernanceStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgGovernanceStore")
            .field("has_cache", &self.cache.is_some())
            .field("has_branding_cache", &self.branding_cache.read().is_some())
            .field("has_help_cache", &self.help_cache.read().is_some())
            .finish_non_exhaustive()
    }
}

/// Maximum serialized JSON payload size accepted for a custom notification channel
/// (`MAX_SIGNED_WEBHOOK_BODY_LENGTH` in `SignedWebhookPost.ts`).
pub const MAX_CUSTOM_CHANNEL_BODY_LENGTH: usize = 200_000;

/// Parameters for dispatching a custom notification channel via
/// `POST /api/notification/custom-channel/send` (`CustomChannelSendAPI.ts`).
#[derive(Debug, Clone)]
pub struct CustomChannelSendRequest<'a> {
    /// Target `"CustomNotificationChannel"` row `_id`.
    pub channel_id: Uuid,
    /// Event name sent in `X-OneUptime-Event` and MQTT topic template (`{{event}}`).
    pub event_type: &'a str,
    /// Raw JSON payload signed with HMAC-SHA256 and delivered directly (not re-wrapped).
    pub payload: &'a Value,
    /// When `true`, allows delivering through a disabled channel for admin test sends.
    pub is_test: bool,
    /// Optional `"UserOnCallLogTimeline"` row `_id` updated from `'Sending'` -> `'Sent'`/`'Error'`.
    pub user_on_call_log_timeline_id: Option<Uuid>,
    /// Timestamp used for `deliveryHealth` recording.
    pub now: DateTime<Utc>,
}

fn decrypt_channel_secret(
    value: Option<String>,
    secret: &str,
    previous_secret: Option<&str>,
) -> Option<String> {
    ou_crypto::read_stored_value(value?.trim(), secret, previous_secret)
        .filter(|read| !read.trim().is_empty())
}

type BrandingRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

// ============================================================================
// Audit log export runs (Node's `ee/Server/AuditLogExport/AuditLogExporter.ts` and
// `AuditLogExportNotifications.ts`, #14512)
// ============================================================================

/// The most batches one export is sent in one run.
pub const AUDIT_LOG_EXPORT_MAX_BATCHES_PER_RUN: usize = 20;

/// How long one run goes on starting new batches; the job times out a minute later.
pub const AUDIT_LOG_EXPORT_RUN_BUDGET: Duration = Duration::from_secs(4 * 60);

/// Exports sent at the same time in one run.
pub const AUDIT_LOG_EXPORT_CONCURRENCY: usize = 4;

/// The lock that keeps one export to one worker: `mutex:AuditLogExport-<id>`.
pub const AUDIT_LOG_EXPORT_LOCK_NAMESPACE: &str = "AuditLogExport";

/// How long an export's lock lasts each time it is kept: longer than one batch can take.
pub const AUDIT_LOG_EXPORT_LOCK_TIMEOUT: Duration = Duration::from_secs(6 * 60);

/// How many times a delivery is tried when trying again can help.
pub const AUDIT_LOG_EXPORT_DELIVERY_ATTEMPTS: usize = 3;

/// Why a project's export does not run on OneUptime Cloud.
pub const AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE: &str = "Audit log export needs the Enterprise plan. It resumes, from where it stopped, when the project is back on the Enterprise plan.";

/// What a run needs beside the store.
#[derive(Clone, Copy)]
pub struct AuditLogExportRunOptions<'a> {
    /// Whether exports run at all here: with billing on always, self-hosted while the license
    /// covers audit logs.
    pub is_exporting_active: bool,
    /// OneUptime Cloud: a project's export runs only while it is on the Enterprise plan.
    pub is_billing_enabled: bool,
    /// Where each export's lock is taken.
    pub semaphore: &'a Semaphore,
    /// How long the run starts new batches.
    pub run_budget: Duration,
    /// The wait before a delivery is tried again.
    pub retry_delay: Duration,
    /// How long an export's lock lasts each time it is kept.
    pub lock_timeout: Duration,
    /// The dashboard's address, for the failure emails' buttons.
    pub dashboard_url: &'a str,
    /// The server's host, as the failure emails name it.
    pub host: &'a str,
}

impl fmt::Debug for AuditLogExportRunOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditLogExportRunOptions")
            .field("is_exporting_active", &self.is_exporting_active)
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditLogExportRun {
    /// Why the run did nothing at all (`license`), when it did nothing.
    pub skipped: Option<&'static str>,
    /// Exports worked on.
    pub exports: u64,
    /// Batches delivered.
    pub batches: u64,
    /// Entries delivered.
    pub delivered: u64,
    /// Exports whose destination failed: each says so on its own row.
    pub destination_failures: u64,
    /// Exports an error stopped: the run fails, saying how many.
    pub failed: u64,
    /// The first of their errors.
    pub first_error: Option<String>,
}

/// What one export did in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AuditLogExportResult {
    delivered: u64,
    batches: u64,
    failure: Option<String>,
    skipped: Option<&'static str>,
}

impl AuditLogExportResult {
    fn skipped(why: Option<&'static str>) -> Self {
        Self {
            delivered: 0,
            batches: 0,
            failure: None,
            skipped: why,
        }
    }
}

/// An export's row, as a run reads it.
#[derive(Debug, Clone)]
pub(super) struct AuditExportItem {
    id: Uuid,
    pub(super) project_id: Option<Uuid>,
    name: String,
    destination_type: String,
    config: Map<String, Value>,
    secrets_raw: Option<String>,
    schema_version: i32,
    pub(super) is_enabled: bool,
    starts_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    cursor_created_at: Option<DateTime<Utc>>,
    cursor_entry_id: Option<Uuid>,
    last_attempt_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    pub(super) failing_since: Option<DateTime<Utc>>,
    consecutive_failure_count: i32,
}

/// Each destination as Node's `AuditLogExportDestinationCatalog` gives it: its type, its title,
/// the most entries and the most bytes one batch holds, and whether it is a stream.
const AUDIT_EXPORT_DESTINATIONS: [(&str, &str, usize, usize, bool); 6] = [
    ("s3", "Amazon S3", 5000, 16 * 1024 * 1024, false),
    (
        "s3-compatible",
        "S3-compatible storage",
        5000,
        16 * 1024 * 1024,
        false,
    ),
    (
        "google-cloud-storage",
        "Google Cloud Storage",
        5000,
        16 * 1024 * 1024,
        false,
    ),
    (
        "azure-blob-storage",
        "Azure Blob Storage",
        5000,
        16 * 1024 * 1024,
        false,
    ),
    ("webhook", "Webhook", 500, 512 * 1024, true),
    ("syslog", "Syslog", 500, 4 * 1024 * 1024, true),
];

/// A destination's title, the most entries and the most bytes one batch holds, and whether it
/// is a stream (sent each batch as soon as it is read) rather than files. A destination the
/// catalog does not know is read as files, named by its type: its delivery fails, saying so.
pub fn audit_export_destination(destination_type: &str) -> (String, usize, usize, bool) {
    AUDIT_EXPORT_DESTINATIONS
        .iter()
        .find(|(kind, ..)| *kind == destination_type)
        .map_or(
            (destination_type.to_string(), 5000, 16 * 1024 * 1024, false),
            |(_, title, entries, bytes, is_stream)| {
                (title.to_string(), *entries, *bytes, *is_stream)
            },
        )
}

/// The batch from what was read (Node's `toBatch`): every valid entry, in order, in the
/// export's schema version, up to the destination's byte limit - always at least one, so an
/// entry larger than the limit on its own still goes, alone. Each is its id, when it was
/// recorded, and the record sent.
pub fn audit_export_batch(
    rows: &[Value],
    schema_version: u8,
    max_bytes: usize,
) -> Vec<(String, DateTime<Utc>, Value)> {
    let mut records = Vec::new();
    let mut bytes = 0usize;
    let valid = rows.iter().filter_map(|row| {
        let id = row["_id"].as_str().filter(|id| !id.is_empty())?;
        Some((
            id,
            row["createdAt"].as_str().and_then(parse_ch_datetime)?,
            row,
        ))
    });
    for (id, created_at, row) in valid {
        let record = format_export_record(row, schema_version);
        let size = record.to_string().len() + 1;
        if !records.is_empty() && bytes + size > max_bytes {
            break;
        }
        bytes += size;
        records.push((id.to_string(), created_at, record));
    }
    records
}

/// How long a project keeps its audit log entries: 7 to 180 days, 7 unless set (Node's
/// `readAuditLogRetentionInDays`).
pub fn read_audit_log_retention_in_days(days: Option<i32>) -> i64 {
    days.map_or(7, |days| i64::from(days).clamp(7, 180))
}

/// Which email a run of failures is due (Node's `AuditLogExportFailureNotice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditExportFailureNotice {
    /// It has failed for thirty minutes.
    Failing,
    /// The first entry it has not sent is deleted within a day.
    LosingEntries,
}

/// When the losing-entries email is due: a day before the first unsent entry is deleted, and
/// never before the failing email (Node's `getAuditLogExportLosingNoticeAt`).
pub fn audit_export_losing_notice_at(
    failing_since: DateTime<Utc>,
    entries_lost_at: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    let lost_at = entries_lost_at?;
    Some(std::cmp::max(
        failing_since + ChronoDuration::minutes(AUDIT_LOG_FAILING_ALERT_MINS),
        lost_at - ChronoDuration::hours(AUDIT_LOG_RETENTION_ALERT_HOURS),
    ))
}

/// The email this try of a run of failures is due, if any (Node's
/// `getAuditLogExportFailureNotice`): each once, on the first try past its time.
pub fn audit_export_failure_notice(
    failing_since: DateTime<Utc>,
    previous_failure_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    entries_lost_at: Option<DateTime<Utc>>,
) -> Option<AuditExportFailureNotice> {
    let before = previous_failure_at.filter(|at| *at >= failing_since);
    let is_before = |at: DateTime<Utc>| before.is_none_or(|before| before < at);
    if let Some(losing_at) = audit_export_losing_notice_at(failing_since, entries_lost_at) {
        if is_before(losing_at) && now >= losing_at {
            return Some(AuditExportFailureNotice::LosingEntries);
        }
    }
    let failing_at = failing_since + ChronoDuration::minutes(AUDIT_LOG_FAILING_ALERT_MINS);
    (is_before(failing_at) && now >= failing_at).then_some(AuditExportFailureNotice::Failing)
}

/// What a failure email says (Node's `buildAuditLogExportFailureEmail`).
#[derive(Debug)]
pub struct AuditExportFailureFacts<'a> {
    /// The email due.
    pub notice: AuditExportFailureNotice,
    /// The export's name.
    pub export_name: &'a str,
    /// Its destination's title.
    pub destination_title: String,
    /// Whether it is the instance's export (no project).
    pub is_instance_export: bool,
    /// Since when it fails.
    pub failing_since: DateTime<Utc>,
    /// When the oldest entry it has not sent was recorded.
    pub oldest_unsent_at: Option<DateTime<Utc>>,
    /// When the first of the entries it has not sent is deleted.
    pub entries_lost_at: Option<DateTime<Utc>>,
    /// The try's time.
    pub now: DateTime<Utc>,
    /// Why it failed.
    pub error: &'a str,
    /// How long its entries are kept now.
    pub retention_in_days: i64,
}

/// A failure email, ready for `AuditLogExportFailed.hbs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditExportFailureEmail {
    /// Its subject.
    pub subject: String,
    /// `warning` or `critical`.
    pub badge_type: &'static str,
    /// The badge's words.
    pub badge_text: &'static str,
    /// Its detail rows: title, text.
    pub details: Vec<(String, String)>,
    /// What to do.
    pub remediation: String,
}

impl AuditExportFailureEmail {
    /// The template's variables (Node's `emailVars`).
    pub fn vars(&self, host: &str) -> Map<String, Value> {
        let mut vars = Map::new();
        vars.insert("subject".to_string(), Value::String(self.subject.clone()));
        vars.insert(
            "badgeType".to_string(),
            Value::String(self.badge_type.to_string()),
        );
        vars.insert(
            "badgeText".to_string(),
            Value::String(self.badge_text.to_string()),
        );
        vars.insert("oneuptimeHost".to_string(), Value::String(host.to_string()));
        vars.insert(
            "remediation".to_string(),
            Value::String(self.remediation.clone()),
        );
        vars.insert(
            "healthPageButtonText".to_string(),
            Value::String("Open Audit Log Export".to_string()),
        );
        for (index, (title, text)) in self.details.iter().take(6).enumerate() {
            vars.insert(
                format!("detail{}Title", index + 1),
                Value::String(title.clone()),
            );
            vars.insert(
                format!("detail{}Text", index + 1),
                Value::String(text.clone()),
            );
        }
        vars
    }
}

fn format_audit_export_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %H:%M UTC").to_string()
}

/// Node's `buildAuditLogExportFailureEmail`.
pub fn build_audit_export_failure_email(
    facts: &AuditExportFailureFacts<'_>,
) -> AuditExportFailureEmail {
    #[derive(Clone, Copy, PartialEq)]
    enum Stage {
        Failing,
        Losing,
        Lost,
    }
    let retention_in_days = facts.retention_in_days.clamp(7, 180);
    let stage = match facts.entries_lost_at {
        None => Stage::Failing,
        Some(lost_at) if lost_at <= facts.now => Stage::Lost,
        Some(_) if facts.notice == AuditExportFailureNotice::LosingEntries => Stage::Losing,
        Some(_) => Stage::Failing,
    };
    let given_name = facts.export_name.trim();
    let name = if given_name.is_empty() {
        "audit log export"
    } else {
        given_name
    };
    let which = if given_name.is_empty() {
        "An audit log export".to_string()
    } else {
        format!("The audit log export \"{given_name}\"")
    };
    let whose = if facts.is_instance_export {
        " of your OneUptime instance"
    } else {
        ""
    };
    let ending = match stage {
        Stage::Failing => "is failing",
        Stage::Losing => "will start losing entries",
        Stage::Lost => "is losing entries",
    };
    let mut details = vec![
        ("Export: ".to_string(), name.to_string()),
        ("Destination: ".to_string(), facts.destination_title.clone()),
        (
            "Failing since: ".to_string(),
            format_audit_export_date(facts.failing_since),
        ),
    ];
    if let Some(oldest) = facts.oldest_unsent_at {
        details.push((
            "Oldest entry not sent: ".to_string(),
            format_audit_export_date(oldest),
        ));
    }
    if let (true, Some(lost_at)) = (stage != Stage::Failing, facts.entries_lost_at) {
        details.push((
            if stage == Stage::Lost {
                "Entries lost since: ".to_string()
            } else {
                "Entries lost from: ".to_string()
            },
            format!("about {}", format_audit_export_date(lost_at)),
        ));
    }
    details.push(("Why: ".to_string(), facts.error.to_string()));
    let longer_retention = if facts.is_instance_export {
        "A longer retention in a project's Settings > Security > Audit Logs > Settings only keeps that project's entries recorded after the change."
    } else {
        "A longer retention (Project Settings > Security > Audit Logs > Settings) only keeps the entries recorded after the change."
    };
    let kept_for = match facts.entries_lost_at {
        Some(lost_at) => format!(
            "the audit log starts deleting them from about {}.",
            format_audit_export_date(lost_at)
        ),
        None if facts.is_instance_export => {
            "entries stay in each project's audit log for as long as that project's retention."
                .to_string()
        }
        None => format!("the audit log keeps each entry for {retention_in_days} days."),
    };
    let remediation = match (stage, facts.entries_lost_at) {
        (Stage::Lost, Some(lost_at)) => format!("Fix the destination now, and the export sends the entries the audit log still keeps, oldest first. Since about {}, the entries this export has not sent are being deleted as they pass the audit log retention they were recorded with, and are never sent. {longer_retention}", format_audit_export_date(lost_at)),
        (Stage::Losing, Some(lost_at)) => format!("From about {}, the entries this export has not sent are deleted as they pass the audit log retention they were recorded with, and are never sent. Fix the destination before then, and the export sends them, oldest first. {longer_retention}", format_audit_export_date(lost_at)),
        _ => format!("Fix the destination, and the export sends every entry waiting for it, oldest first. Nothing is lost yet: {kept_for}"),
    };
    let (badge_type, badge_text) = match stage {
        Stage::Failing => ("warning", "Export failing"),
        Stage::Losing => ("critical", "Entries about to be lost"),
        Stage::Lost => ("critical", "Entries being lost"),
    };
    AuditExportFailureEmail {
        subject: format!("{which}{whose} {ending}"),
        badge_type,
        badge_text,
        details,
        remediation,
    }
}

impl PgGovernanceStore {
    /// Creates a new governance store over PostgreSQL, ClickHouse, and optional Valkey cache.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            cache,
            branding_cache: RwLock::new(None),
            help_cache: RwLock::new(None),
            ssrf_policy: RwLock::new(SsrfPolicy::default()),
            backup_env: RwLock::new(EnvSource::from_process_env().unwrap_or_default()),
            mailer: RwLock::new(None),
        }
    }

    /// Overrides the SSRF policy used for outbound custom-channel webhook & audit-export deliveries.
    pub fn set_webhook_ssrf_policy(&self, policy: SsrfPolicy) {
        *self.ssrf_policy.write() = policy;
    }

    /// Builds the base [`SsrfPolicy`] for project-scoped audit log exports from process
    /// environment and billing mode (`AuditLogExportSettings.getEgressOptions` /
    /// `DataSourceEgressGuard`).
    pub fn audit_export_ssrf_policy_from_env(
        env: &EnvSource,
        is_billing_enabled: bool,
    ) -> SsrfPolicy {
        let mut warnings = Vec::new();
        let block_private =
            ou_config::should_block_private_addresses(env, is_billing_enabled, &mut warnings);
        SsrfPolicy {
            allow_private_networks: !block_private,
            ..SsrfPolicy::default()
        }
    }

    /// Returns the effective [`SsrfPolicy`] for an audit log export:
    /// - Instance exports (`is_instance_export == true`) are set up by master admins and may
    ///   reach private network addresses (RFC 1918 / cluster-internal SIEM/MinIO/Syslog) while
    ///   still blocking loopback, link-local, and metadata addresses.
    /// - Project exports inherit the store's configured SSRF policy.
    pub fn audit_export_ssrf_policy(&self, is_instance_export: bool) -> SsrfPolicy {
        let mut policy = self.ssrf_policy.read().clone();
        if is_instance_export {
            policy.allow_private_networks = true;
        }
        policy
    }

    /// Attaches an optional [`BillingMailer`] for Enterprise backup failure notifications.
    pub fn set_mailer(&self, mailer: Option<Arc<dyn BillingMailer>>) {
        *self.mailer.write() = mailer;
    }

    /// Configures the runtime environment used by Enterprise backup/restore handlers.
    pub fn set_backup_env(&self, env: EnvSource) {
        *self.backup_env.write() = env;
    }

    /// Returns a snapshot of the configured backup/restore runtime environment.
    pub fn backup_env(&self) -> EnvSource {
        self.backup_env.read().clone()
    }

    /// The instance's PostgreSQL.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The telemetry database.
    pub fn clickhouse(&self) -> &ClickHouseClient {
        &self.clickhouse
    }

    pub(crate) fn mailer(&self) -> Option<Arc<dyn BillingMailer>> {
        self.mailer.read().clone()
    }

    pub(crate) fn webhook_ssrf_policy(&self) -> SsrfPolicy {
        self.ssrf_policy.read().clone()
    }

    /// What this installation calls the product: OneUptime, or the name a white label gives it
    /// (`ProductBrandingText.getProductName`).
    pub(crate) fn product_name(&self) -> String {
        self.cached_branding()
            .and_then(|branding| branding.product_name)
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "OneUptime".to_string())
    }

    /// The secrets credentials are encrypted with: this installation's, and the one before it.
    pub(crate) fn encryption_secrets(&self) -> (String, Option<String>) {
        let env = self.backup_env.read();
        let current = env
            .encryption_secret()
            .unwrap_or_else(|| "secret".to_string());
        let previous = env.previous_encryption_secret();
        (current, previous)
    }

    /// Reads white-label branding columns from zero `"GlobalConfig"` row and refreshes cache.
    pub async fn load_branding(&self) -> Result<BrandingSettings, sqlx::Error> {
        let row: Option<BrandingRow> = sqlx::query_as(
            r#"SELECT "brandingProductName", "brandingWebsiteUrl", "brandingLogo",
                      "brandingDarkLogo", "brandingFavicon", "brandingUpdatedAt"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let settings = match row {
            Some((name, website_url, logo, dark_logo, favicon, updated_at)) => BrandingSettings {
                product_name: name,
                website_url,
                logo_data_url: logo,
                dark_logo_data_url: dark_logo,
                favicon_data_url: favicon,
                updated_at,
            },
            None => BrandingSettings::default(),
        };
        *self.branding_cache.write() = Some(settings.clone());
        Ok(settings)
    }

    /// Writes validated white-label branding columns to zero `"GlobalConfig"` row and updates cache.
    pub async fn save_branding(&self, settings: &BrandingSettings) -> Result<(), sqlx::Error> {
        let updated_at = settings.updated_at.unwrap_or_else(Utc::now);
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "brandingProductName" = $2,
                   "brandingWebsiteUrl" = $3,
                   "brandingLogo" = $4,
                   "brandingDarkLogo" = $5,
                   "brandingFavicon" = $6,
                   "brandingUpdatedAt" = $7,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(Uuid::nil())
        .bind(&settings.product_name)
        .bind(&settings.website_url)
        .bind(&settings.logo_data_url)
        .bind(&settings.dark_logo_data_url)
        .bind(&settings.favicon_data_url)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        let mut stored = settings.clone();
        stored.updated_at = Some(updated_at);
        *self.branding_cache.write() = Some(stored);
        Ok(())
    }

    /// Returns the last loaded branding settings from cache.
    pub fn cached_branding(&self) -> Option<BrandingSettings> {
        self.branding_cache.read().clone()
    }

    /// Reads `"GlobalConfig"."helpAndSupport"` jsonb and updates the in-process cache.
    pub async fn load_help_and_support(&self) -> Result<Option<serde_json::Value>, sqlx::Error> {
        if let Some(cached) = self.help_cache.read().clone() {
            return Ok(Some(cached));
        }
        let val = self.load_help_and_support_fresh().await?;
        if let Some(ref v) = val {
            *self.help_cache.write() = Some(v.clone());
        }
        Ok(val)
    }

    /// Reads `"GlobalConfig"."helpAndSupport"` directly from PostgreSQL (bypassing cache).
    pub async fn load_help_and_support_fresh(
        &self,
    ) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar::<_, Option<serde_json::Value>>(
            r#"SELECT "helpAndSupport"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map(Option::flatten)
    }

    /// Saves `"GlobalConfig"."helpAndSupport"` jsonb and refreshes cache.
    pub async fn save_help_and_support(
        &self,
        settings: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "helpAndSupport" = $2, "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(Uuid::nil())
        .bind(settings)
        .execute(&self.pool)
        .await?;
        *self.help_cache.write() = Some(settings.clone());
        Ok(())
    }

    /// Seeds `"GlobalConfig"."helpAndSupport"` from `HELP_AND_SUPPORT_*` environment variables
    /// on first boot when the column is still `NULL`, returning `true` if a row was seeded.
    pub async fn seed_help_and_support_from_env(
        &self,
        env: &EnvSource,
    ) -> Result<bool, sqlx::Error> {
        let seed = read_help_and_support_seed(env);
        let Some(seeded_json) = to_seeded_help_and_support_json(&seed) else {
            return Ok(false);
        };
        let res = sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "helpAndSupport" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "helpAndSupport" IS NULL"#,
        )
        .bind(Uuid::nil())
        .bind(&seeded_json)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() > 0 {
            *self.help_cache.write() = Some(seeded_json);
            return Ok(true);
        }
        Ok(false)
    }

    /// Loads fresh `"GlobalConfig"` fields and builds Node's `HelpAndSupportAnswerJSON`.
    pub async fn build_help_and_support_answer(
        &self,
        is_one_uptime_cloud: bool,
        is_product_renamed: bool,
    ) -> Result<HelpAndSupportAnswerJson, sqlx::Error> {
        type HelpRow = (
            Option<Value>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let row: Option<HelpRow> = sqlx::query_as(
            r#"SELECT "helpAndSupport", "adminNotificationEmail", "smtpHost", "smtpFromEmail"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let (stored, admin_email, smtp_host, smtp_from) = row.unwrap_or((None, None, None, None));
        let env = self.backup_env();
        let has_db_smtp = smtp_host.as_deref().is_some_and(|s| !s.trim().is_empty())
            && smtp_from.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_env_smtp = env.get_non_empty("GLOBAL_EMAIL_SMTP_HOST").is_some()
            && env.get_non_empty("GLOBAL_EMAIL_FROM_EMAIL").is_some();
        let can_send_email = has_db_smtp || has_env_smtp;
        Ok(build_help_and_support_answer(
            stored.as_ref(),
            is_one_uptime_cloud,
            admin_email,
            can_send_email,
            is_product_renamed,
            &env,
        ))
    }

    /// Clears the cached help-and-support settings.
    pub fn forget_help_and_support(&self) {
        *self.help_cache.write() = None;
    }

    /// Evaluates team compliance strictly scoped by `(team_id, project_id)` using Node's
    /// full 14-rule evaluator (`TeamComplianceEvaluator` + `TeamComplianceService`).
    pub async fn evaluate_team_compliance(
        &self,
        team_id: Uuid,
        project_id: Uuid,
        custom_channels_active: bool,
    ) -> Result<Option<PgTeamComplianceStatus>, sqlx::Error> {
        evaluate_team_compliance_pg(&self.pool, team_id, project_id, custom_channels_active).await
    }

    /// Previews how many distinct users would be signed out by `lengths` against live
    /// `"UserSession"` rows using the PostgreSQL database clock (`NOW()`), and whether
    /// `caller_session_id` (else any session of `caller_user_id`) is among their sessions
    /// (`countPeoplePastLengths`): the sessions a save of `lengths` ends at once, selected by the
    /// same conditions ([`crate::session_length_change::past_length_conditions`]).
    pub async fn preview_session_length_with_lengths(
        &self,
        lengths: &SessionLengths,
        caller_session_id: Option<Uuid>,
        caller_user_id: Option<Uuid>,
    ) -> Result<(usize, bool), sqlx::Error> {
        let Some(effective) = lengths.limits() else {
            return Ok((0, false));
        };
        let conditions = past_length_conditions(&effective);
        let past: Vec<String> = (1..)
            .zip(&conditions)
            .map(|(placeholder, condition)| format!("({})", condition.sql(placeholder)))
            .collect();
        let (past, session, user) = (past.join(" OR "), past.len() + 1, past.len() + 2);
        let sql = format!(
            r#"SELECT
                   COUNT(DISTINCT "userId")::bigint,
                   COALESCE(
                       BOOL_OR(
                           CASE
                               WHEN ${session}::uuid IS NOT NULL THEN _id = ${session}::uuid
                               WHEN ${user}::uuid IS NOT NULL THEN "userId" = ${user}::uuid
                               ELSE false
                           END
                       ),
                       false
                   )
               FROM "UserSession"
               WHERE {LIVE_SESSIONS_SQL} AND ({past})"#
        );
        let mut query = sqlx::query_as::<_, (i64, bool)>(sqlx::AssertSqlSafe(sql.as_str()));
        for condition in &conditions {
            query = query.bind(condition.bound_minutes());
        }
        let row = query
            .bind(caller_session_id)
            .bind(caller_user_id)
            .fetch_one(&self.pool)
            .await?;
        Ok((usize::try_from(row.0.max(0)).unwrap_or(0), row.1))
    }

    /// Previews how many distinct users would be signed out by `session_length_in_minutes`
    /// against live `"UserSession"` rows.
    pub async fn preview_session_length(
        &self,
        session_length_in_minutes: u64,
        caller_user_id: &str,
        _now: DateTime<Utc>,
    ) -> Result<(usize, bool), sqlx::Error> {
        let rule = SessionLengthRule {
            length_in_minutes: i64::try_from(session_length_in_minutes).ok(),
            idle_timeout_in_minutes: None,
        };
        let lengths = SessionLengths {
            standard: rule,
            sso: rule,
        };
        let user_uuid = Uuid::parse_str(caller_user_id).ok();
        self.preview_session_length_with_lengths(&lengths, None, user_uuid)
            .await
    }

    /// One run of `AuditLogExport:ExportAuditLogs` (Node's `AuditLogExporter.exportAll`): every
    /// enabled export that is due is sent what was recorded since its cursor, up to twenty
    /// batches each, four exports at a time, starting no batch once the run's four minutes have
    /// passed. Nothing runs while exporting is not active (self-hosted: a license that includes
    /// audit logs). An export an error stopped - its lock not taken, the database, the audit
    /// log - is counted in the run's `failed`, with the first error; one whose destination
    /// failed records that on its own row, and its people are told when it keeps failing.
    pub async fn run_pending_audit_exports(
        &self,
        options: AuditLogExportRunOptions<'_>,
        now: DateTime<Utc>,
    ) -> Result<AuditLogExportRun, sqlx::Error> {
        if !options.is_exporting_active {
            return Ok(AuditLogExportRun {
                skipped: Some("license"),
                ..AuditLogExportRun::default()
            });
        }
        let deadline = tokio::time::Instant::now() + options.run_budget;
        let due: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "AuditLogExport"
               WHERE "isEnabled" = true AND "deletedAt" IS NULL
                 AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $1)
               ORDER BY _id ASC"#,
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?;

        let outcomes: Vec<Result<AuditLogExportResult, String>> =
            futures::stream::iter(due.into_iter().map(|export_id| async move {
                if tokio::time::Instant::now() >= deadline {
                    return Ok(AuditLogExportResult::skipped(Some("deadline")));
                }
                self.export_with_lock(export_id, deadline, &options, now)
                    .await
            }))
            .buffer_unordered(AUDIT_LOG_EXPORT_CONCURRENCY)
            .collect()
            .await;

        let mut run = AuditLogExportRun::default();
        for outcome in outcomes {
            match outcome {
                Ok(result) => {
                    if result.skipped.is_none() {
                        run.exports += 1;
                    }
                    run.batches += result.batches;
                    run.delivered += result.delivered;
                    if result.failure.is_some() {
                        run.destination_failures += 1;
                    }
                }
                Err(err) => {
                    tracing::error!("AuditLogExport: an export failed unexpectedly: {err}");
                    run.failed += 1;
                    run.first_error.get_or_insert(err);
                }
            }
        }
        Ok(run)
    }

    /// One export, by one worker at a time (Node's `exportWithLock`): its lock is
    /// `mutex:AuditLogExport-<id>`. Fails when the lock could not be asked for at all (Valkey not
    /// reached): it was not sent this run, and no other worker sends it either.
    async fn export_with_lock(
        &self,
        export_id: Uuid,
        deadline: tokio::time::Instant,
        options: &AuditLogExportRunOptions<'_>,
        now: DateTime<Utc>,
    ) -> Result<AuditLogExportResult, String> {
        let lock = match options
            .semaphore
            .lock(LockRequest {
                namespace: AUDIT_LOG_EXPORT_LOCK_NAMESPACE.to_string(),
                key: export_id.to_string(),
                lock_timeout: Some(options.lock_timeout),
                acquire_attempts_limit: Some(1),
                // Kept between batches, never on a timer.
                refresh_interval: Some(Duration::ZERO),
                ..LockRequest::default()
            })
            .await
        {
            Ok(lock) => lock,
            Err(err) if err.is_timeout() => {
                return Ok(AuditLogExportResult::skipped(Some("locked")));
            }
            Err(err) => {
                return Err(format!(
                    "the lock of audit log export {export_id} could not be taken ({err}): it was not sent this run"
                ));
            }
        };
        let result = self
            .export_one(export_id, deadline, options, &lock, now)
            .await;
        let _ = options.semaphore.release(&lock).await;
        result
    }

    async fn export_one(
        &self,
        export_id: Uuid,
        deadline: tokio::time::Instant,
        options: &AuditLogExportRunOptions<'_>,
        lock: &HeldLock,
        now: DateTime<Utc>,
    ) -> Result<AuditLogExportResult, String> {
        // Read again under the lock: the cursor another worker left is the one to go on from.
        let Some(mut item) = self
            .load_audit_export(export_id)
            .await
            .map_err(gov_err_str)?
            .filter(|item| item.is_enabled)
        else {
            return Ok(AuditLogExportResult::skipped(Some("disabled")));
        };
        let mut result = AuditLogExportResult::skipped(None);

        if options.is_billing_enabled {
            if let Some(project_id) = item.project_id {
                if !self
                    .is_on_enterprise_plan(project_id)
                    .await
                    .map_err(gov_err_str)?
                {
                    result.skipped = Some("plan");
                    if item.last_error.as_deref() != Some(AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE) {
                        sqlx::query(
                            r#"UPDATE "AuditLogExport" SET "lastError" = $2, "updatedAt" = NOW() WHERE _id = $1"#,
                        )
                        .bind(export_id)
                        .bind(AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE)
                        .execute(&self.pool)
                        .await
                        .map_err(gov_err_str)?;
                    }
                    return Ok(result);
                }
            }
        }

        let (enc_secret, prev_secret) = self.encryption_secrets();
        let secrets = match decrypt_json_secrets(
            item.secrets_raw.as_deref(),
            &enc_secret,
            prev_secret.as_deref(),
        ) {
            Ok(secrets) => secrets,
            Err(err) => {
                self.record_audit_export_failure(&item, &err, None, options, now)
                    .await
                    .map_err(gov_err_str)?;
                result.failure = Some(err);
                return Ok(result);
            }
        };
        let (_, max_entries, max_bytes, is_stream) =
            audit_export_destination(&item.destination_type);
        let starts_at = item.starts_at.unwrap_or(item.created_at);
        let ssrf_policy = self.audit_export_ssrf_policy(item.project_id.is_none());
        let version = u8::try_from(item.schema_version.clamp(1, 3)).unwrap_or(1);

        while result.batches < AUDIT_LOG_EXPORT_MAX_BATCHES_PER_RUN as u64
            && tokio::time::Instant::now() < deadline
        {
            let until = now - ChronoDuration::seconds(AUDIT_LOG_EXPORT_SETTLE_SECS);
            if until < starts_at {
                break;
            }
            let rows = self
                .read_audit_entries_for_export(
                    item.project_id,
                    starts_at,
                    until,
                    item.cursor_created_at.zip(item.cursor_entry_id),
                    max_entries,
                )
                .await?;
            // Nothing more to send (no entry, or none the export can read).
            let records = audit_export_batch(&rows, version, max_bytes);
            let (Some(first), Some(last)) = (records.first(), records.last()) else {
                break;
            };
            let first_created_at = first.1;
            let is_everything_available = rows.len() < max_entries && records.len() == rows.len();
            if !is_stream
                && is_everything_available
                && (now - first_created_at).num_seconds() < AUDIT_LOG_OBJECT_FLUSH_AGE_SECS
            {
                // A file destination waits for a full batch or a five-minute-old entry.
                break;
            }
            let first_id = first.0.clone();
            let batch_digest = Sha256::digest(format!("{export_id}:{first_id}").as_bytes());
            let batch_id = format!("audit-{first_id}-{}", hex::encode(&batch_digest[..8]));
            let formatted: Vec<Value> = records.iter().map(|r| r.2.clone()).collect();
            if let Err(err) = deliver_audit_export_batch_with_retries(
                &item.destination_type,
                &item.config,
                &secrets,
                &batch_id,
                &formatted,
                &ssrf_policy,
                false,
                now,
                AUDIT_LOG_EXPORT_DELIVERY_ATTEMPTS,
                options.retry_delay,
            )
            .await
            {
                // The batch's first entry is the oldest one the export has not sent.
                self.record_audit_export_failure(
                    &item,
                    &err.message,
                    Some(first_created_at),
                    options,
                    now,
                )
                .await
                .map_err(gov_err_str)?;
                result.failure = Some(err.message);
                return Ok(result);
            }

            let next_cursor_at = last.1;
            let next_cursor_id = Uuid::parse_str(&last.0).ok();
            let delivered_at = now;
            let count = i32::try_from(records.len()).unwrap_or(i32::MAX);
            let moved = sqlx::query(
                r#"UPDATE "AuditLogExport"
                   SET "lastAttemptAt" = $2,
                       "lastExportedAt" = $2,
                       "exportedEntryCount" = "exportedEntryCount" + $3,
                       "cursorCreatedAt" = $4,
                       "cursorEntryId" = $5,
                       "consecutiveFailureCount" = 0,
                       "failingSince" = NULL,
                       "lastError" = NULL,
                       "nextAttemptAt" = NULL,
                       "updatedAt" = NOW()
                   WHERE _id = $1
                     AND "cursorCreatedAt" IS NOT DISTINCT FROM $6
                     AND "cursorEntryId" IS NOT DISTINCT FROM $7"#,
            )
            .bind(export_id)
            .bind(delivered_at)
            .bind(count)
            .bind(next_cursor_at)
            .bind(next_cursor_id)
            .bind(item.cursor_created_at)
            .bind(item.cursor_entry_id)
            .execute(&self.pool)
            .await
            .map_err(gov_err_str)?;
            result.batches += 1;
            result.delivered += records.len() as u64;
            if moved.rows_affected() == 0 {
                // Someone moved the cursor since this run read it: the export was started again
                // from another date, or another worker sent it. This run stops.
                return Ok(result);
            }
            item.cursor_created_at = Some(next_cursor_at);
            item.cursor_entry_id = next_cursor_id;
            // Healthy again: a failure later in this run starts a new run of failures.
            item.consecutive_failure_count = 0;
            item.failing_since = None;
            item.last_attempt_at = Some(delivered_at);
            item.last_error = None;
            if !options.semaphore.keep_lock(lock).await.unwrap_or(false) {
                // The lock ran out: another worker may have the export now.
                return Ok(result);
            }
        }
        Ok(result)
    }

    /// An export's row, as a run or entries-lost-at read inspects it.
    pub(super) async fn load_audit_export(
        &self,
        export_id: Uuid,
    ) -> Result<Option<AuditExportItem>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT _id, "projectId", COALESCE(name, '') AS name, "destinationType", config,
                      secrets, "schemaVersion", "isEnabled", "startsAt", "createdAt",
                      "cursorCreatedAt", "cursorEntryId", "lastAttemptAt", "lastError",
                      "failingSince", "consecutiveFailureCount"
               FROM "AuditLogExport"
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(export_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(AuditExportItem {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            destination_type: row.try_get("destinationType")?,
            config: row
                .try_get::<Option<Value>, _>("config")?
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default(),
            secrets_raw: row.try_get("secrets")?,
            schema_version: row.try_get("schemaVersion")?,
            is_enabled: row.try_get("isEnabled")?,
            starts_at: row.try_get("startsAt")?,
            created_at: row.try_get("createdAt")?,
            cursor_created_at: row.try_get("cursorCreatedAt")?,
            cursor_entry_id: row.try_get("cursorEntryId")?,
            last_attempt_at: row.try_get("lastAttemptAt")?,
            last_error: row.try_get("lastError")?,
            failing_since: row.try_get("failingSince")?,
            consecutive_failure_count: row.try_get("consecutiveFailureCount")?,
        }))
    }

    /// Whether a project is on the Enterprise plan, which an audit log export needs on
    /// OneUptime Cloud.
    async fn is_on_enterprise_plan(&self, project_id: Uuid) -> Result<bool, sqlx::Error> {
        let plan: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "planName" FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(plan.flatten().as_deref() == Some("Enterprise"))
    }

    /// The entries an export has not sent, oldest first (Node's
    /// `AuditLogService.findEntriesForExport`): its project's (every project's for the
    /// instance's export), from its Export From to `until`, after its cursor.
    async fn read_audit_entries_for_export(
        &self,
        project_id: Option<Uuid>,
        starts_at: DateTime<Utc>,
        until: DateTime<Utc>,
        after: Option<(DateTime<Utc>, Uuid)>,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let mut where_parts = vec![
            format!("createdAt >= '{}'", format_ch_datetime(starts_at)),
            format!("createdAt <= '{}'", format_ch_datetime(until)),
        ];
        if let Some(pid) = project_id {
            where_parts.push(format!("projectId = '{pid}'"));
        }
        if let Some((at, id)) = after {
            let ts = format_ch_datetime(at);
            where_parts.push(format!(
                "(createdAt > '{ts}' OR (createdAt = '{ts}' AND _id > '{id}'))"
            ));
        }
        let sql = format!(
            "SELECT _id, createdAt, projectId, action, resourceType, resourceId, resourceName, \
             rootResourceType, rootResourceId, userId, userName, userEmail, userType, \
             apiKeyId, apiKeyName, mcpOAuthGrantId, mcpClientName, workflowId, workflowName, \
             changes \
             FROM {AUDIT_LOG_CH_TABLE} WHERE {} ORDER BY createdAt ASC, _id ASC LIMIT {limit}",
            where_parts.join(" AND ")
        );
        self.clickhouse
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|err| format!("the audit log could not be read: {err}"))
    }

    /// The soonest `retentionDate` stamped on the entries an export has not sent: each is
    /// deleted on its own stamp. Returns `Ok(None)` when none waits; returns `Err` when
    /// ClickHouse refuses the query so HTTP callers never answer a misleading `null`.
    pub(super) async fn find_soonest_unsent_retention_date(
        &self,
        item: &AuditExportItem,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let mut where_parts = vec![
            format!(
                "createdAt >= '{}'",
                format_ch_datetime(item.starts_at.unwrap_or(item.created_at))
            ),
            format!("createdAt <= '{}'", format_ch_datetime(now)),
        ];
        if let Some(pid) = item.project_id {
            where_parts.push(format!("projectId = '{pid}'"));
        }
        if let (Some(at), Some(id)) = (item.cursor_created_at, item.cursor_entry_id) {
            let ts = format_ch_datetime(at);
            where_parts.push(format!(
                "(createdAt > '{ts}' OR (createdAt = '{ts}' AND _id > '{id}'))"
            ));
        }
        let sql = format!(
            "SELECT toString(min(retentionDate)) AS soonest, toUInt32(count()) AS waiting FROM {AUDIT_LOG_CH_TABLE} WHERE {}",
            where_parts.join(" AND ")
        );
        let rows = self
            .clickhouse
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|err| format!("the audit log could not be read: {err}"))?;
        // Nothing waits (the entries went since the run read them): no entry to lose, and the
        // `min` of no row is ClickHouse's zero date, not a stamp.
        let waiting = rows
            .first()
            .and_then(|row| row["waiting"].as_u64())
            .unwrap_or(0);
        let soonest = (waiting > 0)
            .then(|| {
                rows.first()
                    .and_then(|row| row["soonest"].as_str())
                    .and_then(parse_ch_datetime)
            })
            .flatten();
        Ok(soonest)
    }

    /// Best-effort wrapper for background failure recording (`record_audit_export_failure`).
    async fn soonest_unsent_retention_date(
        &self,
        item: &AuditExportItem,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        self.find_soonest_unsent_retention_date(item, now)
            .await
            .ok()
            .flatten()
    }

    /// The audit log retention an export's entries are kept for, as it is now: its project's,
    /// or for the instance's export the shortest of the projects that record audit logs (Node's
    /// `getAuditLogExportRetentionInDays`).
    async fn audit_export_retention_in_days(&self, item: &AuditExportItem) -> i64 {
        let days: Option<Option<Option<i32>>> = match item.project_id {
            Some(pid) => sqlx::query_scalar(
                r#"SELECT "auditLogsRetentionInDays" FROM "Project" WHERE _id = $1"#,
            )
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
            .ok(),
            None => sqlx::query_scalar(
                r#"SELECT "auditLogsRetentionInDays" FROM "Project"
                   WHERE "enableAuditLogs" = true AND "deletedAt" IS NULL
                   ORDER BY "auditLogsRetentionInDays" ASC NULLS LAST
                   LIMIT 1"#,
            )
            .fetch_optional(&self.pool)
            .await
            .ok(),
        };
        read_audit_log_retention_in_days(days.flatten().flatten())
    }

    /// A failure, the time it is tried again, and since when it fails (Node's
    /// `recordFailure`); then the email a run of failures is due, if any. `oldest_unsent_at` is
    /// when the oldest entry the export has not sent was recorded, when the failed batch says
    /// it.
    async fn record_audit_export_failure(
        &self,
        item: &AuditExportItem,
        message: &str,
        oldest_unsent_at: Option<DateTime<Utc>>,
        options: &AuditLogExportRunOptions<'_>,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let failures = item.consecutive_failure_count.saturating_add(1);
        let failing_since = item.failing_since.unwrap_or(now);
        sqlx::query(
            r#"UPDATE "AuditLogExport"
               SET "lastAttemptAt" = $2,
                   "lastError" = $3,
                   "failingSince" = $4,
                   "consecutiveFailureCount" = $5,
                   "nextAttemptAt" = $6,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(item.id)
        .bind(now)
        .bind(message)
        .bind(failing_since)
        .bind(failures)
        .bind(now + ChronoDuration::minutes(export_backoff_minutes(failures)))
        .execute(&self.pool)
        .await?;
        self.notify_audit_export_failure(
            item,
            message,
            failing_since,
            now,
            oldest_unsent_at,
            options,
        )
        .await;
        Ok(())
    }

    /// The email a run of failures is due now, if any (Node's `notifyFailure`): after thirty
    /// minutes of failures, and again a day before the first entry the export has not sent is
    /// deleted. To the project's owners, or for the instance's export to its master admins.
    /// Never fails: telling people must not stop the export.
    async fn notify_audit_export_failure(
        &self,
        item: &AuditExportItem,
        message: &str,
        failing_since: DateTime<Utc>,
        now: DateTime<Utc>,
        oldest_unsent_at: Option<DateTime<Utc>>,
        options: &AuditLogExportRunOptions<'_>,
    ) {
        if now - failing_since < ChronoDuration::minutes(AUDIT_LOG_FAILING_ALERT_MINS) {
            return;
        }
        let Some(mailer) = self.mailer.read().clone() else {
            return;
        };
        let retention_in_days = self.audit_export_retention_in_days(item).await;
        let oldest_unsent_at = match oldest_unsent_at {
            Some(at) => Some(at),
            None => match self
                .read_audit_entries_for_export(
                    item.project_id,
                    item.starts_at.unwrap_or(item.created_at),
                    now,
                    item.cursor_created_at.zip(item.cursor_entry_id),
                    1,
                )
                .await
            {
                Ok(rows) => rows
                    .first()
                    .and_then(|row| row["createdAt"].as_str())
                    .and_then(parse_ch_datetime),
                Err(_) => Some(failing_since),
            },
        };
        let entries_lost_at = match oldest_unsent_at {
            Some(oldest) => Some(
                self.soonest_unsent_retention_date(item, now)
                    .await
                    .unwrap_or(oldest + ChronoDuration::days(retention_in_days)),
            ),
            None => None,
        };
        // The try before this one belongs to this run of failures only if it failed.
        let previous_failure_at = item.failing_since.and(item.last_attempt_at);
        let Some(notice) =
            audit_export_failure_notice(failing_since, previous_failure_at, now, entries_lost_at)
        else {
            return;
        };
        let email = build_audit_export_failure_email(&AuditExportFailureFacts {
            notice,
            export_name: &item.name,
            destination_title: audit_export_destination(&item.destination_type).0,
            is_instance_export: item.project_id.is_none(),
            failing_since,
            oldest_unsent_at,
            entries_lost_at,
            now,
            error: message,
            retention_in_days,
        });
        let base = options.dashboard_url.trim_end_matches('/');
        let mut vars = email.vars(options.host);
        let recipients: Vec<String> = match item.project_id {
            None => {
                // Node's `sendInstanceHealthNotificationToMasterAdmins`: no links without a host.
                let has_host = !options.host.is_empty();
                let home = if has_host {
                    base.to_string()
                } else {
                    String::new()
                };
                let link = if has_host {
                    format!("{base}/admin/settings/audit-log-export")
                } else {
                    String::new()
                };
                vars.insert("homeURL".to_string(), Value::String(home));
                vars.insert("healthPageLink".to_string(), Value::String(link));
                load_master_admins(&self.pool)
                    .await
                    .into_iter()
                    .map(|(_, email, _)| email)
                    .collect()
            }
            Some(project_id) => {
                let project_name: Option<String> =
                    sqlx::query_scalar(r#"SELECT name FROM "Project" WHERE _id = $1"#)
                        .bind(project_id)
                        .fetch_optional(&self.pool)
                        .await
                        .ok()
                        .flatten();
                vars.insert(
                    "healthPageLink".to_string(),
                    Value::String(format!(
                        "{base}/dashboard/{project_id}/settings/audit-logs/export"
                    )),
                );
                vars.insert(
                    "reasonText".to_string(),
                    Value::String(format!(
                        "You are receiving this email because you are an owner of the project {}, which exports its audit log.",
                        // Its row goes with it (`ON DELETE CASCADE`): its id only if the
                        // database did not answer.
                        project_name.unwrap_or(project_id.to_string())
                    )),
                );
                // The people who hold Project Owner (Node's `ProjectService.getOwners`).
                let service = PgService::new(
                    Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
                    PgServiceConfig::default(),
                );
                match project_people::owners(&service, project_id).await {
                    Ok(owners) => owners.into_iter().filter_map(|owner| owner.email).collect(),
                    Err(err) => {
                        let message = format!("AuditLogExport: could not tell anyone that export {} is failing: its project's owners could not be read ({err}).", item.id);
                        tracing::error!("{message}");
                        Vec::new()
                    }
                }
            }
        };
        for recipient in recipients {
            if let Err(err) = mailer
                .send_template(
                    &recipient,
                    &email.subject,
                    "AuditLogExportFailed.hbs",
                    vars.clone(),
                    item.project_id,
                )
                .await
            {
                let message = format!(
                    "AuditLogExport: could not email {recipient} that export {} is failing: {err}",
                    item.id
                );
                tracing::error!("{message}");
            }
        }
    }

    /// Dispatches a custom notification channel payload via the full HTTP/MQTT sender
    /// (`CustomChannelSender.ts` parity: decrypts all encrypted fields, enforces `isTest`,
    /// checks body size limit, delegates to `ou_notifications::custom_channel::send_custom_channel`,
    /// writes Node-compatible `deliveryHealth`, and updates `UserOnCallLogTimeline`).
    pub async fn dispatch_custom_channel(
        &self,
        req: &CustomChannelSendRequest<'_>,
    ) -> Result<(bool, Option<u16>, String), sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "_id", "name", "isEnabled", "webhookUrl", "secret", "transport", "deliveryHealth",
                      "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain",
                      "mqttClientIdPrefix", "mqttUsername", "mqttPassword",
                      "mqttCaCertPem", "mqttClientCertPem", "mqttClientKeyPem"
               FROM "CustomNotificationChannel"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(req.channel_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            let msg = "Not sent: this custom channel no longer exists.".to_string();
            self.record_custom_channel_timeline(req.user_on_call_log_timeline_id, false, &msg)
                .await?;
            return Ok((false, None, msg));
        };

        let name: String = row.try_get::<String, _>("name").unwrap_or_default();
        let display_name = Some(name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("the custom channel");
        let is_enabled: bool = row.try_get::<bool, _>("isEnabled").unwrap_or(false);
        let transport: String = row
            .try_get::<Option<String>, _>("transport")
            .ok()
            .flatten()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "http".to_string());
        let (enc_secret, prev_secret) = self.encryption_secrets();
        let read = |column: &str| {
            decrypt_channel_secret(
                row.try_get(column).ok().flatten(),
                &enc_secret,
                prev_secret.as_deref(),
            )
        };
        let webhook_url = read("webhookUrl");
        let secret = read("secret");
        let delivery_health: Option<Value> = row.try_get("deliveryHealth").ok().flatten();
        let is_mqtt = transport.trim().eq_ignore_ascii_case("mqtt");
        let mqtt = if is_mqtt {
            read("mqttBrokerUrl").map(|broker_url| MqttChannelConfig {
                broker_url,
                topic_template: row
                    .try_get::<Option<String>, _>("mqttTopicTemplate")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_MQTT_TOPIC_TEMPLATE.to_string()),
                qos: row
                    .try_get::<Option<i32>, _>("mqttQos")
                    .ok()
                    .flatten()
                    .and_then(|q| u8::try_from(q).ok())
                    .unwrap_or(DEFAULT_MQTT_QOS),
                retain: row
                    .try_get::<Option<bool>, _>("mqttRetain")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                client_id_prefix: row
                    .try_get::<Option<String>, _>("mqttClientIdPrefix")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_MQTT_CLIENT_ID_PREFIX.to_string()),
                username: row.try_get("mqttUsername").ok().flatten(),
                password: read("mqttPassword"),
                ca_cert_pem: read("mqttCaCertPem"),
                client_cert_pem: read("mqttClientCertPem"),
                client_key_pem: read("mqttClientKeyPem"),
            })
        } else {
            None
        };

        if (!is_mqtt && webhook_url.is_none()) || (is_mqtt && mqtt.is_none()) {
            let msg = "Not sent: this custom channel no longer exists.".to_string();
            self.record_custom_channel_timeline(req.user_on_call_log_timeline_id, false, &msg)
                .await?;
            return Ok((false, None, msg));
        }

        if !is_enabled && !req.is_test {
            let msg = format!(
                "Not sent: {display_name} is turned off. Your administrator can turn it on in the Admin Dashboard, under Settings > Notifications > Custom Channels."
            );
            self.record_custom_channel_timeline(req.user_on_call_log_timeline_id, false, &msg)
                .await?;
            return Ok((false, None, msg));
        }

        let serialized_len = serde_json::to_string(req.payload)
            .map(|s| s.len())
            .unwrap_or(0);
        if serialized_len > MAX_CUSTOM_CHANNEL_BODY_LENGTH {
            let msg = format!(
                "Not sent: the request for {display_name} is longer than {MAX_CUSTOM_CHANNEL_BODY_LENGTH} characters."
            );
            self.record_custom_channel_timeline(req.user_on_call_log_timeline_id, false, &msg)
                .await?;
            return Ok((false, None, msg));
        }

        let cfg = CustomChannelConfig {
            id: Some(req.channel_id),
            name: display_name.to_string(),
            transport,
            webhook_url,
            secret,
            delivery_health,
            mqtt,
        };
        let mut policy = webhook_ssrf_policy_from_process_env();
        {
            let stored_policy = self.ssrf_policy.read();
            if !stored_policy.allowlist.is_empty() {
                policy
                    .allowlist
                    .extend(stored_policy.allowlist.iter().cloned());
            }
        }

        let outcome = send_custom_channel(&policy, &cfg, req.event_type, req.payload, None).await;
        record_custom_channel_health(
            &self.pool,
            req.channel_id,
            cfg.delivery_health.as_ref(),
            &outcome,
            req.now,
        )
        .await;
        self.record_custom_channel_timeline(
            req.user_on_call_log_timeline_id,
            outcome.delivered,
            &outcome.status_message,
        )
        .await?;
        Ok((
            outcome.delivered,
            outcome.status_code,
            outcome.status_message,
        ))
    }

    /// Updates an optional `"UserOnCallLogTimeline"` row from `'Sending'` -> `'Sent'`/`'Error'`
    /// matching Node's `OnCallNotificationStatus.recordSendResult`.
    pub async fn record_custom_channel_timeline(
        &self,
        timeline_id: Option<Uuid>,
        delivered: bool,
        message: &str,
    ) -> Result<(), sqlx::Error> {
        if let Some(id) = timeline_id {
            let status = if delivered { "Sent" } else { "Error" };
            let _ = record_timeline_send_result(&self.pool, id, status, message).await?;
        }
        Ok(())
    }

    /// Reads live PostgreSQL activity for `GET /admin/health/postgres-activity`
    /// (`ee/Server/AdminHealth/HealthDashboards.ts`: `getPostgresActivity`):
    /// running queries, lock blocking pairs, `pg_stat_statements` (when installed),
    /// and vacuum progress. Statement text is truncated in SQL to
    /// [`ACTIVITY_QUERY_TEXT_LENGTH`] characters and this probe's own backend is
    /// excluded via `a.pid <> pg_backend_pid()`.
    pub async fn postgres_activity_snapshot(&self) -> serde_json::Value {
        if sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .is_err()
        {
            return serde_json::json!({
                "connected": false,
                "activeQueries": [],
                "blockedSessions": [],
                "statementsAvailable": false,
                "topStatements": [],
                "vacuumProgress": [],
            });
        }

        let active_rows: Vec<PgActiveQueryRow> = sqlx::query_as(
            r#"SELECT
                 a.pid,
                 a.usename::text AS username,
                 a.application_name,
                 host(a.client_addr) AS client_addr,
                 a.state,
                 a.wait_event_type,
                 a.wait_event,
                 ROUND(EXTRACT(EPOCH FROM (now() - a.query_start)))::bigint AS query_age_seconds,
                 ROUND(EXTRACT(EPOCH FROM (now() - a.xact_start)))::bigint AS transaction_age_seconds,
                 LEFT(a.query, $1) AS query
               FROM pg_stat_activity a
               WHERE a.backend_type = 'client backend'
                 AND a.state IS NOT NULL
                 AND a.state <> 'idle'
                 AND a.pid <> pg_backend_pid()
               ORDER BY a.query_start ASC NULLS LAST
               LIMIT 20"#,
        )
        .bind(ACTIVITY_QUERY_TEXT_LENGTH)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let active_queries: Vec<serde_json::Value> = active_rows
            .into_iter()
            .map(format_pg_active_query)
            .collect();

        let blocked_rows: Vec<PgBlockedSessionRow> = sqlx::query_as(
            r#"SELECT
                 blocked.pid AS blocked_pid,
                 blocked.usename::text AS blocked_user,
                 ROUND(EXTRACT(EPOCH FROM (now() - blocked.query_start)))::bigint AS blocked_for_seconds,
                 LEFT(blocked.query, $1) AS blocked_query,
                 blocker.pid AS blocking_pid,
                 blocker.usename::text AS blocking_user,
                 blocker.state AS blocking_state,
                 LEFT(blocker.query, $1) AS blocking_query
               FROM pg_stat_activity blocked
               JOIN LATERAL unnest(pg_blocking_pids(blocked.pid)) AS b(pid) ON true
               JOIN pg_stat_activity blocker ON blocker.pid = b.pid
               ORDER BY blocked_for_seconds DESC NULLS LAST
               LIMIT 10"#,
        )
        .bind(ACTIVITY_QUERY_TEXT_LENGTH)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let blocked_sessions: Vec<serde_json::Value> = blocked_rows
            .into_iter()
            .map(format_pg_blocked_session)
            .collect();

        let statements_res: Result<Vec<PgTopStatementRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT
                 LEFT(s.query, $1) AS query,
                 s.calls,
                 ROUND(s.total_exec_time::numeric)::bigint AS total_ms,
                 ROUND(s.mean_exec_time::numeric, 2)::double precision AS mean_ms,
                 ROUND(s.max_exec_time::numeric)::bigint AS max_ms,
                 s.rows,
                 CASE WHEN (s.shared_blks_hit + s.shared_blks_read) > 0
                      THEN ROUND(s.shared_blks_hit::numeric / (s.shared_blks_hit + s.shared_blks_read) * 100, 1)::double precision
                      ELSE NULL END AS cache_hit_ratio
               FROM pg_stat_statements s
               JOIN pg_database d ON d.oid = s.dbid
               WHERE d.datname = current_database()
               ORDER BY s.total_exec_time DESC
               LIMIT 10"#,
        )
        .bind(ACTIVITY_QUERY_TEXT_LENGTH)
        .fetch_all(&self.pool)
        .await;
        let (statements_available, top_statements) = map_pg_statements_result(statements_res);

        let vacuum_rows: Vec<PgVacuumProgressRow> = sqlx::query_as(
            r#"SELECT
                 p.pid,
                 c.relname::text AS table_name,
                 p.phase,
                 p.heap_blks_total,
                 p.heap_blks_scanned,
                 CASE WHEN p.heap_blks_total > 0
                      THEN ROUND(p.heap_blks_scanned::numeric / p.heap_blks_total * 100, 1)::double precision
                      ELSE NULL END AS percent_scanned
               FROM pg_stat_progress_vacuum p
               LEFT JOIN pg_class c ON c.oid = p.relid
               WHERE p.datname = current_database()"#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let vacuum_progress: Vec<serde_json::Value> = vacuum_rows
            .into_iter()
            .map(format_pg_vacuum_progress)
            .collect();

        serde_json::json!({
            "connected": true,
            "activeQueries": active_queries,
            "blockedSessions": blocked_sessions,
            "statementsAvailable": statements_available,
            "topStatements": top_statements,
            "vacuumProgress": vacuum_progress,
        })
    }

    /// The instance's Valkey, when its cache is one.
    pub fn valkey(&self) -> Option<&ValkeyCacheBackend> {
        self.cache.as_deref().and_then(|cache| cache.as_valkey())
    }

    /// The ClickHouse cluster OneUptime's tables are spread over
    /// (`CLICKHOUSE_CLUSTER_NAME`, `oneuptime` when it names none).
    pub fn clickhouse_cluster_name(&self) -> String {
        let named = self
            .backup_env
            .read()
            .get_non_empty("CLICKHOUSE_CLUSTER_NAME");
        named.unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string())
    }
}
