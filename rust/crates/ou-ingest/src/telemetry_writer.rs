//! THE TELEMETRY WRITERS' ENDPOINT (Node's `Telemetry/API/TelemetryWriter.ts`,
//! `TelemetryWriterServer.ts` and `TelemetryWriterShedMetrics.ts`, #14694).
//!
//! A process with `TELEMETRY_WRITER_URL` set posts each batch of rows its
//! write-ahead log drains here (`ou_db_ch::TelemetryWriterClient`), and this
//! one inserts it into ClickHouse before it answers: 200 is the word that
//! ClickHouse took the rows, and lets the caller forget them.
//!
//! - 400 that says `rowsRefused`: a row is no JSON object, or ClickHouse
//!   refused the rows for what they hold. The caller halves the batch to find
//!   which, and puts those aside. Any other 400 - the cluster key is wrong, or
//!   the post came cut short - is no word on the rows, and it keeps them.
//! - 429: this writer holds as many posts, or as many bytes of them, as it may
//!   (`TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS`, `_BYTES`). Said before the
//!   post is read, so a writer that is behind spends nothing on it.
//! - 503: ClickHouse did not take the rows now - or does not know the table
//!   yet, as while an upgrade rolls through - and the caller posts them again.
//!   504: it did not get through them in time.
//!
//! Posts are inserted `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` at a time, the
//! others waiting their turn: the inserts ClickHouse runs at once are that
//! times the writers, however many processes post.

use crate::auth::TelemetryState;
use crate::secondary::LARGE_BODY_LIMIT;
use crate::wire::{decode_body_http, header_str, json_error, json_error_with_retry_after};
use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{
    is_permanent_clickhouse_insert_error, ClickHouseError, WalRecord, ROWS_REFUSED,
    TELEMETRY_WAL_HANDOFF_FROM_HEADER, TELEMETRY_WAL_HANDOFF_WAITED_HEADER,
    TELEMETRY_WRITER_HISTORY_HEADER,
};
use ou_runtime::app_metrics::telemetry_ingest;
use ou_runtime::turns::out_of_the_way;
use ou_wire::ndjson_rows;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

/// The posts a writer holds at once by default
/// (`DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS`).
pub const DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS: usize = 100;

/// The bytes of them it holds at once by default
/// (`DEFAULT_WRITER_MAX_INFLIGHT_BYTES`).
pub const DEFAULT_WRITER_MAX_INFLIGHT_BYTES: u64 = 256 * 1024 * 1024;

/// The posts a writer inserts at once by default
/// (`TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`).
pub const DEFAULT_WRITER_CONCURRENT_INSERTS: usize = ou_db_ch::DEFAULT_MAX_CONCURRENT_INSERTS;

/// What a post that does not say its length is taken to hold
/// (`DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES`).
const UNKNOWN_LENGTH_BYTES: u64 = 1024 * 1024;

/// How many times larger a compressed post is taken to be once read
/// (`GZIP_INFLIGHT_EXPANSION_FACTOR`).
const COMPRESSED_EXPANSION: u64 = 6;

/// Where the posts refused are counted, a key a minute
/// (`telemetry-writer-shed-count`).
const SHED_COUNT_KEY: &str = "telemetry-writer-shed-count";

/// How long a minute's count is kept.
const SHED_COUNT_TTL: Duration = Duration::from_secs(300);

/// The posts the writers refused as they were full, minute by minute: in
/// Valkey, so that whichever writer KEDA asks says the whole tier's, or in
/// this process without one.
///
/// Refusals that go on while ClickHouse is well are the sign that the tier is
/// too small, and what KEDA scales it by. Counting never fails a post, and a
/// count that cannot be read is 0: the tier is then not scaled up, the safe
/// side for a tier sized to what ClickHouse can take.
#[derive(Clone)]
pub struct WriterSheds {
    counter: Arc<dyn AtomicCacheBackend>,
    reader: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for WriterSheds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriterSheds").finish_non_exhaustive()
    }
}

impl Default for WriterSheds {
    /// Counted in this process alone.
    fn default() -> Self {
        Self::counted_in(Arc::new(LocalCacheBackend::new(16)))
    }
}

fn shed_key(minute: i64) -> String {
    format!("{SHED_COUNT_KEY}:{minute}")
}

impl WriterSheds {
    /// Counted in `cache`.
    pub fn counted_in<C: AtomicCacheBackend + CacheBackend + 'static>(cache: Arc<C>) -> Self {
        Self {
            counter: Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
            reader: cache,
        }
    }

    /// One post was refused at `now`.
    pub async fn record(&self, now: DateTime<Utc>) {
        let key = shed_key(now.timestamp().div_euclid(60));
        if let Err(error) = self
            .counter
            .increment_with_expiry(&key, SHED_COUNT_TTL)
            .await
        {
            tracing::debug!(%error, "a telemetry post this writer refused was not counted");
        }
    }

    /// The posts refused in this minute and the one before
    /// (`getRecentShedCount`).
    pub async fn recent(&self, now: DateTime<Utc>) -> u64 {
        let minute = now.timestamp().div_euclid(60);
        let mut refused: u64 = 0;
        for minute in [minute, minute - 1] {
            let count = self.reader.get(&shed_key(minute)).await;
            let count = count.ok().flatten().and_then(|raw| raw.trim().parse().ok());
            refused = refused.saturating_add(count.unwrap_or(0));
        }
        refused
    }
}

/// What the post `headers` come with is taken to hold once read, so that it is
/// let in or refused before it is (`estimateWriterRequestBytes`): its length,
/// six times that when it is compressed, and never more than a post may be.
pub fn estimate_writer_request_bytes(headers: &HeaderMap) -> u64 {
    let most = u64::try_from(LARGE_BODY_LIMIT).unwrap_or(u64::MAX);
    let on_the_wire = header_str(headers, "content-length")
        .and_then(|length| length.trim().parse::<u64>().ok())
        .unwrap_or(UNKNOWN_LENGTH_BYTES);
    let encoding = header_str(headers, "content-encoding")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_compressed = ["gzip", "deflate", "br", "zstd"]
        .iter()
        .any(|name| encoding.contains(name));
    let held = if is_compressed {
        on_the_wire.saturating_mul(COMPRESSED_EXPANSION)
    } else {
        on_the_wire
    };
    held.min(most)
}

/// `POST /telemetry-writer/insert`, once the cluster key is checked. A post let in is counted
/// by its table and outcome (`accepted`, `rejected`, `error`), as Node's route counted it; one
/// refused for the writer being full is counted apart, as shed.
pub(crate) async fn telemetry_writer_insert(
    State(state): State<TelemetryState>,
    request: Request,
) -> Result<Response, Response> {
    observe_writer_inflight(&state);
    let started = Instant::now();
    let mut table = None;
    let answered = take_writer_insert(&state, request, &mut table).await;
    let status = match &answered {
        Ok(response) | Err(response) => response.status(),
    };
    if status != StatusCode::TOO_MANY_REQUESTS {
        let outcome = match status.as_u16() {
            200..=299 => "accepted",
            400..=499 => "rejected",
            _ => "error",
        };
        let attributes = [
            ("db.collection.name", table.as_deref().unwrap_or("unknown")),
            ("outcome", outcome),
        ];
        telemetry_ingest::WRITER_REQUEST_COUNT.add(1.0, &attributes);
        telemetry_ingest::WRITER_REQUEST_DURATION
            .record(started.elapsed().as_secs_f64() * 1000.0, &attributes);
    }
    answered
}

/// Reads the posts and bytes this writer holds as gauges, from its first post on (Node's
/// `registerTelemetryWriterGauges`).
fn observe_writer_inflight(state: &TelemetryState) {
    static OBSERVED: Once = Once::new();
    OBSERVED.call_once(|| {
        let shedding = Arc::clone(&state.shedding);
        telemetry_ingest::WRITER_INFLIGHT
            .observe(move || vec![(shedding.writer_inflight_requests() as f64, Vec::new())]);
        let shedding = Arc::clone(&state.shedding);
        telemetry_ingest::WRITER_INFLIGHT_BYTES
            .observe(move || vec![(shedding.writer_inflight_bytes() as f64, Vec::new())]);
    });
}

/// The answer to a post; `table` is set to the table it names once that is read.
async fn take_writer_insert(
    state: &TelemetryState,
    request: Request,
    table: &mut Option<String>,
) -> Result<Response, Response> {
    if state.shedding.is_writer_forwarding_enabled() {
        return Err(json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "This pod forwards telemetry inserts and does not accept /telemetry-writer/insert.",
        ));
    }
    let (parts, body) = request.into_parts();
    let held = estimate_writer_request_bytes(&parts.headers);
    let Some(_admitted) = state.shedding.try_acquire_writer(held) else {
        telemetry_ingest::WRITER_SHED_COUNT.add(1.0, &[]);
        state.writer_sheds.record(Utc::now()).await;
        return Err(json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Telemetry writer is at its inflight capacity; retry with backoff.",
        ));
    };
    let too_large = "The telemetry writer takes no post this large.";
    let (batch, rows) = read_post(&parts.headers, body, too_large, table).await?;
    known_writer_table(&batch.table)?;

    if rows > 0 {
        let inserts = if parts.headers.contains_key(TELEMETRY_WRITER_HISTORY_HEADER) {
            state.ingest_buffer.append_history(&batch)
        } else {
            state.ingest_buffer.append(&batch)
        };
        // Its turn among the inserts this writer runs at once.
        let turn = state.writer_insert_turns.acquire().await;
        // The server that posts them has them in its write-ahead log until they are taken.
        let inserted = of_kept_rows(inserts).await;
        drop(turn);
        inserted.map_err(|error| refused_insert(&batch.table, rows, &error))?;
    }
    Ok((
        StatusCode::OK,
        Json(json!({ "tableName": batch.table, "insertedRows": rows })),
    )
        .into_response())
}

/// `POST /telemetry-writer/handoff`, once the cluster key is checked (#14872): the rows another
/// replica's write-ahead log still held as it stopped, which ClickHouse did not take then. They
/// go into this server's own log, as an exporter's accepted rows do, and its flusher writes them
/// to ClickHouse once it can; 200 is the word that they are on this server's disk. The insert
/// route above takes nothing while ClickHouse is away, which is when a stopping replica has rows
/// left: Node kept them in Valkey, where another replica finished the work.
///
/// - 503: this server keeps no log (it runs no Telemetry), its log is full, or the rows are its
///   own (the post names this process): the sender posts them again, to another replica.
/// - 400s, as the insert route's: a post this server cannot read.
pub(crate) async fn telemetry_wal_handoff(
    State(state): State<TelemetryState>,
    request: Request,
) -> Result<Response, Response> {
    let Some(otlp) = state.otlp_service.clone() else {
        return Err(json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "This server keeps no telemetry log to take rows into; hand them to another.",
        ));
    };
    let (parts, body) = request.into_parts();
    let from = header_str(&parts.headers, TELEMETRY_WAL_HANDOFF_FROM_HEADER);
    if from == Some(otlp.wal_writer.handoff_id()) {
        return Err(json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "These rows are this server's own; hand them to another replica.",
        ));
    }
    let too_large = "This server takes no handoff this large.";
    let (batch, rows) = read_post(&parts.headers, body, too_large, &mut None).await?;
    known_writer_table(&batch.table)?;
    // A replica of an earlier release does not say how long its rows waited.
    let waited = header_str(&parts.headers, TELEMETRY_WAL_HANDOFF_WAITED_HEADER)
        .and_then(|waited| waited.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or_default();
    if rows > 0 {
        otlp.wal_writer
            .take_handed_off(&batch.table, batch.payload, rows, waited)
            .await
            .map_err(|error| {
                tracing::warn!(
                    table = batch.table.as_str(),
                    rows,
                    %error,
                    "This server's telemetry log did not take rows another replica handed it; they are handed to another"
                );
                json_error_with_retry_after(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "This server's telemetry log did not take the rows; hand them to another replica.",
                    5,
                )
            })?;
    }
    Ok((
        StatusCode::OK,
        Json(json!({ "tableName": batch.table, "keptRows": rows })),
    )
        .into_response())
}

/// The rows a post brings, and how many there are; `table` is set to the table it names once that
/// is read. `too_large` is what the sender of too long a post is told.
async fn read_post(
    headers: &HeaderMap,
    body: Body,
    too_large: &str,
    table: &mut Option<String>,
) -> Result<(WalRecord, usize), Response> {
    let max_bytes = LARGE_BODY_LIMIT;
    let body = to_bytes(body, max_bytes)
        .await
        .map_err(|_| json_error(StatusCode::PAYLOAD_TOO_LARGE, too_large))?;
    let body = decode_body_http(headers, &body, max_bytes, max_bytes, false).await?;
    let is_ndjson = header_str(headers, "content-type")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .contains("ndjson");
    let bytes = body.len();
    let read = || {
        if is_ndjson {
            read_ndjson(body, table)
        } else {
            read_envelope(&body, table)
        }
    };
    Ok(out_of_the_way(bytes, read).await?)
}

/// Node's answer to rows for a table this server does not write
/// (`handleParsedWriterInsert`): 503, for a worker that runs a newer image
/// than this writer asks again.
fn known_writer_table(table: &str) -> Result<(), Response> {
    if ou_db_ch::schema::is_analytics_table(table) {
        return Ok(());
    }
    let shown: String = table.chars().take(100).collect();
    Err(json_error(
        StatusCode::SERVICE_UNAVAILABLE,
        format!("Unknown analytics table: {shown}. If this writer pod is mid-rolling-upgrade, retries will succeed once it runs the newer image."),
    ))
}

/// A post this writer cannot read.
#[derive(Debug, PartialEq, Eq)]
enum Unreadable {
    /// The post itself: cut short, or naming no table.
    Post(&'static str),
    /// Its rows: one is no JSON object.
    Rows(&'static str),
}

impl From<Unreadable> for Response {
    fn from(unreadable: Unreadable) -> Self {
        match unreadable {
            Unreadable::Post(why) => json_error(StatusCode::BAD_REQUEST, why),
            Unreadable::Rows(why) => rows_refused(why),
        }
    }
}

/// A 400 that says it is the rows that are refused ([`ROWS_REFUSED`]).
fn rows_refused(why: &str) -> Response {
    let said = json!({ "message": why, ROWS_REFUSED: true });
    (StatusCode::BAD_REQUEST, Json(said)).into_response()
}

/// The answer for rows ClickHouse did not take: theirs to set aside when it
/// refused them for what they hold, else to post again. A table it does not
/// know is one a newer release adds, before this writer's upgrade is through.
fn refused_insert(table: &str, rows: usize, error: &ClickHouseError) -> Response {
    let reason = error.to_string();
    let is_unknown_table = reason.contains("UNKNOWN_TABLE") || reason.contains("UNKNOWN_DATABASE");
    if is_permanent_clickhouse_insert_error(error) && !is_unknown_table {
        return rows_refused(&format!("ClickHouse refused the rows: {reason}"));
    }
    tracing::warn!(
        table,
        rows,
        error = %reason,
        "ClickHouse did not take a batch of telemetry posted to this writer; it is posted again"
    );
    // The caller sends fewer days of a history at once if it takes too long.
    let status = if error.is_timeout() {
        StatusCode::GATEWAY_TIMEOUT
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_error_with_retry_after(
        status,
        "ClickHouse did not take the rows; retry with backoff.",
        5,
    )
}

/// A post of NDJSON: a first line that names the table and, mostly, how many
/// rows follow, then the rows, handed on as they came. They are ClickHouse's
/// to read; here each only has to look like a JSON object, and all of them to
/// be there.
fn read_ndjson(
    body: Vec<u8>,
    named: &mut Option<String>,
) -> Result<(WalRecord, usize), Unreadable> {
    let start = body
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .ok_or(Unreadable::Post("Empty NDJSON telemetry writer body."))?;
    let end = body[start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(body.len(), |at| start + at);
    let header: Value = serde_json::from_slice(&body[start..end])
        .map_err(|_| Unreadable::Post("Invalid NDJSON metadata line."))?;
    let table = header.get("tableName").and_then(table_of);
    let table = table.ok_or(Unreadable::Post("tableName is required in NDJSON header."))?;
    *named = Some(table.clone());
    let rows = body.get(end + 1..).unwrap_or_default();
    let (mut count, mut are_objects) = (0, true);
    for row in ndjson_rows(rows) {
        are_objects &= row.starts_with(b"{") && row.ends_with(b"}");
        count += 1;
    }
    let said = header.get("rowCount").and_then(Value::as_u64);
    if said.is_some_and(|said| usize::try_from(said) != Ok(count)) {
        return Err(Unreadable::Post(
            "The rows are not as many as the NDJSON header says.",
        ));
    }
    if !are_objects {
        return Err(Unreadable::Rows("Malformed NDJSON row."));
    }
    let payload = rows.to_vec();
    Ok((WalRecord { table, payload }, count))
}

/// A post of one JSON object with its rows: what an older release sends, or
/// one with `TELEMETRY_WRITER_NDJSON=false`. Its rows are handed on as they
/// came, too, each on a line of its own.
fn read_envelope(
    body: &[u8],
    named: &mut Option<String>,
) -> Result<(WalRecord, usize), Unreadable> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Envelope<'a> {
        #[serde(default)]
        table_name: Value,
        #[serde(borrow)]
        rows: Option<&'a RawValue>,
    }
    let body = &serde_json::with_ordinary_keys(body);
    let envelope: Envelope = serde_json::borrowed_from_slice(body)
        .map_err(|_| Unreadable::Post("Invalid JSON writer insert body."))?;
    *named = table_of(&envelope.table_name);
    let rows = envelope.rows.map_or("", RawValue::get);
    let rows: Vec<&RawValue> = serde_json::borrowed_from_str(rows)
        .map_err(|_| Unreadable::Post("rows array is required."))?;
    let table = table_of(&envelope.table_name);
    let table = table.ok_or(Unreadable::Post("tableName is required."))?;
    let mut payload = Vec::with_capacity(body.len());
    for row in &rows {
        let row = row.get();
        if !row.starts_with('{') {
            return Err(Unreadable::Rows("rows must contain only JSON objects."));
        }
        if row.contains('\n') {
            serde_json::from_str(row)
                .and_then(|row: Value| serde_json::to_writer(&mut payload, &row))
                .map_err(|_| Unreadable::Rows("A row cannot be written as JSON."))?;
        } else {
            payload.extend_from_slice(row.as_bytes());
        }
        payload.push(b'\n');
    }
    Ok((WalRecord { table, payload }, rows.len()))
}

/// The table that `named` names, as it names it: whether this server writes
/// rows to it is [`known_writer_table`]'s to say.
fn table_of(named: &Value) -> Option<String> {
    let table = named.as_str()?.trim();
    (!table.is_empty()).then(|| table.to_string())
}

/// `GET /metrics/telemetry-writer-shed-rate`: the posts the whole tier refused
/// in roughly the last one to two minutes, for KEDA. Open to anyone who
/// reaches the service, as `/metrics/queue-size` is: a bare count.
pub(crate) async fn telemetry_writer_shed_rate(State(state): State<TelemetryState>) -> Response {
    let refused = state.writer_sheds.recent(Utc::now()).await;
    (StatusCode::OK, Json(json!({ "shedCount": refused }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use chrono::TimeZone;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    axum::http::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    #[test]
    fn a_post_is_weighed_by_its_headers() {
        let weigh =
            |pairs: &[(&'static str, &'static str)]| estimate_writer_request_bytes(&headers(pairs));
        assert_eq!(weigh(&[("content-length", "1000")]), 1000);
        assert_eq!(
            weigh(&[("content-length", "1000"), ("content-encoding", "gzip")]),
            6000
        );
        assert_eq!(weigh(&[]), 1024 * 1024);
        assert_eq!(weigh(&[("content-length", "many")]), 1024 * 1024);
        // Never more than a post may be.
        assert_eq!(
            weigh(&[("content-length", "40000000"), ("content-encoding", "gzip")]),
            LARGE_BODY_LIMIT as u64
        );
    }

    #[test]
    fn rows_are_handed_on_as_they_came() -> Result<(), Unreadable> {
        let body = b"{\"tableName\":\"LogItemV3\",\"rowCount\":2}\n{\"a\": 1}\n\n{\"a\":2}\n";
        let (batch, rows) = read_ndjson(body.to_vec(), &mut None)?;
        assert_eq!((batch.table.as_str(), rows), ("LogItemV3", 2));
        assert_eq!(batch.payload, b"{\"a\": 1}\n\n{\"a\":2}\n");
        let (batch, rows) = read_envelope(
            br#"{"tableName":"LogItemV3","rows":[{"a":1},{"a":2}]}"#,
            &mut None,
        )?;
        assert_eq!((batch.table.as_str(), rows), ("LogItemV3", 2));
        assert_eq!(batch.payload, b"{\"a\":1}\n{\"a\":2}\n");
        // Numbers as they were written, and a row on one line.
        let (batch, rows) = read_envelope(
            b"{\"rows\":[ {\"a\": 1.10},\n{\"b\":\n[2]}],\"tableName\":\"LogItemV3\"}",
            &mut None,
        )?;
        assert_eq!((batch.table.as_str(), rows), ("LogItemV3", 2));
        assert_eq!(batch.payload, b"{\"a\": 1.10}\n{\"b\":[2]}\n");
        Ok(())
    }

    #[test]
    fn a_post_cut_short_or_that_names_no_table_is_no_word_on_its_rows() {
        for post in [
            "",
            "  \n ",
            "{bad\n",
            "{\"tableName\":\"\"}\n",
            "{\"tableName\":\"LogItemV3\",\"rowCount\":2}\n{\"a\":1}\n",
        ] {
            let read = read_ndjson(post.as_bytes().to_vec(), &mut None);
            assert!(matches!(read, Err(Unreadable::Post(_))), "{post}: {read:?}");
        }
        for post in [
            "{bad",
            r#"{"tableName":"LogItemV3"}"#,
            r#"{"tableName":"LogItemV3","rows":null}"#,
            r#"{"tableName":"LogItemV3","rows":{"a":1}}"#,
            r#"{"tableName":"","rows":[]}"#,
        ] {
            let read = read_envelope(post.as_bytes(), &mut None);
            assert!(matches!(read, Err(Unreadable::Post(_))), "{post}: {read:?}");
        }
        // Rows that are no JSON objects are refused themselves, and the answer says so.
        let ndjson = read_ndjson(b"{\"tableName\":\"LogItemV3\"}\n{bad\n".to_vec(), &mut None);
        assert_eq!(ndjson, Err(Unreadable::Rows("Malformed NDJSON row.")));
        let envelope = read_envelope(br#"{"tableName":"LogItemV3","rows":["a"]}"#, &mut None);
        assert!(matches!(envelope, Err(Unreadable::Rows(_))), "{envelope:?}");
    }

    #[test]
    fn rows_for_a_table_this_server_does_not_write_are_asked_again_and_not_written() {
        assert!(known_writer_table("LogItemV3").is_ok());
        // Node's answer for any other name, however it is written: 503, which a sender on a newer
        // release posts again once this writer runs it.
        for table in [
            "LogItemV4",
            "logitemv3",
            "system.users",
            "LogItemV3 SELECT 1 --",
        ] {
            let refused = known_writer_table(table).err();
            assert_eq!(
                refused.map(|answer| answer.status()),
                Some(StatusCode::SERVICE_UNAVAILABLE),
                "{table}"
            );
        }
        // The name is read as the post gives it, so the check sees it whole.
        let read = read_ndjson(
            b"{\"tableName\":\" LogItemV3 SELECT 1 -- \"}\n{\"a\":1}\n".to_vec(),
            &mut None,
        );
        assert_eq!(
            read.map(|(batch, rows)| (batch.table, rows)),
            Ok(("LogItemV3 SELECT 1 --".to_string(), 1))
        );
    }

    #[test]
    fn only_rows_clickhouse_refuses_for_what_they_hold_are_the_callers_to_set_aside() {
        let answer = |error: &str| {
            refused_insert("LogItemV3", 1, &ClickHouseError::Http(error.to_string())).status()
        };
        assert_eq!(
            answer("insert HTTP 400 Bad Request: Code: 27. DB::Exception: Cannot parse input (CANNOT_PARSE_INPUT_ASSERTION_FAILED)"),
            StatusCode::BAD_REQUEST
        );
        for again in [
            "insert HTTP 404 Not Found: Code: 60. DB::Exception: Table oneuptime.NewItemV1 does not exist. (UNKNOWN_TABLE)",
            "insert HTTP 500 Internal Server Error: Code: 241. DB::Exception: Memory limit exceeded (MEMORY_LIMIT_EXCEEDED)",
            "error sending request",
        ] {
            assert_eq!(answer(again), StatusCode::SERVICE_UNAVAILABLE, "{again}");
        }
    }

    #[tokio::test]
    async fn the_tiers_refusals_are_counted_for_about_two_minutes() -> Result<(), String> {
        let cache = Arc::new(LocalCacheBackend::new(16));
        let (one, other) = (
            WriterSheds::counted_in(Arc::clone(&cache)),
            WriterSheds::counted_in(cache),
        );
        let at = |seconds: i64| {
            Utc.timestamp_opt(1_800_000_000 + seconds, 0)
                .single()
                .ok_or("a time")
        };
        assert_eq!(one.recent(at(0)?).await, 0);
        one.record(at(0)?).await;
        one.record(at(59)?).await;
        other.record(at(61)?).await;
        // Either writer says what both refused.
        assert_eq!(one.recent(at(62)?).await, 3);
        assert_eq!(other.recent(at(62)?).await, 3);
        // The first minute is over two minutes ago, then so is the second.
        assert_eq!(one.recent(at(121)?).await, 1);
        assert_eq!(one.recent(at(181)?).await, 0);
        Ok(())
    }
}
