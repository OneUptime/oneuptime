//! Monitor secret resolution, caching, TOTP parameter parsing, and placeholder
//! substitution (`MonitorSecretService.getSecretsForMonitors`, `Telemetry/Utils/Monitor.ts`,
//! `MonitorSecretReferences.ts`, `MonitorRequestBody.ts`, `TotpSecret.ts`).
//!
//! Resolves secrets from PostgreSQL `"MonitorSecret"` respecting `"monitorAccess"`:
//! - `"All Monitors"` (every monitor in the project)
//! - `"Specific Monitors"` (linked via `"MonitorSecretMonitor"`)
//! - `"Monitors With Labels"` (linked via `"MonitorSecretLabel"` ∩ `"MonitorLabel"`)
//!
//! Text secrets are decrypted via [`KeySecrets`] and substituted into monitor step
//! fields (JSON-string-escaped inside JSON/JSON5 request bodies, verbatim in Text
//! request bodies and plain fields). One-time code (`"TOTP"`) secrets are NEVER
//! substituted as raw seeds — their parsed [`TotpParameters`] are attached onto
//! `step.value.totpSecrets` for the probe to generate live codes at check time.

use crate::monitor_keys::KeySecrets;
use data_encoding::BASE32_NOPAD;
use ou_config::{TextRoom, TextTooLong};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};
use url::Url;
use uuid::Uuid;

/// Prefix for monitor secret references (`{{monitorSecrets.NAME}}`).
pub const MONITOR_SECRETS_REFERENCE_PREFIX: &str = "monitorSecrets.";
/// Whole-map placeholder (`{{monitorSecrets}}`).
const WHOLE_SECRETS_MAP: &str = "monitorSecrets";
/// Short-TTL (30s) in-process secret cache matching Node's `MONITOR_SECRET_CACHE_TTL_MS`.
pub const MONITOR_SECRET_CACHE_TTL: Duration = Duration::from_secs(30);
/// Maximum cached entries per cache map.
const MAX_CACHE_ENTRIES: usize = 10_000;
/// How much the secrets a monitor's step names may come to, each as often as it is named, in MB:
/// a probe is handed many monitors at a time.
const MAX_SECRETS_MB: usize = 4;

/// Access scopes stored in `"MonitorSecret"."monitorAccess"`.
pub mod monitor_access {
    pub const ALL_MONITORS: &str = "All Monitors";
    pub const SPECIFIC_MONITORS: &str = "Specific Monitors";
    pub const MONITORS_WITH_LABELS: &str = "Monitors With Labels";
}

/// Secret types stored in `"MonitorSecret"."secretType"`.
pub mod secret_type {
    pub const TEXT: &str = "Text";
    pub const TOTP: &str = "TOTP";
}

/// Decrypted monitor secret loaded from PostgreSQL.
#[derive(Clone, PartialEq, Eq)]
pub struct DecryptedMonitorSecret {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub secret_value: String,
    pub secret_type: String,
    pub monitor_access: String,
}

impl std::fmt::Debug for DecryptedMonitorSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecryptedMonitorSecret")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("name", &self.name)
            .field("secret_type", &self.secret_type)
            .field("monitor_access", &self.monitor_access)
            .finish_non_exhaustive()
    }
}

impl DecryptedMonitorSecret {
    /// Returns `true` when this secret holds a TOTP seed (`secretType == "TOTP"`).
    pub fn is_totp(&self) -> bool {
        self.secret_type.eq_ignore_ascii_case(secret_type::TOTP)
    }
}

/// Canonical TOTP parameters sent to probes (`TotpParameters`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpParameters {
    pub secret: String,
    pub algorithm: String,
    pub digits: u32,
    #[serde(rename = "periodInSeconds", alias = "period")]
    pub period: u32,
}

impl std::fmt::Debug for TotpParameters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpParameters")
            .field("algorithm", &self.algorithm)
            .field("digits", &self.digits)
            .field("period", &self.period)
            .finish_non_exhaustive()
    }
}

/// Parses a stored TOTP secret (either JSON `{secret, algorithm, digits, periodInSeconds}`,
/// legacy `{..., period}`, an `otpauth://totp/...` URI, or a bare RFC 4648 base32 setup key)
/// into canonical [`TotpParameters`] (`TotpSecret.readTotpSecret`).
pub fn read_totp_secret(raw: &str) -> Option<TotpParameters> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return None;
    }

    // Stored canonical JSON form.
    if trimmed.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<TotpParameters>(trimmed) {
            let cleaned = normalize_base32(&parsed.secret)?;
            return Some(TotpParameters {
                secret: cleaned,
                algorithm: normalize_totp_algorithm(&parsed.algorithm)?,
                digits: normalize_totp_digits(parsed.digits)?,
                period: normalize_totp_period(parsed.period)?,
            });
        }
    }

    // otpauth://totp/... URI form.
    if trimmed
        .get(..10)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("otpauth://"))
    {
        let parsed = Url::parse(trimmed).ok()?;
        if !parsed
            .host_str()
            .unwrap_or_default()
            .eq_ignore_ascii_case("totp")
        {
            return None;
        }
        let mut secret = None;
        let mut algorithm = "SHA1".to_string();
        let mut digits = 6u32;
        let mut period = 30u32;
        for (k, v) in parsed.query_pairs() {
            match k.to_ascii_lowercase().as_str() {
                "secret" => secret = Some(v.into_owned()),
                "algorithm" => algorithm = normalize_totp_algorithm(&v)?,
                "digits" => digits = normalize_totp_digits(v.parse::<u32>().ok()?)?,
                "period" => period = normalize_totp_period(v.parse::<u32>().ok()?)?,
                _ => {}
            }
        }
        let cleaned = normalize_base32(&secret?)?;
        return Some(TotpParameters {
            secret: cleaned,
            algorithm,
            digits,
            period,
        });
    }

    // Bare base32 setup key.
    let cleaned = normalize_base32(trimmed)?;
    Some(TotpParameters {
        secret: cleaned,
        algorithm: "SHA1".to_string(),
        digits: 6,
        period: 30,
    })
}

fn normalize_base32(input: &str) -> Option<String> {
    let cleaned: String = input
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '-' | '='))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() < 8 || cleaned.len() > 512 {
        return None;
    }
    BASE32_NOPAD.decode(cleaned.as_bytes()).ok()?;
    Some(cleaned)
}

fn normalize_totp_algorithm(alg: &str) -> Option<String> {
    match alg.trim().to_ascii_uppercase().as_str() {
        "SHA1" | "SHA-1" => Some("SHA1".to_string()),
        "SHA256" | "SHA-256" => Some("SHA256".to_string()),
        "SHA512" | "SHA-512" => Some("SHA512".to_string()),
        _ => None,
    }
}

fn normalize_totp_digits(digits: u32) -> Option<u32> {
    matches!(digits, 6 | 8).then_some(digits)
}

fn normalize_totp_period(period: u32) -> Option<u32> {
    (1..=3600).contains(&period).then_some(period)
}

/// Short-TTL bounded in-process cache of resolved monitor secrets (`MonitorSecretService`).
#[derive(Debug, Default)]
pub struct MonitorSecretCache {
    by_monitor: Mutex<HashMap<Uuid, (Instant, Vec<DecryptedMonitorSecret>)>>,
}

impl MonitorSecretCache {
    /// Creates an empty secret cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears all cached monitor secret entries.
    pub fn clear(&self) {
        self.by_monitor.lock().clear();
    }

    /// Invalidates cached secrets for all monitors in `project_id`.
    pub fn invalidate_project(&self, project_id: Uuid) {
        self.by_monitor
            .lock()
            .retain(|_, (_, secrets)| secrets.iter().all(|s| s.project_id != project_id));
    }

    fn get(&self, monitor_id: Uuid, now: Instant) -> Option<Vec<DecryptedMonitorSecret>> {
        let mut guard = self.by_monitor.lock();
        if let Some((expires_at, secrets)) = guard.get(&monitor_id) {
            if *expires_at > now {
                return Some(secrets.clone());
            }
            guard.remove(&monitor_id);
        }
        None
    }

    fn insert(&self, monitor_id: Uuid, secrets: Vec<DecryptedMonitorSecret>, now: Instant) {
        let mut guard = self.by_monitor.lock();
        if guard.len() >= MAX_CACHE_ENTRIES && !guard.contains_key(&monitor_id) {
            guard.retain(|_, (exp, _)| *exp > now);
            if guard.len() >= MAX_CACHE_ENTRIES {
                guard.clear();
            }
        }
        guard.insert(monitor_id, (now + MONITOR_SECRET_CACHE_TTL, secrets));
    }
}

/// Batched PostgreSQL loader for monitor secrets (`MonitorSecretService.getSecretsForMonitors`).
///
/// Respects all three `monitorAccess` modes (`All Monitors`, `Specific Monitors`,
/// `Monitors With Labels`) and optional `project_id` scoping (used for monitor tests
/// so cross-project monitor IDs never leak secrets).
pub async fn load_secrets_for_monitors(
    pool: &PgPool,
    key_secrets: &KeySecrets,
    cache: Option<&MonitorSecretCache>,
    monitor_ids: &[Uuid],
    scoped_project_id: Option<Uuid>,
) -> Result<HashMap<Uuid, Vec<DecryptedMonitorSecret>>, sqlx::Error> {
    let of_every_project = cache.filter(|_| scoped_project_id.is_none());
    let (mut out, missing) = cached_secrets(of_every_project, monitor_ids);
    if !missing.is_empty() {
        let mut conn = pool.acquire().await?;
        let read = read_secrets(
            &mut conn,
            key_secrets,
            of_every_project,
            &missing,
            scoped_project_id,
        );
        out.extend(read.await?);
    }
    Ok(out)
}

/// [`load_secrets_for_monitors`] on a connection that the caller has, for monitors of any project.
pub(crate) async fn load_secrets_for_monitors_on(
    conn: &mut PgConnection,
    key_secrets: &KeySecrets,
    cache: &MonitorSecretCache,
    monitor_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<DecryptedMonitorSecret>>, sqlx::Error> {
    let (mut out, missing) = cached_secrets(Some(cache), monitor_ids);
    if !missing.is_empty() {
        out.extend(read_secrets(conn, key_secrets, Some(cache), &missing, None).await?);
    }
    Ok(out)
}

/// The secrets of `monitor_ids` that `cache` holds, and the monitors it does not know.
fn cached_secrets(
    cache: Option<&MonitorSecretCache>,
    monitor_ids: &[Uuid],
) -> (HashMap<Uuid, Vec<DecryptedMonitorSecret>>, Vec<Uuid>) {
    let mut out: HashMap<Uuid, Vec<DecryptedMonitorSecret>> = HashMap::new();
    let now = Instant::now();
    let mut missing: Vec<Uuid> = Vec::new();
    let mut seen = HashSet::new();
    for &mid in monitor_ids {
        if !seen.insert(mid) {
            continue;
        }
        if let Some(cached) = cache.and_then(|c| c.get(mid, now)) {
            if !cached.is_empty() {
                out.insert(mid, cached);
            }
            continue;
        }
        missing.push(mid);
    }
    (out, missing)
}

/// Reads the secrets of the monitors `missing` in the cache, and keeps them there.
async fn read_secrets(
    conn: &mut PgConnection,
    key_secrets: &KeySecrets,
    cache: Option<&MonitorSecretCache>,
    missing: &[Uuid],
    scoped_project_id: Option<Uuid>,
) -> Result<HashMap<Uuid, Vec<DecryptedMonitorSecret>>, sqlx::Error> {
    let mut out: HashMap<Uuid, Vec<DecryptedMonitorSecret>> = HashMap::new();
    let now = Instant::now();

    // 1. Load monitor -> projectId (+ labels) for uncached monitors.
    let monitor_rows = if let Some(pid) = scoped_project_id {
        sqlx::query(
            r#"SELECT "_id", "projectId" FROM "Monitor"
               WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(missing)
        .bind(pid)
        .fetch_all(&mut *conn)
        .await?
    } else {
        sqlx::query(
            r#"SELECT "_id", "projectId" FROM "Monitor"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(missing)
        .fetch_all(&mut *conn)
        .await?
    };

    let mut monitor_projects: HashMap<Uuid, Uuid> = HashMap::new();
    let mut project_ids: HashSet<Uuid> = HashSet::new();
    for row in monitor_rows {
        let mid: Uuid = row.try_get("_id")?;
        let pid: Uuid = row.try_get("projectId")?;
        monitor_projects.insert(mid, pid);
        project_ids.insert(pid);
    }

    if monitor_projects.is_empty() {
        return Ok(out);
    }

    let valid_monitor_ids: Vec<Uuid> = monitor_projects.keys().copied().collect();
    let project_id_list: Vec<Uuid> = project_ids.into_iter().collect();

    // 2. Load MonitorLabel relations for those monitors.
    let label_rows = sqlx::query(
        r#"SELECT "monitorId", "labelId" FROM "MonitorLabel"
           WHERE "monitorId" = ANY($1::uuid[])"#,
    )
    .bind(&valid_monitor_ids)
    .fetch_all(&mut *conn)
    .await?;
    let mut monitor_labels: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    let mut all_label_ids: HashSet<Uuid> = HashSet::new();
    for row in label_rows {
        let mid: Uuid = row.try_get("monitorId")?;
        let lid: Uuid = row.try_get("labelId")?;
        monitor_labels.entry(mid).or_default().insert(lid);
        all_label_ids.insert(lid);
    }

    // 3. Load all active MonitorSecret rows for those projects.
    let secret_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "secretValue",
                  COALESCE("secretType", 'Text') AS "secretType",
                  COALESCE("monitorAccess", 'Specific Monitors') AS "monitorAccess"
           FROM "MonitorSecret"
           WHERE "projectId" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id_list)
    .fetch_all(&mut *conn)
    .await?;

    let mut secrets_by_id: HashMap<Uuid, DecryptedMonitorSecret> = HashMap::new();
    let mut all_monitors_by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut specific_secret_ids: Vec<Uuid> = Vec::new();
    let mut label_secret_ids: Vec<Uuid> = Vec::new();

    for row in secret_rows {
        let id: Uuid = row.try_get("_id")?;
        let project_id: Uuid = row.try_get("projectId")?;
        let name: String = row.try_get("name")?;
        let raw_val: Option<String> = row.try_get("secretValue")?;
        let Some(decrypted_val) = raw_val.and_then(|v| key_secrets.reveal(&v)) else {
            continue;
        };
        if decrypted_val.is_empty() {
            continue;
        }
        let secret_type: String = row.try_get("secretType")?;
        let monitor_access: String = row.try_get("monitorAccess")?;
        match monitor_access.as_str() {
            monitor_access::ALL_MONITORS => {
                all_monitors_by_project
                    .entry(project_id)
                    .or_default()
                    .push(id);
            }
            monitor_access::MONITORS_WITH_LABELS => {
                label_secret_ids.push(id);
            }
            _ => {
                specific_secret_ids.push(id);
            }
        }
        secrets_by_id.insert(
            id,
            DecryptedMonitorSecret {
                id,
                project_id,
                name,
                secret_value: decrypted_val,
                secret_type,
                monitor_access,
            },
        );
    }

    // 4. Load MonitorSecretMonitor links for Specific Monitors secrets.
    let mut specific_by_monitor: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !specific_secret_ids.is_empty() {
        let rows = sqlx::query(
            r#"SELECT "monitorSecretId", "monitorId" FROM "MonitorSecretMonitor"
               WHERE "monitorId" = ANY($1::uuid[]) AND "monitorSecretId" = ANY($2::uuid[])"#,
        )
        .bind(&valid_monitor_ids)
        .bind(&specific_secret_ids)
        .fetch_all(&mut *conn)
        .await?;
        for row in rows {
            let sid: Uuid = row.try_get("monitorSecretId")?;
            let mid: Uuid = row.try_get("monitorId")?;
            specific_by_monitor.entry(mid).or_default().push(sid);
        }
    }

    // 5. Load MonitorSecretLabel links for Monitors With Labels secrets.
    let mut label_to_secrets: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !label_secret_ids.is_empty() && !all_label_ids.is_empty() {
        let label_list: Vec<Uuid> = all_label_ids.into_iter().collect();
        let rows = sqlx::query(
            r#"SELECT "monitorSecretId", "labelId" FROM "MonitorSecretLabel"
               WHERE "labelId" = ANY($1::uuid[]) AND "monitorSecretId" = ANY($2::uuid[])"#,
        )
        .bind(&label_list)
        .bind(&label_secret_ids)
        .fetch_all(&mut *conn)
        .await?;
        for row in rows {
            let sid: Uuid = row.try_get("monitorSecretId")?;
            let lid: Uuid = row.try_get("labelId")?;
            label_to_secrets.entry(lid).or_default().push(sid);
        }
    }

    // 6. Assemble per-monitor deduplicated secret lists (scoped strictly to monitor's project).
    for (mid, pid) in monitor_projects {
        let mut allowed_ids: Vec<Uuid> = Vec::new();
        let mut dedup: HashSet<Uuid> = HashSet::new();

        if let Some(ids) = all_monitors_by_project.get(&pid) {
            for &sid in ids {
                if dedup.insert(sid) {
                    allowed_ids.push(sid);
                }
            }
        }
        if let Some(ids) = specific_by_monitor.get(&mid) {
            for &sid in ids {
                if secrets_by_id.get(&sid).is_some_and(|s| s.project_id == pid) && dedup.insert(sid)
                {
                    allowed_ids.push(sid);
                }
            }
        }
        if let Some(labels) = monitor_labels.get(&mid) {
            for lid in labels {
                if let Some(ids) = label_to_secrets.get(lid) {
                    for &sid in ids {
                        if secrets_by_id.get(&sid).is_some_and(|s| s.project_id == pid)
                            && dedup.insert(sid)
                        {
                            allowed_ids.push(sid);
                        }
                    }
                }
            }
        }

        let resolved: Vec<DecryptedMonitorSecret> = allowed_ids
            .into_iter()
            .filter_map(|sid| secrets_by_id.get(&sid).cloned())
            .collect();
        if let Some(c) = cache {
            c.insert(mid, resolved.clone(), now);
        }
        if !resolved.is_empty() {
            out.insert(mid, resolved);
        }
    }

    Ok(out)
}

/// Loads all `"All Monitors"` secrets for `project_id` (used by unsaved monitor tests
/// run from the Create Monitor form).
pub async fn load_project_all_monitor_secrets(
    pool: &PgPool,
    key_secrets: &KeySecrets,
    project_id: Uuid,
) -> Result<Vec<DecryptedMonitorSecret>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "secretValue",
                  COALESCE("secretType", 'Text') AS "secretType",
                  COALESCE("monitorAccess", 'Specific Monitors') AS "monitorAccess"
           FROM "MonitorSecret"
           WHERE "projectId" = $1
             AND "monitorAccess" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(monitor_access::ALL_MONITORS)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let raw_val: Option<String> = row.try_get("secretValue")?;
        let Some(decrypted) = raw_val.and_then(|v| key_secrets.reveal(&v)) else {
            continue;
        };
        if decrypted.is_empty() {
            continue;
        }
        out.push(DecryptedMonitorSecret {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            secret_value: decrypted,
            secret_type: row.try_get("secretType")?,
            monitor_access: row.try_get("monitorAccess")?,
        });
    }
    Ok(out)
}

/// Fast check for whether serialized monitor steps reference any `{{monitorSecrets`
/// placeholder or `getTotpCode(` call (`MonitorUtil.monitorStepsReferenceSecrets`).
pub fn steps_reference_secrets(monitor_steps: &Value) -> bool {
    let Some(steps) = monitor_steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return false;
    };
    steps.iter().any(value_references_secrets)
}

fn value_references_secrets(val: &Value) -> bool {
    match val {
        Value::String(s) => has_secret_reference(s) || calls_totp_code_function(s),
        Value::Array(items) => items.iter().any(value_references_secrets),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| has_secret_reference(k) || value_references_secrets(v)),
        _ => false,
    }
}

fn has_secret_reference(text: &str) -> bool {
    text.contains("{{") && text.contains("monitorSecrets")
}

/// Whether `script` invokes `getTotpCode(...)` (`MonitorSecretReferences.callsTotpCodeFunction`).
pub fn calls_totp_code_function(script: &str) -> bool {
    let mut from = 0;
    while let Some(offset) = script[from..].find("getTotpCode") {
        let start = from + offset;
        let before_ok = start == 0
            || !script[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = start + "getTotpCode".len();
        let after_ws = script[after..].trim_start();
        if before_ok && after_ws.starts_with('(') {
            return true;
        }
        from = after;
    }
    false
}

/// Extracts all `{{monitorSecrets.NAME}}` secret names referenced in `text`.
pub fn referenced_secret_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for inner in find_placeholder_inners(text) {
        if let Some(name) = inner.strip_prefix(MONITOR_SECRETS_REFERENCE_PREFIX) {
            if !name.is_empty() && !names.iter().any(|existing| existing == name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

fn find_placeholder_inners(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find("{{") {
        let start = from + offset + 2;
        let line_end = text[start..]
            .find(['\n', '\r', '\u{2028}', '\u{2029}'])
            .map_or(text.len(), |o| start + o);
        match text[start..line_end].find("}}") {
            Some(close) => {
                found.push(&text[start..start + close]);
                from = start + close + 2;
            }
            None => from = line_end,
        }
    }
    found
}

/// Replaces `{{monitorSecrets.NAME}}` (and optionally `{{monitorSecrets}}`) in plain text
/// in a single non-rescanning pass. Records filled values into `filled`.
fn replace_secrets_in_text(
    text: &str,
    values: &BTreeMap<String, String>,
    allow_whole_map: bool,
    filled: &mut HashSet<String>,
) -> String {
    if !text.contains("{{") || !text.contains("}}") || values.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(offset) = text[pos..].find("{{") {
        let start = pos + offset;
        let after = start + 2;
        let line_end = text[after..]
            .find(['\n', '\r', '\u{2028}', '\u{2029}'])
            .map_or(text.len(), |o| after + o);
        let Some(close) = text[after..line_end].find("}}") else {
            out.push_str(&text[pos..line_end]);
            pos = line_end;
            continue;
        };
        let end = after + close + 2;
        let inner = &text[after..after + close];
        let trimmed_inner = inner.trim();

        out.push_str(&text[pos..start]);
        if allow_whole_map && trimmed_inner == WHOLE_SECRETS_MAP {
            for v in values.values() {
                filled.insert(v.clone());
            }
            let whole = serde_json::to_string_pretty(values).unwrap_or_else(|_| "{}".to_string());
            out.push_str(&whole);
        } else if let Some(name) = trimmed_inner.strip_prefix(MONITOR_SECRETS_REFERENCE_PREFIX) {
            if let Some(secret_val) = values.get(name) {
                filled.insert(secret_val.clone());
                out.push_str(secret_val);
            } else {
                out.push_str(&text[start..end]);
            }
        } else {
            out.push_str(&text[start..end]);
        }
        pos = end;
    }
    out.push_str(&text[pos..]);
    out
}

/// Fills `{{monitorSecrets.NAME}}` in an API monitor request body, escaping values
/// placed inside JSON/JSON5 string literals and leaving Text-format bodies verbatim
/// (`MonitorRequestBody.fillSecrets`).
pub fn fill_secrets_in_request_body(
    body: &str,
    values: &BTreeMap<String, String>,
    request_body_format: Option<&str>,
    filled: &mut HashSet<String>,
) -> String {
    if !body.contains("{{") || values.is_empty() {
        return body.to_string();
    }
    if request_body_format.is_some_and(|f| f.eq_ignore_ascii_case("Text")) {
        return replace_secrets_in_text(body, values, false, filled);
    }

    // Track JSON/JSON5 lexer state so secrets inside `"..."` or `'...'` strings are escaped.
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0usize;
    let mut active_quote: Option<u8> = None;
    let mut in_line_comment = false;
    let mut in_block_comment = false;

    while i < bytes.len() {
        if in_line_comment {
            let ch = body[i..].chars().next().unwrap_or('\n');
            out.push(ch);
            i += ch.len_utf8();
            if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                in_line_comment = false;
            }
            continue;
        }
        if in_block_comment {
            if body[i..].starts_with("*/") {
                out.push_str("*/");
                i += 2;
                in_block_comment = false;
            } else {
                let ch = body[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }

        if let Some(quote) = active_quote {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next_ch = body[i + 1..].chars().next().unwrap_or(' ');
                out.push('\\');
                out.push(next_ch);
                i += 1 + next_ch.len_utf8();
                continue;
            }
            if bytes[i] == quote {
                out.push(quote as char);
                i += 1;
                active_quote = None;
                continue;
            }
            if body[i..].starts_with("{{") {
                if let Some((end, replacement)) =
                    try_expand_body_placeholder(body, i, values, Some(quote), filled)
                {
                    out.push_str(&replacement);
                    i = end;
                    continue;
                }
            }
            let ch = body[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // Outside strings/comments.
        if body[i..].starts_with("//") {
            out.push_str("//");
            i += 2;
            in_line_comment = true;
            continue;
        }
        if body[i..].starts_with("/*") {
            out.push_str("/*");
            i += 2;
            in_block_comment = true;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            active_quote = Some(bytes[i]);
            out.push(bytes[i] as char);
            i += 1;
            continue;
        }
        if body[i..].starts_with("{{") {
            if let Some((end, replacement)) =
                try_expand_body_placeholder(body, i, values, None, filled)
            {
                out.push_str(&replacement);
                i = end;
                continue;
            }
        }
        let ch = body[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn try_expand_body_placeholder(
    body: &str,
    start: usize,
    values: &BTreeMap<String, String>,
    quote: Option<u8>,
    filled: &mut HashSet<String>,
) -> Option<(usize, String)> {
    let after = start + 2;
    let line_end = body[after..]
        .find(['\n', '\r', '\u{2028}', '\u{2029}'])
        .map_or(body.len(), |o| after + o);
    let close = body[after..line_end].find("}}")?;
    let end = after + close + 2;
    let inner = &body[after..after + close];
    let name = inner.strip_prefix(MONITOR_SECRETS_REFERENCE_PREFIX)?;
    let secret_val = values.get(name)?;
    filled.insert(secret_val.clone());
    let rendered = match quote {
        Some(q) => escape_for_json_string(secret_val, q),
        None => secret_val.clone(),
    };
    Some((end, rendered))
}

fn escape_for_json_string(value: &str, quote: u8) -> String {
    let encoded = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    let inner = encoded
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(&encoded)
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    if quote == b'\'' {
        inner.replace('\'', "\\'")
    } else {
        inner
    }
}

/// Takes the room of the secrets that `value` names, each as often as it is named.
///
/// # Errors
/// When there is not that much.
fn take_room_for_secrets(
    value: &Value,
    values: &BTreeMap<String, String>,
    room: &TextRoom,
) -> Result<(), TextTooLong> {
    let take_for = |text: &str| {
        if !has_secret_reference(text) {
            return Ok(());
        }
        find_placeholder_inners(text)
            .into_iter()
            .map(str::trim)
            .try_for_each(|inner| {
                if inner == WHOLE_SECRETS_MAP {
                    return room.take_json(values);
                }
                let name = inner.strip_prefix(MONITOR_SECRETS_REFERENCE_PREFIX);
                let secret = name.and_then(|name| values.get(name));
                room.take(secret.map_or(0, String::len))
            })
    };
    match value {
        Value::String(text) => take_for(text),
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| take_room_for_secrets(item, values, room)),
        Value::Object(fields) => fields.iter().try_for_each(|(name, value)| {
            take_for(name)?;
            take_room_for_secrets(value, values, room)
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

/// Substitutes Text secrets and attaches TOTP parameters onto a serialized
/// `monitorSteps` JSON value (`MonitorUtil.populateSecretsInMonitorSteps`).
///
/// Mutates `monitor_steps` in place so probes receive live secret values and TOTP
/// parameters matching Node's exact behavior.
pub fn populate_secrets_in_monitor_steps(
    monitor_steps: &mut Value,
    monitor_type: Option<&str>,
    secrets: &[DecryptedMonitorSecret],
    hand_secret_values_to_hide: bool,
) {
    let Some(steps) = monitor_steps
        .pointer_mut("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array_mut)
    else {
        return;
    };

    let mut text_values: BTreeMap<String, String> = BTreeMap::new();
    let mut totp_params: BTreeMap<String, TotpParameters> = BTreeMap::new();
    for secret in secrets {
        if secret.name.is_empty() || secret.secret_value.is_empty() {
            continue;
        }
        if secret.is_totp() {
            if let Some(params) = read_totp_secret(&secret.secret_value) {
                totp_params.insert(secret.name.clone(), params);
            }
        } else {
            text_values.insert(secret.name.clone(), secret.secret_value.clone());
        }
    }

    for step in steps {
        let room = TextRoom::of_megabytes(MAX_SECRETS_MB);
        let has_room = take_room_for_secrets(step, &text_values, &room);
        let Some(data) = step.get_mut("value").and_then(Value::as_object_mut) else {
            continue;
        };
        data.remove("secretValuesToHide");

        // 1. Collect TOTP references BEFORE filling any text secrets!
        let needed_totp_names = collect_step_totp_names(data, monitor_type, &totp_params);

        // 2. Fill Text secrets into every supported step field.
        let mut filled: HashSet<String> = HashSet::new();
        if let Err(too_long) = has_room {
            let id = data.get("id").and_then(Value::as_str);
            tracing::warn!(
                step = id,
                "The secrets a monitor's step names were not filled in: they come to {too_long}"
            );
        } else if !text_values.is_empty() {
            fill_step_fields(data, monitor_type, &text_values, &mut filled);
        }

        // 3. Attach TOTP parameters for referenced/quoted TOTP secrets.
        if !needed_totp_names.is_empty() {
            let mut totp_map = Map::new();
            for name in needed_totp_names {
                if let Some(params) = totp_params.get(&name) {
                    if let Ok(val) = serde_json::to_value(params) {
                        totp_map.insert(name, val);
                    }
                }
            }
            if !totp_map.is_empty() {
                data.insert("totpSecrets".to_string(), Value::Object(totp_map));
            }
        }

        // 4. Attach secretValuesToHide only if probe declares HideSecretValuesInLogs.
        if hand_secret_values_to_hide && !filled.is_empty() {
            let mut list: Vec<String> = filled.into_iter().collect();
            list.sort();
            data.insert(
                "secretValuesToHide".to_string(),
                Value::Array(list.into_iter().map(Value::String).collect()),
            );
        }
    }
}

fn collect_step_totp_names(
    data: &Map<String, Value>,
    monitor_type: Option<&str>,
    totp_params: &BTreeMap<String, TotpParameters>,
) -> Vec<String> {
    if totp_params.is_empty() {
        return Vec::new();
    }
    let mut texts: Vec<String> = Vec::new();
    let mut script: Option<&str> = None;

    match monitor_type {
        Some("API") => {
            if let Some(dest) = data.get("monitorDestination") {
                texts.push(dest.to_string());
            }
            if let Some(headers) = data.get("requestHeaders") {
                texts.push(headers.to_string());
            }
            if let Some(body) = data.get("requestBody").and_then(Value::as_str) {
                texts.push(body.to_string());
            }
        }
        Some("Synthetic Monitor" | "Custom JavaScript Code") => {
            if let Some(code) = data.get("customCode").and_then(Value::as_str) {
                texts.push(code.to_string());
                if calls_totp_code_function(code) {
                    script = Some(code);
                }
            }
        }
        _ => {}
    }

    let mut needed = Vec::new();
    for text in &texts {
        for name in referenced_secret_names(text) {
            if totp_params.contains_key(&name) && !needed.contains(&name) {
                needed.push(name);
            }
        }
    }
    if let Some(code) = script {
        for name in totp_params.keys() {
            let quoted = code.contains(&format!("\"{name}\""))
                || code.contains(&format!("'{name}'"))
                || code.contains(&format!("`{name}`"));
            if quoted && !needed.contains(name) {
                needed.push(name.clone());
            }
        }
    }
    needed
}

fn fill_string_field(
    obj: &mut Map<String, Value>,
    key: &str,
    values: &BTreeMap<String, String>,
    filled: &mut HashSet<String>,
) {
    let Some(s) = obj.get(key).and_then(Value::as_str) else {
        return;
    };
    if !has_secret_reference(s) {
        return;
    }
    let replaced = replace_secrets_in_text(s, values, true, filled);
    obj.insert(key.to_string(), Value::String(replaced));
}

fn fill_destination(
    data: &mut Map<String, Value>,
    values: &BTreeMap<String, String>,
    filled: &mut HashSet<String>,
) {
    let Some(dest) = data.get("monitorDestination").cloned() else {
        return;
    };
    match dest {
        Value::String(ref s) if has_secret_reference(s) => {
            let replaced = replace_secrets_in_text(s, values, true, filled);
            data.insert("monitorDestination".to_string(), Value::String(replaced));
        }
        Value::Object(mut obj) => {
            if let Some(inner) = obj.get("value").and_then(Value::as_str) {
                if has_secret_reference(inner) {
                    let replaced = replace_secrets_in_text(inner, values, true, filled);
                    obj.insert("value".to_string(), Value::String(replaced));
                    data.insert("monitorDestination".to_string(), Value::Object(obj));
                }
            }
        }
        _ => {}
    }
}

fn fill_headers(
    data: &mut Map<String, Value>,
    values: &BTreeMap<String, String>,
    filled: &mut HashSet<String>,
) {
    let Some(Value::Object(headers)) = data.get("requestHeaders").cloned() else {
        return;
    };
    let mut changed = false;
    let mut out = Map::with_capacity(headers.len());
    for (k, v) in headers {
        let new_k = if has_secret_reference(&k) {
            changed = true;
            replace_secrets_in_text(&k, values, true, filled)
        } else {
            k
        };
        let new_v = match v {
            Value::String(ref s) if has_secret_reference(s) => {
                changed = true;
                Value::String(replace_secrets_in_text(s, values, true, filled))
            }
            other => other,
        };
        out.insert(new_k, new_v);
    }
    if changed {
        data.insert("requestHeaders".to_string(), Value::Object(out));
    }
}

fn fill_step_fields(
    data: &mut Map<String, Value>,
    monitor_type: Option<&str>,
    values: &BTreeMap<String, String>,
    filled: &mut HashSet<String>,
) {
    match monitor_type {
        Some("API") => {
            fill_headers(data, values, filled);
            let format = data
                .get("requestBodyFormat")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            if let Some(body) = data.get("requestBody").and_then(Value::as_str) {
                if has_secret_reference(body) {
                    let replaced =
                        fill_secrets_in_request_body(body, values, format.as_deref(), filled);
                    data.insert("requestBody".to_string(), Value::String(replaced));
                }
            }
            fill_destination(data, values, filled);
            for tls_key in [
                "tlsClientCertificate",
                "tlsClientKey",
                "tlsClientKeyPassphrase",
            ] {
                fill_string_field(data, tls_key, values, filled);
            }
        }
        Some("Website") => {
            fill_destination(data, values, filled);
            for tls_key in [
                "tlsClientCertificate",
                "tlsClientKey",
                "tlsClientKeyPassphrase",
            ] {
                fill_string_field(data, tls_key, values, filled);
            }
        }
        Some("IP" | "Ping" | "Port" | "NTP" | "SSL Certificate") => {
            fill_destination(data, values, filled);
        }
        Some("Synthetic Monitor" | "Custom JavaScript Code") => {
            fill_string_field(data, "customCode", values, filled);
        }
        Some("Network Device") => {
            if let Some(snmp) = data.get_mut("snmpMonitor").and_then(Value::as_object_mut) {
                fill_string_field(snmp, "communityString", values, filled);
                if let Some(v3) = snmp.get_mut("snmpV3Auth").and_then(Value::as_object_mut) {
                    fill_string_field(v3, "authKey", values, filled);
                    fill_string_field(v3, "privKey", values, filled);
                }
            }
        }
        Some("DNS") => {
            if let Some(dns) = data.get_mut("dnsMonitor").and_then(Value::as_object_mut) {
                fill_string_field(dns, "hostname", values, filled);
                fill_string_field(dns, "queryName", values, filled);
            }
        }
        Some("Domain") => {
            if let Some(dom) = data.get_mut("domainMonitor").and_then(Value::as_object_mut) {
                fill_string_field(dom, "domainName", values, filled);
            }
        }
        Some("DNSSEC") => {
            if let Some(ds) = data.get_mut("dnssecMonitor").and_then(Value::as_object_mut) {
                fill_string_field(ds, "domainName", values, filled);
            }
        }
        Some("SQL Query") => {
            if let Some(sql) = data.get_mut("sqlMonitor").and_then(Value::as_object_mut) {
                for key in ["password", "username", "host", "databaseName", "query"] {
                    fill_string_field(sql, key, values, filled);
                }
            }
        }
        Some("Database") => {
            if let Some(db) = data
                .get_mut("databaseMonitor")
                .and_then(Value::as_object_mut)
            {
                for key in ["password", "username", "host", "databaseName"] {
                    fill_string_field(db, key, values, filled);
                }
            }
        }
        Some("External Status Page") => {
            if let Some(ext) = data
                .get_mut("externalStatusPageMonitor")
                .and_then(Value::as_object_mut)
            {
                fill_string_field(ext, "statusPageUrl", values, filled);
            }
        }
        _ => {
            // Fallback for unknown monitor types: still substitute destination if present.
            fill_destination(data, values, filled);
        }
    }
}

/// Checks if a serialized monitor object (`monitor_for_probe` output) has a
/// `requestBody` that requires a probe with `AnyRequestBody` capability
/// (`MonitorRequestBody.needsProbeThatSendsAnyBody`).
pub fn request_body_needs_any_body_capability(
    request_body: Option<&str>,
    request_body_format: Option<&str>,
) -> bool {
    let Some(body) = request_body.map(str::trim).filter(|b| !b.is_empty()) else {
        return false;
    };
    if request_body_format.is_some_and(|f| f.eq_ignore_ascii_case("Text")) {
        return true;
    }
    // Older probes (< 17.3.0) fail with "Expected JSONObject" on JSON arrays or scalars.
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(_)) => false,
        Ok(_) => true,
        Err(_) => !body.starts_with('{'),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_api_steps(dest: &str, headers: Value, body: &str, format: Option<&str>) -> Value {
        let mut step = json!({
            "id": "step-1",
            "monitorDestination": {"_type": "URL", "value": dest},
            "requestHeaders": headers,
            "requestBody": body,
        });
        if let (Some(fmt), Some(obj)) = (format, step.as_object_mut()) {
            obj.insert(
                "requestBodyFormat".to_string(),
                Value::String(fmt.to_string()),
            );
        }
        json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {"_type": "MonitorStep", "value": step}
                ]
            }
        })
    }

    #[test]
    fn populates_text_and_totp_secrets_with_json_string_escaping() {
        let mut steps = sample_api_steps(
            "https://api.example.com/v1?key={{monitorSecrets.ApiKey}}",
            json!({"Authorization": "Bearer {{monitorSecrets.ApiKey}}", "X-Otp": "{{monitorSecrets.Mfa}}"}),
            r#"{"password":"{{monitorSecrets.QuotedPass}}","otp":"{{monitorSecrets.Mfa}}"}"#,
            None,
        );
        let secrets = vec![
            DecryptedMonitorSecret {
                id: Uuid::new_v4(),
                project_id: Uuid::new_v4(),
                name: "ApiKey".to_string(),
                secret_value: "sk_live_12345".to_string(),
                secret_type: secret_type::TEXT.to_string(),
                monitor_access: monitor_access::ALL_MONITORS.to_string(),
            },
            DecryptedMonitorSecret {
                id: Uuid::new_v4(),
                project_id: Uuid::new_v4(),
                name: "QuotedPass".to_string(),
                secret_value: "pa\"ss\\word\nline2".to_string(),
                secret_type: secret_type::TEXT.to_string(),
                monitor_access: monitor_access::ALL_MONITORS.to_string(),
            },
            DecryptedMonitorSecret {
                id: Uuid::new_v4(),
                project_id: Uuid::new_v4(),
                name: "Mfa".to_string(),
                secret_value: "otpauth://totp/App:user?secret=JBSWY3DPEHPK3PXP&digits=6&period=30"
                    .to_string(),
                secret_type: secret_type::TOTP.to_string(),
                monitor_access: monitor_access::ALL_MONITORS.to_string(),
            },
        ];

        populate_secrets_in_monitor_steps(&mut steps, Some("API"), &secrets, true);
        let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(
            step["monitorDestination"]["value"],
            "https://api.example.com/v1?key=sk_live_12345"
        );
        assert_eq!(
            step["requestHeaders"]["Authorization"],
            "Bearer sk_live_12345"
        );
        // TOTP seed must NEVER be substituted into header or body text!
        assert_eq!(step["requestHeaders"]["X-Otp"], "{{monitorSecrets.Mfa}}");
        let parsed_body: Value =
            serde_json::from_str(step["requestBody"].as_str().unwrap_or("")).unwrap_or(Value::Null);
        assert_eq!(parsed_body["password"], "pa\"ss\\word\nline2");
        assert_eq!(parsed_body["otp"], "{{monitorSecrets.Mfa}}");
        assert_eq!(step["totpSecrets"]["Mfa"]["secret"], "JBSWY3DPEHPK3PXP");
        assert_eq!(step["totpSecrets"]["Mfa"]["digits"], 6);
        assert_eq!(step["totpSecrets"]["Mfa"]["periodInSeconds"], 30);
        assert!(step["totpSecrets"]["Mfa"].get("period").is_none());
        assert!(step["secretValuesToHide"]
            .as_array()
            .is_some_and(|arr| arr.contains(&json!("sk_live_12345"))));
    }

    #[test]
    fn parses_bare_base32_and_otpauth_totp_secrets() {
        let bare = read_totp_secret("jbsw-y3dp ehpk 3pxp===");
        assert_eq!(
            bare,
            Some(TotpParameters {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: "SHA1".to_string(),
                digits: 6,
                period: 30,
            })
        );
        let uri = read_totp_secret(
            "otpauth://totp/ACME?secret=JBSWY3DPEHPK3PXP&algorithm=SHA256&digits=8&period=60",
        );
        assert_eq!(
            uri,
            Some(TotpParameters {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: "SHA256".to_string(),
                digits: 8,
                period: 60,
            })
        );
        // HOTP is rejected.
        assert!(read_totp_secret("otpauth://hotp/ACME?secret=JBSWY3DPEHPK3PXP").is_none());

        // Stored JSON with canonical `periodInSeconds` up to 3600s and legacy `period` alias.
        let json_canonical = read_totp_secret(
            r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"SHA512","digits":8,"periodInSeconds":3600}"#,
        );
        assert_eq!(
            json_canonical,
            Some(TotpParameters {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: "SHA512".to_string(),
                digits: 8,
                period: 3600,
            })
        );
        let json_legacy = read_totp_secret(
            r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"SHA1","digits":6,"period":600}"#,
        );
        assert_eq!(
            json_legacy,
            Some(TotpParameters {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: "SHA1".to_string(),
                digits: 6,
                period: 600,
            })
        );
        // Period above 3600s or 0 is rejected.
        assert!(read_totp_secret(
            r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"SHA1","digits":6,"periodInSeconds":3601}"#
        )
        .is_none());
        assert!(read_totp_secret(
            r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"SHA1","digits":6,"periodInSeconds":0}"#
        )
        .is_none());
    }

    /// A step whose secrets come to more than a probe is handed for one is left as it is written.
    #[test]
    fn what_the_secrets_of_a_step_come_to_has_a_limit() {
        let secret = DecryptedMonitorSecret {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "Key".to_string(),
            secret_value: "k".repeat(1024 * 1024),
            secret_type: secret_type::TEXT.to_string(),
            monitor_access: monitor_access::ALL_MONITORS.to_string(),
        };
        let filled = |times: usize| {
            let body = "{{monitorSecrets.Key}}".repeat(times);
            let mut steps = sample_api_steps("https://example.com", json!({}), &body, Some("Text"));
            let secrets = std::slice::from_ref(&secret);
            populate_secrets_in_monitor_steps(&mut steps, Some("API"), secrets, true);
            let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
            let body = step["requestBody"].as_str().map(str::len);
            (body, step.get("secretValuesToHide").is_some())
        };
        assert_eq!(filled(4), (Some(4 * 1024 * 1024), true));
        assert_eq!(filled(5), (Some(5 * 22), false));
    }

    /// A secret of letters of more than one byte is no setup key and no link: it is none.
    #[test]
    fn a_secret_in_any_language_is_read_or_refused() {
        for text in [
            "Мой секретный ключ",
            "otpauth:/é/totp/ACME?secret=JBSWY3DPEHPK3PXP",
            "пароль",
            "🔑🔑🔑🔑",
            "123456789é",
        ] {
            assert_eq!(read_totp_secret(text), None, "{text}");
        }
    }

    #[test]
    fn secret_cache_invalidates_project_expires_and_evicts_at_cap() {
        let cache = MonitorSecretCache::new();
        let proj = Uuid::new_v4();
        let mon = Uuid::new_v4();
        let now = Instant::now();
        let sec = DecryptedMonitorSecret {
            id: Uuid::new_v4(),
            project_id: proj,
            name: "K".to_string(),
            secret_value: "v".to_string(),
            secret_type: secret_type::TEXT.to_string(),
            monitor_access: "All Monitors".to_string(),
        };
        cache.insert(mon, vec![sec.clone()], now);
        cache.invalidate_project(proj);
        assert!(cache.get(mon, now).is_none());

        cache
            .by_monitor
            .lock()
            .insert(mon, (now - Duration::from_secs(1), vec![sec]));
        assert!(cache.get(mon, now).is_none());

        {
            let mut g = cache.by_monitor.lock();
            let future = now + Duration::from_secs(60);
            for _ in 0..MAX_CACHE_ENTRIES {
                g.insert(Uuid::new_v4(), (future, Vec::new()));
            }
        }
        cache.insert(Uuid::new_v4(), Vec::new(), now);
        assert_eq!(cache.by_monitor.lock().len(), 1);
    }
}
