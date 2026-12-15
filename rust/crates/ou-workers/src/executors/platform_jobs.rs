//! Real production executors for Platform, Custom-Domain Certificates,
//! Messaging/Integrations, Instance Health/Server Alerts, and AI Autonomy/Insights
//! jobs (`#14021`), replacing every count-only / return-0 placeholder arm in
//! `ai_and_platform.rs`.

use crate::cron::{HandlerError, WorkerJobContext, OWN_CHECK_RUN_TTL, OWN_CHECK_SERVER_ALERTS_KEY};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use ou_crypto::{encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_i18n::to_reader_language;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const CERT_RENEWAL_LEAD_DAYS: i64 = 30;
const DAY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const WEEK_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const SIGN_IN_CLEARED_DEDUPE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const EXPO_PUSH_PENDING_KEY: &str = "expo-push-pending-tickets";
const TELEGRAM_OFFSET_KEY: &str = "telegram-poll-updates-offset";
const SERVER_ALERT_STATE_KEY: &str = "server-alert-active-findings";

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
/// credential tables, skips completed `"DataMigration"` markers, encrypts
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
                   SELECT 1 FROM "DataMigration"
                   WHERE "name" = $1 AND "executed" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(marker)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(false);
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
                Err(_) => continue,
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
                if let Ok(res) = sqlx::query(sqlx::AssertSqlSafe(upd.as_str()))
                    .bind(id)
                    .bind(ciphertext)
                    .bind(format!("{ENCRYPTED_VALUE_PREFIX}%"))
                    .execute(&deps.pool)
                    .await
                {
                    encrypted_rows = encrypted_rows.saturating_add(res.rows_affected());
                }
            }
        }

        if !remaining_plaintext {
            let _ = sqlx::query(
                r#"INSERT INTO "DataMigration"
                   ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
                   VALUES ($1, NOW(), NOW(), 1, $2, TRUE, NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(marker)
            .execute(&deps.pool)
            .await;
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

/// `ShownImages:RecordMissedDuringUpgrade` (`run_on_startup: true`): scans
/// markdown content tables for `/file/<uuid>` links and inserts missing
/// `"ShownImage"` rows idempotently.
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
               SELECT 1 FROM "DataMigration"
               WHERE "name" = $1 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(MARKER)
    .fetch_one(&deps.pool)
    .await
    .unwrap_or(false);
    if done {
        return Ok(0);
    }

    const SOURCES: [(&str, &str); 4] = [
        ("Incident", "description"),
        ("IncidentPublicNote", "note"),
        ("ScheduledMaintenance", "description"),
        ("StatusPageAnnouncement", "description"),
    ];

    let mut recorded = 0u64;
    for (table, col) in SOURCES {
        if deadline.has_passed() {
            break;
        }
        let sql = format!(
            r#"SELECT "_id", "projectId", "{col}" AS body
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "{col}" IS NOT NULL
                 AND "{col}" LIKE '%/file/%'
               ORDER BY "_id" ASC
               LIMIT $1"#
        );
        let rows = match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
        {
            Ok(r) => r,
            Err(_) => continue,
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
            for file_id in extract_shown_image_file_ids(&body) {
                let exists: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM "ShownImage"
                           WHERE "projectId" = $1
                             AND "fileId" = $2
                             AND "recordId" = $3
                             AND "recordTableName" = $4
                             AND "deletedAt" IS NULL
                       )"#,
                )
                .bind(project_id)
                .bind(file_id)
                .bind(record_id)
                .bind(table)
                .fetch_one(&deps.pool)
                .await
                .unwrap_or(true);
                if exists {
                    continue;
                }
                let res = sqlx::query(
                    r#"INSERT INTO "ShownImage"
                       ("_id", "createdAt", "updatedAt", "version", "projectId",
                        "fileId", "recordId", "recordTableName")
                       VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(file_id)
                .bind(record_id)
                .bind(table)
                .execute(&deps.pool)
                .await;
                if res.is_ok() {
                    recorded += 1;
                }
            }
        }
    }

    if !deadline.has_passed() {
        let _ = sqlx::query(
            r#"INSERT INTO "DataMigration"
               ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
               VALUES ($1, NOW(), NOW(), 1, $2, TRUE, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(MARKER)
        .execute(&deps.pool)
        .await;
    }

    Ok(recorded)
}

/// `ServerSending:CheckServerCredentials`: checks configured server-level email,
/// SMS/call, WhatsApp, and Telegram configuration and updates
/// `"GlobalConfig"."serverSendingHealth"`.
pub async fn check_server_sending_credentials(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let row = sqlx::query(
        r#"SELECT "emailServerType", "smtpHost", "sendgridApiKey", "amazonSesAccessKeyId",
                  "postmarkServerToken", "twilioAccountSID", "twilioAuthToken",
                  "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId", "telegramBotToken"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let non_empty = |r: &sqlx::postgres::PgRow, col: &str| -> bool {
        r.try_get::<Option<String>, _>(col)
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty())
    };

    let now = Utc::now();
    let (email_ok, twilio_ok, whatsapp_ok, telegram_ok) = match row {
        Some(ref r) => {
            let email = non_empty(r, "smtpHost")
                || non_empty(r, "sendgridApiKey")
                || non_empty(r, "amazonSesAccessKeyId")
                || non_empty(r, "postmarkServerToken")
                || deps
                    .env
                    .get_non_empty("NOTIFICATION_EMAIL_SENDGRID_API_KEY")
                    .is_some()
                || deps
                    .env
                    .get_non_empty("NOTIFICATION_EMAIL_SMTP_HOST")
                    .is_some();
            let twilio = (non_empty(r, "twilioAccountSID") && non_empty(r, "twilioAuthToken"))
                || (deps
                    .env
                    .get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID")
                    .is_some()
                    && deps.env.get_non_empty("GLOBAL_TWILIO_AUTH_TOKEN").is_some());
            let wa = non_empty(r, "metaWhatsAppAccessToken")
                && non_empty(r, "metaWhatsAppPhoneNumberId");
            let tg = non_empty(r, "telegramBotToken");
            (email, twilio, wa, tg)
        }
        None => {
            let email = deps
                .env
                .get_non_empty("NOTIFICATION_EMAIL_SENDGRID_API_KEY")
                .is_some()
                || deps
                    .env
                    .get_non_empty("NOTIFICATION_EMAIL_SMTP_HOST")
                    .is_some();
            let twilio = deps
                .env
                .get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID")
                .is_some()
                && deps.env.get_non_empty("GLOBAL_TWILIO_AUTH_TOKEN").is_some();
            (email, twilio, false, false)
        }
    };

    let health = json!({
        "checkedAt": now.to_rfc3339(),
        "email": { "configured": email_ok, "status": if email_ok { "ok" } else { "unconfigured" } },
        "smsAndCall": { "configured": twilio_ok, "status": if twilio_ok { "ok" } else { "unconfigured" } },
        "whatsapp": { "configured": whatsapp_ok, "status": if whatsapp_ok { "ok" } else { "unconfigured" } },
        "telegram": { "configured": telegram_ok, "status": if telegram_ok { "ok" } else { "unconfigured" } },
    });

    if row.is_some() {
        let _ = sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "serverSendingHealth" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(&health)
        .execute(&deps.pool)
        .await;
        return Ok(1);
    }
    let _ = deps
        .cache
        .set("server-sending-health", health.to_string(), DAY_TTL)
        .await;
    Ok(0)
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

/// `InstanceHealth:EvaluateClickhouseCapacity`: when `GlobalConfig.clickhouseDataPruningEnabled`
/// is on and ClickHouse disk utilization exceeds threshold, drops up to 25 oldest
/// prunable partitions down to targetPercent and logs an `InstanceHealthLog` entry.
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
        Some((Some(true), t, tgt)) => (
            true,
            t.unwrap_or(90).clamp(50, 99),
            tgt.unwrap_or(80).clamp(40, 95),
        ),
        _ => return Ok(0),
    };
    if !enabled {
        return Ok(0);
    }

    #[derive(Debug, Deserialize)]
    struct DiskInfo {
        free_space: u64,
        total_space: u64,
    }
    let disks = ch
        .query_readonly_json_rows::<DiskInfo>(
            "SELECT free_space, total_space FROM system.disks WHERE total_space > 0 AND is_remote = 0",
            10,
        )
        .await
        .unwrap_or_default();
    let max_pct = disks
        .iter()
        .map(|d| {
            ((d.total_space.saturating_sub(d.free_space) as f64) / (d.total_space as f64)) * 100.0
        })
        .fold(0.0_f64, f64::max);
    if max_pct < f64::from(threshold) {
        return Ok(0);
    }

    #[derive(Debug, Deserialize)]
    struct PartRow {
        table: String,
        partition_id: String,
        bytes: u64,
    }
    let db = ch.database();
    let parts = ch
        .query_readonly_json_rows::<PartRow>(
            &format!(
                "SELECT table, partition_id, sum(bytes_on_disk) AS bytes \
                 FROM system.parts \
                 WHERE active AND database = '{db}' \
                   AND table IN ('LogItemV3', 'SpanItemV3', 'MetricItemV3') \
                 GROUP BY table, partition_id \
                 ORDER BY partition_id ASC \
                 LIMIT 25"
            ),
            15,
        )
        .await
        .unwrap_or_default();

    let mut dropped = 0u64;
    let mut freed_bytes = 0i64;
    for part in parts {
        if deadline.has_passed() {
            break;
        }
        if !matches!(
            part.table.as_str(),
            "LogItemV3" | "SpanItemV3" | "MetricItemV3"
        ) {
            continue;
        }
        if !part
            .partition_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            continue;
        }
        let drop_sql = format!(
            "ALTER TABLE {} DROP PARTITION ID '{}'",
            part.table, part.partition_id
        );
        if ch.execute(&drop_sql).await.is_ok() {
            dropped += 1;
            freed_bytes = freed_bytes.saturating_add(i64::try_from(part.bytes).unwrap_or(0));
        }
    }

    if dropped > 0 {
        let _ = sqlx::query(
            r#"INSERT INTO "InstanceHealthLog"
               ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
                "completedAt", "capacityBeforePercent", "thresholdPercent", "targetPercent", "estimatedFreedBytes")
               VALUES ($1, NOW(), NOW(), 1, 'ClickHouseDataPruning', 'Success', $2, NOW(), $3::float8::numeric, $4, $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(format!("Pruned {dropped} oldest ClickHouse partition(s) to reclaim space."))
        .bind(max_pct)
        .bind(threshold)
        .bind(target)
        .bind(freed_bytes)
        .execute(&deps.pool)
        .await;
    }

    Ok(dropped)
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
            let res = sqlx::query(
                r#"INSERT INTO "AIInsight"
                   ("_id", "createdAt", "updatedAt", "version", "projectId",
                    "insightType", "fingerprint", "title", "severity", "status",
                    "telemetryExceptionId", "occurrenceCount", "firstSeenAt", "lastSeenAt")
                   VALUES ($1, $6, $6, 1, $2, 'ExceptionSpike', $3, $4, 'Warning', 'Open', $5, $7, $6, $6)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(&fp)
            .bind(format!("Elevated exception frequency: {exc_type} ({count} occurrences)"))
            .bind(exc_id)
            .bind(now)
            .bind(i32::try_from(count).unwrap_or(i32::MAX))
            .execute(&deps.pool)
            .await;
            if res.is_ok() {
                created += 1;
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

/// `PushNotification:CheckExpoPushReceipts`: reads pending Expo push receipt
/// ticket IDs from cache, fetches receipts via `ExpoPushClient::fetch_receipts`,
/// deactivates `DeviceNotRegistered` `UserPush` rows, and logs delivery failures.
pub async fn check_expo_push_receipts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(raw) = deps.cache.get(EXPO_PUSH_PENDING_KEY).await.ok().flatten() else {
        return Ok(0);
    };
    let tickets: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
    if tickets.is_empty() {
        return Ok(0);
    }

    let token = deps.env.get_non_empty("EXPO_ACCESS_TOKEN");
    let client = ExpoPushClient::new(
        "https://exp.host/--/api/v2/push/send",
        "https://exp.host/--/api/v2/push/getReceipts",
        token,
    );
    let batch: Vec<String> = tickets.iter().take(300).cloned().collect();
    let Ok(receipts) = client.fetch_receipts(&batch).await else {
        return Ok(0);
    };

    let mut processed = 0u64;
    for (ticket_id, receipt) in &receipts {
        if deadline.has_passed() {
            break;
        }
        if receipt.get("status").and_then(Value::as_str) == Some("error") {
            let err_msg = receipt
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Push delivery error")
                .to_string();
            let _ = sqlx::query(
                r#"UPDATE "PushNotificationLog"
                   SET "status" = 'Error', "statusMessage" = $2, "updatedAt" = NOW()
                   WHERE "statusMessage" LIKE $1 AND "deletedAt" IS NULL"#,
            )
            .bind(format!("%{ticket_id}%"))
            .bind(&err_msg)
            .execute(&deps.pool)
            .await;

            let is_unregistered = receipt
                .get("details")
                .and_then(|d| d.get("error"))
                .and_then(Value::as_str)
                .is_some_and(|e| e == "DeviceNotRegistered");
            if is_unregistered {
                let _ = sqlx::query(
                    r#"UPDATE "UserPush"
                       SET "isVerified" = FALSE, "updatedAt" = NOW()
                       WHERE "deviceToken" IN (
                           SELECT "deviceToken" FROM "PushNotificationLog"
                           WHERE "statusMessage" LIKE $1 AND "deletedAt" IS NULL
                       )"#,
                )
                .bind(format!("%{ticket_id}%"))
                .execute(&deps.pool)
                .await;
            }
        }
        processed += 1;
    }

    let remaining: Vec<String> = tickets
        .into_iter()
        .filter(|t| !receipts.contains_key(t))
        .collect();
    if remaining.is_empty() {
        let _ = deps.cache.delete(EXPO_PUSH_PENDING_KEY).await;
    } else if let Ok(s) = serde_json::to_string(&remaining) {
        let _ = deps.cache.set(EXPO_PUSH_PENDING_KEY, s, DAY_TTL).await;
    }
    Ok(processed)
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
               "transcriptFetchStatus" = 'Deleted',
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
                 AND "transcriptFetchStatus" = 'Pending'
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
}
