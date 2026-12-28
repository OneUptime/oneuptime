//! The keys presented to OneUptime for a monitor, found as Node's
//! `MonitorService.findOneByPresentedKey` finds them: an Incoming Request
//! monitor's URL key (`incomingRequestSecretKey`), a server monitor's agent
//! key (`serverMonitorSecretKey`) and an incoming email monitor's address key
//! (`incomingEmailSecretKey`).
//!
//! Each key is kept encrypted, and found by its lookup hash (the hex SHA-256
//! of `ENCRYPTION_SECRET` and the key, trimmed and lower-cased), under the
//! previous secret too while `ENCRYPTION_SECRET_PREVIOUS` is set; the stored
//! key, decrypted, is then held to the presented one in constant time
//! (`PresentedKey.matches`). Until the installation records that every key is
//! protected at rest (`ProtectPresentedKeysAtRest`), a key still stored as
//! written is found by itself too.

use crate::json::is_uuid;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ou_crypto::{
    decrypt_with_rotation, encrypt, legacy_hash_bare, timing_safe_equal, ENCRYPTED_VALUE_PREFIX,
};
use ou_db_pg::encrypted_json::{encrypted_fields, map_encrypted_texts};
use ou_telemetry::scrub_built_in_patterns::BuiltInFinder;
use ou_telemetry::{canonicalize_ip, scrub_hash_token};
use parking_lot::Mutex;
use serde_json::Value;
use sha2::Sha256;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The `DataMigrations` row recorded once every key stored as written is
/// protected (`PROTECTED_AT_REST_MARKER`).
pub const PROTECTED_AT_REST_MARKER: &str = "ProtectPresentedKeysAtRest";

/// How long a process goes by what it found of the keys' protection at rest
/// (`PROTECTION_CHECK_TTL_MS`).
pub const PROTECTION_CHECK_TTL: Duration = Duration::from_secs(60);

/// `PresentedKeysAtRest.EXECUTED_AT_SQL`.
const EXECUTED_AT_SQL: &str = r#"SELECT MIN("executedAt") AS "executedAt" FROM "DataMigrations" WHERE "name" = $1 AND "executed" = true AND "deletedAt" IS NULL"#;

/// The secrets Node's `DatabaseService` reads encrypted and hashed columns
/// under: `ENCRYPTION_SECRET`, and `ENCRYPTION_SECRET_PREVIOUS` during a
/// rotation.
#[derive(Clone)]
pub struct KeySecrets {
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

/// The secrets are never printed.
impl fmt::Debug for KeySecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeySecrets")
            .field(
                "has_previous_encryption_secret",
                &self.previous_encryption_secret.is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl KeySecrets {
    /// The current secret, and the previous one unless it is empty or the
    /// current one (`RehashOnUse.getPreviousSecret`).
    pub fn new(encryption_secret: impl Into<String>, previous: Option<String>) -> Self {
        let encryption_secret = encryption_secret.into();
        let previous_encryption_secret =
            previous.filter(|previous| !previous.is_empty() && *previous != encryption_secret);
        Self {
            encryption_secret,
            previous_encryption_secret,
        }
    }

    /// An encrypted column's value as Node reads it: decrypted when it is
    /// ciphertext, as written when it is not; `None` when it cannot be
    /// decrypted.
    pub fn reveal(&self, stored: &str) -> Option<String> {
        if !stored.starts_with(ENCRYPTED_VALUE_PREFIX) {
            return Some(stored.to_string());
        }
        decrypt_with_rotation(
            stored,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .ok()
    }

    /// `text` encrypted as such a column is, for [`Self::reveal`] to read again.
    pub(crate) fn conceal(&self, text: &str) -> String {
        encrypt(text, &self.encryption_secret)
    }

    /// A JSON column's value as Node reads it (`EncryptedColumnValue.decrypt`):
    /// the texts `column` of `table` keeps encrypted in it, each read as
    /// [`Self::reveal`] reads one, and empty when it cannot be decrypted -
    /// a ciphertext is nobody's credential. The rest is as it is stored.
    pub fn reveal_json(&self, table: &str, column: &str, stored: &Value) -> Value {
        map_encrypted_texts(stored, encrypted_fields(table, column), &|text| {
            Some(self.reveal(text).unwrap_or_default())
        })
    }

    /// A key's lookup hash under the current secret, and under the previous
    /// one when there is one (`PresentedKey.hash`, `hashUnder`).
    pub fn lookup_hashes(&self, normalized: &str) -> (String, Option<String>) {
        (
            legacy_hash_bare(normalized, &self.encryption_secret),
            self.previous_encryption_secret
                .as_deref()
                .map(|previous| legacy_hash_bare(normalized, previous)),
        )
    }

    /// Whether `stored`, read as Node reads it, is the key `presented`
    /// (`PresentedKey.matches` for an `ObjectID` column), compared in
    /// constant time.
    pub fn holds(&self, presented: &str, stored: Option<&str>) -> bool {
        let presented = normalize_key(presented).unwrap_or_default();
        let stored = stored
            .and_then(|stored| self.reveal(stored))
            .and_then(|revealed| normalize_key(&revealed))
            .unwrap_or_default();
        let is_equal = timing_safe_equal(&presented, &stored);
        !presented.is_empty() && !stored.is_empty() && is_equal
    }

    /// Derives a project's Data Security MinHash fingerprint key from `ENCRYPTION_SECRET`
    /// (`DataSecurityRunner.getFingerprintKey` -> `deriveFingerprintKey`).
    ///
    /// Matches `ou_data_classifier::fingerprint::derive_fingerprint_key` byte-for-byte
    /// without exposing the raw encryption secret.
    pub fn derive_data_security_fingerprint_key(&self, project_id: Uuid) -> String {
        let message = format!("oneuptime-data-security-fingerprint:{project_id}");
        Hmac::<Sha256>::new_from_slice(self.encryption_secret.as_bytes())
            .map(|mut mac| {
                mac.update(message.as_bytes());
                mac.finalize()
                    .into_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A text as the Hash scrub rules of a project store it, with a token for each IP address in
    /// it (`HashedAddressTokens.hashedFormOf`): under the current secret, and under the previous
    /// one for what was stored before it changed. Nothing for a text without an address.
    pub(crate) fn with_addresses_hashed(&self, project_id: Uuid, text: &str) -> Vec<String> {
        let addresses = BuiltInFinder::IpAddress.find(text, false);
        if addresses.is_empty() {
            return Vec::new();
        }
        let project = project_id.to_string();
        let secrets = [&self.encryption_secret];
        let secrets = secrets.into_iter().chain(&self.previous_encryption_secret);
        let hashed_under = |secret: &String| {
            let mut stored = String::with_capacity(text.len());
            let mut end = 0;
            for &(from, to) in &addresses {
                stored.push_str(&text[end..from]);
                let address = canonicalize_ip(&text[from..to]);
                stored.push_str(&scrub_hash_token(secret, &project, &address));
                end = to;
            }
            stored.push_str(&text[end..]);
            stored
        };
        secrets.map(hashed_under).collect()
    }
}

/// A presented key as an `ObjectID` column compares it
/// (`PresentedKey.normalize`): trimmed and lower-cased; `None` when that is
/// empty.
pub fn normalize_key(key: &str) -> Option<String> {
    let normalized = key.trim().to_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

/// Which of a monitor's presented keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorKeyColumn {
    /// An Incoming Request monitor's URL key.
    IncomingRequest,
    /// A server monitor's agent key.
    ServerMonitor,
    /// An incoming email monitor's address key.
    IncomingEmail,
}

impl MonitorKeyColumn {
    /// The column the key is kept in.
    pub const fn column(self) -> &'static str {
        match self {
            Self::IncomingRequest => "incomingRequestSecretKey",
            Self::ServerMonitor => "serverMonitorSecretKey",
            Self::IncomingEmail => "incomingEmailSecretKey",
        }
    }

    /// The column of its lookup hash (`lookupHashColumn`).
    pub const fn hash_column(self) -> &'static str {
        match self {
            Self::IncomingRequest => "incomingRequestSecretKeyHash",
            Self::ServerMonitor => "serverMonitorSecretKeyHash",
            Self::IncomingEmail => "incomingEmailSecretKeyHash",
        }
    }
}

/// A key a check came with, and the column of the monitor's it must still
/// be (`MonitorResourceOptions.secretKey`).
#[derive(Clone, Copy)]
pub struct PresentedKey<'a> {
    pub column: MonitorKeyColumn,
    pub key: &'a str,
    pub secrets: &'a KeySecrets,
}

impl fmt::Debug for PresentedKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PresentedKey")
            .field("column", &self.column)
            .field("key", &"[REDACTED]")
            .field("secrets", &self.secrets)
            .finish()
    }
}

/// Why a monitor is not being checked (`MonitorPauseReason`), in the order
/// Node asks (`MonitorPauseState.getPauseReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    Archived,
    Disabled,
    ManualIncident,
    ScheduledMaintenance,
}

impl PauseReason {
    /// The reason as Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Archived => "Archived",
            Self::Disabled => "Disabled",
            Self::ManualIncident => "ManualIncident",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }
}

/// Metadata of a workflow matched by its incoming-email trigger secret key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingEmailWorkflowMatch {
    pub workflow_id: Uuid,
    pub project_id: Uuid,
    pub trigger_id: Option<String>,
    pub is_enabled: bool,
    pub is_archived: bool,
    pub is_project_blocked: bool,
}

/// The monitor a presented key is for, with what is read of it to take its
/// report (`MONITOR_NOT_EVALUATED_SELECT` and `MONITOR_PAUSE_FLAGS_SELECT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorOfKey {
    pub monitor_id: Uuid,
    pub project_id: Uuid,
    pub monitor_type: Option<String>,
    /// Whether `Monitor.keepResponseContent` allows storing request/response bodies and headers.
    pub keep_response_content: bool,
    /// Why the monitor is not being checked, when it is not.
    pub pause_reason: Option<PauseReason>,
}

/// What the address of an Incoming Email monitor is made of: who knows it can send to it.
#[derive(Default)]
pub(crate) struct IncomingEmailAddress {
    /// The key of the generated address.
    pub key: Option<String>,
    /// The name somebody gave the address, which retires the generated one.
    pub custom_name: Option<String>,
}

/// The flags a monitor is paused by, as `MonitorPauseState` reads them; a
/// flag that is not `true` does not pause it.
pub fn pause_reason_of(row: &PgRow) -> Result<Option<PauseReason>, sqlx::Error> {
    for (column, reason) in [
        ("isArchived", PauseReason::Archived),
        ("disableActiveMonitoring", PauseReason::Disabled),
        (
            "disableActiveMonitoringBecauseOfManualIncident",
            PauseReason::ManualIncident,
        ),
        (
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
            PauseReason::ScheduledMaintenance,
        ),
    ] {
        if row.try_get::<Option<bool>, _>(column)? == Some(true) {
            return Ok(Some(reason));
        }
    }
    Ok(None)
}

/// The columns read of a monitor found by its key.
const MONITOR_OF_KEY_COLUMNS: &str = r#""_id", "projectId", "monitorType", COALESCE("keepResponseContent", true) AS "keepResponseContent", "isArchived", "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent""#;

/// Finds monitors by the keys presented for them.
#[derive(Clone)]
pub struct MonitorKeys {
    pool: PgPool,
    secrets: KeySecrets,
    /// Whether every key was protected at rest, and when that was read.
    protection: Arc<Mutex<Option<(bool, Instant)>>>,
    /// How long it goes by what it read of that.
    protection_check_every: Duration,
}

impl fmt::Debug for MonitorKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorKeys")
            .field("secrets", &self.secrets)
            .finish_non_exhaustive()
    }
}

impl MonitorKeys {
    pub fn new(pool: PgPool, secrets: KeySecrets) -> Self {
        Self {
            pool,
            secrets,
            protection: Arc::new(Mutex::new(None)),
            protection_check_every: PROTECTION_CHECK_TTL,
        }
    }

    /// The same, reading the keys' protection at rest again after `every`
    /// rather than after [`PROTECTION_CHECK_TTL`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_protection_check_every(self, every: Duration) -> Self {
        Self {
            protection_check_every: every,
            ..self
        }
    }

    /// The secrets the keys are read under.
    pub fn secrets(&self) -> &KeySecrets {
        &self.secrets
    }

    /// The monitor of `monitor_type` holding `presented` in `column`, or
    /// `None` (`findOneByPresentedKey`).
    pub async fn find_monitor(
        &self,
        column: MonitorKeyColumn,
        presented: &str,
        monitor_type: &str,
    ) -> Result<Option<MonitorOfKey>, sqlx::Error> {
        let Some(normalized) = normalize_key(presented) else {
            return Ok(None);
        };
        let by_hash = format!(
            r#"SELECT {MONITOR_OF_KEY_COLUMNS}, "{key}" AS "storedKey" FROM "Monitor"
               WHERE "{hash}" = $1 AND "monitorType" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
            key = column.column(),
            hash = column.hash_column(),
        );
        let (hash, previous_hash) = self.secrets.lookup_hashes(&normalized);
        let mut found = self.monitor_row(&by_hash, &hash, monitor_type).await?;
        if let (None, Some(previous_hash)) = (&found, previous_hash) {
            found = self
                .monitor_row(&by_hash, &previous_hash, monitor_type)
                .await?;
        }
        let mut matched = found.filter(|row| self.holds_row(&normalized, row));
        if matched.is_none() && is_uuid(&normalized) && self.may_hold_keys_as_written().await {
            let as_written = format!(
                r#"SELECT {MONITOR_OF_KEY_COLUMNS}, "{key}" AS "storedKey" FROM "Monitor"
                   WHERE ("{key}" = $1 AND "{key}" NOT LIKE '{ENCRYPTED_VALUE_PREFIX}%')
                     AND "monitorType" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
                key = column.column(),
            );
            matched = self
                .monitor_row(&as_written, &normalized, monitor_type)
                .await?
                .filter(|row| self.holds_row(&normalized, row));
        }
        let Some(row) = matched else {
            return Ok(None);
        };
        Ok(Some(MonitorOfKey {
            monitor_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            monitor_type: row.try_get("monitorType")?,
            keep_response_content: row.try_get("keepResponseContent")?,
            pause_reason: pause_reason_of(&row)?,
        }))
    }

    /// Finds an Incoming Email monitor owning `custom_local_part` (case-insensitive,
    /// matching `ProcessProbeIngest.ts:965`).
    pub async fn find_incoming_email_monitor_by_custom_local_part(
        &self,
        custom_local_part: &str,
    ) -> Result<Option<MonitorOfKey>, sqlx::Error> {
        let normalized = custom_local_part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Ok(None);
        }
        let sql = format!(
            r#"SELECT {MONITOR_OF_KEY_COLUMNS}
               FROM "Monitor"
               WHERE LOWER("incomingEmailCustomLocalPart") = $1
                 AND "monitorType" = 'Incoming Email'
                 AND "deletedAt" IS NULL
               LIMIT 1"#
        );
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&normalized)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(MonitorOfKey {
            monitor_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            monitor_type: row.try_get("monitorType")?,
            keep_response_content: row.try_get("keepResponseContent")?,
            pause_reason: pause_reason_of(&row)?,
        }))
    }

    /// The address of the Incoming Email monitor `monitor_id`, its key decrypted.
    pub(crate) async fn incoming_email_address(
        &self,
        monitor_id: Uuid,
    ) -> Result<IncomingEmailAddress, sqlx::Error> {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "incomingEmailSecretKey", "incomingEmailCustomLocalPart"
               FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?;
        let (key, custom_name) = row.unwrap_or_default();
        Ok(IncomingEmailAddress {
            key: key.and_then(|stored| self.secrets.reveal(&stored)),
            custom_name: custom_name.filter(|name| !name.trim().is_empty()),
        })
    }

    /// Finds the workflow owning `presented` in `"Workflow"."incomingEmailSecretKey"`,
    /// verifying the stored key in constant time (`find_workflow_by_incoming_email_key`).
    pub async fn find_workflow_by_incoming_email_key(
        &self,
        presented: &str,
    ) -> Result<Option<IncomingEmailWorkflowMatch>, sqlx::Error> {
        let Some(normalized) = normalize_key(presented) else {
            return Ok(None);
        };
        if !is_uuid(&normalized) {
            return Ok(None);
        }
        let by_hash = r#"SELECT w."_id", w."projectId", w."triggerId",
                                COALESCE(w."isEnabled", false) AS "isEnabled",
                                COALESCE(w."isArchived", false) AS "isArchived",
                                COALESCE(p."isBlocked", false) AS "isProjectBlocked",
                                w."incomingEmailSecretKey" AS "storedKey"
                         FROM "Workflow" w
                         JOIN "Project" p ON p."_id" = w."projectId" AND p."deletedAt" IS NULL
                         WHERE w."incomingEmailSecretKeyHash" = $1
                           AND w."deletedAt" IS NULL
                         LIMIT 1"#;
        let (hash, previous_hash) = self.secrets.lookup_hashes(&normalized);
        let mut found = sqlx::query(by_hash)
            .bind(&hash)
            .fetch_optional(&self.pool)
            .await?;
        if let (None, Some(prev)) = (&found, previous_hash) {
            found = sqlx::query(by_hash)
                .bind(&prev)
                .fetch_optional(&self.pool)
                .await?;
        }
        let mut matched = found.filter(|row| self.holds_row(&normalized, row));
        if matched.is_none() && self.may_hold_keys_as_written().await {
            let as_written = format!(
                r#"SELECT w."_id", w."projectId", w."triggerId",
                          COALESCE(w."isEnabled", false) AS "isEnabled",
                          COALESCE(w."isArchived", false) AS "isArchived",
                          COALESCE(p."isBlocked", false) AS "isProjectBlocked",
                          w."incomingEmailSecretKey" AS "storedKey"
                   FROM "Workflow" w
                   JOIN "Project" p ON p."_id" = w."projectId" AND p."deletedAt" IS NULL
                   WHERE w."incomingEmailSecretKey" = $1
                     AND w."incomingEmailSecretKey" NOT LIKE '{ENCRYPTED_VALUE_PREFIX}%'
                     AND w."deletedAt" IS NULL
                   LIMIT 1"#
            );
            matched = sqlx::query(sqlx::AssertSqlSafe(as_written.as_str()))
                .bind(&normalized)
                .fetch_optional(&self.pool)
                .await?
                .filter(|row| self.holds_row(&normalized, row));
        }
        let Some(row) = matched else {
            return Ok(None);
        };
        Ok(Some(IncomingEmailWorkflowMatch {
            workflow_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            trigger_id: row.try_get("triggerId")?,
            is_enabled: row.try_get("isEnabled")?,
            is_archived: row.try_get("isArchived")?,
            is_project_blocked: row.try_get("isProjectBlocked")?,
        }))
    }

    fn holds_row(&self, normalized: &str, row: &PgRow) -> bool {
        let stored: Option<String> = row.try_get("storedKey").ok().flatten();
        self.secrets.holds(normalized, stored.as_deref())
    }

    async fn monitor_row(
        &self,
        sql: &str,
        value: &str,
        monitor_type: &str,
    ) -> Result<Option<PgRow>, sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(value)
            .bind(monitor_type)
            .fetch_optional(&self.pool)
            .await
    }

    /// Whether a key may still be stored as written
    /// (`PresentedKeysAtRest.mayHoldKeysAsWritten`): until the installation
    /// records that every one is protected. A database that cannot say
    /// counts as yes.
    async fn may_hold_keys_as_written(&self) -> bool {
        let now = Instant::now();
        let kept = *self.protection.lock();
        if let Some((is_protected, checked_at)) = kept {
            if now.saturating_duration_since(checked_at) < self.protection_check_every {
                return !is_protected;
            }
        }
        let is_protected = match sqlx::query_scalar::<_, Option<DateTime<Utc>>>(EXECUTED_AT_SQL)
            .bind(PROTECTED_AT_REST_MARKER)
            .fetch_one(&self.pool)
            .await
        {
            Ok(executed_at) => executed_at.is_some(),
            Err(error) => {
                tracing::error!(%error, "PresentedKeysAtRest: could not tell whether the keys presented to OneUptime are protected at rest yet; they are looked up as written too until it can");
                false
            }
        };
        *self.protection.lock() = Some((is_protected, now));
        !is_protected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presented_key_debug_redacts_key_and_secrets() {
        let secrets = KeySecrets::new("enc-secret-21424", Some("prev-secret-21424".to_string()));
        let presented = PresentedKey {
            column: MonitorKeyColumn::IncomingRequest,
            key: "presented-monitor-secret-21424",
            secrets: &secrets,
        };
        let rendered = format!("{presented:?}");
        assert!(rendered.contains("key: \"[REDACTED]\""));
        assert!(!rendered.contains("presented-monitor-secret-21424"));
        assert!(!rendered.contains("enc-secret-21424"));
        assert!(!rendered.contains("prev-secret-21424"));
    }
}
