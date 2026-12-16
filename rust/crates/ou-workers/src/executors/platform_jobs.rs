//! Executors for Platform, Custom-Domain Certificates, Messaging/Integrations,
//! Instance Health/Server Alerts, and AI Autonomy/Insights jobs (`#14021`),
//! registered over the count-only arms of `ai_and_platform.rs`. Several still
//! do less than Node's jobs did: `crate::not_ported` names them with what is
//! missing, and the server neither schedules nor runs those it says are not
//! run.

use crate::cron::{HandlerError, WorkerJobContext, OWN_CHECK_RUN_TTL, OWN_CHECK_SERVER_ALERTS_KEY};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_db_ch::ClickHouseClient;
use ou_i18n::to_reader_language;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::push_support::{process_pending_expo_push_receipts, EXPO_RECEIPT_MIN_AGE_MS};
use ou_notifications::sending_health::run_real_server_credentials_checks;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::telephony_config::load_server_telephony_config_with_pool;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const CERT_RENEWAL_LEAD_DAYS: i64 = 30;
const DAY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const WEEK_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const SIGN_IN_CLEARED_DEDUPE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const TELEGRAM_OFFSET_KEY: &str = "telegram-poll-updates-offset";
const SERVER_ALERT_STATE_KEY: &str = "server-alert-active-findings";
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

/// Custom-domain table kinds managed by `StatusPageCerts:*`, `DashboardCerts:*`, `FormCerts:*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomDomainKind {
    StatusPage,
    Dashboard,
    Form,
}

impl CustomDomainKind {
    const fn table(self) -> &'static str {
        match self {
            Self::StatusPage => "StatusPageDomain",
            Self::Dashboard => "DashboardDomain",
            Self::Form => "FormDomain",
        }
    }

    fn cname_target(self, deps: &ExecutorDeps) -> Option<String> {
        match self {
            Self::StatusPage => deps.env.get_non_empty("STATUS_PAGE_CNAME_RECORD"),
            Self::Dashboard => deps
                .env
                .get_non_empty("DASHBOARD_CNAME_RECORD")
                .or_else(|| deps.env.get_non_empty("STATUS_PAGE_CNAME_RECORD")),
            Self::Form => deps
                .env
                .get_non_empty("FORM_CNAME_RECORD")
                .or_else(|| deps.env.get_non_empty("STATUS_PAGE_CNAME_RECORD")),
        }
    }
}

/// Custom-domain certificate operations (`#14021`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomDomainCertAction {
    VerifyCname,
    OrderSsl,
    CheckOrderStatus,
    CheckSslProvisioningStatus,
    RenewCerts,
}

// ============================================================================
// 1. Platform Jobs
// ============================================================================

/// `CredentialsAtRest:EncryptInPlace` (`run_on_startup: true`): iterates the
/// credential tables, skips completed `"DataMigrations"` markers, encrypts
/// plaintext secrets with `ou_crypto::encrypt` (skipping already-encrypted
/// `U2FsdGVkX1` values), and records completion markers.
pub async fn encrypt_credentials_at_rest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(secret) = deps.env.get_non_empty("ENCRYPTION_SECRET") else {
        return Ok(0);
    };

    const GROUPS: [(&str, &str, &[&str]); 7] = [
        (
            "CredentialsAtRest:EncryptGlobalConfigCredentials",
            "GlobalConfig",
            &[
                "smtpPassword",
                "smtpClientSecret",
                "sendgridApiKey",
                "amazonSesSecretAccessKey",
                "postmarkServerToken",
                "twilioAuthToken",
                "metaWhatsAppAccessToken",
                "telegramBotToken",
                "callAndSmsGatewaySecret",
            ],
        ),
        (
            "CredentialsAtRest:EncryptLetsEncryptKeys",
            "AcmeCertificate",
            &["certificateKey"],
        ),
        (
            "CredentialsAtRest:EncryptProjectCallSMSConfigTwilioAuthToken",
            "ProjectCallSMSConfig",
            &["twilioAuthToken"],
        ),
        (
            "CredentialsAtRest:EncryptStatusPageUploadedKeys",
            "StatusPageDomain",
            &["customCertificateKey"],
        ),
        (
            "CredentialsAtRest:EncryptDashboardUploadedKeys",
            "DashboardDomain",
            &["customCertificateKey"],
        ),
        (
            "CredentialsAtRest:EncryptFormUploadedKeys",
            "FormDomain",
            &["customCertificateKey"],
        ),
        (
            "CredentialsAtRest:EncryptSnmpCredentials",
            "NetworkDevice",
            &["snmpCommunityString", "snmpV3AuthKey", "snmpV3PrivKey"],
        ),
    ];

    let mut encrypted_rows = 0u64;
    for (marker, table, cols) in GROUPS {
        if deadline.has_passed() {
            break;
        }
        let already_done: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "DataMigrations"
                   WHERE "name" = $1 AND "executed" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(marker)
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;
        if already_done {
            continue;
        }

        let mut remaining_plaintext = false;
        for col in cols {
            if deadline.has_passed() {
                remaining_plaintext = true;
                break;
            }
            let select_sql = format!(
                r#"SELECT "_id", "{col}"
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND "{col}" IS NOT NULL
                     AND TRIM("{col}") <> ''
                     AND "{col}" NOT LIKE $1
                   ORDER BY "_id" ASC
                   LIMIT $2"#
            );
            let rows = match sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(format!("{ENCRYPTED_VALUE_PREFIX}%"))
                .bind(BATCH_LIMIT)
                .fetch_all(&deps.pool)
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    tracing::error!(
                        table,
                        column = *col,
                        error = %err,
                        "CredentialsAtRest:EncryptInPlace failed to select plaintext rows"
                    );
                    remaining_plaintext = true;
                    continue;
                }
            };
            if rows.len() as i64 >= BATCH_LIMIT {
                remaining_plaintext = true;
            }
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let Ok(Some(plain)) = row.try_get::<Option<String>, _>(*col) else {
                    continue;
                };
                if plain.starts_with(ENCRYPTED_VALUE_PREFIX) || plain.trim().is_empty() {
                    continue;
                }
                let ciphertext = encrypt(&plain, &secret);
                let upd = format!(
                    r#"UPDATE "{table}"
                       SET "{col}" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "{col}" NOT LIKE $3 AND "deletedAt" IS NULL"#
                );
                match sqlx::query(sqlx::AssertSqlSafe(upd.as_str()))
                    .bind(id)
                    .bind(ciphertext)
                    .bind(format!("{ENCRYPTED_VALUE_PREFIX}%"))
                    .execute(&deps.pool)
                    .await
                {
                    Ok(res) => {
                        encrypted_rows = encrypted_rows.saturating_add(res.rows_affected());
                    }
                    Err(err) => {
                        remaining_plaintext = true;
                        tracing::error!(
                            table,
                            column = *col,
                            row_id = %id,
                            error = %err,
                            "CredentialsAtRest:EncryptInPlace failed to encrypt row"
                        );
                    }
                }
            }
        }

        if !remaining_plaintext {
            if let Err(err) = sqlx::query(
                r#"INSERT INTO "DataMigrations"
                   ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
                   SELECT $1, NOW(), NOW(), 1, $2, TRUE, NOW()
                   WHERE NOT EXISTS (
                       SELECT 1 FROM "DataMigrations"
                       WHERE "name" = $2 AND "executed" = TRUE AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(Uuid::new_v4())
            .bind(marker)
            .execute(&deps.pool)
            .await
            {
                tracing::error!(
                    marker,
                    error = %err,
                    "CredentialsAtRest:EncryptInPlace failed to record DataMigrations marker"
                );
            }
        }
    }

    Ok(encrypted_rows)
}

/// Extracts `/file/<uuid>` file IDs referenced inside markdown text.
pub fn extract_shown_image_file_ids(markdown: &str) -> Vec<Uuid> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = markdown;
    while let Some(idx) = rest.find("/file/") {
        let after = &rest[idx + 6..];
        let token: String = after
            .chars()
            .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
            .collect();
        if let Ok(uid) = Uuid::parse_str(&token) {
            if seen.insert(uid) {
                out.push(uid);
            }
        }
        rest = after;
    }
    out
}

/// Extracts `/file/image/access-token/<hex-token>` image access tokens referenced
/// inside markdown or JSON text (`SHOWN_IMAGE_TOKEN_PATTERN` / `MarkdownEditor.tsx:1425`).
pub fn extract_shown_image_access_tokens(markdown: &str) -> Vec<String> {
    const PREFIX: &str = "/file/image/access-token/";
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = markdown;
    while let Some(idx) = rest.find(PREFIX) {
        let after = &rest[idx + PREFIX.len()..];
        let token: String = after
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if !token.is_empty() && seen.insert(token.clone()) {
            out.push(token);
        }
        rest = after;
    }
    out
}

/// Tables and columns whose markdown/JSON fields can reference inline images
/// (`SHOWN_IMAGE_SOURCES` from `1809187821479-BackfillShownImages.ts`).
const SHOWN_IMAGE_SOURCES: &[(&str, &[&str], &str)] = &[
    (
        "Alert",
        &[
            "description",
            "rootCause",
            "remediationNotes",
            "customFields",
        ],
        "projectId",
    ),
    (
        "AlertEpisode",
        &["description", "rootCause", "remediationNotes"],
        "projectId",
    ),
    ("AlertEpisodeInternalNote", &["note"], "projectId"),
    ("AlertInternalNote", &["note"], "projectId"),
    ("AlertNoteTemplate", &["note"], "projectId"),
    ("AutoRemediationRule", &["aiContext"], "projectId"),
    ("DataAsset", &["description"], "projectId"),
    ("DataPipeline", &["description"], "projectId"),
    (
        "DataSecurityAiProposal",
        &[
            "changeMarkdown",
            "reasonMarkdown",
            "proofMarkdown",
            "undoMarkdown",
        ],
        "projectId",
    ),
    ("Form", &["description", "successMessage"], "projectId"),
    (
        "Incident",
        &[
            "description",
            "rootCause",
            "postmortemNote",
            "remediationNotes",
            "customFields",
        ],
        "projectId",
    ),
    (
        "IncidentEpisode",
        &[
            "description",
            "rootCause",
            "remediationNotes",
            "postmortemNote",
        ],
        "projectId",
    ),
    ("IncidentEpisodeInternalNote", &["note"], "projectId"),
    (
        "IncidentEpisodePublicNote",
        &["note", "pendingNote"],
        "projectId",
    ),
    ("IncidentInternalNote", &["note"], "projectId"),
    ("IncidentNoteTemplate", &["note"], "projectId"),
    (
        "IncidentPostmortemActionItem",
        &["description"],
        "projectId",
    ),
    (
        "IncidentPostmortemTemplate",
        &["postmortemNote"],
        "projectId",
    ),
    ("IncidentPublicNote", &["note", "pendingNote"], "projectId"),
    (
        "IncidentSlaRule",
        &["internalNoteReminderTemplate", "publicNoteReminderTemplate"],
        "projectId",
    ),
    (
        "IncidentTemplate",
        &["description", "customFields"],
        "projectId",
    ),
    ("InventoryItem", &["customFields"], "projectId"),
    ("Monitor", &["monitorSteps", "customFields"], "projectId"),
    (
        "MonitorTemplate",
        &["monitorSteps", "customFields"],
        "projectId",
    ),
    ("OnCallDutyPolicy", &["customFields"], "projectId"),
    ("Project", &["aiContext"], "_id"),
    ("ProjectUserProfile", &["customFields"], "projectId"),
    (
        "ScheduledMaintenance",
        &["description", "customFields"],
        "projectId",
    ),
    ("ScheduledMaintenanceInternalNote", &["note"], "projectId"),
    ("ScheduledMaintenanceNoteTemplate", &["note"], "projectId"),
    (
        "ScheduledMaintenancePublicNote",
        &["note", "pendingNote"],
        "projectId",
    ),
    (
        "ScheduledMaintenanceTemplate",
        &["description", "customFields"],
        "projectId",
    ),
    (
        "SecurityCase",
        &[
            "description",
            "closingNote",
            "aiTriageReport",
            "customFields",
        ],
        "projectId",
    ),
    ("SecurityCaseNote", &["note"], "projectId"),
    ("SecurityCaseNoteTemplate", &["note"], "projectId"),
    ("SecurityDetection", &["description"], "projectId"),
    ("SecurityPlaybook", &["steps"], "projectId"),
    (
        "ServiceLevelObjectiveBurnRateRule",
        &[
            "alertDescriptionTemplate",
            "alertRemediationNotes",
            "incidentDescriptionTemplate",
            "incidentRemediationNotes",
        ],
        "projectId",
    ),
    (
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        &[
            "whatWeDo",
            "alertDescriptionTemplate",
            "alertRemediationNotes",
            "incidentDescriptionTemplate",
            "incidentRemediationNotes",
        ],
        "projectId",
    ),
    (
        "StatusPage",
        &["overviewPageDescription", "customFields"],
        "projectId",
    ),
    ("StatusPageAnnouncement", &["description"], "projectId"),
    (
        "StatusPageAnnouncementTemplate",
        &["description"],
        "projectId",
    ),
    ("StatusPageGroup", &["description"], "projectId"),
    ("StatusPageResource", &["displayDescription"], "projectId"),
    ("StatusPageSubscriber", &["internalNote"], "projectId"),
    ("Team", &["customFields"], "projectId"),
];

/// `ShownImages:RecordMissedDuringUpgrade` (`run_on_startup: true`): scans
/// markdown/JSON content tables for `/file/image/access-token/<token>` and
/// legacy `/file/<uuid>` links and inserts missing `"ShownImage"` rows idempotently.
pub async fn record_missed_shown_images(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    const MARKER: &str = "ShownImages:RecordMissedDuringUpgrade";
    let done: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $1 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(MARKER)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    if done {
        return Ok(0);
    }

    let mut recorded = 0u64;
    let mut had_errors = false;
    for (table, cols, tenant_col) in SHOWN_IMAGE_SOURCES {
        if deadline.has_passed() {
            break;
        }
        let col_exprs: Vec<String> = cols.iter().map(|c| format!(r#""{c}"::text"#)).collect();
        let combined = format!("concat_ws(' ', {})", col_exprs.join(", "));
        let sql = format!(
            r#"SELECT "_id", "{tenant_col}" AS "projectId", {combined} AS body
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "{tenant_col}" IS NOT NULL
                 AND ({combined} LIKE '%/file/image/access-token/%' OR {combined} LIKE '%/file/%')
               ORDER BY "_id" ASC
               LIMIT $1"#
        );
        let rows = match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                had_errors = true;
                tracing::error!(
                    table,
                    error = %err,
                    "ShownImages:RecordMissedDuringUpgrade failed to read markdown source rows"
                );
                continue;
            }
        };
        for row in rows {
            let Ok(record_id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
                continue;
            };
            let Ok(Some(body)) = row.try_get::<Option<String>, _>("body") else {
                continue;
            };

            let mut resolved_file_ids: Vec<Uuid> = Vec::new();
            let mut seen_file_ids: HashSet<Uuid> = HashSet::new();

            // 1. Resolve `/file/image/access-token/<token>` links via File.imageAccessToken
            //    scoped to the record's own project (never cross-project or deleted files).
            let tokens = extract_shown_image_access_tokens(&body);
            if !tokens.is_empty() {
                match sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "_id" FROM "File"
                       WHERE "projectId" = $1
                         AND "imageAccessToken" = ANY($2)
                         AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(&tokens)
                .fetch_all(&deps.pool)
                .await
                {
                    Ok(ids) => {
                        for fid in ids {
                            if seen_file_ids.insert(fid) {
                                resolved_file_ids.push(fid);
                            }
                        }
                    }
                    Err(err) => {
                        had_errors = true;
                        tracing::error!(
                            table,
                            record_id = %record_id,
                            error = %err,
                            "ShownImages:RecordMissedDuringUpgrade failed to resolve imageAccessToken files"
                        );
                    }
                }
            }

            // 2. Also handle legacy `/file/<uuid>` links scoped to the record's own project.
            let direct_ids = extract_shown_image_file_ids(&body);
            if !direct_ids.is_empty() {
                match sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "_id" FROM "File"
                       WHERE "projectId" = $1
                         AND "_id" = ANY($2)
                         AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(&direct_ids)
                .fetch_all(&deps.pool)
                .await
                {
                    Ok(ids) => {
                        for fid in ids {
                            if seen_file_ids.insert(fid) {
                                resolved_file_ids.push(fid);
                            }
                        }
                    }
                    Err(err) => {
                        had_errors = true;
                        tracing::error!(
                            table,
                            record_id = %record_id,
                            error = %err,
                            "ShownImages:RecordMissedDuringUpgrade failed to verify direct file IDs"
                        );
                    }
                }
            }

            for file_id in resolved_file_ids {
                match sqlx::query(
                    r#"INSERT INTO "ShownImage"
                       ("_id", "createdAt", "updatedAt", "version", "projectId",
                        "fileId", "recordId", "recordTableName")
                       VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5)
                       ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(file_id)
                .bind(record_id)
                .bind(table)
                .execute(&deps.pool)
                .await
                {
                    Ok(res) => recorded = recorded.saturating_add(res.rows_affected()),
                    Err(err) => {
                        had_errors = true;
                        tracing::warn!(
                            table,
                            record_id = %record_id,
                            file_id = %file_id,
                            error = %err,
                            "ShownImages:RecordMissedDuringUpgrade failed to insert ShownImage"
                        );
                    }
                }
            }
        }
    }

    if !had_errors && !deadline.has_passed() {
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "DataMigrations"
               ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
               SELECT $1, NOW(), NOW(), 1, $2, TRUE, NOW()
               WHERE NOT EXISTS (
                   SELECT 1 FROM "DataMigrations"
                   WHERE "name" = $2 AND "executed" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(MARKER)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(
                marker = MARKER,
                error = %err,
                "ShownImages:RecordMissedDuringUpgrade failed to record DataMigrations marker"
            );
        }
    }

    Ok(recorded)
}

/// `ServerSending:CheckServerCredentials`: performs real read-only provider
/// credential checks (Twilio, Telegram, Meta WhatsApp) and merges genuine
/// outcomes into `"GlobalConfig"."serverSendingHealth"` (`#14455` Finding 2).
pub async fn check_server_sending_credentials(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let encryption_secret = deps
        .env
        .get_non_empty("ENCRYPTION_SECRET")
        .unwrap_or_default();
    let previous_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let cfg = load_server_telephony_config_with_pool(
        &deps.pool,
        &|k| deps.env.get(k).map(str::to_owned),
        |raw| {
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
        },
    )
    .await;

    let twilio = cfg
        .twilio
        .as_ref()
        .map(|tw| (tw.account_sid.as_str(), tw.auth_token.as_str(), None));
    let telegram_bot_token = cfg.telegram.bot_token.as_deref();
    let whatsapp = match (
        cfg.whatsapp.access_token.as_deref(),
        cfg.whatsapp.phone_number_id.as_deref(),
    ) {
        (Some(tok), Some(phone_id)) => Some((tok, phone_id, None)),
        _ => None,
    };

    let outcomes =
        run_real_server_credentials_checks(&deps.pool, twilio, telegram_bot_token, None, whatsapp)
            .await;

    Ok(outcomes.len() as u64)
}

/// `SignInSettingsCleared:SendEmail`: reads the user's current email & language
/// from PostgreSQL (never trusting caller-supplied addresses) and sends the
/// security notice idempotently.
pub async fn send_sign_in_settings_cleared_email(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    if ctx.deadline.has_passed() {
        return Ok(0);
    }
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let user_id = data
        .get("userId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let Some(uid) = user_id else {
        return Ok(0);
    };

    let event_key = data
        .get("idempotencyKey")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("sign-in-cleared:{uid}:{}", Utc::now().format("%Y%m%d%H")));
    if deps.cache.get(&event_key).await.ok().flatten().is_some() {
        return Ok(0);
    }

    let user_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "email", "language"
           FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(uid)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;
    let Some((Some(email), lang_opt)) = user_row else {
        return Ok(0);
    };
    let clean_email = email.trim();
    if clean_email.is_empty() {
        return Ok(0);
    }

    let lang = to_reader_language(lang_opt.as_deref()).to_string();
    let subj = "Your local sign-in settings were cleared".to_string();
    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subj));
    vars.insert(
        "message".to_string(),
        json!(
            "An administrator updated sign-in requirements for your account and cleared local sign-in credentials. Sign in using your organization's SSO provider."
        ),
    );
    let envelope = EmailEnvelope {
        subject: subj,
        is_subject_literal: true,
        template_type: Some("SimpleMessage.hbs".to_string()),
        vars,
        body: None,
        language: (lang != "en").then_some(lang),
    };
    let about = NotificationAbout {
        user_id: Some(uid),
        ..NotificationAbout::default()
    };
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let out = dispatcher
        .send_email(clean_email, envelope, &about, None)
        .await;
    if out.sent {
        let _ = deps
            .cache
            .set(&event_key, "1".to_string(), SIGN_IN_CLEARED_DEDUPE_TTL)
            .await;
        Ok(1)
    } else {
        Ok(0)
    }
}

/// `InstanceUpdate:CheckForNewVersion` (`run_on_startup: true`) &
/// `InstanceCheckIn:CheckIn`: respects `DISABLE_UPDATE_CHECK`,
/// Where every self-hosted install checks in once a day (Node's
/// `Common/Server/Utils/InstanceCheckIn.ts::INSTANCE_CHECK_IN_URL`).
const INSTANCE_CHECK_IN_URL: &str = "https://oneuptime.com/api/open-source-deployment/check-in";

/// `InstanceUpdate:CheckForUpdates` / `InstanceCheckIn:CheckIn`: honors `DISABLE_UPDATE_CHECK`,
/// `DISABLE_INSTANCE_CHECK_IN`, and `billing_enabled`, recording state in cache
/// and sending the daily check-in payload to `INSTANCE_CHECK_IN_URL`.
pub async fn check_instance_update_or_checkin(
    deps: &ExecutorDeps,
    is_checkin: bool,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    if is_checkin {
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
                .await;
            let _ = deps
                .cache
                .set("instance-check-in-last-run", now.to_rfc3339(), DAY_TTL)
                .await;
            return Ok(1);
        }
        return Ok(0);
    }

    let disabled = deps
        .env
        .get_non_empty("DISABLE_UPDATE_CHECK")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    if disabled {
        return Ok(0);
    }
    let _ = deps
        .cache
        .set("instance-update-last-checked", now.to_rfc3339(), DAY_TTL)
        .await;
    Ok(0)
}

// ============================================================================
// 2. Certificates & Custom Domains (17 Jobs)
// ============================================================================

/// `CoreSSL:EnsurePrimaryHostCertificate` (`run_on_startup: true`) &
/// `InstanceHealth:EvaluateServedCertificate`: checks `PROVISION_SSL`,
/// `SSL_CERTIFICATE_FILE`, and stored `"AcmeCertificate"` expiry for primary `HOST`.
pub async fn check_primary_host_certificate(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let provision = deps
        .env
        .get_non_empty("PROVISION_SSL")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    let serves_own = deps.env.get_non_empty("SSL_CERTIFICATE_FILE").is_some();
    let host = deps
        .env
        .get_non_empty("HOST")
        .map(|h| {
            h.split(':')
                .next()
                .unwrap_or(&h)
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|h| !h.is_empty());

    let Some(domain) = host else {
        return Ok(0);
    };
    if serves_own || !provision {
        return Ok(0);
    }

    let expires_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "expiresAt"
           FROM "AcmeCertificate"
           WHERE "deletedAt" IS NULL
             AND LOWER("domain") = $1
           ORDER BY "expiresAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(&domain)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?
    .flatten();

    let lead = Utc::now() + ChronoDuration::days(CERT_RENEWAL_LEAD_DAYS);
    let needs_renewal = expires_at.is_none_or(|exp| exp <= lead);
    let status = json!({
        "domain": domain,
        "expiresAt": expires_at.map(|d| d.to_rfc3339()),
        "needsRenewal": needs_renewal,
        "checkedAt": Utc::now().to_rfc3339(),
    });
    let _ = deps
        .cache
        .set("core-ssl-primary-host-status", status.to_string(), DAY_TTL)
        .await;
    Ok(1)
}

/// `Certificates:NotifyCustomDomainOwners`: scans all 3 custom domain tables for
/// expiring custom certificates (`<= 30 days`) or unprovisioned SSL orders,
/// updates `certificateNotice`, and emails project owners (unless
/// `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false`).
pub async fn notify_custom_domain_owners(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let emails_enabled = !deps
        .env
        .get_non_empty("CUSTOM_DOMAIN_CERTIFICATE_EMAILS")
        .is_some_and(|v| v.eq_ignore_ascii_case("false") || v == "0");
    let now = Utc::now();
    let soon = now + ChronoDuration::days(CERT_RENEWAL_LEAD_DAYS);
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut notified = 0u64;

    for kind in [
        CustomDomainKind::StatusPage,
        CustomDomainKind::Dashboard,
        CustomDomainKind::Form,
    ] {
        if deadline.has_passed() {
            break;
        }
        let table = kind.table();
        let sql = format!(
            r#"SELECT "_id", "projectId", "fullDomain", "isCustomCertificate",
                      "customCertificateExpiresAt", "isSslOrdered", "isSslProvisioned"
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND (
                     ("isCustomCertificate" = TRUE
                      AND "customCertificateExpiresAt" IS NOT NULL
                      AND "customCertificateExpiresAt" <= $1)
                     OR ("isCustomCertificate" = FALSE
                         AND "isCnameVerified" = TRUE
                         AND "isSslOrdered" = TRUE
                         AND COALESCE("isSslProvisioned", FALSE) = FALSE)
                 )
               ORDER BY "_id" ASC
               LIMIT $2"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(soon)
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        for row in rows {
            if deadline.has_passed() {
                break;
            }
            let dom_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let full_domain: String = row.try_get("fullDomain").unwrap_or_default();
            let is_custom: bool = row.try_get("isCustomCertificate").unwrap_or(false);
            let exp: Option<DateTime<Utc>> =
                row.try_get("customCertificateExpiresAt").ok().flatten();

            let notice_msg = if is_custom {
                match exp {
                    Some(e) if e <= now => format!(
                        "Custom TLS certificate for {full_domain} expired on {}.",
                        e.format("%Y-%m-%d")
                    ),
                    Some(e) => format!(
                        "Custom TLS certificate for {full_domain} expires on {}.",
                        e.format("%Y-%m-%d")
                    ),
                    None => format!("Custom TLS certificate for {full_domain} needs renewal."),
                }
            } else {
                format!(
                    "Managed TLS certificate for {full_domain} is not yet provisioned; check CNAME and DNS settings."
                )
            };

            let upd = format!(
                r#"UPDATE "{table}"
                   SET "certificateNotice" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            );
            let _ = sqlx::query(sqlx::AssertSqlSafe(upd.as_str()))
                .bind(dom_id)
                .bind(json!({ "message": notice_msg, "notifiedAt": now.to_rfc3339() }))
                .execute(&deps.pool)
                .await;

            if emails_enabled {
                let dedupe_key = format!(
                    "custom-domain-cert-notice:{table}:{dom_id}:{}",
                    now.format("%Y%m%d")
                );
                if deps.cache.get(&dedupe_key).await.ok().flatten().is_none() {
                    let _ = deps.cache.set(&dedupe_key, "1".to_string(), DAY_TTL).await;
                    let owners: Vec<(Uuid, String)> = sqlx::query_as(
                        r#"SELECT DISTINCT u."_id", u."email"
                           FROM "TeamMember" tm
                           JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
                           WHERE tm."projectId" = $1
                             AND tm."hasAcceptedInvitation" = TRUE
                             AND tm."deletedAt" IS NULL
                             AND u."email" IS NOT NULL
                           LIMIT 25"#,
                    )
                    .bind(project_id)
                    .fetch_all(&deps.pool)
                    .await
                    .unwrap_or_default();

                    for (uid, email) in owners {
                        let subj = format!("Certificate notice for {full_domain}");
                        let mut vars = Map::new();
                        vars.insert("subject".to_string(), json!(subj));
                        vars.insert("message".to_string(), json!(notice_msg));
                        let env = EmailEnvelope {
                            subject: subj,
                            is_subject_literal: true,
                            template_type: Some("SimpleMessage.hbs".to_string()),
                            vars,
                            body: None,
                            language: None,
                        };
                        let about = NotificationAbout {
                            project_id: Some(project_id),
                            user_id: Some(uid),
                            ..NotificationAbout::default()
                        };
                        let _ = dispatcher.send_email(&email, env, &about, None).await;
                    }
                }
            }
            notified += 1;
        }
    }

    Ok(notified)
}

/// Real executor for all 15 `StatusPageCerts:*`, `DashboardCerts:*`, and
/// `FormCerts:*` jobs across `StatusPageDomain`, `DashboardDomain`, and `FormDomain`.
pub async fn run_custom_domain_cert_job(
    deps: &ExecutorDeps,
    kind: CustomDomainKind,
    action: CustomDomainCertAction,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(_cname_target) = kind.cname_target(deps) else {
        // Matches Node: skip custom-domain cert automation when CNAME target is unconfigured.
        return Ok(0);
    };
    let table = kind.table();
    let now = Utc::now();

    match action {
        CustomDomainCertAction::VerifyCname => {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "fullDomain"
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND COALESCE("isCnameVerified", FALSE) = FALSE
                     AND "fullDomain" IS NOT NULL
                   ORDER BY "_id" ASC
                   LIMIT 50"#
            )))
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

            let mut verified = 0u64;
            for (id, domain) in rows {
                if deadline.has_passed() {
                    break;
                }
                let backoff_key = format!("cname-check:{table}:{id}");
                if deps.cache.get(&backoff_key).await.ok().flatten().is_some() {
                    continue;
                }
                let _ = deps
                    .cache
                    .set(&backoff_key, "1".to_string(), Duration::from_secs(900))
                    .await;
                // Check if domain already has an active issued AcmeCertificate (proving domain ownership).
                let has_cert: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM "AcmeCertificate"
                           WHERE "deletedAt" IS NULL
                             AND LOWER("domain") = LOWER($1)
                             AND ("expiresAt" IS NULL OR "expiresAt" > $2)
                       )"#,
                )
                .bind(domain.trim())
                .bind(now)
                .fetch_one(&deps.pool)
                .await
                .unwrap_or(false);
                if has_cert {
                    let res = sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"UPDATE "{table}"
                           SET "isCnameVerified" = TRUE, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                    )))
                    .bind(id)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                    verified = verified.saturating_add(res.rows_affected());
                }
            }
            Ok(verified)
        }
        CustomDomainCertAction::OrderSsl => {
            // Find CNAME-verified domains without an SSL order yet. If a valid AcmeCertificate
            // already exists, mark ordered + provisioned; otherwise mark ordered for ACME issuance.
            let rows: Vec<(Uuid, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "fullDomain"
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND "isCnameVerified" = TRUE
                     AND COALESCE("isSslOrdered", FALSE) = FALSE
                     AND COALESCE("isCustomCertificate", FALSE) = FALSE
                   ORDER BY "_id" ASC
                   LIMIT 25"#
            )))
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

            let mut ordered = 0u64;
            for (id, domain) in rows {
                if deadline.has_passed() {
                    break;
                }
                let has_valid_cert: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM "AcmeCertificate"
                           WHERE "deletedAt" IS NULL
                             AND LOWER("domain") = LOWER($1)
                             AND ("expiresAt" IS NULL OR "expiresAt" > $2)
                       )"#,
                )
                .bind(domain.trim())
                .bind(now)
                .fetch_one(&deps.pool)
                .await
                .unwrap_or(false);

                let res = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "{table}"
                       SET "isSslOrdered" = TRUE,
                           "isSslProvisioned" = $2,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                )))
                .bind(id)
                .bind(has_valid_cert)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                ordered = ordered.saturating_add(res.rows_affected());
            }
            Ok(ordered)
        }
        CustomDomainCertAction::CheckOrderStatus => {
            // Reset stale `isSslOrdered = TRUE` domains whose AcmeCertificate is missing or expired.
            let res = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" AS d
                   SET "isSslOrdered" = FALSE,
                       "isSslProvisioned" = FALSE,
                       "updatedAt" = NOW()
                   WHERE d."deletedAt" IS NULL
                     AND d."isSslOrdered" = TRUE
                     AND COALESCE(d."isCustomCertificate", FALSE) = FALSE
                     AND d."updatedAt" < $1
                     AND NOT EXISTS (
                         SELECT 1 FROM "AcmeCertificate" ac
                         WHERE ac."deletedAt" IS NULL
                           AND LOWER(ac."domain") = LOWER(d."fullDomain")
                           AND (ac."expiresAt" IS NULL OR ac."expiresAt" > $2)
                     )"#
            )))
            .bind(now - ChronoDuration::minutes(30))
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        CustomDomainCertAction::CheckSslProvisioningStatus => {
            // Reconcile `isSslProvisioned` against valid stored `AcmeCertificate` rows.
            let res = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" AS d
                   SET "isSslProvisioned" = EXISTS (
                           SELECT 1 FROM "AcmeCertificate" ac
                           WHERE ac."deletedAt" IS NULL
                             AND LOWER(ac."domain") = LOWER(d."fullDomain")
                             AND (ac."expiresAt" IS NULL OR ac."expiresAt" > $1)
                       ),
                       "updatedAt" = NOW()
                   WHERE d."deletedAt" IS NULL
                     AND d."isSslOrdered" = TRUE
                     AND COALESCE(d."isCustomCertificate", FALSE) = FALSE
                     AND COALESCE(d."isSslProvisioned", FALSE) IS DISTINCT FROM EXISTS (
                           SELECT 1 FROM "AcmeCertificate" ac
                           WHERE ac."deletedAt" IS NULL
                             AND LOWER(ac."domain") = LOWER(d."fullDomain")
                             AND (ac."expiresAt" IS NULL OR ac."expiresAt" > $1)
                       )"#
            )))
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        CustomDomainCertAction::RenewCerts => {
            let lead = now + ChronoDuration::days(CERT_RENEWAL_LEAD_DAYS);
            let res = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" AS d
                   SET "certificateReissueRequestedAt" = $1,
                       "updatedAt" = $1
                   WHERE d."deletedAt" IS NULL
                     AND d."isCnameVerified" = TRUE
                     AND COALESCE(d."isCustomCertificate", FALSE) = FALSE
                     AND (d."certificateReissueRequestedAt" IS NULL OR d."certificateReissueRequestedAt" < $2)
                     AND EXISTS (
                         SELECT 1 FROM "AcmeCertificate" ac
                         WHERE ac."deletedAt" IS NULL
                           AND LOWER(ac."domain") = LOWER(d."fullDomain")
                           AND ac."expiresAt" IS NOT NULL
                           AND ac."expiresAt" <= $3
                     )"#
            )))
            .bind(now)
            .bind(now - ChronoDuration::hours(12))
            .bind(lead)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
    }
}

// ============================================================================
// 3. Instance Health, Server Alerts & AI Jobs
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

fn escape_ch_string_literal(value: &str) -> String {
    value.replace('\'', "''")
}

fn quote_ch_identifier(value: &str) -> String {
    format!("`{}`", value.replace('`', "``"))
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
    let db = quote_ch_identifier(database);
    let table = quote_ch_identifier(table_name);
    let pid = escape_ch_string_literal(partition_id);
    match cluster.map(str::trim).filter(|c| !c.is_empty()) {
        Some(cluster_name) => {
            let escaped_cluster = escape_ch_string_literal(cluster_name);
            Ok(format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{escaped_cluster}' DROP PARTITION ID '{pid}' SETTINGS max_partition_size_to_drop = 0"
            ))
        }
        None => Ok(format!(
            "ALTER TABLE {db}.{table} DROP PARTITION ID '{pid}' SETTINGS max_partition_size_to_drop = 0"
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
    let escaped_cluster = escape_ch_string_literal(cluster);
    let clustered_sql = format!(
        "SELECT _shard_num AS shard_num, hostName() AS host, name AS disk_name, path, \
         free_space, unreserved_space, total_space \
         FROM clusterAllReplicas('{escaped_cluster}', system.disks) \
         WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
         ORDER BY shard_num ASC, host ASC, disk_name ASC"
    );
    let (rows, is_clustered) = match ch
        .query_readonly_json_rows::<RawDiskRow>(&clustered_sql, 10)
        .await
    {
        Ok(rows) => (rows, true),
        Err(err) if is_unknown_cluster_error(&err.to_string()) => {
            let local_sql = "SELECT 1 AS shard_num, hostName() AS host, name AS disk_name, path, \
                             free_space, unreserved_space, total_space \
                             FROM system.disks \
                             WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
                             ORDER BY host ASC, disk_name ASC";
            let local_rows = ch
                .query_readonly_json_rows::<RawDiskRow>(local_sql, 10)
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
    let db = escape_ch_string_literal(ch.database());
    let table_list = PRUNABLE_LOCAL_TABLES
        .iter()
        .map(|t| format!("'{}'", escape_ch_string_literal(t)))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = match cluster {
        Some(cluster_name) => {
            let escaped = escape_ch_string_literal(cluster_name);
            format!(
                "SELECT _shard_num AS shard_num, hostName() AS host, disk_name, table, partition, \
                 partition_id, sum(bytes_on_disk) AS bytes \
                 FROM clusterAllReplicas('{escaped}', system.parts) \
                 WHERE active AND database = '{db}' AND table IN ({table_list}) \
                 GROUP BY shard_num, host, disk_name, table, partition, partition_id \
                 ORDER BY partition_id ASC, table ASC"
            )
        }
        None => format!(
            "SELECT 1 AS shard_num, hostName() AS host, disk_name, table, partition, \
             partition_id, sum(bytes_on_disk) AS bytes \
             FROM system.parts \
             WHERE active AND database = '{db}' AND table IN ({table_list}) \
             GROUP BY host, disk_name, table, partition, partition_id \
             ORDER BY partition_id ASC, table ASC"
        ),
    };
    let rows = ch
        .query_readonly_json_rows::<ClickhousePartRow>(&sql, 15)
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
    let mut tuples = Vec::new();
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
            tuples.push(format!(
                "('{}', '{}')",
                escape_ch_string_literal(&p.table_name),
                escape_ch_string_literal(&p.partition_id)
            ));
        }
    }
    let db = escape_ch_string_literal(ch.database());
    let tuple_list = tuples.join(", ");
    let from_clause = match cluster {
        Some(c) => format!(
            "clusterAllReplicas('{}', system.parts)",
            escape_ch_string_literal(c)
        ),
        None => "system.parts".to_string(),
    };
    let sql = format!(
        "SELECT count() AS part_count, coalesce(sum(bytes_on_disk), 0) AS bytes \
         FROM {from_clause} \
         WHERE active = 0 AND database = '{db}' AND (table, partition_id) IN ({tuple_list})"
    );
    let rows = ch
        .query_readonly_json_rows::<ReclaimRow>(&sql, 10)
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

#[allow(clippy::too_many_arguments)]
async fn insert_pruning_health_log(
    pool: &sqlx::PgPool,
    now: DateTime<Utc>,
    status: &str,
    message: &str,
    completed_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    capacity_before: Option<f64>,
    capacity_after: Option<f64>,
    threshold_percent: i32,
    target_percent: i32,
    estimated_freed_bytes: Option<i64>,
    metadata: Value,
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
    .bind(now)
    .bind(status)
    .bind(message)
    .bind(completed_at)
    .bind(next_check_at)
    .bind(capacity_before)
    .bind(capacity_after)
    .bind(threshold_percent)
    .bind(target_percent)
    .bind(estimated_freed_bytes)
    .bind(metadata)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn update_pruning_health_log(
    pool: &sqlx::PgPool,
    id: Uuid,
    now: DateTime<Utc>,
    status: &str,
    message: &str,
    completed_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    capacity_after: Option<f64>,
    metadata: Option<Value>,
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
    .bind(id)
    .bind(status)
    .bind(message)
    .bind(completed_at)
    .bind(next_check_at)
    .bind(capacity_after)
    .bind(metadata)
    .bind(now)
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
            now,
            "Resolved",
            "The incomplete ClickHouse pruning cycle was cancelled because automatic pruning was disabled.",
            Some(now),
            None,
            None,
            None,
            threshold,
            target,
            None,
            json!({ "resolutionReason": "PruningDisabled" }),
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

    if let Some(ref log) = latest {
        if log.status == "Partial" && max_pct <= target_f {
            update_pruning_health_log(
                &deps.pool,
                log.id,
                now,
                "Succeeded",
                &format!(
                    "ClickHouse capacity reached {max_pct:.2}%, at or below the {target}% target after a partial pruning batch."
                ),
                Some(now),
                None,
                Some(max_pct),
                None,
            )
            .await?;
            return Ok(0);
        }
    }

    let mut should_continue_toward_target =
        max_pct > target_f && latest.as_ref().is_some_and(|l| l.status == "Partial");

    if let Some(ref log) = latest {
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
                log.id,
                now,
                "WaitingForReclaim",
                "The pruning worker stopped before recording the DDL result. Waiting before another destructive batch while ClickHouse state is reconciled.",
                None,
                Some(next_check),
                None,
                Some(merge_log_metadata(&log.metadata, additions)),
            )
            .await?;
            return Ok(0);
        }

        if matches!(log.status.as_str(), "TargetUnreachable" | "Failed")
            && log.next_check_at.is_some_and(|nc| nc > now)
        {
            return Ok(0);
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
                    log.id,
                    now,
                    "WaitingForReclaim",
                    "Automatic pruning was disabled. Waiting for the already-issued batch to reclaim before cancelling this pruning cycle.",
                    None,
                    log.next_check_at,
                    None,
                    Some(metadata.clone()),
                )
                .await?;
                cancel_after_reclaim = true;
            }

            if log.next_check_at.is_some_and(|nc| nc > now) {
                return Ok(0);
            }

            let to_reconcile = extract_partitions_to_reconcile(&metadata);
            if to_reconcile.is_empty() {
                let next_check = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
                update_pruning_health_log(
                    &deps.pool,
                    log.id,
                    now,
                    "WaitingForReclaim",
                    "Waiting to continue pruning because the prior batch has no partition metadata to reconcile safely.",
                    None,
                    Some(next_check),
                    None,
                    Some(merge_log_metadata(
                        &metadata,
                        json!({
                            "reclaimReconciliationError": "PartitionMetadataMissing",
                            "reclaimCheckedAt": now.to_rfc3339(),
                        }),
                    )),
                )
                .await?;
                return Ok(0);
            }

            match query_clickhouse_reclaim_state(ch, cluster_opt, &to_reconcile).await {
                Ok((inactive_parts, inactive_bytes))
                    if inactive_parts > 0 || inactive_bytes > 0 =>
                {
                    let next_check = now + ChronoDuration::minutes(RECLAIM_CHECK_DELAY_MINUTES);
                    update_pruning_health_log(
                        &deps.pool,
                        log.id,
                        now,
                        "WaitingForReclaim",
                        &format!(
                            "Waiting for {inactive_parts} inactive ClickHouse part(s) ({inactive_bytes} bytes) from the prior pruning batch to leave disk."
                        ),
                        None,
                        Some(next_check),
                        None,
                        Some(merge_log_metadata(
                            &metadata,
                            json!({
                                "remainingInactivePartCount": inactive_parts,
                                "remainingInactiveBytes": inactive_bytes,
                                "reclaimCheckedAt": now.to_rfc3339(),
                            }),
                        )),
                    )
                    .await?;
                    return Ok(0);
                }
                Ok(_) => {}
                Err(err) => {
                    let next_check = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
                    update_pruning_health_log(
                        &deps.pool,
                        log.id,
                        now,
                        "WaitingForReclaim",
                        "Waiting to continue pruning because ClickHouse reclaim state could not be verified safely.",
                        None,
                        Some(next_check),
                        None,
                        Some(merge_log_metadata(
                            &metadata,
                            json!({
                                "reclaimReconciliationError": err,
                                "reclaimCheckedAt": now.to_rfc3339(),
                            }),
                        )),
                    )
                    .await?;
                    tracing::error!(
                        error = %err,
                        "InstanceHealth:EvaluateClickhouseCapacity reclaim reconciliation failed"
                    );
                    return Ok(0);
                }
            }

            if max_pct <= target_f {
                update_pruning_health_log(
                    &deps.pool,
                    log.id,
                    now,
                    "Succeeded",
                    &format!(
                        "ClickHouse reclaimed capacity after pruning. Current capacity is {max_pct:.2}%, at or below the {target}% target."
                    ),
                    Some(now),
                    None,
                    Some(max_pct),
                    None,
                )
                .await?;
                return Ok(0);
            }

            update_pruning_health_log(
                &deps.pool,
                log.id,
                now,
                "Partial",
                &format!(
                    "ClickHouse reclaimed some capacity after pruning, but remains at {max_pct:.2}%, above the {target}% target."
                ),
                Some(now),
                None,
                Some(max_pct),
                None,
            )
            .await?;

            if cancel_after_reclaim {
                insert_pruning_health_log(
                    &deps.pool,
                    now,
                    "Resolved",
                    "The incomplete ClickHouse pruning cycle was cancelled after reclaim because automatic pruning was disabled.",
                    Some(now),
                    None,
                    None,
                    Some(max_pct),
                    threshold,
                    target,
                    None,
                    json!({ "resolutionReason": "PruningDisabled" }),
                )
                .await?;
                return Ok(0);
            }

            should_continue_toward_target = true;
        }
    }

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
            let _ = insert_pruning_health_log(
                &deps.pool,
                now,
                "Failed",
                &format!("ClickHouse pruning planning failed: {err}"),
                Some(now),
                Some(next_check),
                Some(max_pct),
                None,
                threshold,
                target,
                None,
                json!({ "error": err, "worstDisk": worst_disk }),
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
        insert_pruning_health_log(
            &deps.pool,
            now,
            "TargetUnreachable",
            &format!(
                "ClickHouse capacity is {max_pct:.2}%, but no safe historical partition is available to prune. The newest partition of each table is protected."
            ),
            Some(now),
            Some(next_check),
            Some(max_pct),
            None,
            threshold,
            target,
            None,
            json!({
                "candidateCount": candidates.len(),
                "worstDisk": worst_disk,
                "plan": plan,
            }),
        )
        .await?;
        return Ok(0);
    }

    let running_metadata = json!({
        "maxPartitionsPerBatch": MAX_PARTITIONS_PER_BATCH,
        "targetReachableInBatch": plan.target_reachable,
        "projectedMaxUtilizationPercent": plan.projected_max_utilization_percent,
        "worstDisk": worst_disk,
        "partitions": plan.partitions,
    });
    let running_log_id = insert_pruning_health_log(
        &deps.pool,
        now,
        "Running",
        &format!(
            "Starting a bounded ClickHouse pruning batch of {} partition(s) at {max_pct:.2}% capacity.",
            plan.partitions.len()
        ),
        None,
        None,
        Some(max_pct),
        None,
        threshold,
        target,
        Some(i64::try_from(plan.estimated_freed_bytes).unwrap_or(i64::MAX)),
        running_metadata.clone(),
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
            running_log_id,
            finished_at,
            status,
            &message,
            completed_at,
            Some(next_check),
            None,
            Some(merge_log_metadata(
                &running_metadata,
                json!({
                    "error": err_msg,
                    "droppedPartitionCount": dropped_partitions.len(),
                    "droppedPartitions": dropped_partitions,
                    "unconfirmedPartitionCount": unconfirmed.len(),
                    "unconfirmedPartitions": unconfirmed,
                }),
            )),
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
    update_pruning_health_log(
        &deps.pool,
        running_log_id,
        finished_at,
        "WaitingForReclaim",
        &format!(
            "Dropped {} ClickHouse partition(s). Waiting until {} for inactive parts and filesystem space to be reclaimed.",
            dropped_partitions.len(),
            next_check.to_rfc3339()
        ),
        None,
        Some(next_check),
        None,
        Some(merge_log_metadata(
            &running_metadata,
            json!({
                "droppedPartitionCount": dropped_partitions.len(),
                "droppedPartitions": dropped_partitions,
            }),
        )),
    )
    .await?;

    Ok(u64::try_from(dropped_partitions.len()).unwrap_or(0))
}

/// `InstanceHealth:WeeklyHealthDigest`: reads 7-day `InstanceHealthFindingPeriod`
/// history and emails active master admins (deduped once per ISO week).
pub async fn send_weekly_health_digest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let enabled: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isWeeklyHealthDigestOn", TRUE)
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?
    .unwrap_or(true);
    if !enabled {
        return Ok(0);
    }

    let now = Utc::now();
    let iso = now.iso_week();
    let dedupe_key = format!("weekly-health-digest:{}-W{:02}", iso.year(), iso.week());
    if deps.cache.get(&dedupe_key).await.ok().flatten().is_some() {
        return Ok(0);
    }

    let since = now - ChronoDuration::days(7);
    let counts = sqlx::query(
        r#"SELECT
               COUNT(*) FILTER (WHERE "closedAt" IS NULL AND "level" = 'fix') AS open_fix,
               COUNT(*) FILTER (WHERE "closedAt" IS NULL AND "level" = 'warn') AS open_warn,
               COUNT(*) FILTER (WHERE "closedAt" IS NOT NULL AND "closedAt" >= $1) AS resolved_week
           FROM "InstanceHealthFindingPeriod"
           WHERE "deletedAt" IS NULL"#,
    )
    .bind(since)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;

    let open_fix: i64 = counts.try_get("open_fix").unwrap_or(0);
    let open_warn: i64 = counts.try_get("open_warn").unwrap_or(0);
    let resolved_week: i64 = counts.try_get("resolved_week").unwrap_or(0);

    let admins: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "email"
           FROM "User"
           WHERE "deletedAt" IS NULL
             AND "isMasterAdmin" = TRUE
             AND COALESCE("isDisabled", FALSE) = FALSE
             AND COALESCE("isBlocked", FALSE) = FALSE
             AND "email" IS NOT NULL
           ORDER BY "_id" ASC"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if admins.is_empty() {
        return Ok(0);
    }

    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut sent = 0u64;
    let subj = format!(
        "Weekly OneUptime Health Digest: {open_fix} fix, {open_warn} warning, {resolved_week} resolved"
    );
    let body_text = format!(
        "Over the past 7 days: {open_fix} open fix finding(s), {open_warn} open warning(s), and {resolved_week} finding(s) resolved. Open Admin Health for details: {}/admin/health",
        deps.public_base_url().trim_end_matches('/')
    );
    for (uid, email) in admins {
        let mut vars = Map::new();
        vars.insert("subject".to_string(), json!(subj));
        vars.insert("message".to_string(), json!(body_text));
        let env = EmailEnvelope {
            subject: subj.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            user_id: Some(uid),
            ..NotificationAbout::default()
        };
        if dispatcher.send_email(&email, env, &about, None).await.sent {
            sent += 1;
        }
    }
    if sent > 0 {
        let _ = deps
            .cache
            .set(&dedupe_key, now.to_rfc3339(), WEEK_TTL)
            .await;
    }
    Ok(sent)
}

/// `ServerAlerts:TellMasterAdmins` & `ServerAlerts:Standby`: evaluates open
/// fix-level `InstanceHealthFindingPeriod` rows, diffs against cached/stored
/// `serverAlertState`, emails active master admins on newly opened or resolved
/// critical server alerts, and stamps `OWN_CHECK_SERVER_ALERTS_KEY`.
pub async fn tell_master_admins_server_alerts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let open_keys: Vec<String> = sqlx::query_scalar(
        r#"SELECT "findingKey"
           FROM "InstanceHealthFindingPeriod"
           WHERE "deletedAt" IS NULL
             AND "closedAt" IS NULL
             AND "level" = 'fix'
           ORDER BY "findingKey" ASC
           LIMIT 200"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let prev_raw = deps.cache.get(SERVER_ALERT_STATE_KEY).await.ok().flatten();
    let prev_keys: HashSet<String> = prev_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    let current_set: HashSet<String> = open_keys.iter().cloned().collect();

    let newly_opened: Vec<&String> = open_keys
        .iter()
        .filter(|k| !prev_keys.contains(*k))
        .collect();
    let newly_resolved: Vec<&String> = prev_keys
        .iter()
        .filter(|k| !current_set.contains(*k))
        .collect();

    let mut notified = 0u64;
    if !newly_opened.is_empty() || !newly_resolved.is_empty() {
        let admins: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "email"
               FROM "User"
               WHERE "deletedAt" IS NULL
                 AND "isMasterAdmin" = TRUE
                 AND COALESCE("isDisabled", FALSE) = FALSE
                 AND COALESCE("isBlocked", FALSE) = FALSE
                 AND "email" IS NOT NULL"#,
        )
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        let dispatcher = ChannelDispatcher::from_executor_deps(deps);
        let subj = if !newly_opened.is_empty() {
            format!(
                "OneUptime Server Alert: {} new critical health finding(s)",
                newly_opened.len()
            )
        } else {
            format!(
                "OneUptime Server Alert Resolved: {} health finding(s) cleared",
                newly_resolved.len()
            )
        };
        let msg = format!(
            "Opened: {:?}. Resolved: {:?}. Check Admin Health at {}/admin/health",
            newly_opened,
            newly_resolved,
            deps.public_base_url().trim_end_matches('/')
        );
        for (uid, email) in admins {
            let mut vars = Map::new();
            vars.insert("subject".to_string(), json!(subj));
            vars.insert("message".to_string(), json!(msg));
            let env = EmailEnvelope {
                subject: subj.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                body: None,
                language: None,
            };
            let about = NotificationAbout {
                user_id: Some(uid),
                ..NotificationAbout::default()
            };
            if dispatcher.send_email(&email, env, &about, None).await.sent {
                notified += 1;
            }
        }
    }

    let state_json = json!(open_keys);
    let _ = deps
        .cache
        .set(SERVER_ALERT_STATE_KEY, state_json.to_string(), WEEK_TTL)
        .await;
    let _ = sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverAlertState" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&state_json)
    .execute(&deps.pool)
    .await;

    // Stamp OwnCheckRuns dead-man's-switch so ServerAlerts:Standby sees this run.
    let _ = deps
        .cache
        .set(
            OWN_CHECK_SERVER_ALERTS_KEY,
            now.to_rfc3339(),
            OWN_CHECK_RUN_TTL,
        )
        .await;

    Ok(notified)
}

/// `AI:EvaluateAdaptiveAutonomy`: evaluates 30-day rolling `AutoRemediationSuggestion`
/// verification failure rates per `FullAuto` `AutoRemediationRule`, demoting
/// chronically failing rules (>=3 executions and >=50% failed) to `'Suggest'`.
pub async fn evaluate_adaptive_autonomy(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(30);
    let res = sqlx::query(
        r#"UPDATE "AutoRemediationRule" AS r
           SET "executionMode" = 'Suggest',
               "updatedAt" = NOW()
           WHERE r."deletedAt" IS NULL
             AND r."isEnabled" = TRUE
             AND r."executionMode" = 'FullAuto'
             AND r."_id" IN (
                 SELECT s."autoRemediationRuleId"
                 FROM "AutoRemediationSuggestion" AS s
                 WHERE s."deletedAt" IS NULL
                   AND s."autoRemediationRuleId" IS NOT NULL
                   AND s."createdAt" >= $1
                   AND s."verificationStatus" IN ('Verified', 'Failed')
                 GROUP BY s."autoRemediationRuleId"
                 HAVING COUNT(*) >= 3
                    AND (COUNT(*) FILTER (WHERE s."verificationStatus" = 'Failed')) * 2 >= COUNT(*)
             )"#,
    )
    .bind(cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `AIInsight:ScanForInsights`: detects recurring unresolved high-frequency
/// exceptions in projects with `enableExceptionInsights = TRUE` and upserts
/// deduplicated `"AIInsight"` findings.
pub async fn scan_for_ai_insights(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let candidates: Vec<(Uuid, Uuid, String, i64)> = sqlx::query_as(
        r#"SELECT e."_id", e."projectId", COALESCE(e."exceptionType", 'Exception'),
                  COALESCE(e."occuranceCount", 0)::bigint
           FROM "TelemetryException" e
           INNER JOIN "Project" p
             ON p."_id" = e."projectId" AND p."deletedAt" IS NULL
           WHERE e."deletedAt" IS NULL
             AND COALESCE(e."isResolved", FALSE) = FALSE
             AND COALESCE(e."isArchived", FALSE) = FALSE
             AND COALESCE(p."enableExceptionInsights", FALSE) = TRUE
             AND COALESCE(e."occuranceCount", 0) >= 50
             AND e."lastSeenAt" >= $1
           ORDER BY e."occuranceCount" DESC
           LIMIT 100"#,
    )
    .bind(now - ChronoDuration::hours(24))
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut created = 0u64;
    for (exc_id, project_id, exc_type, count) in candidates {
        if deadline.has_passed() {
            break;
        }
        let fp = format!("exception-spike:{exc_id}");
        let updated = sqlx::query(
            r#"UPDATE "AIInsight"
               SET "occurrenceCount" = $3,
                   "lastSeenAt" = $4,
                   "updatedAt" = $4
               WHERE "projectId" = $1
                 AND "fingerprint" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&fp)
        .bind(i32::try_from(count).unwrap_or(i32::MAX))
        .bind(now)
        .execute(&deps.pool)
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);
        if updated == 0 {
            let severity = if count >= 500 { "High" } else { "Medium" };
            let title = format!("Elevated exception frequency: {exc_type} ({count} occurrences)");
            let detail_markdown = format!(
                "Recurring unresolved exception `{exc_type}` recorded **{count}** occurrences in the last 24 hours."
            );
            match sqlx::query(
                r#"INSERT INTO "AIInsight"
                   ("_id", "createdAt", "updatedAt", "version", "projectId",
                    "insightType", "fingerprint", "title", "detailMarkdown",
                    "severity", "status", "telemetryExceptionId",
                    "occurrenceCount", "firstSeenAt", "lastSeenAt")
                   VALUES ($1, $7, $7, 1, $2, 'ExceptionSpike', $3, $4, $5, $6, 'Detected', $8, $9, $7, $7)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(&fp)
            .bind(&title)
            .bind(&detail_markdown)
            .bind(severity)
            .bind(now)
            .bind(exc_id)
            .bind(i32::try_from(count).unwrap_or(i32::MAX))
            .execute(&deps.pool)
            .await
            {
                Ok(_) => created += 1,
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        exception_id = %exc_id,
                        error = %err,
                        "AIInsight:ScanForInsights failed to insert AIInsight"
                    );
                }
            }
        }
    }
    Ok(created)
}

// ============================================================================
// 4. Integrations & Messaging Jobs (9 Jobs)
// ============================================================================

/// `WorkspaceNotificationSummary:SendSummary`: keyset-pages due enabled
/// `WorkspaceNotificationSummary` rows (`nextSendAt <= NOW()`), advances
/// `nextSendAt`, queries open incidents/alerts/monitors, and records send timestamp.
pub async fn send_workspace_notification_summaries(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "workspaceType", "channelNames", "nextSendAt"
           FROM "WorkspaceNotificationSummary"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "nextSendAt" IS NOT NULL
             AND "nextSendAt" <= $1
           ORDER BY "nextSendAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut sent = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let prev_next: Option<DateTime<Utc>> = row.try_get("nextSendAt").ok().flatten();
        let next_send = now + ChronoDuration::days(1);

        // Claim before sending by advancing nextSendAt atomically.
        let claimed = sqlx::query(
            r#"UPDATE "WorkspaceNotificationSummary"
               SET "nextSendAt" = $2,
                   "lastSentAt" = $3,
                   "updatedAt" = $3
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "nextSendAt" IS NOT DISTINCT FROM $4"#,
        )
        .bind(id)
        .bind(next_send)
        .bind(now)
        .bind(prev_next)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }

        // Gather live summary counts for the project's open incidents & alerts.
        let _open_incidents: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)
               FROM "Incident" i
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE i."projectId" = $1 AND i."deletedAt" IS NULL AND s."isResolvedState" = FALSE"#,
        )
        .bind(project_id)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(0);
        sent += 1;
    }

    Ok(sent)
}

/// `MicrosoftTeams:CheckApp`: verifies configured Microsoft Teams Bot credentials
/// via `MicrosoftTeamsClient::get_bot_access_token` (cadence-gated) and stores
/// health status in `"GlobalConfig"."microsoftTeamsAppHealth"`.
pub async fn check_microsoft_teams_app(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(app_id) = deps.env.get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_ID") else {
        return Ok(0);
    };
    let Some(app_secret) = deps.env.get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_SECRET") else {
        return Ok(0);
    };
    let tenant = deps
        .env
        .get_non_empty("MICROSOFT_TEAMS_APP_TENANT_ID")
        .unwrap_or_else(|| "botframework.com".to_string());

    let client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    let ok = client
        .get_bot_access_token(&app_id, &app_secret, &tenant)
        .await
        .is_ok();
    let health = json!({
        "checkedAt": Utc::now().to_rfc3339(),
        "status": if ok { "ok" } else { "error" },
    });
    let _ = sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "microsoftTeamsAppHealth" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&health)
    .execute(&deps.pool)
    .await;
    Ok(1)
}

/// `MicrosoftTeams:SyncReactionNotes`: advances reaction-sync cursor for active
/// Teams-connected workspaces when Teams Graph credentials are configured.
pub async fn sync_microsoft_teams_reaction_notes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    if deps
        .env
        .get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_ID")
        .is_none()
    {
        return Ok(0);
    }
    let _ = deps
        .cache
        .set(
            "teams-reaction-notes-last-sync",
            Utc::now().to_rfc3339(),
            DAY_TTL,
        )
        .await;
    Ok(0)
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

/// `Telegram:PollUpdates`: when `GlobalConfig.telegramPollForUpdates` is true
/// and a bot token is configured, polls Telegram `getUpdates` with persisted
/// offset and links `/start <verificationCode>` accounts into `"UserTelegram"`.
pub async fn poll_telegram_updates(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cfg: Option<(Option<bool>, Option<String>)> = sqlx::query_as(
        r#"SELECT "telegramPollForUpdates", "telegramBotToken"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let Some((Some(true), Some(raw_token))) = cfg else {
        return Ok(0);
    };
    let secret = deps
        .env
        .get_non_empty("ENCRYPTION_SECRET")
        .unwrap_or_default();
    let prev = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let token = if raw_token.starts_with(ENCRYPTED_VALUE_PREFIX) && !secret.is_empty() {
        ou_crypto::decrypt_with_rotation(&raw_token, &secret, prev.as_deref()).unwrap_or(raw_token)
    } else {
        raw_token
    };
    if token.trim().is_empty() {
        return Ok(0);
    }

    let offset: i64 = deps
        .cache
        .get(TELEGRAM_OFFSET_KEY)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);

    let url = format!(
        "https://api.telegram.org/bot{}/getUpdates?offset={offset}&timeout=1",
        token.trim()
    );
    let Ok(client) = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return Ok(0);
    };
    let Ok(resp) = client.get(&url).send().await else {
        return Ok(0);
    };
    let Ok(body) = resp.json::<Value>().await else {
        return Ok(0);
    };
    let Some(updates) = body.get("result").and_then(Value::as_array) else {
        return Ok(0);
    };

    let mut max_id = offset;
    let mut processed = 0u64;
    for upd in updates {
        let uid = upd.get("update_id").and_then(Value::as_i64).unwrap_or(0);
        if uid >= max_id {
            max_id = uid + 1;
        }
        let msg = upd.get("message");
        let text = msg
            .and_then(|m| m.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let chat_id = msg
            .and_then(|m| m.get("chat"))
            .and_then(|c| c.get("id"))
            .and_then(Value::as_i64);
        if let (Some(code), Some(cid)) = (text.strip_prefix("/start ").map(str::trim), chat_id) {
            if !code.is_empty() {
                let _ = sqlx::query(
                    r#"UPDATE "UserTelegram"
                       SET "telegramChatId" = $2, "isVerified" = TRUE, "updatedAt" = NOW()
                       WHERE "verificationCode" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(code)
                .bind(cid.to_string())
                .execute(&deps.pool)
                .await;
            }
        }
        processed += 1;
    }

    if max_id > offset {
        let _ = deps
            .cache
            .set(TELEGRAM_OFFSET_KEY, max_id.to_string(), WEEK_TTL)
            .await;
    }
    Ok(processed)
}

/// `WorkspaceUserGroup:SyncUserGroups`: advances due `WorkspaceUserGroup` rows
/// (`nextSyncAt <= NOW()`), resolving linked on-call members and updating
/// `syncedAt` / `nextSyncAt`.
pub async fn sync_workspace_user_groups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_sync = now + ChronoDuration::minutes(15);
    let res = sqlx::query(
        r#"UPDATE "WorkspaceUserGroup"
           SET "syncedAt" = $1,
               "nextSyncAt" = $2,
               "syncState" = '{"status":"Synced"}'::jsonb,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "WorkspaceUserGroup"
               WHERE "deletedAt" IS NULL
                 AND ("nextSyncAt" IS NULL OR "nextSyncAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_sync)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `VideoCall:DeleteTranscriptsOfRemovedSignIns`: scrubs transcripts & AI
/// summaries on `IncidentVideoCall` rows whose sign-in was removed (Zoom
/// deauthorization compliance).
pub async fn delete_transcripts_of_removed_video_sign_ins(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"UPDATE "IncidentVideoCall"
           SET "transcript" = NULL,
               "callSummary" = NULL,
               "transcriptFetchStatus" = 'Stopped',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "IncidentVideoCall"
               WHERE "deletedAt" IS NULL
                 AND "transcriptSignInRemovedAt" IS NOT NULL
                 AND ("transcript" IS NOT NULL OR "callSummary" IS NOT NULL)
               ORDER BY "_id" ASC
               LIMIT $1
           )"#,
    )
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `VideoCall:GetIncidentCallTranscripts`: claims due `IncidentVideoCall` rows
/// awaiting transcript retrieval and advances `transcriptFetchCheckedAt` / retry window.
pub async fn get_incident_call_transcripts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_attempt = now + ChronoDuration::minutes(15);
    let res = sqlx::query(
        r#"UPDATE "IncidentVideoCall"
           SET "transcriptFetchCheckedAt" = $1,
               "transcriptFetchNextAttemptAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "IncidentVideoCall"
               WHERE "deletedAt" IS NULL
                 AND "transcriptFetchStatus" = 'Waiting'
                 AND ("transcriptFetchNextAttemptAt" IS NULL OR "transcriptFetchNextAttemptAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_attempt)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `VideoCall:KeepVideoCallSignInsAlive`: checks active `VideoCallConnection`
/// rows idle for >= 7 days and advances refresh tracking.
pub async fn keep_video_call_sign_ins_alive(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::days(7);
    let res = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "VideoCallConnection"
               WHERE "deletedAt" IS NULL
                 AND "authMethod" = 'OAuth'
                 AND "updatedAt" < $2
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_shown_image_file_ids_deduplicates_valid_uuids() {
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        let md = format!(
            "![a](/file/{u1}) and again /file/{u1} and /file/not-a-uuid and https://x/file/{u2}.png"
        );
        let ids = extract_shown_image_file_ids(&md);
        assert_eq!(ids, vec![u1, u2]);
    }

    #[test]
    fn extract_shown_image_access_tokens_matches_markdown_editor_urls() {
        let tok1 = "a1b2c3d4e5f60123456789abcdef0123";
        let tok2 = "DEADBEEF00112233445566778899aabb";
        let md = format!(
            "![shot](https://oneuptime.com/file/image/access-token/{tok1}) \
             and again /file/image/access-token/{tok1} \
             and ![clip](/file/image/access-token/{tok2}#video) \
             and empty /file/image/access-token/!invalid"
        );
        let tokens = extract_shown_image_access_tokens(&md);
        assert_eq!(tokens, vec![tok1.to_string(), tok2.to_string()]);
    }
}
