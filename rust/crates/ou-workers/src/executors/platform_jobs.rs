//! Executors for Platform, Messaging/Integrations,
//! Instance Health/Server Alerts, and AI Autonomy/Insights jobs (`#14021`),
//! registered over the count-only arms of `ai_and_platform.rs`. Several still
//! do less than Node's jobs did: `crate::not_ported` names them with what is
//! missing, and the server neither schedules nor runs those it says are not
//! run.

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::server_sending_states::read_server_sending_states;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use ou_db_ch::{quote_clickhouse_string, ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_notifications::credentials_checks::{
    check_telegram, check_twilio, check_whatsapp, is_due, record_credentials_check,
    CredentialsCheckOutcome, CredentialsCheckResult, CredentialsCheckTargets,
};
use ou_notifications::email_service::MailService;
use ou_notifications::email_settings::ServerEmailSettingsRead;
use ou_notifications::push_support::{process_pending_expo_push_receipts, EXPO_RECEIPT_MIN_AGE_MS};
use ou_notifications::router::stores::PgNotificationDataStore;
use ou_notifications::sending_health::ServerSendingChannel as HealthChannel;
use ou_notifications::telegram_polling::run_telegram_polling;
use ou_notifications::telegram_updates::{
    CacheRateLimitStore, VerificationCodeRateLimit, VerificationCodeRateLimitConfig,
    DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES,
};
use ou_notifications::telephony_config::load_server_telephony_config_with_pool;
use ou_notifications::workspace_app_health::{
    check_microsoft_teams_app as check_teams_app, MicrosoftTeamsAppCheckRun,
    MicrosoftTeamsAppSettings,
};
use ou_notifications::TelegramClient;
use ou_runtime::job_places::WaitsOutside;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const DAY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";
const MAX_PARTITIONS_PER_BATCH: usize = 25;
const RECLAIM_CHECK_DELAY_MINUTES: i64 = 10;
const RETRY_COOLDOWN_MINUTES: i64 = 60;

/// Prunable ClickHouse local storage tables (date-partitioned high-volume telemetry tables).
/// Excludes audit logs, mutable lifecycle tables, and monthly rollups (Node `ClickhouseCapacity.ts`).
pub const PRUNABLE_LOCAL_TABLES: [&str; 8] = [
    "LogItemV3Local",
    "MetricItemV3Local",
    "SpanItemV3Local",
    "ExceptionItemV3Local",
    "MonitorLogV4Local",
    "MonitorLogV3Local",
    "ProfileItemV3Local",
    "ProfileSampleItemV3Local",
];

// ============================================================================
// 1. Platform Jobs
// ============================================================================

/// `ServerSending:CheckServerCredentials`: asks each of the server's own sending accounts'
/// providers whether they still take its credentials, without sending anything, when a check of
/// them is due (#12949; Node's `Workers/Jobs/ServerSending/CheckServerCredentials`).
pub async fn check_server_sending_credentials(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let targets = CredentialsCheckTargets::default();
    let mail = deps.effective_mail_service();
    let checked =
        check_due_server_credentials(&deps.pool, &deps.env, &targets, Some(&*mail), Utc::now())
            .await
            .map_err(failed)?;
    Ok(checked.len() as u64)
}

/// What one check asks with: the credentials, read as a send reads them, and kept in this
/// process only.
#[derive(Clone, PartialEq, Eq)]
enum CredentialsAsk {
    Twilio {
        account_sid: String,
        auth_token: String,
    },
    WhatsApp {
        access_token: String,
        phone_number_id: String,
    },
    Telegram {
        bot_token: String,
    },
    /// The server's email settings, as a send reads them.
    Email(Box<ServerEmailSettingsRead>),
}

impl CredentialsAsk {
    /// What the provider said; `None` when there turned out to be nothing to ask.
    async fn check(
        &self,
        targets: &CredentialsCheckTargets,
        mail: Option<&MailService>,
    ) -> Option<CredentialsCheckOutcome> {
        Some(match self {
            Self::Twilio {
                account_sid,
                auth_token,
            } => check_twilio(targets, account_sid, auth_token).await,
            Self::WhatsApp {
                access_token,
                phone_number_id,
            } => check_whatsapp(targets, access_token, phone_number_id).await,
            Self::Telegram { bot_token } => check_telegram(targets, bot_token).await,
            Self::Email(read) => return mail?.check_server_credentials(read).await,
        })
    }
}

/// One check the server's settings call for (`ServerCredentialsCheckPlan`): whom it asks, the
/// channels whose entries its answer speaks for, and what it asks with.
#[derive(Clone, PartialEq, Eq)]
struct CredentialsCheckPlan {
    provider: &'static str,
    channels: Vec<HealthChannel>,
    ask: CredentialsAsk,
}

fn non_empty_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The checks the server's settings call for (`ServerCredentialsCheckService.getPlans`): one per
/// account the server sends through - Twilio's for SMS and calls, the email provider's,
/// WhatsApp's and Telegram's - on the channels set up to use it. A server that sends SMS and calls through its own gateway
/// has no Twilio account to ask about, and push has no credentials of the server's: neither is
/// checked. Projects' own accounts are not the server's, and are not checked here.
async fn server_credentials_plans(
    pool: &PgPool,
    env: &EnvSource,
    mail: Option<&MailService>,
) -> Result<Vec<CredentialsCheckPlan>, sqlx::Error> {
    let states = read_server_sending_states(pool, env).await?;
    let encryption_secret = env.encryption_secret_or_default();
    let previous_secret = env.previous_encryption_secret();
    let cfg =
        load_server_telephony_config_with_pool(pool, &|k| env.get(k).map(str::to_owned), |raw| {
            let v = raw?;
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && !encryption_secret.is_empty() {
                decrypt_with_rotation(trimmed, &encryption_secret, previous_secret.as_deref()).ok()
            } else {
                Some(trimmed.to_owned())
            }
        })
        .await;
    // `CallAndSmsProviders.getGateway`: the provider picked is the gateway, at an address.
    let gateway: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "callAndSmsProvider", "callAndSmsGatewayUrl"
           FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await?;
    let sends_through_gateway = gateway.is_some_and(|(provider, url)| {
        provider.as_deref() == Some("Gateway") && non_empty_text(url.as_deref()).is_some()
    });

    let mut plans = Vec::new();
    if !sends_through_gateway {
        let channels: Vec<HealthChannel> = [
            (HealthChannel::Sms, &states.sms),
            (HealthChannel::Call, &states.call),
        ]
        .into_iter()
        .filter(|(_, state)| state.set_up_problem.is_none())
        .map(|(channel, _)| channel)
        .collect();
        let account = cfg.twilio.as_ref().and_then(|twilio| {
            Some((
                non_empty_text(Some(&twilio.account_sid))?,
                non_empty_text(Some(&twilio.auth_token))?,
            ))
        });
        if let (false, Some((account_sid, auth_token))) = (channels.is_empty(), account) {
            plans.push(CredentialsCheckPlan {
                provider: "Twilio",
                channels,
                ask: CredentialsAsk::Twilio {
                    account_sid,
                    auth_token,
                },
            });
        }
    }
    // The server's email, through what it is sent with.
    if let (None, Some(mail)) = (states.email.set_up_problem.as_ref(), mail) {
        match mail.read_server_email_settings().await {
            Ok(read) => plans.push(CredentialsCheckPlan {
                provider: "Email",
                channels: vec![HealthChannel::Email],
                ask: CredentialsAsk::Email(Box::new(read)),
            }),
            Err(err) => tracing::warn!("Could not read this server's email settings: {err}"),
        }
    }
    // `ServerChannelSetup.getExtendedSetUpProblem`: WhatsApp needs its access token and phone
    // number ID, Telegram its bot token.
    if let (Some(access_token), Some(phone_number_id)) = (
        non_empty_text(cfg.whatsapp.access_token.as_deref()),
        non_empty_text(cfg.whatsapp.phone_number_id.as_deref()),
    ) {
        plans.push(CredentialsCheckPlan {
            provider: "WhatsApp",
            channels: vec![HealthChannel::WhatsApp],
            ask: CredentialsAsk::WhatsApp {
                access_token,
                phone_number_id,
            },
        });
    }
    if let Some(bot_token) = non_empty_text(cfg.telegram.bot_token.as_deref()) {
        plans.push(CredentialsCheckPlan {
            provider: "Telegram",
            channels: vec![HealthChannel::Telegram],
            ask: CredentialsAsk::Telegram { bot_token },
        });
    }
    Ok(plans)
}

/// Checks each of the server's own accounts whose last check is due
/// (`ServerCredentialsCheckService.checkDue`), one after another, and writes down what each
/// found on the channels it speaks for. Every five minutes: a run with nothing due asks no
/// provider. The providers whose answer was written down.
pub async fn check_due_server_credentials(
    pool: &PgPool,
    env: &EnvSource,
    targets: &CredentialsCheckTargets,
    mail: Option<&MailService>,
    now: DateTime<Utc>,
) -> Result<Vec<&'static str>, sqlx::Error> {
    let stored: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "serverSendingHealth" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await?;
    let Some(stored) = stored else {
        return Ok(Vec::new());
    };
    let health = match stored {
        Some(Value::Object(health)) => health,
        _ => serde_json::Map::new(),
    };
    let mut checked = Vec::new();
    for plan in server_credentials_plans(pool, env, mail).await? {
        let due = plan
            .channels
            .iter()
            .any(|channel| is_due(health.get(channel.key()).and_then(Value::as_object), now));
        if !due {
            continue;
        }
        let Some(outcome) = plan.ask.check(targets, mail).await else {
            continue;
        };
        let reason = outcome.reason.as_deref().unwrap_or_default();
        if outcome.result == CredentialsCheckResult::Refused {
            tracing::warn!(
                "{} refused this server's credentials when they were checked: {reason}",
                plan.provider
            );
        } else {
            tracing::debug!(
                "Checked the credentials of {}: {} {reason}",
                plan.provider,
                outcome.result.as_str()
            );
        }
        // Written only while the settings checked are the ones the channels send with.
        let settings_unchanged = async {
            server_credentials_plans(pool, env, mail)
                .await
                .is_ok_and(|plans| {
                    plans
                        .iter()
                        .any(|now| now.provider == plan.provider && now.ask == plan.ask)
                })
        };
        if record_credentials_check(pool, &plan.channels, &outcome, now, settings_unchanged).await?
        {
            checked.push(plan.provider);
        }
    }
    Ok(checked)
}

/// Where every self-hosted install checks in once a day (Node's
/// `Common/Server/Utils/InstanceCheckIn.ts::INSTANCE_CHECK_IN_URL`).
const INSTANCE_CHECK_IN_URL: &str = "https://oneuptime.com/api/open-source-deployment/check-in";

/// `InstanceCheckIn:CheckIn`: honors `DISABLE_INSTANCE_CHECK_IN` and
/// `billing_enabled`, recording state in cache and sending the daily
/// check-in payload to `INSTANCE_CHECK_IN_URL`. (The update check,
/// `InstanceUpdate:CheckForNewVersion`, is [`crate::update_check`].)
pub async fn instance_check_in(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let disabled = deps.billing_enabled
        || deps
            .env
            .get_non_empty("DISABLE_INSTANCE_CHECK_IN")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    if disabled {
        return Ok(0);
    }
    let version = deps
        .env
        .get_non_empty("APP_VERSION")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(Duration::from_secs(15))
        .build();
    if let Ok(c) = client {
        let _ = c
            .post(INSTANCE_CHECK_IN_URL)
            .json(&json!({
                "instanceUrl": deps.public_base_url(),
                "oneuptimeVersion": version,
            }))
            .send()
            .outside()
            .await;
        let _ = deps
            .cache
            .set("instance-check-in-last-run", now.to_rfc3339(), DAY_TTL)
            .await;
        return Ok(1);
    }
    Ok(0)
}

// ============================================================================
// 2. Instance Health, Server Alerts & AI Jobs
// ============================================================================

fn de_u64_from_str_or_num<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StrOrU64 {
        Num(u64),
        Signed(i64),
        Str(String),
    }
    match StrOrU64::deserialize(deserializer)? {
        StrOrU64::Num(n) => Ok(n),
        StrOrU64::Signed(n) => Ok(u64::try_from(n).unwrap_or(0)),
        StrOrU64::Str(s) => Ok(s.trim().parse::<u64>().unwrap_or(0)),
    }
}

/// Physical writable local disk snapshot returned by ClickHouse `system.disks`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClickhouseDiskSnapshot {
    pub shard_num: u64,
    pub host: String,
    pub disk_name: String,
    pub path: String,
    pub free_in_bytes: u64,
    pub unreserved_in_bytes: u64,
    pub total_in_bytes: u64,
    pub used_in_bytes: u64,
    pub utilization_percent: f64,
}

/// Raw `system.parts` aggregation row for a local storage table partition on one disk.
#[derive(Debug, Clone, Deserialize)]
pub struct ClickhousePartRow {
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    pub shard_num: u64,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub disk_name: String,
    pub table: String,
    #[serde(default)]
    pub partition: String,
    pub partition_id: String,
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    pub bytes: u64,
}

/// Footprint of a prunable partition on one replica/disk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClickhousePartitionLocation {
    pub shard_num: u64,
    pub host: String,
    pub disk_name: String,
    pub size_in_bytes: u64,
}

/// A historical daily partition eligible for emergency ClickHouse capacity pruning.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClickhousePartitionCandidate {
    pub table_name: String,
    pub partition_id: String,
    pub partition: String,
    pub locations: Vec<ClickhousePartitionLocation>,
    pub total_size_in_bytes: u64,
}

/// One partition selected by [`build_clickhouse_pruning_plan`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClickhousePlannedPartition {
    pub table_name: String,
    pub partition_id: String,
    pub estimated_freed_bytes: u64,
}

/// Bounded pruning plan produced by [`build_clickhouse_pruning_plan`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClickhousePruningPlan {
    pub partitions: Vec<ClickhousePlannedPartition>,
    pub estimated_freed_bytes: u64,
    pub projected_max_utilization_percent: f64,
    pub target_reachable: bool,
}

/// Returns `true` when `table_name` is in the [`PRUNABLE_LOCAL_TABLES`] allow-list.
pub fn is_prunable_local_table(table_name: &str) -> bool {
    PRUNABLE_LOCAL_TABLES.contains(&table_name)
}

/// Returns `true` when `partition_id` is an 8-digit daily ClickHouse partition ID (`YYYYMMDD`).
pub fn is_daily_partition_id(partition_id: &str) -> bool {
    partition_id.len() == 8 && partition_id.bytes().all(|b| b.is_ascii_digit())
}

fn readonly_ch_settings(max_execution_time_secs: u32) -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(max_execution_time_secs),
        ..QuerySettings::default()
    }
}

/// Selects prunable historical daily partition candidates from active `system.parts` rows.
///
/// Enforces [`PRUNABLE_LOCAL_TABLES`] + `YYYYMMDD` daily partition ID validation and
/// **always protects the newest partition of every table** (even if ingest stopped and it
/// is no longer today's date), matching Node `ClickhouseCapacity.getClickhousePrunablePartitions`.
pub fn select_prunable_candidates(rows: &[ClickhousePartRow]) -> Vec<ClickhousePartitionCandidate> {
    let mut latest_by_table: HashMap<&str, &str> = HashMap::new();
    for row in rows {
        if !is_prunable_local_table(&row.table) || !is_daily_partition_id(&row.partition_id) {
            continue;
        }
        latest_by_table
            .entry(row.table.as_str())
            .and_modify(|latest| {
                if row.partition_id.as_str() > *latest {
                    *latest = row.partition_id.as_str();
                }
            })
            .or_insert(row.partition_id.as_str());
    }

    let mut by_key: HashMap<(String, String), ClickhousePartitionCandidate> = HashMap::new();
    for row in rows {
        if !is_prunable_local_table(&row.table)
            || !is_daily_partition_id(&row.partition_id)
            || latest_by_table.get(row.table.as_str()) == Some(&row.partition_id.as_str())
        {
            continue;
        }
        let key = (row.table.clone(), row.partition_id.clone());
        let entry = by_key
            .entry(key)
            .or_insert_with(|| ClickhousePartitionCandidate {
                table_name: row.table.clone(),
                partition_id: row.partition_id.clone(),
                partition: if row.partition.is_empty() {
                    row.partition_id.clone()
                } else {
                    row.partition.clone()
                },
                locations: Vec::new(),
                total_size_in_bytes: 0,
            });
        entry.locations.push(ClickhousePartitionLocation {
            shard_num: row.shard_num,
            host: row.host.clone(),
            disk_name: row.disk_name.clone(),
            size_in_bytes: row.bytes,
        });
        entry.total_size_in_bytes = entry.total_size_in_bytes.saturating_add(row.bytes);
    }

    let mut candidates: Vec<ClickhousePartitionCandidate> = by_key.into_values().collect();
    candidates.sort_by(|a, b| {
        a.partition_id
            .cmp(&b.partition_id)
            .then_with(|| a.table_name.cmp(&b.table_name))
    });
    candidates
}

fn disk_projection_key(host: &str, disk_name: &str) -> String {
    format!("{host}\0{disk_name}")
}

fn disk_utilization_percent(total_bytes: u64, used_bytes: u64) -> f64 {
    if total_bytes == 0 {
        return 0.0;
    }
    (used_bytes as f64 / total_bytes as f64) * 100.0
}

/// Plans a bounded batch of oldest historical partitions to drop so every physical disk
/// drops at or below `target_percent`, matching Node `ClickhouseCapacity.buildClickhousePruningPlan`.
///
/// Stops immediately once every disk's projected utilization is `<= target_percent` (or when
/// `max_partitions`, capped at 25, is reached).
pub fn build_clickhouse_pruning_plan(
    disks: &[ClickhouseDiskSnapshot],
    candidates: &[ClickhousePartitionCandidate],
    target_percent: f64,
    max_partitions: usize,
) -> ClickhousePruningPlan {
    let limit = max_partitions.clamp(1, MAX_PARTITIONS_PER_BATCH);
    let mut projected: HashMap<String, (u64, u64)> = HashMap::new();
    for disk in disks {
        projected.insert(
            disk_projection_key(&disk.host, &disk.disk_name),
            (disk.total_in_bytes, disk.used_in_bytes),
        );
    }

    let is_over_target = |(total, used): (u64, u64)| -> bool {
        total > 0 && disk_utilization_percent(total, used) > target_percent
    };

    let mut sorted = candidates.to_vec();
    sorted.sort_by(|a, b| {
        a.partition_id
            .cmp(&b.partition_id)
            .then_with(|| a.table_name.cmp(&b.table_name))
    });

    let mut selected = Vec::new();
    let mut estimated_freed_bytes = 0u64;

    for candidate in sorted {
        if selected.len() >= limit {
            break;
        }
        let relieves_over_target = candidate.locations.iter().any(|loc| {
            projected
                .get(&disk_projection_key(&loc.host, &loc.disk_name))
                .copied()
                .is_some_and(is_over_target)
        });
        if !relieves_over_target {
            continue;
        }

        selected.push(ClickhousePlannedPartition {
            table_name: candidate.table_name.clone(),
            partition_id: candidate.partition_id.clone(),
            estimated_freed_bytes: candidate.total_size_in_bytes,
        });
        estimated_freed_bytes = estimated_freed_bytes.saturating_add(candidate.total_size_in_bytes);

        for loc in &candidate.locations {
            if let Some((_, used)) =
                projected.get_mut(&disk_projection_key(&loc.host, &loc.disk_name))
            {
                *used = used.saturating_sub(loc.size_in_bytes);
            }
        }

        if projected
            .values()
            .copied()
            .all(|proj| !is_over_target(proj))
        {
            break;
        }
    }

    let projected_max_utilization_percent = projected
        .values()
        .copied()
        .map(|(total, used)| disk_utilization_percent(total, used))
        .fold(0.0_f64, f64::max);

    ClickhousePruningPlan {
        partitions: selected,
        estimated_freed_bytes,
        projected_max_utilization_percent,
        target_reachable: projected_max_utilization_percent <= target_percent,
    }
}

/// Builds a safe ClickHouse `ALTER TABLE ... DROP PARTITION ID ... SETTINGS max_partition_size_to_drop = 0`
/// DDL statement for a validated prunable `*Local` table and `YYYYMMDD` partition ID,
/// emitting `ON CLUSTER '<cluster>'` whenever `cluster` is `Some` and non-empty.
pub fn build_drop_partition_sql(
    database: &str,
    table_name: &str,
    partition_id: &str,
    cluster: Option<&str>,
) -> Result<String, String> {
    if !is_prunable_local_table(table_name) {
        return Err(format!(
            "ClickHouse table is not eligible for pruning: {table_name}"
        ));
    }
    if !is_daily_partition_id(partition_id) {
        return Err(format!(
            "Invalid ClickHouse daily partition id: {partition_id}"
        ));
    }
    let db = format!("`{}`", database.replace('`', "``"));
    let table = format!("`{}`", table_name.replace('`', "``"));
    let pid = quote_clickhouse_string(partition_id);
    match cluster.map(str::trim).filter(|c| !c.is_empty()) {
        Some(cluster_name) => {
            let quoted_cluster = quote_clickhouse_string(cluster_name);
            Ok(format!(
                "ALTER TABLE {db}.{table} ON CLUSTER {quoted_cluster} DROP PARTITION ID {pid} SETTINGS max_partition_size_to_drop = 0"
            ))
        }
        None => Ok(format!(
            "ALTER TABLE {db}.{table} DROP PARTITION ID {pid} SETTINGS max_partition_size_to_drop = 0"
        )),
    }
}

#[derive(Debug, Deserialize)]
struct RawDiskRow {
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    shard_num: u64,
    #[serde(default)]
    host: String,
    #[serde(default)]
    disk_name: String,
    #[serde(default)]
    path: String,
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    free_space: u64,
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    unreserved_space: u64,
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    total_space: u64,
}

#[derive(Debug, Deserialize)]
struct ReclaimRow {
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    part_count: u64,
    #[serde(default, deserialize_with = "de_u64_from_str_or_num")]
    bytes: u64,
}

fn is_unknown_cluster_error(err: &str) -> bool {
    err.contains("UNKNOWN_CLUSTER")
        || err.contains("Requested cluster")
        || err.contains("There is no cluster")
}

async fn query_clickhouse_disks(
    ch: &ClickHouseClient,
    cluster: &str,
) -> Result<(Vec<ClickhouseDiskSnapshot>, bool), String> {
    let quoted_cluster = quote_clickhouse_string(cluster);
    let clustered_stmt = Statement::from_sql(format!(
        "SELECT _shard_num AS shard_num, hostName() AS host, name AS disk_name, path, \
         free_space, unreserved_space, total_space \
         FROM clusterAllReplicas({quoted_cluster}, system.disks) \
         WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
         ORDER BY shard_num ASC, host ASC, disk_name ASC"
    ));
    let settings = readonly_ch_settings(10);
    let (rows, is_clustered) = match ch
        .query_statement_rows::<RawDiskRow>(&clustered_stmt, &settings)
        .await
    {
        Ok(rows) => (rows, true),
        Err(err) if is_unknown_cluster_error(&err.to_string()) => {
            let local_stmt = Statement::from_sql(
                "SELECT 1 AS shard_num, hostName() AS host, name AS disk_name, path, \
                 free_space, unreserved_space, total_space \
                 FROM system.disks \
                 WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
                 ORDER BY host ASC, disk_name ASC",
            );
            let local_rows = ch
                .query_statement_rows::<RawDiskRow>(&local_stmt, &settings)
                .await
                .map_err(|e| e.to_string())?;
            (local_rows, false)
        }
        Err(err) => return Err(err.to_string()),
    };

    let snapshots = rows
        .into_iter()
        .map(|row| {
            let used = row.total_space.saturating_sub(row.free_space);
            ClickhouseDiskSnapshot {
                shard_num: row.shard_num,
                host: row.host,
                disk_name: row.disk_name,
                path: row.path,
                free_in_bytes: row.free_space,
                unreserved_in_bytes: row.unreserved_space,
                total_in_bytes: row.total_space,
                used_in_bytes: used,
                utilization_percent: disk_utilization_percent(row.total_space, used),
            }
        })
        .collect();
    Ok((snapshots, is_clustered))
}

async fn query_clickhouse_prunable_candidates(
    ch: &ClickHouseClient,
    cluster: Option<&str>,
) -> Result<Vec<ClickhousePartitionCandidate>, String> {
    let tables: Vec<String> = PRUNABLE_LOCAL_TABLES
        .iter()
        .map(|t| (*t).to_string())
        .collect();
    let mut stmt = Statement::new();
    match cluster {
        Some(cluster_name) => {
            let quoted_cluster = quote_clickhouse_string(cluster_name);
            stmt.push_sql(&format!(
                "SELECT _shard_num AS shard_num, hostName() AS host, disk_name, table, partition, \
                 partition_id, sum(bytes_on_disk) AS bytes \
                 FROM clusterAllReplicas({quoted_cluster}, system.parts) \
                 WHERE active AND database = "
            ));
            stmt.push_param(ChParamType::String, ch.database());
            stmt.push_sql(" AND table IN ");
            stmt.push_text_in_list(&tables, false);
            stmt.push_sql(
                " GROUP BY shard_num, host, disk_name, table, partition, partition_id \
                  ORDER BY partition_id ASC, table ASC",
            );
        }
        None => {
            stmt.push_sql(
                "SELECT 1 AS shard_num, hostName() AS host, disk_name, table, partition, \
                 partition_id, sum(bytes_on_disk) AS bytes \
                 FROM system.parts \
                 WHERE active AND database = ",
            );
            stmt.push_param(ChParamType::String, ch.database());
            stmt.push_sql(" AND table IN ");
            stmt.push_text_in_list(&tables, false);
            stmt.push_sql(
                " GROUP BY host, disk_name, table, partition, partition_id \
                  ORDER BY partition_id ASC, table ASC",
            );
        }
    }
    let rows = ch
        .query_statement_rows::<ClickhousePartRow>(&stmt, &readonly_ch_settings(15))
        .await
        .map_err(|e| e.to_string())?;
    Ok(select_prunable_candidates(&rows))
}

async fn query_clickhouse_reclaim_state(
    ch: &ClickHouseClient,
    cluster: Option<&str>,
    partitions: &[ClickhousePlannedPartition],
) -> Result<(u64, u64), String> {
    if partitions.is_empty() {
        return Ok((0, 0));
    }
    let mut seen = HashSet::new();
    let mut unique_pairs: Vec<(&str, &str)> = Vec::new();
    for p in partitions {
        if !is_prunable_local_table(&p.table_name) {
            return Err(format!(
                "ClickHouse table is not eligible for pruning reconciliation: {}",
                p.table_name
            ));
        }
        if !is_daily_partition_id(&p.partition_id) {
            return Err(format!(
                "Invalid ClickHouse daily partition id for reconciliation: {}",
                p.partition_id
            ));
        }
        if seen.insert((p.table_name.as_str(), p.partition_id.as_str())) {
            unique_pairs.push((p.table_name.as_str(), p.partition_id.as_str()));
        }
    }
    let from_clause = match cluster {
        Some(c) => format!(
            "clusterAllReplicas({}, system.parts)",
            quote_clickhouse_string(c)
        ),
        None => "system.parts".to_string(),
    };
    let mut stmt = Statement::from_sql(format!(
        "SELECT count() AS part_count, coalesce(sum(bytes_on_disk), 0) AS bytes \
         FROM {from_clause} \
         WHERE active = 0 AND database = "
    ));
    stmt.push_param(ChParamType::String, ch.database());
    stmt.push_sql(" AND (table, partition_id) IN (");
    for (idx, &(table_name, partition_id)) in unique_pairs.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_sql("(");
        stmt.push_param(ChParamType::String, table_name);
        stmt.push_sql(", ");
        stmt.push_param(ChParamType::String, partition_id);
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    let rows = ch
        .query_statement_rows::<ReclaimRow>(&stmt, &readonly_ch_settings(10))
        .await
        .map_err(|e| e.to_string())?;
    let Some(first) = rows.first() else {
        return Ok((0, 0));
    };
    Ok((first.part_count, first.bytes))
}

struct LatestPruningLog {
    id: Uuid,
    status: String,
    next_check_at: Option<DateTime<Utc>>,
    metadata: Value,
}

fn merge_log_metadata(base: &Value, additions: Value) -> Value {
    let mut obj = base.as_object().cloned().unwrap_or_default();
    if let Value::Object(add_map) = additions {
        for (k, v) in add_map {
            obj.insert(k, v);
        }
    }
    Value::Object(obj)
}

fn extract_partitions_to_reconcile(metadata: &Value) -> Vec<ClickhousePlannedPartition> {
    let mut raw: Vec<&Value> = Vec::new();
    if let Some(arr) = metadata.get("droppedPartitions").and_then(Value::as_array) {
        raw.extend(arr.iter());
    }
    if let Some(arr) = metadata
        .get("unconfirmedPartitions")
        .and_then(Value::as_array)
    {
        raw.extend(arr.iter());
    }
    if raw.is_empty() {
        if let Some(arr) = metadata.get("partitions").and_then(Value::as_array) {
            raw.extend(arr.iter());
        }
    }
    raw.into_iter()
        .filter_map(|v| {
            let table_name = v.get("tableName").and_then(Value::as_str)?.trim();
            let partition_id = v.get("partitionId").and_then(Value::as_str)?.trim();
            if table_name.is_empty() || partition_id.is_empty() {
                return None;
            }
            let estimated_freed_bytes = v
                .get("estimatedFreedBytes")
                .and_then(|n| {
                    n.as_u64()
                        .or_else(|| n.as_str().and_then(|s| s.parse::<u64>().ok()))
                })
                .unwrap_or(0);
            Some(ClickhousePlannedPartition {
                table_name: table_name.to_string(),
                partition_id: partition_id.to_string(),
                estimated_freed_bytes,
            })
        })
        .collect()
}

struct PruningHealthLogInsert<'a> {
    now: DateTime<Utc>,
    status: &'a str,
    message: &'a str,
    completed_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    capacity_before: Option<f64>,
    capacity_after: Option<f64>,
    threshold_percent: i32,
    target_percent: i32,
    estimated_freed_bytes: Option<i64>,
    metadata: Value,
}

struct PruningHealthLogUpdate<'a> {
    id: Uuid,
    now: DateTime<Utc>,
    status: &'a str,
    message: &'a str,
    completed_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    capacity_after: Option<f64>,
    metadata: Option<Value>,
}

struct ClickhousePruningContext<'a> {
    deps: &'a ExecutorDeps,
    ch: &'a ClickHouseClient,
    cluster_opt: Option<&'a str>,
    now: DateTime<Utc>,
    max_pct: f64,
    threshold: i32,
    target: i32,
}

async fn insert_pruning_health_log(
    pool: &sqlx::PgPool,
    entry: &PruningHealthLogInsert<'_>,
) -> Result<Uuid, HandlerError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog"
           ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
            "completedAt", "nextCheckAt", "capacityBeforePercent", "capacityAfterPercent",
            "thresholdPercent", "targetPercent", "estimatedFreedBytes", "metadata")
           VALUES ($1, $2, $2, 1, 'ClickHouseDataPruning', $3, $4, $5, $6,
                   $7::float8::numeric, $8::float8::numeric, $9, $10, $11, $12)"#,
    )
    .bind(id)
    .bind(entry.now)
    .bind(entry.status)
    .bind(entry.message)
    .bind(entry.completed_at)
    .bind(entry.next_check_at)
    .bind(entry.capacity_before)
    .bind(entry.capacity_after)
    .bind(entry.threshold_percent)
    .bind(entry.target_percent)
    .bind(entry.estimated_freed_bytes)
    .bind(&entry.metadata)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(id)
}

async fn update_pruning_health_log(
    pool: &sqlx::PgPool,
    update: &PruningHealthLogUpdate<'_>,
) -> Result<(), HandlerError> {
    sqlx::query(
        r#"UPDATE "InstanceHealthLog"
           SET "status" = $2,
               "message" = $3,
               "completedAt" = $4,
               "nextCheckAt" = $5,
               "capacityAfterPercent" = COALESCE($6::float8::numeric, "capacityAfterPercent"),
               "metadata" = COALESCE($7, "metadata"),
               "updatedAt" = $8
           WHERE "_id" = $1"#,
    )
    .bind(update.id)
    .bind(update.status)
    .bind(update.message)
    .bind(update.completed_at)
    .bind(update.next_check_at)
    .bind(update.capacity_after)
    .bind(&update.metadata)
    .bind(update.now)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(())
}

/// `InstanceHealth:EvaluateClickhouseCapacity` (`#14401`): ports Node's
/// `EvaluateClickhouseCapacity` + `ClickhouseCapacity` state machine:
/// - Inspects the 8 prunable `*Local` storage tables (across the ClickHouse cluster, with
///   single-node fallback only when ClickHouse has no cluster configured).
/// - Always protects the newest partition of every table.
/// - Plans oldest-first per-disk drops, stopping immediately once every disk drops `<= targetPercent`
///   (capped at 25 partitions per batch).
/// - Emits `ALTER TABLE ... [ON CLUSTER '...'] DROP PARTITION ID '...' SETTINGS max_partition_size_to_drop = 0`.
/// - Persists valid `InstanceHealthLogStatus` states (`Running`, `WaitingForReclaim`, `Succeeded`,
///   `Partial`, `TargetUnreachable`, `Failed`, `Resolved` — never `'Success'`) and verifies
///   inactive parts have left disk before planning another batch.
pub async fn evaluate_clickhouse_pruning(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    // The primary's disks and partitions are the ones it frees (#14692).
    let ch = &ch.reading_from_primary();

    let cfg: Option<(Option<bool>, Option<i32>, Option<i32>)> = sqlx::query_as(
        r#"SELECT "clickhouseDataPruningEnabled",
                  "clickhouseDataPruningThresholdPercent",
                  "clickhouseDataPruningTargetPercent"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let (enabled, threshold, target) = match cfg {
        Some((en, thr, tgt)) => (en.unwrap_or(false), thr.unwrap_or(90), tgt.unwrap_or(80)),
        None => (false, 90, 80),
    };

    let now = Utc::now();
    let latest_row = sqlx::query(
        r#"SELECT "_id", "status", "nextCheckAt", "metadata"
           FROM "InstanceHealthLog"
           WHERE "deletedAt" IS NULL
             AND "eventType" = 'ClickHouseDataPruning'
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let latest: Option<LatestPruningLog> = latest_row.and_then(|r| {
        Some(LatestPruningLog {
            id: r.try_get("_id").ok()?,
            status: r.try_get("status").ok()?,
            next_check_at: r.try_get("nextCheckAt").ok().flatten(),
            metadata: r
                .try_get::<Option<Value>, _>("metadata")
                .ok()
                .flatten()
                .unwrap_or_else(|| json!({})),
        })
    });

    if !enabled && latest.as_ref().is_some_and(|l| l.status == "Partial") {
        insert_pruning_health_log(
            &deps.pool,
            &PruningHealthLogInsert {
                now,
                status: "Resolved",
                message: "The incomplete ClickHouse pruning cycle was cancelled because automatic pruning was disabled.",
                completed_at: Some(now),
                next_check_at: None,
                capacity_before: None,
                capacity_after: None,
                threshold_percent: threshold,
                target_percent: target,
                estimated_freed_bytes: None,
                metadata: json!({ "resolutionReason": "PruningDisabled" }),
            },
        )
        .await?;
        return Ok(0);
    }

    let has_outstanding_work = latest
        .as_ref()
        .is_some_and(|l| matches!(l.status.as_str(), "Running" | "WaitingForReclaim"));
    if !enabled && !has_outstanding_work {
        return Ok(0);
    }

    let cluster_name = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());

    let (disks, is_clustered) = match query_clickhouse_disks(ch, &cluster_name).await {
        Ok(res) => res,
        Err(err) => {
            tracing::error!(
                error = %err,
                "InstanceHealth:EvaluateClickhouseCapacity failed to read ClickHouse disks"
            );
            return Ok(0);
        }
    };
    let cluster_opt = is_clustered.then_some(cluster_name.as_str());

    let Some(worst_disk) = disks
        .iter()
        .max_by(|a, b| a.utilization_percent.total_cmp(&b.utilization_percent))
    else {
        return Ok(0);
    };
    let max_pct = worst_disk.utilization_percent;
    let target_f = f64::from(target);
    let threshold_f = f64::from(threshold);
    let pruning_ctx = ClickhousePruningContext {
        deps,
        ch,
        cluster_opt,
        now,
        max_pct,
        threshold,
        target,
    };

    let Some(should_continue_toward_target) =
        reconcile_clickhouse_pruning_state(&pruning_ctx, latest.as_ref(), enabled).await?
    else {
        return Ok(0);
    };

    if !enabled || (!should_continue_toward_target && max_pct < threshold_f) {
        return Ok(0);
    }

    if target >= threshold {
        tracing::error!(
            threshold,
            target,
            "InstanceHealth:EvaluateClickhouseCapacity refusing to prune because target must be below threshold"
        );
        return Ok(0);
    }

    let candidates = match query_clickhouse_prunable_candidates(ch, cluster_opt).await {
        Ok(c) => c,
        Err(err) => {
            let next_check = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
            let msg = format!("ClickHouse pruning planning failed: {err}");
            let _ = insert_pruning_health_log(
                &deps.pool,
                &PruningHealthLogInsert {
                    now,
                    status: "Failed",
                    message: &msg,
                    completed_at: Some(now),
                    next_check_at: Some(next_check),
                    capacity_before: Some(max_pct),
                    capacity_after: None,
                    threshold_percent: threshold,
                    target_percent: target,
                    estimated_freed_bytes: None,
                    metadata: json!({ "error": err, "worstDisk": worst_disk }),
                },
            )
            .await;
            tracing::error!(
                error = %err,
                "InstanceHealth:EvaluateClickhouseCapacity failed to list prunable partitions"
            );
            return Ok(0);
        }
    };

    let plan =
        build_clickhouse_pruning_plan(&disks, &candidates, target_f, MAX_PARTITIONS_PER_BATCH);
    if plan.partitions.is_empty() {
        let next_check = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
        let msg = format!(
            "ClickHouse capacity is {max_pct:.2}%, but no safe historical partition is available to prune. The newest partition of each table is protected."
        );
        insert_pruning_health_log(
            &deps.pool,
            &PruningHealthLogInsert {
                now,
                status: "TargetUnreachable",
                message: &msg,
                completed_at: Some(now),
                next_check_at: Some(next_check),
                capacity_before: Some(max_pct),
                capacity_after: None,
                threshold_percent: threshold,
                target_percent: target,
                estimated_freed_bytes: None,
                metadata: json!({
                    "candidateCount": candidates.len(),
                    "worstDisk": worst_disk,
                    "plan": plan,
                }),
            },
        )
        .await?;
        return Ok(0);
    }

    execute_clickhouse_pruning_plan(&pruning_ctx, deadline, worst_disk, plan).await
}

async fn reconcile_clickhouse_pruning_state(
    ctx: &ClickhousePruningContext<'_>,
    latest: Option<&LatestPruningLog>,
    enabled: bool,
) -> Result<Option<bool>, HandlerError> {
    let ClickhousePruningContext {
        deps,
        ch,
        cluster_opt,
        now,
        max_pct,
        threshold,
        target,
    } = *ctx;
    let target_f = f64::from(target);
    if let Some(log) = latest {
        if log.status == "Partial" && max_pct <= target_f {
            let msg = format!(
                "ClickHouse capacity reached {max_pct:.2}%, at or below the {target}% target after a partial pruning batch."
            );
            update_pruning_health_log(
                &deps.pool,
                &PruningHealthLogUpdate {
                    id: log.id,
                    now,
                    status: "Succeeded",
                    message: &msg,
                    completed_at: Some(now),
                    next_check_at: None,
                    capacity_after: Some(max_pct),
                    metadata: None,
                },
            )
            .await?;
            return Ok(None);
        }
    }

    let mut should_continue_toward_target =
        max_pct > target_f && latest.is_some_and(|l| l.status == "Partial");

    let Some(log) = latest else {
        return Ok(Some(should_continue_toward_target));
    };

    if log.status == "Running" {
        let next_check = now + ChronoDuration::minutes(RECLAIM_CHECK_DELAY_MINUTES);
        let mut additions = json!({
            "recoveredInterruptedBatchAt": now.to_rfc3339(),
        });
        if !enabled {
            if let Some(obj) = additions.as_object_mut() {
                obj.insert("cancelAfterReclaim".to_string(), Value::Bool(true));
            }
        }
        update_pruning_health_log(
            &deps.pool,
            &PruningHealthLogUpdate {
                id: log.id,
                now,
                status: "WaitingForReclaim",
                message: "The pruning worker stopped before recording the DDL result. Waiting before another destructive batch while ClickHouse state is reconciled.",
                completed_at: None,
                next_check_at: Some(next_check),
                capacity_after: None,
                metadata: Some(merge_log_metadata(&log.metadata, additions)),
            },
        )
        .await?;
        return Ok(None);
    }

    if matches!(log.status.as_str(), "TargetUnreachable" | "Failed")
        && log.next_check_at.is_some_and(|nc| nc > now)
    {
        return Ok(None);
    }

    if log.status == "WaitingForReclaim" {
        let mut metadata = log.metadata.clone();
        let mut cancel_after_reclaim = metadata
            .get("cancelAfterReclaim")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !enabled && !cancel_after_reclaim {
            metadata = merge_log_metadata(&metadata, json!({ "cancelAfterReclaim": true }));
            update_pruning_health_log(
                &deps.pool,
                &PruningHealthLogUpdate {
                    id: log.id,
                    now,
                    status: "WaitingForReclaim",
                    message: "Automatic pruning was disabled. Waiting for the already-issued batch to reclaim before cancelling this pruning cycle.",
                    completed_at: None,
                    next_check_at: log.next_check_at,
                    capacity_after: None,
                    metadata: Some(metadata.clone()),
                },
            )
            .await?;
            cancel_after_reclaim = true;
        }

        if log.next_check_at.is_some_and(|nc| nc > now) {
            return Ok(None);
        }

        let to_reconcile = extract_partitions_to_reconcile(&metadata);
        if to_reconcile.is_empty() {
            let next_check = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
            update_pruning_health_log(
                &deps.pool,
                &PruningHealthLogUpdate {
                    id: log.id,
                    now,
                    status: "WaitingForReclaim",
                    message: "Waiting to continue pruning because the prior batch has no partition metadata to reconcile safely.",
                    completed_at: None,
                    next_check_at: Some(next_check),
                    capacity_after: None,
                    metadata: Some(merge_log_metadata(
                        &metadata,
                        json!({
                            "reclaimReconciliationError": "PartitionMetadataMissing",
                            "reclaimCheckedAt": now.to_rfc3339(),
                        }),
                    )),
                },
            )
            .await?;
            return Ok(None);
        }

        match query_clickhouse_reclaim_state(ch, cluster_opt, &to_reconcile).await {
            Ok((inactive_parts, inactive_bytes)) if inactive_parts > 0 || inactive_bytes > 0 => {
                let next_check = now + ChronoDuration::minutes(RECLAIM_CHECK_DELAY_MINUTES);
                let msg = format!(
                    "Waiting for {inactive_parts} inactive ClickHouse part(s) ({inactive_bytes} bytes) from the prior pruning batch to leave disk."
                );
                update_pruning_health_log(
                    &deps.pool,
                    &PruningHealthLogUpdate {
                        id: log.id,
                        now,
                        status: "WaitingForReclaim",
                        message: &msg,
                        completed_at: None,
                        next_check_at: Some(next_check),
                        capacity_after: None,
                        metadata: Some(merge_log_metadata(
                            &metadata,
                            json!({
                                "remainingInactivePartCount": inactive_parts,
                                "remainingInactiveBytes": inactive_bytes,
                                "reclaimCheckedAt": now.to_rfc3339(),
                            }),
                        )),
                    },
                )
                .await?;
                return Ok(None);
            }
            Ok(_) => {}
            Err(err) => {
                let next_check = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
                update_pruning_health_log(
                    &deps.pool,
                    &PruningHealthLogUpdate {
                        id: log.id,
                        now,
                        status: "WaitingForReclaim",
                        message: "Waiting to continue pruning because ClickHouse reclaim state could not be verified safely.",
                        completed_at: None,
                        next_check_at: Some(next_check),
                        capacity_after: None,
                        metadata: Some(merge_log_metadata(
                            &metadata,
                            json!({
                                "reclaimReconciliationError": err,
                                "reclaimCheckedAt": now.to_rfc3339(),
                            }),
                        )),
                    },
                )
                .await?;
                tracing::error!(
                    error = %err,
                    "InstanceHealth:EvaluateClickhouseCapacity reclaim reconciliation failed"
                );
                return Ok(None);
            }
        }

        if max_pct <= target_f {
            let msg = format!(
                "ClickHouse reclaimed capacity after pruning. Current capacity is {max_pct:.2}%, at or below the {target}% target."
            );
            update_pruning_health_log(
                &deps.pool,
                &PruningHealthLogUpdate {
                    id: log.id,
                    now,
                    status: "Succeeded",
                    message: &msg,
                    completed_at: Some(now),
                    next_check_at: None,
                    capacity_after: Some(max_pct),
                    metadata: None,
                },
            )
            .await?;
            return Ok(None);
        }

        let partial_msg = format!(
            "ClickHouse reclaimed some capacity after pruning, but remains at {max_pct:.2}%, above the {target}% target."
        );
        update_pruning_health_log(
            &deps.pool,
            &PruningHealthLogUpdate {
                id: log.id,
                now,
                status: "Partial",
                message: &partial_msg,
                completed_at: Some(now),
                next_check_at: None,
                capacity_after: Some(max_pct),
                metadata: None,
            },
        )
        .await?;

        if cancel_after_reclaim {
            insert_pruning_health_log(
                &deps.pool,
                &PruningHealthLogInsert {
                    now,
                    status: "Resolved",
                    message: "The incomplete ClickHouse pruning cycle was cancelled after reclaim because automatic pruning was disabled.",
                    completed_at: Some(now),
                    next_check_at: None,
                    capacity_before: None,
                    capacity_after: Some(max_pct),
                    threshold_percent: threshold,
                    target_percent: target,
                    estimated_freed_bytes: None,
                    metadata: json!({ "resolutionReason": "PruningDisabled" }),
                },
            )
            .await?;
            return Ok(None);
        }

        should_continue_toward_target = true;
    }

    Ok(Some(should_continue_toward_target))
}

async fn execute_clickhouse_pruning_plan(
    ctx: &ClickhousePruningContext<'_>,
    deadline: &JobDeadline,
    worst_disk: &ClickhouseDiskSnapshot,
    plan: ClickhousePruningPlan,
) -> Result<u64, HandlerError> {
    let ClickhousePruningContext {
        deps,
        ch,
        cluster_opt,
        now,
        max_pct,
        threshold,
        target,
    } = *ctx;
    let running_metadata = json!({
        "maxPartitionsPerBatch": MAX_PARTITIONS_PER_BATCH,
        "targetReachableInBatch": plan.target_reachable,
        "projectedMaxUtilizationPercent": plan.projected_max_utilization_percent,
        "worstDisk": worst_disk,
        "partitions": plan.partitions,
    });
    let start_msg = format!(
        "Starting a bounded ClickHouse pruning batch of {} partition(s) at {max_pct:.2}% capacity.",
        plan.partitions.len()
    );
    let running_log_id = insert_pruning_health_log(
        &deps.pool,
        &PruningHealthLogInsert {
            now,
            status: "Running",
            message: &start_msg,
            completed_at: None,
            next_check_at: None,
            capacity_before: Some(max_pct),
            capacity_after: None,
            threshold_percent: threshold,
            target_percent: target,
            estimated_freed_bytes: Some(
                i64::try_from(plan.estimated_freed_bytes).unwrap_or(i64::MAX),
            ),
            metadata: running_metadata.clone(),
        },
    )
    .await?;

    let mut dropped_partitions: Vec<ClickhousePlannedPartition> = Vec::new();
    let mut drop_error: Option<(ClickhousePlannedPartition, String)> = None;

    for part in plan.partitions {
        if deadline.has_passed() {
            break;
        }
        let drop_sql = match build_drop_partition_sql(
            ch.database(),
            &part.table_name,
            &part.partition_id,
            cluster_opt,
        ) {
            Ok(sql) => sql,
            Err(err) => {
                drop_error = Some((part, err));
                break;
            }
        };
        match ch.execute(&drop_sql).await {
            Ok(_) => dropped_partitions.push(part),
            Err(err) => {
                drop_error = Some((part, err.to_string()));
                break;
            }
        }
    }

    let finished_at = Utc::now();
    if let Some((unconfirmed_part, err_msg)) = drop_error {
        let unconfirmed = vec![unconfirmed_part];
        let issued_count = dropped_partitions.len().saturating_add(unconfirmed.len());
        let next_check = finished_at
            + ChronoDuration::minutes(if dropped_partitions.is_empty() {
                RETRY_COOLDOWN_MINUTES
            } else {
                RECLAIM_CHECK_DELAY_MINUTES
            });
        let status = if issued_count > 0 {
            "WaitingForReclaim"
        } else {
            "Failed"
        };
        let completed_at = if issued_count > 0 {
            None
        } else {
            Some(finished_at)
        };
        let message = if dropped_partitions.is_empty() {
            format!(
                "Issued {} ClickHouse partition drop(s) whose outcome is unknown. Waiting for reclaim before evaluating another batch. Error: {err_msg}",
                unconfirmed.len()
            )
        } else {
            format!(
                "Dropped {} ClickHouse partition(s) and issued {} more whose outcome is unknown. Waiting for reclaim before evaluating another batch. Error: {err_msg}",
                dropped_partitions.len(),
                unconfirmed.len()
            )
        };
        update_pruning_health_log(
            &deps.pool,
            &PruningHealthLogUpdate {
                id: running_log_id,
                now: finished_at,
                status,
                message: &message,
                completed_at,
                next_check_at: Some(next_check),
                capacity_after: None,
                metadata: Some(merge_log_metadata(
                    &running_metadata,
                    json!({
                        "error": err_msg,
                        "droppedPartitionCount": dropped_partitions.len(),
                        "droppedPartitions": dropped_partitions,
                        "unconfirmedPartitionCount": unconfirmed.len(),
                        "unconfirmedPartitions": unconfirmed,
                    }),
                )),
            },
        )
        .await?;
        tracing::error!(
            error = %err_msg,
            dropped = dropped_partitions.len(),
            "InstanceHealth:EvaluateClickhouseCapacity partition drop failed"
        );
        return Ok(u64::try_from(dropped_partitions.len()).unwrap_or(0));
    }

    let next_check = finished_at + ChronoDuration::minutes(RECLAIM_CHECK_DELAY_MINUTES);
    let reclaim_msg = format!(
        "Dropped {} ClickHouse partition(s). Waiting until {} for inactive parts and filesystem space to be reclaimed.",
        dropped_partitions.len(),
        next_check.to_rfc3339()
    );
    update_pruning_health_log(
        &deps.pool,
        &PruningHealthLogUpdate {
            id: running_log_id,
            now: finished_at,
            status: "WaitingForReclaim",
            message: &reclaim_msg,
            completed_at: None,
            next_check_at: Some(next_check),
            capacity_after: None,
            metadata: Some(merge_log_metadata(
                &running_metadata,
                json!({
                    "droppedPartitionCount": dropped_partitions.len(),
                    "droppedPartitions": dropped_partitions,
                }),
            )),
        },
    )
    .await?;

    Ok(u64::try_from(dropped_partitions.len()).unwrap_or(0))
}

// ============================================================================
// 3. Integrations & Messaging Jobs (8 Jobs)
// ============================================================================

/// `MicrosoftTeams:CheckApp` (#12944): the server's own check of the
/// Microsoft Teams app it runs with, so an expired client secret shows in
/// OneUptime Health within a day even when no project posts to Teams. Runs
/// every hour; a check is made once a day, and once an hour while Microsoft
/// Entra ID refuses the app or the check could not ask
/// ([`ou_notifications::workspace_app_health::check_microsoft_teams_app`]).
/// Counts one for a check made.
pub async fn check_microsoft_teams_app(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let settings =
        MicrosoftTeamsAppSettings::from_lookup(|name| deps.env.get(name).map(str::to_string));
    let run = check_teams_app(&deps.pool, &settings, None, Utc::now)
        .await
        .map_err(failed)?;
    Ok(u64::from(matches!(
        run,
        MicrosoftTeamsAppCheckRun::Checked(_)
    )))
}

/// `PushNotification:CheckExpoPushReceipts`: polls Expo or OneUptime's Push
/// Relay `/receipts` for due pending push tickets, updates `PushNotificationLog`
/// and `UserOnCallLogTimeline`, deactivates `DeviceNotRegistered` devices by
/// exact `deviceToken`, and records server push health (`#14453` Findings 3 & 5).
pub async fn check_expo_push_receipts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let expo_access_token = deps.env.get_non_empty("EXPO_ACCESS_TOKEN");
    let default_relay_url = deps.env.get_non_empty("PUSH_NOTIFICATION_RELAY_URL");
    let summary = process_pending_expo_push_receipts(
        &deps.pool,
        Some(&deps.service),
        &deps.cache,
        expo_access_token.as_deref(),
        default_relay_url.as_deref(),
        Utc::now(),
        EXPO_RECEIPT_MIN_AGE_MS,
    )
    .await
    .map_err(HandlerError::Failed)?;
    Ok(summary.checked as u64)
}

/// `Telegram:PollUpdates`: while "Poll Telegram for Messages" is on
/// (`GlobalConfig.telegramPollForUpdates`) and a bot is configured, fetches
/// the messages people send the bot with one long-poll `getUpdates`, under
/// the polling lock, and handles each as the webhook does - a `/start <code>`
/// links the chat to its notification method, for a member of the project,
/// once, with the method's default rules and a reply - then confirms them
/// ([`ou_notifications::telegram_polling::run_telegram_polling`]). Counts the
/// messages handled.
pub async fn poll_telegram_updates(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let store = PgNotificationDataStore::new(deps.pool.clone(), Arc::clone(&deps.service));
    let rate_limit = VerificationCodeRateLimit::new(
        Arc::new(CacheRateLimitStore::from_cache(Arc::clone(&deps.cache))),
        VerificationCodeRateLimitConfig::from_env(&deps.env),
    );
    let expiry_minutes = deps.env.parse_int(
        "NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES",
        DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES,
        Some(1),
        None,
        &mut Vec::new(),
    );
    let result = run_telegram_polling(
        &Semaphore::from_backend(deps.valkey.as_deref()),
        &TelegramClient::default(),
        &store,
        Some(&rate_limit),
        expiry_minutes,
    )
    .await
    .map_err(failed)?;
    Ok(result.handled_updates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::DeadlineReason;
    use crate::test_helpers::{capture_mail_service, test_deps};
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use ou_config::EnvSource;
    use ou_crypto::encrypt;
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use parking_lot::Mutex;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;

    #[derive(Debug, Default, Clone)]
    struct MockChBehavior {
        cluster_unknown: bool,
        disk_error: bool,
        disk_used_pct: u64,
        parts_error: bool,
        parts_rows: Vec<Value>,
        reclaim_error: bool,
        reclaim_parts: u64,
        reclaim_bytes: u64,
        fail_drop_after: Option<usize>,
        drops_seen: usize,
    }

    async fn spawn_mock_clickhouse(
        behavior: Arc<Mutex<MockChBehavior>>,
    ) -> Result<(ClickHouseClient, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
        let state = Arc::clone(&behavior);
        let app = Router::new().route(
            "/",
            post(move |body: String| {
                let state = Arc::clone(&state);
                async move {
                    let mut st = state.lock();
                    if body.contains("clusterAllReplicas") && st.cluster_unknown {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Code: 170. DB::Exception: UNKNOWN_CLUSTER: Requested cluster not found".to_string(),
                        );
                    }
                    if body.contains("system.disks") {
                        if st.disk_error {
                            return (StatusCode::INTERNAL_SERVER_ERROR, "disk read failed".to_string());
                        }
                        let total: u64 = 1000;
                        let free: u64 = total.saturating_sub(st.disk_used_pct * 10);
                        let row = json!({
                            "shard_num": 1,
                            "host": "ch-node-1",
                            "disk_name": "default",
                            "path": "/var/lib/clickhouse",
                            "free_space": free,
                            "unreserved_space": free,
                            "total_space": total
                        });
                        return (StatusCode::OK, format!("{row}\n"));
                    }
                    if body.contains("active = 0") {
                        if st.reclaim_error {
                            return (StatusCode::INTERNAL_SERVER_ERROR, "reclaim err".to_string());
                        }
                        let row = json!({
                            "part_count": st.reclaim_parts,
                            "bytes": st.reclaim_bytes
                        });
                        return (StatusCode::OK, format!("{row}\n"));
                    }
                    if body.contains("system.parts") {
                        if st.parts_error {
                            return (StatusCode::INTERNAL_SERVER_ERROR, "parts err".to_string());
                        }
                        let lines: Vec<String> =
                            st.parts_rows.iter().map(Value::to_string).collect();
                        return (StatusCode::OK, lines.join("\n"));
                    }
                    if body.contains("DROP PARTITION") {
                        let idx = st.drops_seen;
                        st.drops_seen += 1;
                        if st.fail_drop_after.is_some_and(|n| idx >= n) {
                            return (StatusCode::INTERNAL_SERVER_ERROR, "drop failed".to_string());
                        }
                        return (StatusCode::OK, String::new());
                    }
                    (StatusCode::OK, String::new())
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let cfg = ClickHouseConfig::new(format!("http://{addr}"));
        let client = ClickHouseClient::new(cfg)?;
        Ok((client, handle))
    }

    #[test]
    fn pruning_pure_helpers_validation_planning_and_metadata_extraction() {
        assert!(is_prunable_local_table("LogItemV3Local"));
        assert!(!is_prunable_local_table("AuditLog"));
        assert!(is_daily_partition_id("20260715"));
        assert!(!is_daily_partition_id("202607"));
        assert!(!is_daily_partition_id("2026071a"));

        assert!(build_drop_partition_sql("db", "AuditLog", "20260715", None).is_err());
        assert!(build_drop_partition_sql("db", "LogItemV3Local", "bad", None).is_err());
        let sql_local = build_drop_partition_sql("db", "LogItemV3Local", "20260715", None);
        assert!(sql_local.is_ok_and(|s| s.contains("DROP PARTITION ID '20260715'")));
        let sql_cluster =
            build_drop_partition_sql("db", "LogItemV3Local", "20260715", Some("oneuptime"));
        assert!(sql_cluster.is_ok_and(|s| s.contains("ON CLUSTER 'oneuptime'")));

        // select_prunable_candidates protects newest partition per table and ignores non-daily/non-prunable
        let rows = vec![
            ClickhousePartRow {
                shard_num: 1,
                host: "h1".to_string(),
                disk_name: "default".to_string(),
                table: "LogItemV3Local".to_string(),
                partition: String::new(),
                partition_id: "20260710".to_string(),
                bytes: 200,
            },
            ClickhousePartRow {
                shard_num: 1,
                host: "h1".to_string(),
                disk_name: "default".to_string(),
                table: "LogItemV3Local".to_string(),
                partition: "20260715".to_string(),
                partition_id: "20260715".to_string(),
                bytes: 300,
            },
            ClickhousePartRow {
                shard_num: 1,
                host: "h1".to_string(),
                disk_name: "default".to_string(),
                table: "AuditLog".to_string(),
                partition: "20260701".to_string(),
                partition_id: "20260701".to_string(),
                bytes: 500,
            },
        ];
        let candidates = select_prunable_candidates(&rows);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].partition_id, "20260710");

        let disks = vec![ClickhouseDiskSnapshot {
            shard_num: 1,
            host: "h1".to_string(),
            disk_name: "default".to_string(),
            path: "/data".to_string(),
            free_in_bytes: 50,
            unreserved_in_bytes: 50,
            total_in_bytes: 1000,
            used_in_bytes: 950,
            utilization_percent: 95.0,
        }];
        let plan = build_clickhouse_pruning_plan(&disks, &candidates, 80.0, 25);
        assert_eq!(plan.partitions.len(), 1);
        assert!(plan.target_reachable);
        assert_eq!(disk_utilization_percent(0, 100), 0.0);

        let extracted = extract_partitions_to_reconcile(&json!({
            "droppedPartitions": [{"tableName": "LogItemV3Local", "partitionId": "20260710", "estimatedFreedBytes": "123"}],
            "unconfirmedPartitions": [{"tableName": "SpanItemV3Local", "partitionId": "20260711", "estimatedFreedBytes": 456}]
        }));
        assert_eq!(extracted.len(), 2);
        let fallback_ext = extract_partitions_to_reconcile(&json!({
            "partitions": [{"tableName": "LogItemV3Local", "partitionId": "20260709", "estimatedFreedBytes": 50}]
        }));
        assert_eq!(fallback_ext.len(), 1);
        assert!(is_unknown_cluster_error("There is no cluster foo"));
    }

    #[tokio::test]
    async fn live_clickhouse_pruning_state_machine_and_platform_jobs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));
        let expired = JobDeadline::none();
        expired.end(DeadlineReason::Timeout("expired".to_string()));

        // Passed deadline returns 0 on all platform jobs
        let base_deps = test_deps(pool.clone());
        assert_eq!(
            check_server_sending_credentials(&base_deps, &expired).await?,
            0
        );
        assert_eq!(instance_check_in(&base_deps, &expired).await?, 0);
        assert_eq!(evaluate_clickhouse_pruning(&base_deps, &expired).await?, 0);
        assert_eq!(check_microsoft_teams_app(&base_deps, &expired).await?, 0);
        assert_eq!(check_expo_push_receipts(&base_deps, &expired).await?, 0);
        assert_eq!(poll_telegram_updates(&base_deps, &expired).await?, 0);
        // No clickhouse client -> Ok(0)
        assert_eq!(evaluate_clickhouse_pruning(&base_deps, &deadline).await?, 0);
        // Instance check-in disabled when DISABLE_INSTANCE_CHECK_IN=true
        let mut env_dis = EnvSource::new();
        env_dis.set("DISABLE_INSTANCE_CHECK_IN", "true");
        let mut deps_dis = base_deps.clone();
        deps_dis.env = Arc::new(env_dis);
        assert_eq!(instance_check_in(&deps_dis, &deadline).await?, 0);
        // Baseline non-expired calls with empty config
        assert_eq!(check_microsoft_teams_app(&base_deps, &deadline).await?, 0);
        assert_eq!(check_expo_push_receipts(&base_deps, &deadline).await?, 0);
        assert_eq!(poll_telegram_updates(&base_deps, &deadline).await?, 0);

        // Set up mock ClickHouse server
        let behavior = Arc::new(Mutex::new(MockChBehavior {
            cluster_unknown: true,
            disk_used_pct: 95,
            parts_rows: vec![
                json!({"shard_num": 1, "host": "ch-node-1", "disk_name": "default", "table": "LogItemV3Local", "partition": "20260710", "partition_id": "20260710", "bytes": 200}),
                json!({"shard_num": 1, "host": "ch-node-1", "disk_name": "default", "table": "LogItemV3Local", "partition": "20260711", "partition_id": "20260711", "bytes": 200}),
                json!({"shard_num": 1, "host": "ch-node-1", "disk_name": "default", "table": "LogItemV3Local", "partition": "20260715", "partition_id": "20260715", "bytes": 100}),
            ],
            ..MockChBehavior::default()
        }));
        let (ch, ch_handle) = spawn_mock_clickhouse(Arc::clone(&behavior)).await?;
        let deps = base_deps.clone().with_clickhouse(ch);

        // Enable pruning in GlobalConfig (90% threshold, 80% target)
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "clickhouseDataPruningEnabled" = TRUE,
                   "clickhouseDataPruningThresholdPercent" = 90,
                   "clickhouseDataPruningTargetPercent" = 80
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;

        // 1. Disk error returns 0 cleanly
        behavior.lock().disk_error = true;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        behavior.lock().disk_error = false;

        // 2. Target >= threshold guard
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "clickhouseDataPruningTargetPercent" = 95 WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "clickhouseDataPruningTargetPercent" = 80 WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;

        // 3. Parts query failure -> inserts Failed log with cooldown, next run skips due to cooldown
        behavior.lock().parts_error = true;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        // Immediate re-run respects Failed nextCheckAt cooldown
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        behavior.lock().parts_error = false;
        sqlx::query(
            r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;

        // 4. Only newest partition -> TargetUnreachable
        let saved_parts = behavior.lock().parts_rows.clone();
        behavior.lock().parts_rows = vec![
            json!({"shard_num": 1, "host": "ch-node-1", "disk_name": "default", "table": "LogItemV3Local", "partition": "20260715", "partition_id": "20260715", "bytes": 100}),
        ];
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        let st_unreach: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning' ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_unreach, "TargetUnreachable");
        behavior.lock().parts_rows = saved_parts;
        sqlx::query(
            r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;

        // 5. Partial drop failure:
        //    a) First drop fails (0 confirmed, 1 unconfirmed -> WaitingForReclaim with retry cooldown)
        behavior.lock().fail_drop_after = Some(0);
        behavior.lock().drops_seen = 0;
        let dropped_zero = evaluate_clickhouse_pruning(&deps, &deadline).await?;
        assert_eq!(dropped_zero, 0);
        sqlx::query(
            r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;

        //    b) First drop succeeds, second fails (2 partitions needed to drop from 95% -> 80%):
        //       need bytes >= 15% of 1000 (=150); give two 100-byte old partitions so batch plans 2 drops!
        let orig_parts = behavior.lock().parts_rows.clone();
        behavior.lock().parts_rows = vec![
            json!({"shard_num": 1, "host": "ch-node-1", "disk_name": "default", "table": "LogItemV3Local", "partition": "20260710", "partition_id": "20260710", "bytes": 100}),
            json!({"shard_num": 1, "host": "ch-node-1", "disk_name": "default", "table": "LogItemV3Local", "partition": "20260711", "partition_id": "20260711", "bytes": 100}),
            json!({"shard_num": 1, "host": "ch-node-1", "disk_name": "default", "table": "LogItemV3Local", "partition": "20260715", "partition_id": "20260715", "bytes": 100}),
        ];
        behavior.lock().fail_drop_after = Some(1);
        behavior.lock().drops_seen = 0;
        let dropped_partial = evaluate_clickhouse_pruning(&deps, &deadline).await?;
        assert_eq!(dropped_partial, 1);
        behavior.lock().parts_rows = orig_parts;

        // 6. Reclaim reconciliation:
        //    a) nextCheckAt in future -> skips
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        //    b) Backdate nextCheckAt; inactive parts remaining -> stays WaitingForReclaim
        sqlx::query(
            r#"UPDATE "InstanceHealthLog" SET "nextCheckAt" = NOW() - INTERVAL '1 hour' WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        behavior.lock().reclaim_parts = 2;
        behavior.lock().reclaim_bytes = 512;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        //    c) Reclaim query error -> records reclaimReconciliationError
        sqlx::query(
            r#"UPDATE "InstanceHealthLog" SET "nextCheckAt" = NOW() - INTERVAL '1 hour' WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        behavior.lock().reclaim_error = true;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        behavior.lock().reclaim_error = false;
        behavior.lock().reclaim_parts = 0;
        behavior.lock().reclaim_bytes = 0;
        //    d) Reclaimed and disk dropped <= target (75%) -> Succeeded!
        sqlx::query(
            r#"UPDATE "InstanceHealthLog" SET "nextCheckAt" = NOW() - INTERVAL '1 hour' WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        behavior.lock().disk_used_pct = 75;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        let st_succ: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning' ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_succ, "Succeeded");

        // 7. Full clean drop -> WaitingForReclaim, then disable pruning -> cancelAfterReclaim -> Partial + Resolved
        sqlx::query(
            r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        behavior.lock().disk_used_pct = 95;
        behavior.lock().fail_drop_after = None;
        behavior.lock().drops_seen = 0;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 1);

        // Disable pruning while WaitingForReclaim -> marks cancelAfterReclaim, then after reclaim settles Partial + Resolved!
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "clickhouseDataPruningEnabled" = FALSE WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "InstanceHealthLog" SET "nextCheckAt" = NOW() - INTERVAL '1 hour' WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        let st_res: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning' ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_res, "Resolved");

        // 8. Interrupted Running batch recovery + WaitingForReclaim with missing metadata + Partial disabled -> Resolved + Partial below target -> Succeeded
        sqlx::query(
            r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        insert_pruning_health_log(
            &pool,
            &PruningHealthLogInsert {
                now,
                status: "Running",
                message: "interrupted",
                completed_at: None,
                next_check_at: None,
                capacity_before: Some(95.0),
                capacity_after: None,
                threshold_percent: 90,
                target_percent: 80,
                estimated_freed_bytes: None,
                metadata: json!({}),
            },
        )
        .await?;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);
        // Now it's WaitingForReclaim with empty metadata -> hits PartitionMetadataMissing
        sqlx::query(
            r#"UPDATE "InstanceHealthLog" SET "nextCheckAt" = NOW() - INTERVAL '1 hour' WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);

        // Partial + disabled -> inserts Resolved
        sqlx::query(
            r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        insert_pruning_health_log(
            &pool,
            &PruningHealthLogInsert {
                now,
                status: "Partial",
                message: "partial",
                completed_at: Some(now),
                next_check_at: None,
                capacity_before: Some(95.0),
                capacity_after: Some(85.0),
                threshold_percent: 90,
                target_percent: 80,
                estimated_freed_bytes: None,
                metadata: json!({}),
            },
        )
        .await?;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);

        // Partial + enabled + disk <= target -> updates to Succeeded
        sqlx::query(
            r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "clickhouseDataPruningEnabled" = TRUE WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;
        insert_pruning_health_log(
            &pool,
            &PruningHealthLogInsert {
                now,
                status: "Partial",
                message: "partial",
                completed_at: Some(now),
                next_check_at: None,
                capacity_before: Some(95.0),
                capacity_after: Some(85.0),
                threshold_percent: 90,
                target_percent: 80,
                estimated_freed_bytes: None,
                metadata: json!({}),
            },
        )
        .await?;
        behavior.lock().disk_used_pct = 70;
        assert_eq!(evaluate_clickhouse_pruning(&deps, &deadline).await?, 0);

        // 9. check_due_server_credentials with mock HTTP endpoints for Twilio, WhatsApp, Telegram, Email
        let cred_app = Router::new()
            .route(
                "/2010-04-01/Accounts/{sid}",
                get(|| async { (StatusCode::OK, Json(json!({"status": "active"}))) }),
            )
            .route(
                "/v23.0/{phone_id}",
                get(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"error": {"message": "bad token"}})),
                    )
                }),
            )
            .route(
                "/{bot_seg}/getMe",
                get(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"ok": true, "result": {"id": 1}})),
                    )
                }),
            );
        let cred_listener = TcpListener::bind("127.0.0.1:0").await?;
        let cred_addr = cred_listener.local_addr()?;
        let cred_handle = tokio::spawn(async move {
            let _ = axum::serve(cred_listener, cred_app).await;
        });

        let env_cred = EnvSource::new();
        let enc_tok = encrypt("tw-tok-secret", &env_cred.encryption_secret_or_default());
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "callAndSmsProvider" = 'Twilio',
                   "twilioAccountSID" = 'AC_CHECK',
                   "twilioAuthToken" = $2,
                   "twilioPrimaryPhoneNumber" = '+15551112222',
                   "metaWhatsAppAccessToken" = 'wa-check-tok',
                   "metaWhatsAppPhoneNumberId" = '123456',
                   "telegramBotToken" = 'tg-check-tok',
                   "serverSendingHealth" = NULL
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(&enc_tok)
        .execute(&pool)
        .await?;

        let (mail_svc, _) = capture_mail_service(&pool, false);
        let targets = CredentialsCheckTargets {
            twilio: format!("http://{cred_addr}"),
            whatsapp: format!("http://{cred_addr}"),
            telegram: format!("http://{cred_addr}"),
        };
        let checked =
            check_due_server_credentials(&pool, &env_cred, &targets, Some(mail_svc.as_ref()), now)
                .await?;
        assert!(checked.contains(&"Twilio"));
        assert!(checked.contains(&"WhatsApp"));
        assert!(checked.contains(&"Telegram"));

        // Second immediate call -> nothing due
        let checked_again =
            check_due_server_credentials(&pool, &env_cred, &targets, Some(mail_svc.as_ref()), now)
                .await?;
        assert!(checked_again.is_empty());

        cred_handle.abort();
        ch_handle.abort();
        Ok(())
    }
}
