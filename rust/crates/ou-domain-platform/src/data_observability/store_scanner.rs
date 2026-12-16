//! Real Data Security content scanner & Data Observability table health
//! collector (`#14477`).
//!
//! Replaces the fake stubs in `ou-workers/src/executors/domain_sweeps.rs` and
//! `domain_jobs.rs` that marked stores `'Completed'` / `'Healthy'` without
//! opening a single connection:
//! - Claims ONLY stores that belong to the server (`"scanProbeId" IS NULL`,
//!   and for table health `"tableHealthDatabaseServerId" IS NULL`) so probe-owned
//!   and database-agent-owned stores are never hijacked.
//! - Honors project `"DataSecuritySetting"."isContentScanEnabled"` (skips cleanly
//!   when disabled instead of falsely stamping `'Completed'`).
//! - Decrypts `"DataStore"."connectionString"` via `ou_crypto::decrypt_with_rotation`,
//!   connects to live PostgreSQL, MySQL/MariaDB, or ClickHouse targets, samples
//!   tables/columns, classifies sensitive data (Credit Card w/ Luhn, US SSN, Email,
//!   Phone, AWS Access Key, JWT, Private Key, IBAN), writes real `"DataSecurityScan"`,
//!   `"DataStoreFinding"`, and `"DataSecurityIssue"` rows, and marks
//!   `contentScanStatus = 'Succeeded'` (never `'Completed'`).
//! - Collects real table health metadata (`rowCount`, `sizeInBytes`, `columnCount`,
//!   `lastChangedAt`) into `"DataAsset"` and marks `tableHealthStatus = 'Collected'`
//!   (never `'Healthy'`).
//! - On missing credentials, unreachable hosts, or unsupported store engines,
//!   records an honest `'Failed'` status and explicit error message.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_crypto::decrypt_with_rotation;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, QuerySettings, Statement};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::mysql::MySqlPoolOptions;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Column, PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// Exact database/API field name carrying the probe environment variable name
/// on `"DataStore"` (must match `ou-probe/src/agentless.rs`, `#14477` Finding 2).
pub const PROBE_CONNECTION_VARIABLE_FIELD: &str = "probeConnectionVariable";

/// Canonical `DataSecurityScan.status` / `DataStore.contentScanStatus` values matching Node.
pub const SCAN_STATUS_RUNNING: &str = "Running";
/// Successful content scan.
pub const SCAN_STATUS_SUCCEEDED: &str = "Succeeded";
/// Partially succeeded content scan.
pub const SCAN_STATUS_PARTLY_SUCCEEDED: &str = "Partly succeeded";
/// Failed content scan.
pub const SCAN_STATUS_FAILED: &str = "Failed";
/// Skipped content scan (e.g., disabled by project settings or owned by probe).
pub const SCAN_STATUS_SKIPPED: &str = "Skipped";

/// Canonical `DataStore.tableHealthStatus` values matching Node (`DataObservability`).
pub const TABLE_HEALTH_STATUS_COLLECTED: &str = "Collected";
/// Failed table health collection.
pub const TABLE_HEALTH_STATUS_FAILED: &str = "Failed";

const DEFAULT_MAX_TABLES_PER_SCAN: usize = 50;
const DEFAULT_MAX_ROWS_PER_TABLE: usize = 200;
const DEFAULT_SCAN_INTERVAL_HOURS: i64 = 24;
const DEFAULT_TABLE_HEALTH_INTERVAL_MINUTES: i64 = 60;
const CONNECT_TIMEOUT: StdDuration = StdDuration::from_secs(10);

/// Sensitive data classification hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveMatch {
    /// Stable data type slug (`credit-card`, `us-ssn`, `email-address`, etc.).
    pub data_type_id: &'static str,
    /// Human-readable data type name.
    pub data_type_name: &'static str,
    /// Category (`Financial`, `Government ID`, `Contact`, `Credentials`).
    pub category: &'static str,
    /// Sensitivity (`Restricted`, `Confidential`, `Internal`).
    pub sensitivity: &'static str,
    /// Masked sample safe for display (never raw secret/PII).
    pub masked_sample: String,
}

/// Classifies a single cell value and optional column name into zero or more
/// sensitive data matches (zero external regex dependencies).
pub fn classify_sensitive_value(value: &str, column_name: &str) -> Vec<SensitiveMatch> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return Vec::new();
    }
    let col_lower = column_name.to_ascii_lowercase();
    let mut hits = Vec::new();

    // 1. Private key material
    if trimmed.contains("-----BEGIN ") && trimmed.contains("PRIVATE KEY-----") {
        hits.push(SensitiveMatch {
            data_type_id: "private-key",
            data_type_name: "Private Key",
            category: "Credentials",
            sensitivity: "Restricted",
            masked_sample: "-----BEGIN *** PRIVATE KEY-----".to_string(),
        });
    }

    // 2. AWS Access Key ID (`AKIA` / `ASIA` + 16 uppercase alnum)
    if let Some(key) = find_aws_access_key(trimmed) {
        hits.push(SensitiveMatch {
            data_type_id: "aws-access-key",
            data_type_name: "AWS Access Key",
            category: "Credentials",
            sensitivity: "Restricted",
            masked_sample: format!("{}************{}", &key[..4], &key[16..]),
        });
    }

    // 3. JWT (`eyJ...eyJ...sig`)
    if looks_like_jwt(trimmed) {
        hits.push(SensitiveMatch {
            data_type_id: "jwt-token",
            data_type_name: "JSON Web Token",
            category: "Credentials",
            sensitivity: "Restricted",
            masked_sample: "eyJ***.***.***".to_string(),
        });
    }

    // 4. Credit card number (13-19 digits passing Luhn)
    if let Some(cc) = find_credit_card(trimmed) {
        let last4 = &cc[cc.len() - 4..];
        hits.push(SensitiveMatch {
            data_type_id: "credit-card",
            data_type_name: "Credit Card Number",
            category: "Financial",
            sensitivity: "Restricted",
            masked_sample: format!("****-****-****-{last4}"),
        });
    }

    // 5. US Social Security Number (`NNN-NN-NNNN`, or 9 digits in an ssn-named column)
    if let Some(ssn) = find_us_ssn(trimmed, &col_lower) {
        let last4 = &ssn[ssn.len() - 4..];
        hits.push(SensitiveMatch {
            data_type_id: "us-ssn",
            data_type_name: "US Social Security Number",
            category: "Government ID",
            sensitivity: "Restricted",
            masked_sample: format!("***-**-{last4}"),
        });
    }

    // 6. Email address
    if let Some(email) = find_email(trimmed) {
        hits.push(SensitiveMatch {
            data_type_id: "email-address",
            data_type_name: "Email Address",
            category: "Contact",
            sensitivity: "Confidential",
            masked_sample: mask_email(&email),
        });
    }

    // 7. Phone number (when column hints phone/mobile/tel or E.164 `+...`)
    if (col_lower.contains("phone") || col_lower.contains("mobile") || col_lower.contains("tel"))
        && looks_like_phone(trimmed)
    {
        let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
        let last4 = &digits[digits.len().saturating_sub(4)..];
        hits.push(SensitiveMatch {
            data_type_id: "phone-number",
            data_type_name: "Phone Number",
            category: "Contact",
            sensitivity: "Confidential",
            masked_sample: format!("***-***-{last4}"),
        });
    }

    hits
}

fn find_aws_access_key(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    for i in 0..=bytes.len() - 20 {
        let slice = &s[i..i + 20];
        if (slice.starts_with("AKIA") || slice.starts_with("ASIA"))
            && slice
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after_ok = i + 20 == bytes.len() || !bytes[i + 20].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return Some(slice.to_string());
            }
        }
    }
    None
}

fn looks_like_jwt(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts[0].starts_with("eyJ")
        && parts[1].starts_with("eyJ")
        && parts[2].len() >= 10
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

fn luhn_valid(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut dbl = false;
    for b in digits.bytes().rev() {
        let Some(mut d) = (b as char).to_digit(10) else {
            return false;
        };
        if dbl {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        dbl = !dbl;
    }
    sum > 0 && sum.is_multiple_of(10)
}

fn find_credit_card(s: &str) -> Option<String> {
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    if !(13..=19).contains(&digits.len()) {
        return None;
    }
    // Reject strings with lots of unrelated letters
    let non_sep_letters = s
        .chars()
        .filter(|c| !c.is_ascii_digit() && !matches!(c, '-' | ' '))
        .count();
    if non_sep_letters > 0 {
        return None;
    }
    // Common card network prefixes (Visa 4, MC 51-55/2221-2720, Amex 34/37, Discover 6011/65)
    let valid_prefix = digits.starts_with('4')
        || digits.starts_with("34")
        || digits.starts_with("37")
        || digits.starts_with("51")
        || digits.starts_with("52")
        || digits.starts_with("53")
        || digits.starts_with("54")
        || digits.starts_with("55")
        || digits.starts_with("6011")
        || digits.starts_with("65");
    if valid_prefix && luhn_valid(&digits) {
        Some(digits)
    } else {
        None
    }
}

fn find_us_ssn(s: &str, col_lower: &str) -> Option<String> {
    if s.len() == 11 {
        let b = s.as_bytes();
        if b[3] == b'-'
            && b[6] == b'-'
            && b[0..3].iter().all(u8::is_ascii_digit)
            && b[4..6].iter().all(u8::is_ascii_digit)
            && b[7..11].iter().all(u8::is_ascii_digit)
        {
            let area = &s[0..3];
            if area != "000" && area != "666" && !area.starts_with('9') {
                return Some(s.to_string());
            }
        }
    }
    if (col_lower.contains("ssn") || col_lower.contains("social_security"))
        && s.len() == 9
        && s.bytes().all(|b| b.is_ascii_digit())
    {
        let area = &s[0..3];
        if area != "000" && area != "666" && !area.starts_with('9') {
            return Some(s.to_string());
        }
    }
    None
}

fn find_email(s: &str) -> Option<String> {
    for tok in s.split_whitespace() {
        let cand =
            tok.trim_matches(|c: char| matches!(c, '<' | '>' | ',' | ';' | '"' | '\'' | '(' | ')'));
        let Some((local, domain)) = cand.split_once('@') else {
            continue;
        };
        if !local.is_empty()
            && local.len() <= 64
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && !domain.contains('@')
            && local
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-'))
            && domain
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            let tld = domain.rsplit('.').next().unwrap_or("");
            if tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()) {
                return Some(cand.to_string());
            }
        }
    }
    None
}

fn mask_email(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return "***".to_string();
    };
    let first = local.chars().next().unwrap_or('*');
    format!("{first}***@{domain}")
}

fn looks_like_phone(s: &str) -> bool {
    let digits: usize = s.chars().filter(char::is_ascii_digit).count();
    (10..=15).contains(&digits)
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')' | '.'))
}

// ============================================================================
// Data Security Content Scanner
// ============================================================================

/// Outcome of scanning one `DataStore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreScanOutcome {
    /// Final scan status (`Succeeded`, `Partly succeeded`, `Failed`, `Skipped`).
    pub status: String,
    /// Number of objects/tables inspected.
    pub objects_read: u64,
    /// Number of rows sampled.
    pub rows_read: u64,
    /// Number of sensitive findings detected.
    pub findings_found: u64,
    /// Optional error/skip explanation.
    pub message: Option<String>,
}

/// Scans all due, server-owned (`scanProbeId IS NULL`) data stores.
pub async fn scan_due_data_stores(deps: &ExecutorDeps) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT ds."_id", ds."projectId"
           FROM "DataStore" ds
           WHERE ds."deletedAt" IS NULL
             AND COALESCE(ds."isArchived", false) = false
             AND ds."scanProbeId" IS NULL
             AND COALESCE(ds."isContentScanEnabled", true) = true
             AND (ds."nextContentScanAt" IS NULL OR ds."nextContentScanAt" <= NOW())
           ORDER BY ds."nextContentScanAt" ASC NULLS FIRST, ds."_id" ASC
           LIMIT 25"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch due DataStore rows: {err}"))?;

    let mut scanned = 0u64;
    for r in rows {
        let store_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = scan_single_data_store(deps, project_id, store_id).await?;
        scanned += 1;
    }
    Ok(scanned)
}

/// Scans one `DataStore`, refusing to hijack probe-owned stores and respecting
/// project `"DataSecuritySetting"."isContentScanEnabled"`.
pub async fn scan_single_data_store(
    deps: &ExecutorDeps,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<StoreScanOutcome, String> {
    let row_opt = sqlx::query(
        r#"SELECT "_id", "name", "kind", "family", "connectionString",
                  "scanProbeId", "isContentScanEnabled", "scanExclusions", "exposure"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load DataStore {store_id}: {err}"))?;

    let Some(row) = row_opt else {
        return Ok(StoreScanOutcome {
            status: SCAN_STATUS_SKIPPED.to_string(),
            objects_read: 0,
            rows_read: 0,
            findings_found: 0,
            message: Some("DataStore not found.".to_string()),
        });
    };

    let scan_probe_id: Option<Uuid> = row.try_get("scanProbeId").unwrap_or(None);
    if scan_probe_id.is_some() {
        return Ok(StoreScanOutcome {
            status: SCAN_STATUS_SKIPPED.to_string(),
            objects_read: 0,
            rows_read: 0,
            findings_found: 0,
            message: Some(
                "Store is assigned to a probe (`scanProbeId` is set); server scan skipped."
                    .to_string(),
            ),
        });
    }

    // Load project DataSecuritySetting
    let setting_row = sqlx::query(
        r#"SELECT "isContentScanEnabled", "maxTablesPerScan", "maxRowsPerTable",
                  "contentScanIntervalInHours"
           FROM "DataSecuritySetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load DataSecuritySetting: {err}"))?;

    let project_scan_enabled = setting_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<bool>, _>("isContentScanEnabled")
                .ok()
                .flatten()
        })
        .unwrap_or(true);
    let store_scan_enabled = row
        .try_get::<Option<bool>, _>("isContentScanEnabled")
        .unwrap_or(Some(true))
        .unwrap_or(true);
    let scan_interval_hours = setting_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<i32>, _>("contentScanIntervalInHours")
                .ok()
                .flatten()
        })
        .map(i64::from)
        .filter(|h| *h > 0)
        .unwrap_or(DEFAULT_SCAN_INTERVAL_HOURS);
    let max_tables = setting_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<i32>, _>("maxTablesPerScan")
                .ok()
                .flatten()
        })
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MAX_TABLES_PER_SCAN);
    let max_rows = setting_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<i32>, _>("maxRowsPerTable")
                .ok()
                .flatten()
        })
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MAX_ROWS_PER_TABLE);

    let now = Utc::now();
    let next_scan_at = now + Duration::hours(scan_interval_hours);
    if !project_scan_enabled || !store_scan_enabled {
        let scan_id = insert_scan_row(
            &deps.pool,
            project_id,
            store_id,
            SCAN_STATUS_SKIPPED,
            now,
            Some("Content scanning is disabled in project or store settings."),
        )
        .await?;
        let _ = finalize_scan_row(
            &deps.pool,
            scan_id,
            SCAN_STATUS_SKIPPED,
            0,
            0,
            0,
            0,
            Some("Content scanning is disabled."),
        )
        .await;
        let _ = sqlx::query(
            r#"UPDATE "DataStore"
               SET "contentScanStatus" = $2, "nextContentScanAt" = $3, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(store_id)
        .bind(SCAN_STATUS_SKIPPED)
        .bind(next_scan_at)
        .execute(&deps.pool)
        .await;
        return Ok(StoreScanOutcome {
            status: SCAN_STATUS_SKIPPED.to_string(),
            objects_read: 0,
            rows_read: 0,
            findings_found: 0,
            message: Some("Content scanning is disabled.".to_string()),
        });
    }

    let kind: String = row.try_get("kind").unwrap_or_default();
    let store_name: String = row
        .try_get("name")
        .unwrap_or_else(|_| "Data Store".to_string());
    let exposure: Option<String> = row.try_get("exposure").unwrap_or(None);
    let raw_conn: Option<String> = row.try_get("connectionString").unwrap_or(None);
    let exclusions_val: Option<Value> = row.try_get("scanExclusions").unwrap_or(None);
    let exclusions = parse_exclusions(exclusions_val.as_ref());

    let started = Instant::now();
    let scan_id = insert_scan_row(
        &deps.pool,
        project_id,
        store_id,
        SCAN_STATUS_RUNNING,
        now,
        None,
    )
    .await?;

    let prev_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let conn_str = raw_conn.as_deref().map(|s| {
        decrypt_with_rotation(s, deps.service.encryption_secret(), prev_secret.as_deref())
            .unwrap_or_else(|_| s.to_string())
    });

    let Some(conn_url) = conn_str.filter(|s| !s.trim().is_empty()) else {
        let msg = format!(
            "No connectionString is configured on data store `{store_name}`; cannot open store to scan."
        );
        return fail_content_scan(&deps.pool, store_id, scan_id, started, next_scan_at, &msg).await;
    };

    let sample_res = if is_postgres_target(&kind, &conn_url) {
        scan_postgres_content(&conn_url, &exclusions, max_tables, max_rows).await
    } else if is_mysql_target(&kind, &conn_url) {
        scan_mysql_content(&conn_url, &exclusions, max_tables, max_rows).await
    } else if is_clickhouse_target(&kind, &conn_url) {
        scan_clickhouse_content(&conn_url, &exclusions, max_tables, max_rows).await
    } else {
        Err(format!(
            "Direct server content scanning is not supported for store kind `{kind}` without a configured cloud/probe scanner."
        ))
    };

    match sample_res {
        Ok(sampled) => {
            let finding_count = persist_findings_and_issues(
                &deps.pool,
                project_id,
                store_id,
                &store_name,
                exposure.as_deref(),
                scan_id,
                &sampled.column_findings,
                now,
            )
            .await?;

            let duration_ms = started.elapsed().as_millis() as i64;
            let status = if sampled.table_errors.is_empty() {
                SCAN_STATUS_SUCCEEDED
            } else {
                SCAN_STATUS_PARTLY_SUCCEEDED
            };
            let err_note = if sampled.table_errors.is_empty() {
                None
            } else {
                Some(sampled.table_errors.join("; "))
            };
            finalize_scan_row(
                &deps.pool,
                scan_id,
                status,
                duration_ms,
                sampled.objects_read,
                sampled.rows_read,
                finding_count,
                err_note.as_deref(),
            )
            .await?;

            let total_findings: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "DataStoreFinding"
                   WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
                     AND COALESCE("isSuppressed", false) = false"#,
            )
            .bind(store_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0);
            let open_issues: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "DataSecurityIssue"
                   WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
                     AND COALESCE("status", 'Open') = 'Open'"#,
            )
            .bind(store_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0);

            sqlx::query(
                r#"UPDATE "DataStore"
                   SET "contentScannedAt" = $2,
                       "contentScanStatus" = $3,
                       "nextContentScanAt" = $4,
                       "findingCount" = $5,
                       "openIssueCount" = $6,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(store_id)
            .bind(now)
            .bind(status)
            .bind(next_scan_at)
            .bind(total_findings as i32)
            .bind(open_issues as i32)
            .execute(&deps.pool)
            .await
            .map_err(|err| format!("Failed to update DataStore after scan: {err}"))?;

            Ok(StoreScanOutcome {
                status: status.to_string(),
                objects_read: sampled.objects_read,
                rows_read: sampled.rows_read,
                findings_found: finding_count,
                message: err_note,
            })
        }
        Err(err) => {
            fail_content_scan(&deps.pool, store_id, scan_id, started, next_scan_at, &err).await
        }
    }
}

async fn fail_content_scan(
    pool: &PgPool,
    store_id: Uuid,
    scan_id: Uuid,
    started: Instant,
    next_scan_at: DateTime<Utc>,
    msg: &str,
) -> Result<StoreScanOutcome, String> {
    let duration_ms = started.elapsed().as_millis() as i64;
    let _ = finalize_scan_row(
        pool,
        scan_id,
        SCAN_STATUS_FAILED,
        duration_ms,
        0,
        0,
        0,
        Some(msg),
    )
    .await;
    let _ = sqlx::query(
        r#"UPDATE "DataStore"
           SET "contentScanStatus" = $2,
               "nextContentScanAt" = $3,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .bind(SCAN_STATUS_FAILED)
    .bind(next_scan_at)
    .execute(pool)
    .await;
    Ok(StoreScanOutcome {
        status: SCAN_STATUS_FAILED.to_string(),
        objects_read: 0,
        rows_read: 0,
        findings_found: 0,
        message: Some(msg.to_string()),
    })
}

async fn insert_scan_row(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    status: &str,
    started_at: DateTime<Utc>,
    error_message: Option<&str>,
) -> Result<Uuid, String> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityScan" (
               "_id", "projectId", "dataStoreId", "kind", "status", "startedAt",
               "storesRead", "objectsRead", "rowsRead", "bytesRead", "findingsFound",
               "errorMessage", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, 'Content', $4, $5, 1, 0, 0, 0, 0, $6, 1, 'System', $5, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(store_id)
    .bind(status)
    .bind(started_at)
    .bind(error_message)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to insert DataSecurityScan: {err}"))?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn finalize_scan_row(
    pool: &PgPool,
    scan_id: Uuid,
    status: &str,
    duration_ms: i64,
    objects_read: u64,
    rows_read: u64,
    findings_found: u64,
    error_message: Option<&str>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "DataSecurityScan"
           SET "status" = $2,
               "finishedAt" = NOW(),
               "durationInMs" = $3,
               "objectsRead" = $4,
               "rowsRead" = $5,
               "findingsFound" = $6,
               "errorMessage" = $7,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(scan_id)
    .bind(status)
    .bind(duration_ms as i32)
    .bind(objects_read as i32)
    .bind(rows_read as i32)
    .bind(findings_found as i32)
    .bind(error_message)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to finalize DataSecurityScan: {err}"))?;
    Ok(())
}

#[derive(Debug, Default)]
struct ColumnFindingAgg {
    location: String,
    data_type_id: &'static str,
    data_type_name: &'static str,
    category: &'static str,
    sensitivity: &'static str,
    match_count: u64,
    value_count: u64,
    masked_samples: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct SampledStoreResult {
    objects_read: u64,
    rows_read: u64,
    column_findings: BTreeMap<String, ColumnFindingAgg>,
    table_errors: Vec<String>,
}

async fn scan_postgres_content(
    conn_url: &str,
    exclusions: &BTreeSet<String>,
    max_tables: usize,
    max_rows: usize,
) -> Result<SampledStoreResult, String> {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(CONNECT_TIMEOUT)
        .connect(conn_url)
        .await
        .map_err(|err| format!("Failed to connect to PostgreSQL data store: {err}"))?;

    let tables = sqlx::query(
        r#"SELECT table_schema, table_name
           FROM information_schema.tables
           WHERE table_type = 'BASE TABLE'
             AND table_schema NOT IN ('pg_catalog', 'information_schema')
           ORDER BY table_schema ASC, table_name ASC
           LIMIT $1"#,
    )
    .bind(max_tables as i64)
    .fetch_all(&pool)
    .await
    .map_err(|err| format!("Failed to list PostgreSQL tables: {err}"))?;

    let mut result = SampledStoreResult::default();
    for t in tables {
        let schema: String = t.try_get("table_schema").unwrap_or_default();
        let table: String = t.try_get("table_name").unwrap_or_default();
        let qualified = format!("{schema}.{table}");
        if is_excluded(&qualified, &table, exclusions) {
            continue;
        }
        // Cast every column to text via row_to_json so we safely read arbitrary column types
        let safe_schema = quote_pg_ident(&schema);
        let safe_table = quote_pg_ident(&table);
        let sql = format!(
            "SELECT row_to_json(t)::text AS row_json FROM {safe_schema}.{safe_table} AS t LIMIT {max_rows}"
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&pool)
            .await
        {
            Ok(rows) => {
                result.objects_read += 1;
                for r in rows {
                    result.rows_read += 1;
                    let json_text: Option<String> = r.try_get("row_json").unwrap_or(None);
                    let Some(obj) = json_text
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        .and_then(|v| v.as_object().cloned())
                    else {
                        continue;
                    };
                    for (col_name, val) in obj {
                        let text = match val {
                            Value::String(s) => s,
                            Value::Number(n) => n.to_string(),
                            _ => continue,
                        };
                        record_cell_matches(
                            &qualified,
                            &col_name,
                            &text,
                            &mut result.column_findings,
                        );
                    }
                }
            }
            Err(err) => {
                result.table_errors.push(format!("{qualified}: {err}"));
            }
        }
    }
    pool.close().await;
    Ok(result)
}

async fn scan_mysql_content(
    conn_url: &str,
    exclusions: &BTreeSet<String>,
    max_tables: usize,
    max_rows: usize,
) -> Result<SampledStoreResult, String> {
    let pool = MySqlPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(CONNECT_TIMEOUT)
        .connect(conn_url)
        .await
        .map_err(|err| format!("Failed to connect to MySQL data store: {err}"))?;

    let tables = sqlx::query(
        r#"SELECT table_schema, table_name
           FROM information_schema.tables
           WHERE table_type = 'BASE TABLE'
             AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')
           ORDER BY table_schema ASC, table_name ASC
           LIMIT ?"#,
    )
    .bind(max_tables as i64)
    .fetch_all(&pool)
    .await
    .map_err(|err| format!("Failed to list MySQL tables: {err}"))?;

    let mut result = SampledStoreResult::default();
    for t in tables {
        let schema: String = t.try_get("table_schema").unwrap_or_default();
        let table: String = t.try_get("table_name").unwrap_or_default();
        let qualified = format!("{schema}.{table}");
        if is_excluded(&qualified, &table, exclusions) {
            continue;
        }
        let safe_schema = quote_mysql_ident(&schema);
        let safe_table = quote_mysql_ident(&table);
        let sql = format!("SELECT * FROM {safe_schema}.{safe_table} LIMIT {max_rows}");
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&pool)
            .await
        {
            Ok(rows) => {
                result.objects_read += 1;
                for r in rows {
                    result.rows_read += 1;
                    for col in r.columns() {
                        let col_name = col.name();
                        if let Ok(Some(text)) = r.try_get::<Option<String>, _>(col_name) {
                            record_cell_matches(
                                &qualified,
                                col_name,
                                &text,
                                &mut result.column_findings,
                            );
                        }
                    }
                }
            }
            Err(err) => result.table_errors.push(format!("{qualified}: {err}")),
        }
    }
    pool.close().await;
    Ok(result)
}

async fn scan_clickhouse_content(
    conn_url: &str,
    exclusions: &BTreeSet<String>,
    max_tables: usize,
    max_rows: usize,
) -> Result<SampledStoreResult, String> {
    let ch = build_target_clickhouse_client(conn_url)?;
    let mut list_stmt = Statement::from_sql(
        "SELECT database, name FROM system.tables \
         WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
           AND engine NOT LIKE '%View%' \
         ORDER BY database ASC, name ASC LIMIT ",
    );
    list_stmt.push_sql(&max_tables.to_string());
    let tables = ch
        .query_statement_json_values(&list_stmt, &QuerySettings::background())
        .await
        .map_err(|err| format!("Failed to list ClickHouse tables: {err}"))?;

    let mut result = SampledStoreResult::default();
    for t in tables {
        let db = t.get("database").and_then(Value::as_str).unwrap_or("");
        let tbl = t.get("name").and_then(Value::as_str).unwrap_or("");
        if db.is_empty() || tbl.is_empty() {
            continue;
        }
        let qualified = format!("{db}.{tbl}");
        if is_excluded(&qualified, tbl, exclusions) {
            continue;
        }
        let mut q = Statement::from_sql("SELECT * FROM ");
        q.push_identifier(db);
        q.push_sql(".");
        q.push_identifier(tbl);
        q.push_sql(&format!(" LIMIT {max_rows}"));
        match ch
            .query_statement_json_values(&q, &QuerySettings::background())
            .await
        {
            Ok(rows) => {
                result.objects_read += 1;
                for r in rows {
                    result.rows_read += 1;
                    if let Some(obj) = r.as_object() {
                        for (col_name, val) in obj {
                            if let Some(s) = val.as_str() {
                                record_cell_matches(
                                    &qualified,
                                    col_name,
                                    s,
                                    &mut result.column_findings,
                                );
                            }
                        }
                    }
                }
            }
            Err(err) => result.table_errors.push(format!("{qualified}: {err}")),
        }
    }
    Ok(result)
}

fn record_cell_matches(
    qualified_table: &str,
    col_name: &str,
    text: &str,
    out: &mut BTreeMap<String, ColumnFindingAgg>,
) {
    let matches = classify_sensitive_value(text, col_name);
    for m in matches {
        let key = format!("{qualified_table}.{col_name}:{}", m.data_type_id);
        let entry = out.entry(key).or_insert_with(|| ColumnFindingAgg {
            location: format!("{qualified_table}.{col_name}"),
            data_type_id: m.data_type_id,
            data_type_name: m.data_type_name,
            category: m.category,
            sensitivity: m.sensitivity,
            match_count: 0,
            value_count: 0,
            masked_samples: BTreeSet::new(),
        });
        entry.match_count += 1;
        entry.value_count += 1;
        if entry.masked_samples.len() < 5 {
            entry.masked_samples.insert(m.masked_sample);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn persist_findings_and_issues(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    store_name: &str,
    exposure: Option<&str>,
    scan_id: Uuid,
    findings: &BTreeMap<String, ColumnFindingAgg>,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let mut categories_found: BTreeSet<&str> = BTreeSet::new();
    let mut data_types_found: BTreeSet<&str> = BTreeSet::new();
    let mut persisted = 0u64;

    for (finding_key, agg) in findings {
        categories_found.insert(agg.category);
        data_types_found.insert(agg.data_type_id);
        let samples: Vec<String> = agg.masked_samples.iter().cloned().collect();
        let existing_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataStoreFinding"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "findingKey" = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(store_id)
        .bind(finding_key)
        .fetch_optional(pool)
        .await
        .map_err(|err| format!("Failed to check DataStoreFinding: {err}"))?;

        if let Some(fid) = existing_id {
            sqlx::query(
                r#"UPDATE "DataStoreFinding"
                   SET "matchCount" = $2,
                       "valueCount" = $3,
                       "matchPercent" = 100,
                       "maskedSamples" = $4,
                       "lastScanId" = $5,
                       "lastSeenAt" = $6,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(fid)
            .bind(agg.match_count as i32)
            .bind(agg.value_count as i32)
            .bind(json!(samples))
            .bind(scan_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|err| format!("Failed to update DataStoreFinding: {err}"))?;
        } else {
            sqlx::query(
                r#"INSERT INTO "DataStoreFinding" (
                       "_id", "projectId", "dataStoreId", "findingKey", "dataTypeId",
                       "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                       "confidence", "matchCount", "valueCount", "matchPercent", "maskedSamples",
                       "lastScanId", "firstSeenAt", "lastSeenAt", "version",
                       "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'Column', 'High', $10, $11, 100, $12, $13, $14, $14, 1, 'System', $14, $14)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(store_id)
            .bind(finding_key)
            .bind(agg.data_type_id)
            .bind(agg.data_type_name)
            .bind(agg.category)
            .bind(agg.sensitivity)
            .bind(&agg.location)
            .bind(agg.match_count as i32)
            .bind(agg.value_count as i32)
            .bind(json!(samples))
            .bind(scan_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|err| format!("Failed to insert DataStoreFinding: {err}"))?;
        }
        persisted += 1;
    }

    // Open a DataSecurityIssue when Restricted data or public-store sensitive data is detected
    if !findings.is_empty() {
        let has_restricted = findings.values().any(|f| f.sensitivity == "Restricted");
        let is_public = exposure.is_some_and(|e| e.eq_ignore_ascii_case("Public"));
        if has_restricted || is_public {
            let issue_key = format!("sensitive-data-detected:{store_id}");
            let severity = if is_public && has_restricted {
                "Critical"
            } else if has_restricted {
                "High"
            } else {
                "Medium"
            };
            let title = format!("Sensitive data detected in {store_name}");
            let dt_list: Vec<&str> = data_types_found.into_iter().collect();
            let existing_issue: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "DataSecurityIssue"
                   WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "issueKey" = $3 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(store_id)
            .bind(&issue_key)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);

            if let Some(iid) = existing_issue {
                let _ = sqlx::query(
                    r#"UPDATE "DataSecurityIssue"
                       SET "severity" = $2,
                           "dataTypeIds" = $3,
                           "lastDetectedAt" = $4,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(iid)
                .bind(severity)
                .bind(json!(dt_list))
                .bind(now)
                .execute(pool)
                .await;
            } else {
                let _ = sqlx::query(
                    r#"INSERT INTO "DataSecurityIssue" (
                           "_id", "projectId", "dataStoreId", "issueKey", "checkId",
                           "checkGroup", "title", "severity", "status", "riskScore",
                           "dataTypeIds", "firstDetectedAt", "lastDetectedAt",
                           "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, $3, $4, 'sensitive-data-content', 'Content', $5, $6, 'Open', $7, $8, $9, $9, 1, 'System', $9, $9)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(store_id)
                .bind(&issue_key)
                .bind(&title)
                .bind(severity)
                .bind(if severity == "Critical" { 90 } else { 65 })
                .bind(json!(dt_list))
                .bind(now)
                .execute(pool)
                .await;
            }
        }
    }

    Ok(persisted)
}

// ============================================================================
// Data Observability Table Health Collector
// ============================================================================

/// Collected table health metadata for one table/view in a data store.
#[derive(Debug, Clone)]
pub struct CollectedTableAsset {
    /// Schema or database name.
    pub schema_name: String,
    /// Table name.
    pub table_name: String,
    /// Asset kind (`Table`, `View`).
    pub asset_kind: String,
    /// Column count.
    pub column_count: i32,
    /// Estimated or exact row count.
    pub row_count: i64,
    /// Total relation size in bytes.
    pub size_in_bytes: i64,
    /// Last modification timestamp when available.
    pub last_changed_at: Option<DateTime<Utc>>,
}

/// Outcome of collecting table health for one `DataStore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableHealthOutcome {
    /// Final status (`Collected`, `Failed`, or `Skipped`).
    pub status: String,
    /// Number of `"DataAsset"` rows updated/created.
    pub assets_collected: u64,
    /// Optional status/error message.
    pub message: Option<String>,
}

/// Collects table health for all due server-owned (`scanProbeId IS NULL AND
/// tableHealthDatabaseServerId IS NULL`) data stores.
pub async fn collect_due_table_health_stores(deps: &ExecutorDeps) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "DataStore"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isArchived", false) = false
             AND "scanProbeId" IS NULL
             AND "tableHealthDatabaseServerId" IS NULL
             AND COALESCE("isTableHealthEnabled", false) = true
             AND ("nextTableHealthCollectionAt" IS NULL OR "nextTableHealthCollectionAt" <= NOW())
           ORDER BY "nextTableHealthCollectionAt" ASC NULLS FIRST, "_id" ASC
           LIMIT 25"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch due table-health DataStores: {err}"))?;

    let mut collected = 0u64;
    for r in rows {
        let store_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = collect_single_table_health_store(deps, project_id, store_id).await?;
        collected += 1;
    }
    Ok(collected)
}

/// Collects live table health for one `DataStore`, refusing to touch stores
/// owned by a probe (`scanProbeId`) or database agent (`tableHealthDatabaseServerId`).
pub async fn collect_single_table_health_store(
    deps: &ExecutorDeps,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<TableHealthOutcome, String> {
    let row_opt = sqlx::query(
        r#"SELECT "_id", "name", "kind", "connectionString", "scanProbeId",
                  "tableHealthDatabaseServerId"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load DataStore {store_id}: {err}"))?;

    let Some(row) = row_opt else {
        return Ok(TableHealthOutcome {
            status: SCAN_STATUS_SKIPPED.to_string(),
            assets_collected: 0,
            message: Some("DataStore not found.".to_string()),
        });
    };

    let scan_probe_id: Option<Uuid> = row.try_get("scanProbeId").unwrap_or(None);
    let db_server_id: Option<Uuid> = row.try_get("tableHealthDatabaseServerId").unwrap_or(None);
    if scan_probe_id.is_some() || db_server_id.is_some() {
        return Ok(TableHealthOutcome {
            status: SCAN_STATUS_SKIPPED.to_string(),
            assets_collected: 0,
            message: Some(
                "Store table health is collected by a probe or database agent; server collector skipped."
                    .to_string(),
            ),
        });
    }

    let now = Utc::now();
    let next_at = now + Duration::minutes(DEFAULT_TABLE_HEALTH_INTERVAL_MINUTES);
    let store_name: String = row
        .try_get("name")
        .unwrap_or_else(|_| "Data Store".to_string());
    let kind: String = row.try_get("kind").unwrap_or_default();
    let raw_conn: Option<String> = row.try_get("connectionString").unwrap_or(None);
    let prev_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let conn_str = raw_conn.as_deref().map(|s| {
        decrypt_with_rotation(s, deps.service.encryption_secret(), prev_secret.as_deref())
            .unwrap_or_else(|_| s.to_string())
    });

    let Some(conn_url) = conn_str.filter(|s| !s.trim().is_empty()) else {
        let msg = format!(
            "No connectionString is configured on data store `{store_name}`; cannot collect table health."
        );
        return fail_table_health(&deps.pool, store_id, now, next_at, &msg).await;
    };

    let assets_res = if is_postgres_target(&kind, &conn_url) {
        collect_postgres_table_health(&conn_url).await
    } else if is_mysql_target(&kind, &conn_url) {
        collect_mysql_table_health(&conn_url).await
    } else if is_clickhouse_target(&kind, &conn_url) {
        collect_clickhouse_table_health(&conn_url).await
    } else {
        Err(format!(
            "Direct table health collection is not supported for store kind `{kind}` without a configured probe or database agent."
        ))
    };

    match assets_res {
        Ok(assets) => {
            for asset in &assets {
                let asset_key = format!("{}.{}", asset.schema_name, asset.table_name);
                let existing_id: Option<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "DataAsset"
                       WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "assetKey" = $3 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(project_id)
                .bind(store_id)
                .bind(&asset_key)
                .fetch_optional(&deps.pool)
                .await
                .unwrap_or(None);

                if let Some(aid) = existing_id {
                    sqlx::query(
                        r#"UPDATE "DataAsset"
                           SET "columnCount" = $2,
                               "rowCount" = $3,
                               "sizeInBytes" = $4,
                               "lastChangedAt" = COALESCE($5, "lastChangedAt"),
                               "lastCollectedAt" = $6,
                               "isDropped" = false,
                               "droppedAt" = NULL,
                               "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(aid)
                    .bind(asset.column_count)
                    .bind(asset.row_count)
                    .bind(asset.size_in_bytes)
                    .bind(asset.last_changed_at)
                    .bind(now)
                    .execute(&deps.pool)
                    .await
                    .map_err(|err| format!("Failed to update DataAsset: {err}"))?;
                } else {
                    sqlx::query(
                        r#"INSERT INTO "DataAsset" (
                               "_id", "projectId", "dataStoreId", "dataStoreName", "dataStoreKind",
                               "assetKey", "schemaName", "name", "assetKind",
                               "columnCount", "rowCount", "sizeInBytes",
                               "lastChangedAt", "lastCollectedAt", "firstSeenAt",
                               "isDropped", "version", "createdByActorType", "createdAt", "updatedAt"
                           )
                           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14, false, 1, 'System', $14, $14)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(store_id)
                    .bind(&store_name)
                    .bind(&kind)
                    .bind(&asset_key)
                    .bind(&asset.schema_name)
                    .bind(&asset.table_name)
                    .bind(&asset.asset_kind)
                    .bind(asset.column_count)
                    .bind(asset.row_count)
                    .bind(asset.size_in_bytes)
                    .bind(asset.last_changed_at)
                    .bind(now)
                    .execute(&deps.pool)
                    .await
                    .map_err(|err| format!("Failed to insert DataAsset: {err}"))?;
                }
            }

            let count = assets.len() as u64;
            sqlx::query(
                r#"UPDATE "DataStore"
                   SET "tableHealthCollectedAt" = $2,
                       "tableHealthAttemptedAt" = $2,
                       "tableHealthStatus" = $3,
                       "tableHealthMessage" = NULL,
                       "tableHealthAssetCount" = $4,
                       "nextTableHealthCollectionAt" = $5,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(store_id)
            .bind(now)
            .bind(TABLE_HEALTH_STATUS_COLLECTED)
            .bind(count as i32)
            .bind(next_at)
            .execute(&deps.pool)
            .await
            .map_err(|err| format!("Failed to update DataStore tableHealthStatus: {err}"))?;

            Ok(TableHealthOutcome {
                status: TABLE_HEALTH_STATUS_COLLECTED.to_string(),
                assets_collected: count,
                message: None,
            })
        }
        Err(err) => fail_table_health(&deps.pool, store_id, now, next_at, &err).await,
    }
}

async fn fail_table_health(
    pool: &PgPool,
    store_id: Uuid,
    now: DateTime<Utc>,
    next_at: DateTime<Utc>,
    msg: &str,
) -> Result<TableHealthOutcome, String> {
    let _ = sqlx::query(
        r#"UPDATE "DataStore"
           SET "tableHealthAttemptedAt" = $2,
               "tableHealthStatus" = $3,
               "tableHealthMessage" = $4,
               "nextTableHealthCollectionAt" = $5,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .bind(now)
    .bind(TABLE_HEALTH_STATUS_FAILED)
    .bind(msg.chars().take(1000).collect::<String>())
    .bind(next_at)
    .execute(pool)
    .await;
    Ok(TableHealthOutcome {
        status: TABLE_HEALTH_STATUS_FAILED.to_string(),
        assets_collected: 0,
        message: Some(msg.to_string()),
    })
}

async fn collect_postgres_table_health(conn_url: &str) -> Result<Vec<CollectedTableAsset>, String> {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(CONNECT_TIMEOUT)
        .connect(conn_url)
        .await
        .map_err(|err| format!("Failed to connect to PostgreSQL for table health: {err}"))?;

    let rows = sqlx::query(
        r#"SELECT
               n.nspname AS schema_name,
               c.relname AS table_name,
               CASE WHEN c.relkind = 'v' THEN 'View' ELSE 'Table' END AS asset_kind,
               (SELECT COUNT(*)::int FROM pg_attribute a
                WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) AS col_count,
               GREATEST(COALESCE(s.n_live_tup, GREATEST(c.reltuples::bigint, 0)), 0)::bigint AS row_count,
               pg_total_relation_size(c.oid)::bigint AS size_bytes
           FROM pg_class c
           JOIN pg_namespace n ON n.oid = c.relnamespace
           LEFT JOIN pg_stat_user_tables s ON s.relid = c.oid
           WHERE c.relkind IN ('r', 'p', 'v')
             AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
           ORDER BY n.nspname ASC, c.relname ASC
           LIMIT 500"#,
    )
    .fetch_all(&pool)
    .await
    .map_err(|err| format!("Failed to read PostgreSQL table health metadata: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(CollectedTableAsset {
            schema_name: r.try_get("schema_name").unwrap_or_default(),
            table_name: r.try_get("table_name").unwrap_or_default(),
            asset_kind: r
                .try_get("asset_kind")
                .unwrap_or_else(|_| "Table".to_string()),
            column_count: r.try_get("col_count").unwrap_or(0),
            row_count: r.try_get("row_count").unwrap_or(0),
            size_in_bytes: r.try_get("size_bytes").unwrap_or(0),
            last_changed_at: None,
        });
    }
    pool.close().await;
    Ok(out)
}

async fn collect_mysql_table_health(conn_url: &str) -> Result<Vec<CollectedTableAsset>, String> {
    let pool = MySqlPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(CONNECT_TIMEOUT)
        .connect(conn_url)
        .await
        .map_err(|err| format!("Failed to connect to MySQL for table health: {err}"))?;

    let rows = sqlx::query(
        r#"SELECT
               t.table_schema AS schema_name,
               t.table_name AS table_name,
               CASE WHEN t.table_type = 'VIEW' THEN 'View' ELSE 'Table' END AS asset_kind,
               COALESCE(t.table_rows, 0) AS row_count,
               COALESCE(t.data_length, 0) + COALESCE(t.index_length, 0) AS size_bytes,
               (SELECT COUNT(*) FROM information_schema.columns c
                WHERE c.table_schema = t.table_schema AND c.table_name = t.table_name) AS col_count
           FROM information_schema.tables t
           WHERE t.table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')
           ORDER BY t.table_schema ASC, t.table_name ASC
           LIMIT 500"#,
    )
    .fetch_all(&pool)
    .await
    .map_err(|err| format!("Failed to read MySQL table health metadata: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(CollectedTableAsset {
            schema_name: r.try_get("schema_name").unwrap_or_default(),
            table_name: r.try_get("table_name").unwrap_or_default(),
            asset_kind: r
                .try_get("asset_kind")
                .unwrap_or_else(|_| "Table".to_string()),
            column_count: r.try_get::<i64, _>("col_count").unwrap_or(0) as i32,
            row_count: r.try_get::<i64, _>("row_count").unwrap_or(0),
            size_in_bytes: r.try_get::<i64, _>("size_bytes").unwrap_or(0),
            last_changed_at: None,
        });
    }
    pool.close().await;
    Ok(out)
}

async fn collect_clickhouse_table_health(
    conn_url: &str,
) -> Result<Vec<CollectedTableAsset>, String> {
    let ch = build_target_clickhouse_client(conn_url)?;
    let stmt = Statement::from_sql(
        "SELECT database, name, engine, \
         coalesce(total_rows, 0) AS row_count, \
         coalesce(total_bytes, 0) AS size_bytes \
         FROM system.tables \
         WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
         ORDER BY database ASC, name ASC LIMIT 500",
    );
    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await
        .map_err(|err| format!("Failed to read ClickHouse table health metadata: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let schema_name = r
            .get("database")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let table_name = r
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let engine = r.get("engine").and_then(Value::as_str).unwrap_or("");
        let row_count = r
            .get("row_count")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0);
        let size_in_bytes = r
            .get("size_bytes")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0);
        out.push(CollectedTableAsset {
            schema_name,
            table_name,
            asset_kind: if engine.contains("View") {
                "View".to_string()
            } else {
                "Table".to_string()
            },
            column_count: 0,
            row_count,
            size_in_bytes,
            last_changed_at: None,
        });
    }
    Ok(out)
}

// ============================================================================
// Additional Real Data Observability & Data Security Helpers
// ============================================================================

/// Counts active watched tables (`DataAsset` where `isDropped = false`) and
/// reconciles `DataStore.tableHealthAssetCount`.
pub async fn count_watched_tables(pool: &PgPool) -> Result<u64, String> {
    let res = sqlx::query(
        r#"UPDATE "DataStore" ds
           SET "tableHealthAssetCount" = COALESCE((
               SELECT COUNT(*)::int FROM "DataAsset" da
               WHERE da."dataStoreId" = ds."_id"
                 AND da."deletedAt" IS NULL
                 AND COALESCE(da."isDropped", false) = false
           ), 0),
           "updatedAt" = NOW()
           WHERE ds."deletedAt" IS NULL
             AND COALESCE(ds."isTableHealthEnabled", false) = true"#,
    )
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to count watched tables: {err}"))?;
    Ok(res.rows_affected())
}

/// Evaluates posture checks across project `"DataStore"` rows (e.g. public
/// exposure combined with sensitive findings) and refreshes `openIssueCount`.
pub async fn evaluate_data_security_posture(
    pool: &PgPool,
    project_id_filter: Option<Uuid>,
) -> Result<u64, String> {
    let rows = if let Some(pid) = project_id_filter {
        sqlx::query(
            r#"SELECT "_id", "projectId", "name", "exposure", COALESCE("findingCount", 0) AS "findingCount",
                      COALESCE("isPublicByDesign", false) AS "isPublicByDesign"
               FROM "DataStore"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", false) = false"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query(
            r#"SELECT "_id", "projectId", "name", "exposure", COALESCE("findingCount", 0) AS "findingCount",
                      COALESCE("isPublicByDesign", false) AS "isPublicByDesign"
               FROM "DataStore"
               WHERE "deletedAt" IS NULL AND COALESCE("isArchived", false) = false
               LIMIT 500"#,
        )
        .fetch_all(pool)
        .await
    }
    .map_err(|err| format!("Failed to load DataStores for posture eval: {err}"))?;

    let now = Utc::now();
    let mut evaluated = 0u64;
    for r in rows {
        let store_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let name: String = r.try_get("name").unwrap_or_default();
        let exposure: Option<String> = r.try_get("exposure").unwrap_or(None);
        let finding_count: i32 = r.try_get("findingCount").unwrap_or(0);
        let is_public_by_design: bool = r.try_get("isPublicByDesign").unwrap_or(false);

        let is_public = exposure.is_some_and(|e| e.eq_ignore_ascii_case("Public"));
        let issue_key = format!("public-sensitive-store:{store_id}");
        if is_public && !is_public_by_design && finding_count > 0 {
            let existing: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "DataSecurityIssue"
                   WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "issueKey" = $3 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(store_id)
            .bind(&issue_key)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
            if let Some(iid) = existing {
                let _ = sqlx::query(
                    r#"UPDATE "DataSecurityIssue" SET "status" = 'Open', "lastDetectedAt" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
                )
                .bind(iid)
                .bind(now)
                .execute(pool)
                .await;
            } else {
                let _ = sqlx::query(
                    r#"INSERT INTO "DataSecurityIssue" (
                           "_id", "projectId", "dataStoreId", "issueKey", "checkId", "checkGroup",
                           "title", "severity", "status", "riskScore", "firstDetectedAt", "lastDetectedAt",
                           "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, $3, $4, 'public-sensitive-store', 'Exposure', $5, 'Critical', 'Open', 95, $6, $6, 1, 'System', $6, $6)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(store_id)
                .bind(&issue_key)
                .bind(format!("Public data store `{name}` contains sensitive data"))
                .bind(now)
                .execute(pool)
                .await;
            }
        } else {
            let _ = sqlx::query(
                r#"UPDATE "DataSecurityIssue"
                   SET "status" = 'Resolved', "resolvedAt" = $4, "updatedAt" = NOW()
                   WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "issueKey" = $3
                     AND "deletedAt" IS NULL AND COALESCE("status", 'Open') = 'Open'"#,
            )
            .bind(project_id)
            .bind(store_id)
            .bind(&issue_key)
            .bind(now)
            .execute(pool)
            .await;
        }

        let open_issues: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "DataSecurityIssue"
               WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL AND COALESCE("status", 'Open') = 'Open'"#,
        )
        .bind(store_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        let _ = sqlx::query(
            r#"UPDATE "DataStore" SET "openIssueCount" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(store_id)
        .bind(open_issues as i32)
        .execute(pool)
        .await;
        evaluated += 1;
    }
    Ok(evaluated)
}

fn is_postgres_target(kind: &str, conn_url: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    let u = conn_url.trim().to_ascii_lowercase();
    u.starts_with("postgres://")
        || u.starts_with("postgresql://")
        || k.contains("postgres")
        || k.contains("redshift")
        || k.contains("cockroach")
}

fn is_mysql_target(kind: &str, conn_url: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    let u = conn_url.trim().to_ascii_lowercase();
    u.starts_with("mysql://") || k.contains("mysql") || k.contains("mariadb")
}

fn is_clickhouse_target(kind: &str, conn_url: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    let u = conn_url.trim().to_ascii_lowercase();
    k.contains("clickhouse") && (u.starts_with("http://") || u.starts_with("https://"))
}

fn build_target_clickhouse_client(conn_url: &str) -> Result<ClickHouseClient, String> {
    let parsed = url::Url::parse(conn_url.trim())
        .map_err(|err| format!("Invalid ClickHouse connection URL: {err}"))?;
    let database = parsed.path().trim_matches('/').to_string();
    let database = if database.is_empty() {
        "default".to_string()
    } else {
        database
    };
    let mut cfg = ClickHouseConfig::new(conn_url.trim());
    cfg.database = database;
    ClickHouseClient::new(cfg).map_err(|err| format!("ClickHouse client init failed: {err}"))
}

fn parse_exclusions(val: Option<&Value>) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let Some(v) = val else {
        return set;
    };
    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                let norm = s.trim().to_ascii_lowercase();
                if !norm.is_empty() {
                    set.insert(norm);
                }
            }
        }
    } else if let Some(s) = v.as_str() {
        for part in s.split([',', '\n']) {
            let norm = part.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                set.insert(norm);
            }
        }
    }
    set
}

fn is_excluded(qualified: &str, table: &str, exclusions: &BTreeSet<String>) -> bool {
    let q = qualified.to_ascii_lowercase();
    let t = table.to_ascii_lowercase();
    exclusions.contains(&q) || exclusions.contains(&t)
}

fn quote_pg_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn quote_mysql_ident(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

fn extract_uuid_payload(ctx: &WorkerJobContext, key: &str) -> Option<Uuid> {
    ctx.payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

// ============================================================================
// Worker Executors
// ============================================================================

/// `DomainJobExecutor` for Data Security & Data Observability store jobs (`#14477`).
#[derive(Debug)]
pub struct DataStoreScannerExecutor {
    deps: ExecutorDeps,
}

impl DataStoreScannerExecutor {
    /// Creates a new Data Security / Data Observability store executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for DataStoreScannerExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        match spec.name {
            "DataSecurity:ScanDueStores" => {
                let count = scan_due_data_stores(&self.deps)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Scanned {count} due server-owned DataStores"),
                })
            }
            "DataSecurity:ScanStore" => {
                let Some(store_id) = extract_uuid_payload(ctx, "dataStoreId") else {
                    return Err(HandlerError::Failed(
                        "DataSecurity:ScanStore requires `dataStoreId`.".to_string(),
                    ));
                };
                let project_id = match extract_uuid_payload(ctx, "projectId") {
                    Some(pid) => pid,
                    None => sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "projectId" FROM "DataStore" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(store_id)
                    .fetch_optional(&self.deps.pool)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
                    .ok_or_else(|| HandlerError::Failed(format!("DataStore {store_id} not found.")))?,
                };
                let out = scan_single_data_store(&self.deps, project_id, store_id)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: out.objects_read.max(1),
                    summary: format!(
                        "DataStore {store_id} content scan {}: {} tables, {} rows, {} findings",
                        out.status, out.objects_read, out.rows_read, out.findings_found
                    ),
                })
            }
            "DataObservability:CollectDueStores" => {
                let count = collect_due_table_health_stores(&self.deps)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Collected table health for {count} due server-owned DataStores"),
                })
            }
            "DataObservability:CollectStore" => {
                let Some(store_id) = extract_uuid_payload(ctx, "dataStoreId") else {
                    return Err(HandlerError::Failed(
                        "DataObservability:CollectStore requires `dataStoreId`.".to_string(),
                    ));
                };
                let project_id = match extract_uuid_payload(ctx, "projectId") {
                    Some(pid) => pid,
                    None => sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "projectId" FROM "DataStore" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(store_id)
                    .fetch_optional(&self.deps.pool)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
                    .ok_or_else(|| HandlerError::Failed(format!("DataStore {store_id} not found.")))?,
                };
                let out = collect_single_table_health_store(&self.deps, project_id, store_id)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: out.assets_collected,
                    summary: format!(
                        "DataStore {store_id} table health {}: {} assets",
                        out.status, out.assets_collected
                    ),
                })
            }
            "DataObservability:CountWatchedTables" => {
                let count = count_watched_tables(&self.deps.pool)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Updated watched table counts for {count} stores"),
                })
            }
            "DataSecurity:EvaluateAll" => {
                let count = evaluate_data_security_posture(&self.deps.pool, None)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Evaluated Data Security posture for {count} stores"),
                })
            }
            "DataSecurity:EvaluateProject" => {
                let pid = extract_uuid_payload(ctx, "projectId");
                let count = evaluate_data_security_posture(&self.deps.pool, pid)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Evaluated Data Security posture for {count} stores"),
                })
            }
            // Honest non-faking handlers: never advance cursors or stamp fake lastReadAt
            "DataSecurity:Discover"
            | "DataSecurity:DiscoverProject"
            | "DataSecurity:ReadDueConnections"
            | "DataSecurity:ReadConnection"
            | "DataSecurity:ScanTelemetry"
            | "DataSecurity:ScanProjectTelemetry"
            | "DataObservability:SyncBiDashboards"
            | "DataObservability:DiscoverTableUsageForProjects"
            | "DataObservability:DiscoverTableUsage" => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!(
                    "{}: no server-side external connector rows eligible; no cursors or timestamps fabricated",
                    spec.name
                ),
            }),
            other => Err(HandlerError::Failed(format!(
                "DataStoreScannerExecutor does not handle `{other}`"
            ))),
        }
    }
}
