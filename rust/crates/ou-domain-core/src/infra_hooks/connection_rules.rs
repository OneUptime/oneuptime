//! What the rules of every connection a probe collects share - a vCenter's, a storage array's, an
//! XCP-ng pool's, an OpenStack cloud's, a host's - as Node's `<Kind>ConnectionRules` apply them:
//! how a write's settings are read, the binding that keeps a saved secret where it was entered
//! for, and the columns only the server writes, written once a write is saved.
//!
//! A saved secret is write-only: nobody can read it back, whoever may edit the connection
//! included. So it is bound to the address, the probe and the certificate it was entered for
//! ([`SecretBinding`]), and a write that moves any of them asks for it again ([`what_moved`]) -
//! except one that trusts exactly the certificate the probe found at the saved address ("Trust
//! this certificate" on a failed collection).

use crate::probe_pending_work;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_config::each_once;
use ou_db_pg::relation_id;
use ou_db_pg::{find_table, DbError, HookContext, InteractionProps, PgRow, UpdateBy};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::{Postgres, QueryBuilder};
use std::sync::Arc;
use uuid::Uuid;

/// The keys a connection names the probe that collects it under.
pub(super) const COLLECTION_PROBE_KEYS: &[&str] = &["collectionProbeId", "collectionProbe"];

/// When a connection's probe collects it next.
pub(super) const NEXT_COLLECTION: &str = "nextCollectionAt";

/// The status a connection waits under until its probe has tried its settings
/// (`<Kind>CollectionStatus.Pending`).
pub(super) const PENDING: &str = "Pending";

const FINGERPRINT_MESSAGE: &str = "The trusted certificate fingerprint must be a SHA-256 fingerprint: 64 hexadecimal characters, such as AB:CD:EF:... .";

/// A write refused in `message`'s words.
pub(super) fn refuse(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

pub(super) use crate::cloud_shared::select_of;

/// The text `row` holds under `key`.
pub(super) fn text<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// The words a column holds, trimmed; none when it holds none.
pub(super) fn words_in(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).map(js::trim).unwrap_or("")
}

/// `String(value)`, for a value a write sets.
pub(super) fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => js::to_string(other),
    }
}

/// Whether a write gives a secret: text, and not the empty field an edit form sends for "keep
/// the saved one".
pub(super) fn is_given(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
}

/// Whether `row` says `column` is true.
pub(super) fn is_true(row: &Map<String, Value>, column: &str) -> bool {
    row.get(column) == Some(&Value::Bool(true))
}

/// The id `row` holds under `column`.
pub(super) fn id_in(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column).and_then(relation_id::read)
}

/// The id `row` holds under `column`, as a UUID.
pub(super) fn uuid_in(row: &Map<String, Value>, column: &str) -> Option<Uuid> {
    id_in(row, column).and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// The project a write is made in: the one it names, else the request's.
pub(super) fn project_of(data: &Map<String, Value>, props: &InteractionProps) -> Option<String> {
    id_in(data, "projectId").or_else(|| props.normalized_tenant_id())
}

const FORBIDDEN_HOST_NAMES: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "ip6-localhost",
    "ip6-loopback",
    "metadata",
    "metadata.google.internal",
    "metadata.goog",
    "instance-data",
    "instance-data.ec2.internal",
];
const FORBIDDEN_IP_ADDRESSES: &[&str] = &["fd00:ec2::254", "100.100.100.200"];

fn ipv4_octets(host: &str) -> Option<[u32; 4]> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0u32; 4];
    for (slot, part) in octets.iter_mut().zip(parts) {
        if !(1..=3).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    Some(octets)
}

/// `isForbiddenIpv4`: this network, loopback, link-local.
fn is_forbidden_ipv4(octets: [u32; 4]) -> bool {
    octets[0] == 0 || octets[0] == 127 || (octets[0] == 169 && octets[1] == 254)
}

/// `isForbiddenIpv6`.
fn is_forbidden_ipv6(address: &str) -> bool {
    let lower = address.to_lowercase();
    if lower == "::" || lower == "::1" {
        return true;
    }
    let first = lower.split(':').next().unwrap_or_default();
    if let [b'f', b'e', b'8' | b'9' | b'a' | b'b', _] = first.as_bytes() {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("::ffff:") {
        if let Some(octets) = ipv4_octets(rest) {
            return is_forbidden_ipv4(octets);
        }
        let groups: Vec<&str> = rest.split(':').collect();
        if let [high, low] = groups.as_slice() {
            if let (Ok(high), Ok(low)) =
                (u32::from_str_radix(high, 16), u32::from_str_radix(low, 16))
            {
                return is_forbidden_ipv4([high / 256, high % 256, low / 256, low % 256]);
            }
        }
    }
    false
}

/// `VMwareVCenterAddress.isForbiddenHost`: loopback, link-local and cloud metadata addresses.
pub(super) fn is_forbidden_host(host: &str) -> bool {
    let mut host = js::trim(host).to_lowercase();
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = host[1..host.len() - 1].to_string();
    }
    if let Some(stripped) = host.strip_suffix('.') {
        host = stripped.to_string();
    }
    if host.is_empty() {
        return true;
    }
    if FORBIDDEN_HOST_NAMES.contains(&host.as_str()) || host.ends_with(".localhost") {
        return true;
    }
    if FORBIDDEN_IP_ADDRESSES.contains(&host.as_str()) {
        return true;
    }
    if let Some(octets) = ipv4_octets(&host) {
        return is_forbidden_ipv4(octets);
    }
    host.contains(':') && is_forbidden_ipv6(&host)
}

/// An address a person typed for a server a probe logs in to, as WHATWG URL reads it: https,
/// with no user, password or query in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TypedAddress {
    /// The host in lower case: a name without its trailing dot, an IPv6 address without brackets.
    pub(super) host: String,
    /// The port, when the address names one other than https's own.
    pub(super) port: Option<u16>,
    /// The path, without trailing slashes.
    pub(super) path: String,
}

/// Why a typed address cannot be used, for each kind of connection to say in its own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AddressFault {
    /// Nothing was typed.
    Empty,
    /// Plain http: a secret is never sent unencrypted.
    Http,
    /// It is not an address, or holds a query or a fragment.
    Invalid,
    /// It holds a user name or a password, which have fields of their own.
    Credentials,
    /// A loopback, link-local or cloud metadata host, which no probe connects to.
    Forbidden,
}

/// Reads what a person typed as an address, with or without its `https://`. The host is checked
/// apart ([`TypedAddress::check_host`]), after the path, which each kind has its own rule for.
pub(super) fn read_address(input: &str) -> Result<TypedAddress, AddressFault> {
    let raw = js::trim(input);
    if raw.is_empty() {
        return Err(AddressFault::Empty);
    }
    if raw.chars().any(js::is_space) {
        return Err(AddressFault::Invalid);
    }
    let scheme = raw.find("://").and_then(|at| {
        let scheme = &raw[..at];
        let mut chars = scheme.chars();
        let is_scheme = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
        is_scheme.then(|| scheme.to_lowercase())
    });
    let candidate = match scheme.as_deref() {
        Some("http") => return Err(AddressFault::Http),
        Some("https") => raw.to_string(),
        Some(_) => return Err(AddressFault::Invalid),
        None if raw.starts_with("//") => format!("https:{raw}"),
        None => format!("https://{raw}"),
    };
    let parsed = url::Url::parse(&candidate).map_err(|_| AddressFault::Invalid)?;
    if !parsed.username().is_empty() || parsed.password().is_some() || raw.contains('@') {
        return Err(AddressFault::Credentials);
    }
    if raw.contains('?') || raw.contains('#') {
        return Err(AddressFault::Invalid);
    }
    let host = parsed.host_str().unwrap_or_default().to_lowercase();
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(&host);
    Ok(TypedAddress {
        // A trailing dot names the same host; keep one spelling of it.
        host: host.strip_suffix('.').unwrap_or(host).to_string(),
        port: parsed.port(),
        path: parsed.path().trim_end_matches('/').to_string(),
    })
}

impl TypedAddress {
    /// That the address names a host, and not one no probe connects to.
    pub(super) fn check_host(&self) -> Result<(), AddressFault> {
        if self.host.is_empty() {
            return Err(AddressFault::Invalid);
        }
        if is_forbidden_host(&self.host) {
            return Err(AddressFault::Forbidden);
        }
        Ok(())
    }

    /// `https://host[:port]`.
    pub(super) fn https_url(&self, port: Option<u16>) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match port {
            Some(port) => format!("https://{host}:{port}"),
            None => format!("https://{host}"),
        }
    }
}

/// `VMwareCertificateFingerprint.normalize`: a SHA-256 fingerprint as `AB:CD:...`, whichever
/// way it was written, or `None` when it is not one.
pub(super) fn normalize_fingerprint(input: &str) -> Option<String> {
    let value = js::trim(input);
    if value.is_empty() {
        return None;
    }
    // A leading "SHA256 Fingerprint=" or "sha-256:" is dropped.
    let lower = value.to_lowercase();
    let mut rest = value;
    if lower.starts_with("sha256") || lower.starts_with("sha-256") {
        let skip = if lower.starts_with("sha-256") { 7 } else { 6 };
        let mut tail = value[skip..].trim_start_matches(js::is_space);
        if tail.to_lowercase().starts_with("fingerprint") {
            tail = tail["fingerprint".len()..].trim_start_matches(js::is_space);
        }
        tail = tail.strip_prefix([':', '=']).unwrap_or(tail);
        rest = tail.trim_start_matches(js::is_space);
    }
    let hex: String = rest
        .chars()
        .filter(|c| !(js::is_space(*c) || *c == ':' || *c == '-'))
        .collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let upper = hex.to_uppercase();
    Some(
        upper
            .as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).into_owned())
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// The trusted certificate a write sets, in its one spelling: blank is none, anything else a
/// SHA-256 fingerprint.
pub(super) fn fingerprint_setting(raw: &Value) -> Result<Value, DbError> {
    match raw {
        Value::Null => Ok(Value::Null),
        Value::String(text) if js::trim(text).is_empty() => Ok(Value::Null),
        raw => normalize_fingerprint(&as_text(raw))
            .map(Value::String)
            .ok_or_else(|| refuse(FINGERPRINT_MESSAGE)),
    }
}

/// The interval a write sets, a whole number of minutes from `min` to `max` whether sent as a
/// number or as text, or `refusal`.
pub(super) fn interval_setting(
    raw: &Value,
    (min, max): (i64, i64),
    refusal: &str,
) -> Result<Value, DbError> {
    let minutes = match raw {
        Value::String(text) => Some(js::string_to_number(text)),
        Value::Number(number) => number.as_f64(),
        _ => None,
    };
    minutes
        .filter(|minutes| {
            minutes.fract() == 0.0 && *minutes >= min as f64 && *minutes <= max as f64
        })
        .map(|minutes| json!(minutes as i64))
        .ok_or_else(|| refuse(refusal))
}

/// Normalizes `trustedCertificateFingerprint` and `collectionIntervalInMinutes` in place when
/// present on `data`, shared across storage array, vCenter, and XCP-ng connection rules.
pub(super) fn normalize_fingerprint_and_interval(
    data: &mut PgRow,
    interval_bounds: (i64, i64),
    interval_message: &str,
) -> Result<(), DbError> {
    if let Some(raw) = data.get("trustedCertificateFingerprint") {
        let fingerprint = fingerprint_setting(raw)?;
        data.insert("trustedCertificateFingerprint".to_string(), fingerprint);
    }
    if let Some(raw) = data.get("collectionIntervalInMinutes") {
        let minutes = interval_setting(raw, interval_bounds, interval_message)?;
        data.insert("collectionIntervalInMinutes".to_string(), minutes);
    }
    Ok(())
}

/// Normalizes a non-null text column on `data` in place: trims JS whitespace, enforces an optional
/// UTF-16 length cap, and writes `Value::Null` when blank.
pub(super) fn normalize_trimmed_text_field(
    data: &mut PgRow,
    column: &str,
    max_length: Option<(usize, &str)>,
) -> Result<(), DbError> {
    if let Some(raw) = data.get(column).filter(|value| !value.is_null()) {
        let trimmed = js::trim(&as_text(raw)).to_string();
        if let Some((limit, refusal)) = max_length {
            if js::length(&trimmed) > limit {
                return Err(refuse(refusal));
            }
        }
        let value = if trimmed.is_empty() {
            Value::Null
        } else {
            Value::String(trimmed)
        };
        data.insert(column.to_string(), value);
    }
    Ok(())
}

/// Parses and deduplicates a list of SHA-256 certificate fingerprints while preserving order.
pub(super) fn normalize_dedup_fingerprints(
    items: &[Value],
    item_message: &str,
) -> Result<Vec<String>, DbError> {
    let fingerprints = items
        .iter()
        .map(|item| item.as_str().and_then(normalize_fingerprint));
    let fingerprints: Option<Vec<String>> = fingerprints.collect();
    fingerprints
        .map(each_once)
        .ok_or_else(|| refuse(item_message))
}

/// The fingerprint of the certificate the probe found at the saved address.
pub(super) fn presented_fingerprint(row: &PgRow) -> Option<&str> {
    row.get("presentedCertificate")
        .and_then(|certificate| certificate.get("fingerprint256"))
        .and_then(Value::as_str)
}

/// Where a saved secret may be sent (`<Kind>SecretBinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SecretBinding {
    /// `host:port` of the address, none for one that is not an address.
    pub(super) endpoint_key: Option<String>,
    /// The probe, in lower case.
    pub(super) probe: Option<String>,
    /// The trusted certificate, in its one spelling.
    pub(super) fingerprint: Option<String>,
}

impl SecretBinding {
    /// The binding of a connection to `endpoint_key`, through `probe`, trusting `fingerprint`.
    pub(super) fn new(
        endpoint_key: Option<String>,
        probe: Option<&str>,
        fingerprint: Option<&str>,
    ) -> Self {
        Self {
            endpoint_key,
            probe: probe
                .filter(|probe| !probe.is_empty())
                .map(str::to_lowercase),
            fingerprint: fingerprint.and_then(normalize_fingerprint),
        }
    }
}

/// What of a binding moved, so a saved secret is asked for again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Moved {
    /// The address: a secret sent there would be handed to another server.
    Address,
    /// The probe: a secret sent through it would be handed to another probe.
    Probe,
    /// The trusted certificate, to another one.
    Certificate,
}

/// What `next` moves of `saved` that a saved secret may not follow (`getRebindRefusal`), or
/// `None` when it stays where it was entered for. Trusting exactly the certificate `presented`
/// at the saved address, through the saved probe, moves nothing: it is not one an editor chose.
/// Going back to trusting no certificate of its own is stricter, so it moves nothing either.
pub(super) fn what_moved(
    saved: &SecretBinding,
    next: &SecretBinding,
    presented: Option<&str>,
) -> Option<Moved> {
    if saved.endpoint_key != next.endpoint_key {
        return Some(Moved::Address);
    }
    if saved.probe != next.probe {
        return Some(Moved::Probe);
    }
    if next.fingerprint.is_none()
        || next.fingerprint == saved.fingerprint
        || next.fingerprint == presented.and_then(normalize_fingerprint)
    {
        return None;
    }
    Some(Moved::Certificate)
}

/// Reads the one row of `table_name` that `query` names, as OneUptime, with its secrets.
pub(super) async fn read_one(
    ctx: HookContext<'_>,
    table_name: &'static str,
    query: Value,
    columns: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table metadata missing.")))?;
    let found = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select_of(columns)),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// How many of a kind's tests may wait or run at once in a project, hosts' aside
/// (`MAX_ACTIVE_<KIND>_CONNECTION_TESTS_PER_PROJECT`).
pub(super) const MAX_ACTIVE_TESTS_PER_PROJECT: u64 = 5;
/// What a test past those is told.
pub(super) const TOO_MANY_TESTS_MESSAGE: &str = "Several connection tests are still running in this project. Wait for them to finish, then test again.";

/// Refuses a connection test in `refusal`'s words while `most` of its kind wait or run in the
/// project.
pub(super) async fn check_active_tests(
    ctx: HookContext<'_>,
    project: &str,
    most: u64,
    refusal: &str,
) -> Result<(), DbError> {
    let query = json!({
        "projectId": project,
        "status": { "_type": "Includes", "value": ["Pending", "Running"] },
    });
    let active = ctx
        .service
        .count_by(
            ctx.table,
            query.as_object().cloned().unwrap_or_default(),
            Some(most),
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    if active.count >= most {
        return Err(refuse(refusal));
    }
    Ok(())
}

/// A value the server writes into a column of its own.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ServerValue {
    Null,
    Bool(bool),
    Text(String),
    Json(Value),
    At(DateTime<Utc>),
}

impl ServerValue {
    /// `Pending`.
    pub(super) fn pending() -> Self {
        Self::Text(PENDING.to_string())
    }
}

/// Writes the columns only the server writes of the row `id`, as OneUptime and running no hooks
/// (`updateColumnsByIdWithoutHooks`), adding one to `bump` in the same statement when it is named
/// (`atomicAddToColumnsByIdWithoutHooks`): the settings version a probe's report is held to, so
/// one made with the old settings cannot land over the new ones. Nothing is written when there is
/// nothing to write.
pub(super) async fn write_server_columns(
    ctx: HookContext<'_>,
    table: &'static str,
    id: Uuid,
    values: Vec<(&'static str, ServerValue)>,
    bump: Option<&'static str>,
) -> Result<(), DbError> {
    if values.is_empty() && bump.is_none() {
        return Ok(());
    }
    let pool = ctx.service.primary_pool().ok_or_else(|| {
        DbError::Database(format!(
            "The server's own columns of {table} are kept in PostgreSQL, which this server has none of."
        ))
    })?;
    let mut statement: QueryBuilder<Postgres> =
        QueryBuilder::new(format!(r#"UPDATE "{table}" SET "#));
    let mut is_first = true;
    let mut next = |statement: &mut QueryBuilder<Postgres>, column: &str| {
        if !std::mem::take(&mut is_first) {
            statement.push(", ");
        }
        statement.push(format!(r#""{column}" = "#));
    };
    for (column, value) in values {
        next(&mut statement, column);
        match value {
            ServerValue::Null => {
                statement.push("NULL");
            }
            ServerValue::Bool(value) => {
                statement.push_bind(value);
            }
            ServerValue::Text(value) => {
                statement.push_bind(value);
            }
            ServerValue::Json(value) => {
                statement.push_bind(sqlx::types::Json(value));
            }
            ServerValue::At(value) => {
                statement.push_bind(value);
            }
        }
    }
    if let Some(column) = bump {
        next(&mut statement, column);
        statement.push(format!(r#"COALESCE("{column}", 0) + 1"#));
    }
    statement.push(r#" WHERE "_id" = "#);
    statement.push_bind(id);
    statement.build().execute(pool).await.map_err(|error| {
        tracing::error!(%table, %id, %error, "Could not record what a saved write decided.");
        DbError::Database(error.to_string())
    })?;
    Ok(())
}

/// The server's own columns of a connection its probe has to try again: waiting, with no error,
/// and due now rather than an interval from now.
pub(super) fn collect_again(now: DateTime<Utc>) -> Vec<(&'static str, ServerValue)> {
    vec![
        ("collectionStatus", ServerValue::pending()),
        ("collectionErrorCode", ServerValue::Null),
        ("collectionError", ServerValue::Null),
        ("presentedCertificate", ServerValue::Null),
        (NEXT_COLLECTION, ServerValue::At(now)),
    ]
}

/// The server's own columns of a connection no probe collects any more.
pub(super) fn collect_no_more() -> Vec<(&'static str, ServerValue)> {
    vec![
        ("collectionStatus", ServerValue::Null),
        ("collectionErrorCode", ServerValue::Null),
        ("collectionError", ServerValue::Null),
        ("presentedCertificate", ServerValue::Null),
        (NEXT_COLLECTION, ServerValue::Null),
    ]
}

/// When the run that the column `next` plans is due once `interval` is `minutes`, in the SQL of
/// that write: as long after the last run as the new interval says, and at once when that has
/// passed. What is due already stays so. It can have been asked for.
pub(super) fn planned_anew(next: &str, interval: &str, minutes: i64) -> String {
    format!(
        r#"CASE WHEN "{next}" > now()
             THEN "{next}" + make_interval(mins => {minutes} - "{interval}") ELSE "{next}" END"#
    )
}

/// Plans the run in the column `next` anew where `update_by` writes its `interval`.
pub(super) fn plan_anew(update_by: &mut UpdateBy, next: &str, interval: &str) {
    if let Some(minutes) = update_by.data.get(interval).and_then(Value::as_i64) {
        let plan = planned_anew(next, interval, minutes);
        update_by.row_write_sql.insert(next.to_string(), plan);
    }
}

/// Plans the next collection anew where `update_by` writes how often there is one.
pub(super) fn plan_collection_anew(update_by: &mut UpdateBy) {
    plan_anew(update_by, NEXT_COLLECTION, "collectionIntervalInMinutes");
}

/// Tells `probe` that `feature` has work for it, so it polls within seconds rather than at its
/// fallback poll (#12300). Nothing to tell without a probe, or without a cache to tell it by.
pub(super) async fn wake(
    cache: Option<&Arc<dyn CacheBackend>>,
    probe: Option<String>,
    feature: &str,
) {
    if let (Some(cache), Some(probe)) = (cache, probe) {
        probe_pending_work::mark_pending(cache.as_ref(), &probe, feature).await;
    }
}

/// Tells the probe the row `id` names under `column` now that `feature` has work for it: one a
/// connection was moved to may hold no hint of it at all (#12511).
pub(super) async fn wake_probe_of(
    ctx: HookContext<'_>,
    cache: Option<&Arc<dyn CacheBackend>>,
    id: Uuid,
    column: &'static str,
    feature: &str,
) -> Result<(), DbError> {
    if cache.is_none() {
        return Ok(());
    }
    let query = json!({ "_id": id.to_string() });
    let row = read_one(ctx, ctx.table.table_name, query, &["_id", column]).await?;
    wake(cache, row.and_then(|row| id_in(&row, column)), feature).await;
    Ok(())
}

/// Writes the line of a resource's feed that says what of its connection changed, and who
/// changed it. A line not written fails no write.
pub(super) async fn record_in_feed(
    ctx: HookContext<'_>,
    feed: FeedTable,
    event_type: &str,
    record: Uuid,
    project: Option<String>,
    (color, markdown): (&str, String),
    user: Option<String>,
) {
    let Some(project) = project else {
        return;
    };
    create_feed_item(
        ctx.service,
        feed,
        FeedItem {
            record_id: record.to_string(),
            project_id: project,
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown,
            display_color: Some(color.to_string()),
            user_id: user,
            ..FeedItem::default()
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(endpoint: &str, probe: &str, fingerprint: Option<&str>) -> SecretBinding {
        SecretBinding::new(Some(endpoint.to_string()), Some(probe), fingerprint)
    }

    #[test]
    fn a_secret_stays_where_it_was_entered_for() {
        let (first, second) = ("AB".repeat(32), "CD".repeat(32));
        let saved = binding("a:443", "P", Some(&first));
        assert_eq!(what_moved(&saved, &saved, None), None);
        assert_eq!(
            what_moved(&saved, &binding("b:443", "p", Some(&first)), Some(&first)),
            Some(Moved::Address)
        );
        assert_eq!(
            what_moved(&saved, &binding("a:443", "q", Some(&first)), Some(&first)),
            Some(Moved::Probe)
        );
        let trusting_another = binding("a:443", "p", Some(&second));
        assert_eq!(
            what_moved(&saved, &trusting_another, None),
            Some(Moved::Certificate)
        );
        // The certificate the probe found there is not one an editor chose.
        assert_eq!(
            what_moved(&saved, &trusting_another, Some(&second.to_lowercase())),
            None
        );
        // Trusting none of its own any more is stricter.
        assert_eq!(what_moved(&saved, &binding("a:443", "p", None), None), None);
    }

    #[test]
    fn an_address_is_read_as_whatwg_url_reads_it() {
        let read = |input: &str| {
            let address = read_address(input)?;
            address.check_host()?;
            Ok((address.https_url(address.port), address.path))
        };
        let is = |url: &str, path: &str| Ok((url.to_string(), path.to_string()));
        assert_eq!(
            read(" Host.Example.com. "),
            is("https://host.example.com", "")
        );
        assert_eq!(read("https://h:443/a/"), is("https://h", "/a"));
        assert_eq!(read("//h:8443"), is("https://h:8443", ""));
        assert_eq!(
            read("[2001:DB8::5]:9443"),
            is("https://[2001:db8::5]:9443", "")
        );
        assert_eq!(read(" "), Err(AddressFault::Empty));
        assert_eq!(read("HTTP://h"), Err(AddressFault::Http));
        assert_eq!(read("u@h"), Err(AddressFault::Credentials));
        for input in ["ftp://h", "a b", "h?x", "h#x", "https://"] {
            assert_eq!(read(input), Err(AddressFault::Invalid), "{input}");
        }
        for input in [
            "localhost",
            "a.localhost",
            "127.1.2.3",
            "0.0.0.0",
            "169.254.169.254",
            "[::1]",
            "[fe80::1]",
            "[::ffff:127.0.0.1]",
            "metadata.google.internal",
        ] {
            assert_eq!(read(input), Err(AddressFault::Forbidden), "{input}");
        }
        // The addresses of a link, fe80 to febf, and nothing that only looks like one.
        for (host, is_forbidden) in [
            ("fe80::1", true),
            ("FEBF::1", true),
            ("fec0::1", false),
            ("fe7f::1", false),
            ("feé::1", false),
        ] {
            assert_eq!(is_forbidden_host(host), is_forbidden, "{host}");
        }
    }

    #[test]
    fn an_interval_is_read_as_a_number_or_as_text() {
        let read = |raw: Value| interval_setting(&raw, (1, 60), "Every 1 to 60 minutes.");
        assert_eq!(read(json!(5)), Ok(json!(5)));
        assert_eq!(read(json!("15")), Ok(json!(15)));
        for raw in [json!(0), json!(61), json!(2.5), json!("often"), Value::Null] {
            assert_eq!(
                read(raw.clone()),
                Err(refuse("Every 1 to 60 minutes.")),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_blank_fingerprint_is_none_and_anything_else_a_sha_256() {
        assert_eq!(fingerprint_setting(&Value::Null), Ok(Value::Null));
        assert_eq!(fingerprint_setting(&json!("  ")), Ok(Value::Null));
        assert_eq!(
            fingerprint_setting(&json!("ab".repeat(32))),
            Ok(json!(vec!["AB"; 32].join(":")))
        );
        assert_eq!(
            fingerprint_setting(&json!("ab")),
            Err(refuse(FINGERPRINT_MESSAGE))
        );
    }

    #[test]
    fn many_entries_of_a_connection_are_read_in_a_time_in_line_with_their_number(
    ) -> Result<(), DbError> {
        let prints: Vec<String> = (0..300_000).map(|n| format!("{n:064X}")).collect();
        let twice: Vec<Value> = prints
            .iter()
            .chain(&prints[..1])
            .map(|print| json!(print))
            .collect();
        let kept = normalize_dedup_fingerprints(&twice, FINGERPRINT_MESSAGE)?;
        assert_eq!(kept.len(), prints.len());
        Ok(())
    }
}
