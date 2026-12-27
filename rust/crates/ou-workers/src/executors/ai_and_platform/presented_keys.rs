//! At-rest encryption and lookup-hash repair for presented keys (`PresentedKeys:ProtectAtRest`).

use super::*;
use ou_runtime::job_failures::one_failed;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PresentedKeyProtection {
    Encrypt,
    Hash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PresentedKeyNormalize {
    ObjectId,
    Plain,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PresentedKeyTarget {
    pub(super) table: &'static str,
    column: &'static str,
    protection: PresentedKeyProtection,
    lookup_hash_column: Option<&'static str>,
    normalize: PresentedKeyNormalize,
}

/// Every presented-key column protected at rest, in Node `PresentedKeysInPlace.getTargets()` order.
pub(super) const PRESENTED_KEY_TARGETS: [PresentedKeyTarget; 16] = [
    PresentedKeyTarget {
        table: "Probe",
        column: "key",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "Runner",
        column: "key",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "AIAgent",
        column: "key",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "TelemetryIngestionKey",
        column: "secretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("secretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "IoTDeviceCredential",
        column: "secretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        column: "serverMonitorSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("serverMonitorSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        column: "incomingRequestSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("incomingRequestSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        column: "incomingEmailSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("incomingEmailSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Workflow",
        column: "webhookSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("webhookSecretKeyHash"),
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "Workflow",
        column: "incomingEmailSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("incomingEmailSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Runbook",
        column: "webhookSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "StatusPage",
        column: "embeddedOverallStatusToken",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "DataProduct",
        column: "badgeToken",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "StatusPageSubscriber",
        column: "unsubscribeToken",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "ProjectSCIM",
        column: "bearerToken",
        protection: PresentedKeyProtection::Hash,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "StatusPageSCIM",
        column: "bearerToken",
        protection: PresentedKeyProtection::Hash,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
];

pub(super) fn normalize_presented_key(value: &str, mode: PresentedKeyNormalize) -> Option<String> {
    match mode {
        PresentedKeyNormalize::ObjectId => {
            let trimmed = value.trim().to_ascii_lowercase();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        PresentedKeyNormalize::Plain => (!value.is_empty()).then(|| value.to_string()),
    }
}

pub(super) fn stored_as_written_sql(target: PresentedKeyTarget) -> String {
    let col = target.column;
    let is_protected = match target.protection {
        PresentedKeyProtection::Encrypt => format!(r#""{col}" LIKE '{ENCRYPTED_VALUE_PREFIX}%'"#),
        PresentedKeyProtection::Hash => format!(r#""{col}" ~ '{STORED_HASH_SQL_PATTERN}'"#),
    };
    format!(r#""{col}" IS NOT NULL AND "{col}" <> '' AND NOT ({is_protected})"#)
}

pub(super) async fn has_data_migration_marker(
    pool: &sqlx::PgPool,
    marker: &str,
) -> Result<bool, HandlerError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $1 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(marker)
    .fetch_one(pool)
    .await
    .map_err(failed)
}

pub(super) async fn record_data_migration_marker(
    pool: &sqlx::PgPool,
    marker: &str,
) -> Result<(), HandlerError> {
    sqlx::query(
        r#"INSERT INTO "DataMigrations"
           ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt",
               "createdByActorType")
           SELECT $1, NOW(), NOW(), 1, $2::text, TRUE, NOW(), 'System'
           WHERE NOT EXISTS (
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $2 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(marker)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(())
}

/// Encrypts or hashes all plaintext rows of `target` in place (including soft-deleted rows),
/// writing the `ENCRYPTION_SECRET`-keyed lookup hash alongside any target with `lookup_hash_column`.
/// Returns `(rows_written, had_errors, cut_short)`.
pub(super) async fn protect_target_in_place(
    pool: &sqlx::PgPool,
    target: PresentedKeyTarget,
    secret: &str,
    deadline: &JobDeadline,
) -> (u64, bool, bool) {
    let table = target.table;
    let col = target.column;
    let cond = stored_as_written_sql(target);
    let mut written = 0u64;
    let mut had_errors = false;
    let mut after_id: Option<Uuid> = None;

    loop {
        if deadline.has_passed() {
            return (written, had_errors, true);
        }
        let rows_res = match after_id {
            None => {
                let sql = format!(
                    r#"SELECT "_id", "{col}" FROM "{table}" WHERE {cond} ORDER BY "_id" ASC LIMIT $1"#
                );
                sqlx::query_as::<_, (Uuid, String)>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(BATCH_LIMIT)
                    .fetch_all(pool)
                    .await
            }
            Some(last_id) => {
                let sql = format!(
                    r#"SELECT "_id", "{col}" FROM "{table}" WHERE {cond} AND "_id" > $1 ORDER BY "_id" ASC LIMIT $2"#
                );
                sqlx::query_as::<_, (Uuid, String)>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(last_id)
                    .bind(BATCH_LIMIT)
                    .fetch_all(pool)
                    .await
            }
        };

        let rows = match rows_res {
            Ok(r) => r,
            Err(err) => {
                tracing::error!(
                    table,
                    column = col,
                    error = %err,
                    "PresentedKeys:ProtectAtRest failed to read plaintext key page"
                );
                one_failed("keys", &err);
                return (written, true, false);
            }
        };

        let page_len = i64::try_from(rows.len()).unwrap_or(0);
        let mut last_seen_id = after_id;
        for (id, raw_key) in rows {
            last_seen_id = Some(id);
            if raw_key.is_empty() {
                continue;
            }
            let digest = sha256_hex(&raw_key);
            let protected_value = match target.protection {
                PresentedKeyProtection::Encrypt => encrypt(&raw_key, secret),
                PresentedKeyProtection::Hash => {
                    format!("{STORED_HASH_PREFIX}{}", legacy_hash_bare(&raw_key, secret))
                }
            };
            let lookup_hash = target.lookup_hash_column.and_then(|_| {
                normalize_presented_key(&raw_key, target.normalize)
                    .map(|norm| legacy_hash_bare(&norm, secret))
            });

            let update_res = match (target.lookup_hash_column, lookup_hash) {
                (Some(hash_col), Some(hash_val)) => {
                    let sql = format!(
                        r#"UPDATE "{table}"
                           SET "{col}" = $1, "{hash_col}" = $2
                           WHERE "_id" = $3
                             AND encode(sha256(convert_to("{col}", 'UTF8')), 'hex') = $4"#
                    );
                    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(&protected_value)
                        .bind(&hash_val)
                        .bind(id)
                        .bind(&digest)
                        .execute(pool)
                        .await
                }
                _ => {
                    let sql = format!(
                        r#"UPDATE "{table}"
                           SET "{col}" = $1
                           WHERE "_id" = $2
                             AND encode(sha256(convert_to("{col}", 'UTF8')), 'hex') = $3"#
                    );
                    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(&protected_value)
                        .bind(id)
                        .bind(&digest)
                        .execute(pool)
                        .await
                }
            };

            match update_res {
                Ok(res) => written = written.saturating_add(res.rows_affected()),
                Err(err) => {
                    had_errors = true;
                    tracing::error!(
                        table,
                        column = col,
                        row_id = %id,
                        error = %err,
                        "PresentedKeys:ProtectAtRest failed to protect presented key row"
                    );
                    one_failed("keys", &err);
                }
            }
        }

        if page_len < BATCH_LIMIT || last_seen_id == after_id {
            break;
        }
        after_id = last_seen_id;
    }

    (written, had_errors, false)
}

pub(super) async fn has_keys_stored_as_written(
    pool: &sqlx::PgPool,
    target: PresentedKeyTarget,
) -> Result<bool, HandlerError> {
    let sql = format!(
        r#"SELECT EXISTS(SELECT 1 FROM "{}" WHERE {})"#,
        target.table,
        stored_as_written_sql(target)
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await
        .map_err(failed)
}

/// Scans all non-empty rows of a lookup-hash target (including already-encrypted and
/// soft-deleted rows), decrypts ciphertext with rotation fallback, computes the expected
/// `ENCRYPTION_SECRET`-keyed `legacy_hash_bare` of the normalized plaintext, and repairs
/// any row whose stored lookup hash is missing or mismatched (including previously poisoned
/// unkeyed SHA-256 hashes of ciphertext).
pub(super) async fn repair_target_lookup_hashes(
    pool: &sqlx::PgPool,
    target: PresentedKeyTarget,
    secret: &str,
    previous_secret: Option<&str>,
    deadline: &JobDeadline,
) -> (u64, bool, bool) {
    let Some(hash_col) = target.lookup_hash_column else {
        return (0, false, false);
    };
    let table = target.table;
    let col = target.column;
    let mut repaired = 0u64;
    let mut had_errors = false;
    let mut after_id: Option<Uuid> = None;

    loop {
        if deadline.has_passed() {
            return (repaired, had_errors, true);
        }
        let rows_res = match after_id {
            None => {
                let sql = format!(
                    r#"SELECT "_id", "{col}", "{hash_col}"
                       FROM "{table}"
                       WHERE "{col}" IS NOT NULL AND "{col}" <> ''
                       ORDER BY "_id" ASC
                       LIMIT $1"#
                );
                sqlx::query_as::<_, (Uuid, String, Option<String>)>(sqlx::AssertSqlSafe(
                    sql.as_str(),
                ))
                .bind(BATCH_LIMIT)
                .fetch_all(pool)
                .await
            }
            Some(last_id) => {
                let sql = format!(
                    r#"SELECT "_id", "{col}", "{hash_col}"
                       FROM "{table}"
                       WHERE "{col}" IS NOT NULL AND "{col}" <> '' AND "_id" > $1
                       ORDER BY "_id" ASC
                       LIMIT $2"#
                );
                sqlx::query_as::<_, (Uuid, String, Option<String>)>(sqlx::AssertSqlSafe(
                    sql.as_str(),
                ))
                .bind(last_id)
                .bind(BATCH_LIMIT)
                .fetch_all(pool)
                .await
            }
        };

        let rows = match rows_res {
            Ok(r) => r,
            Err(err) => {
                tracing::error!(
                    table,
                    column = col,
                    hash_column = hash_col,
                    error = %err,
                    "PresentedKeys:ProtectAtRest failed to read rows for lookup-hash repair"
                );
                one_failed("keys", &err);
                return (repaired, true, false);
            }
        };

        let page_len = i64::try_from(rows.len()).unwrap_or(0);
        let mut last_seen_id = after_id;
        for (id, raw_val, stored_hash) in rows {
            last_seen_id = Some(id);
            let plaintext = if raw_val.starts_with(ENCRYPTED_VALUE_PREFIX) {
                match decrypt_with_rotation(&raw_val, secret, previous_secret) {
                    Ok(plain) => plain,
                    Err(_) => {
                        had_errors = true;
                        tracing::warn!(
                            table,
                            column = col,
                            row_id = %id,
                            "PresentedKeys:ProtectAtRest could not decrypt stored key while verifying lookup hash"
                        );
                        continue;
                    }
                }
            } else {
                raw_val.clone()
            };

            let Some(normalized) = normalize_presented_key(&plaintext, target.normalize) else {
                continue;
            };
            let expected_hash = legacy_hash_bare(&normalized, secret);
            if stored_hash.as_deref() == Some(expected_hash.as_str()) {
                continue;
            }

            let digest = sha256_hex(&raw_val);
            let sql = format!(
                r#"UPDATE "{table}"
                   SET "{hash_col}" = $1
                   WHERE "_id" = $2
                     AND encode(sha256(convert_to("{col}", 'UTF8')), 'hex') = $3"#
            );
            match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(&expected_hash)
                .bind(id)
                .bind(&digest)
                .execute(pool)
                .await
            {
                Ok(res) => repaired = repaired.saturating_add(res.rows_affected()),
                Err(err) => {
                    had_errors = true;
                    tracing::error!(
                        table,
                        column = col,
                        hash_column = hash_col,
                        row_id = %id,
                        error = %err,
                        "PresentedKeys:ProtectAtRest failed to repair lookup hash"
                    );
                    one_failed("keys", &err);
                }
            }
        }

        if page_len < BATCH_LIMIT || last_seen_id == after_id {
            break;
        }
        after_id = last_seen_id;
    }

    (repaired, had_errors, false)
}

/// `PresentedKeys:ProtectAtRest` (`run_on_startup: true`, `#14424`): ports Node's
/// `PresentedKeysInPlace` across all 16 presented-key columns, encrypting plaintext keys
/// with `ENCRYPTION_SECRET`, hashing SCIM bearer tokens as `sha256$<keyed>`, computing
/// `ENCRYPTION_SECRET`-keyed `legacy_hash_bare` lookup hashes on normalized plaintext,
/// repairing missing or previously-poisoned lookup hashes, and recording completion
/// markers in `"DataMigrations"`.
pub(super) async fn protect_presented_keys_at_rest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let secret = deps.env.encryption_secret_or_default();
    let previous_secret = deps.env.previous_encryption_secret();

    let already_protected = has_data_migration_marker(&deps.pool, PROTECTED_AT_REST_MARKER).await?;
    let hashes_repaired =
        has_data_migration_marker(&deps.pool, REPAIR_LOOKUP_HASHES_MARKER).await?;
    if already_protected && hashes_repaired {
        return Ok(0);
    }

    let mut total_written = 0u64;

    if !already_protected {
        let mut protect_done = true;
        for target in PRESENTED_KEY_TARGETS {
            let (written, had_errors, cut_short) =
                protect_target_in_place(&deps.pool, target, &secret, deadline).await;
            total_written = total_written.saturating_add(written);
            if had_errors || cut_short {
                protect_done = false;
            }
            if cut_short {
                break;
            }
        }

        if protect_done && !deadline.has_passed() {
            for target in PRESENTED_KEY_TARGETS {
                if has_keys_stored_as_written(&deps.pool, target).await? {
                    protect_done = false;
                    break;
                }
            }
        }

        if protect_done && !deadline.has_passed() {
            record_data_migration_marker(&deps.pool, PROTECTED_AT_REST_MARKER).await?;
        }
    }

    if !hashes_repaired && !deadline.has_passed() {
        let mut repair_done = true;
        for target in PRESENTED_KEY_TARGETS {
            if target.lookup_hash_column.is_none() {
                continue;
            }
            let (repaired, had_errors, cut_short) = repair_target_lookup_hashes(
                &deps.pool,
                target,
                &secret,
                previous_secret.as_deref(),
                deadline,
            )
            .await;
            total_written = total_written.saturating_add(repaired);
            if had_errors || cut_short {
                repair_done = false;
            }
            if cut_short {
                break;
            }
        }

        if repair_done && !deadline.has_passed() {
            record_data_migration_marker(&deps.pool, REPAIR_LOOKUP_HASHES_MARKER).await?;
        }
    }

    Ok(total_written)
}

pub(super) fn sha256_hex(input: &str) -> String {
    ou_crypto::sha256_hex(input.as_bytes())
}
