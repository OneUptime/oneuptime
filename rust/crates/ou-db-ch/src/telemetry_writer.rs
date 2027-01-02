//! The telemetry writers' client (Node's `TelemetryWriterClient.ts`, #14694).
//!
//! An install can run a tier of telemetry writers (`telemetryWriter.enabled`
//! in the Helm chart, the `telemetry-writer` profile of Docker Compose's scale
//! overlay). A process with `TELEMETRY_WRITER_URL` set then posts each batch
//! its write-ahead log drains to a writer, which inserts it, rather than
//! inserting it into ClickHouse itself: the inserts ClickHouse runs at once
//! are the writers', however many processes take telemetry in.
//!
//! A batch goes as NDJSON: a first line of JSON naming the table, a token and
//! the rows' count, then the rows as the JSONEachRow lines ClickHouse takes
//! (`TELEMETRY_WRITER_NDJSON=false` posts them in one JSON envelope, as the
//! releases before NDJSON read them). The answer is the writer's word that
//! ClickHouse took the rows. Without it - the writer is busy (429), away, or
//! could not insert them - they stay in this process's log, which posts them
//! again. ClickHouse knows a batch it has stored by its rows, so one whose
//! answer was lost is not stored a second time (`client/shards.rs`). Rows the
//! writer says ClickHouse refuses for what they hold ([`ROWS_REFUSED`]) are
//! handled as ClickHouse's own such refusals are: halved to find which, and
//! those set aside.

use crate::client::{collection_name, split_ndjson_bytes, ClickHouseError};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_config::{ConfigWarning, EnvSource};
use ou_http_kit::{InternalServiceClient, MeasuredRequestExt};
use ou_runtime::app_metrics::http::ClientTarget;
use ou_runtime::app_metrics::telemetry_ingest;
use ou_runtime::turns::out_of_the_way;
use ou_wire::ndjson_rows;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::io::Write;
use std::time::Duration;

/// What a writer's 400 says beside its message when it is the rows that are
/// refused. Without it - the cluster key is wrong, or an older release
/// answered - the rows are kept, as they may be taken yet.
pub const ROWS_REFUSED: &str = "rowsRefused";

/// Where a writer takes inserts (`TELEMETRY_WRITER_INSERT_ROUTE`).
pub const TELEMETRY_WRITER_INSERT_ROUTE: &str = "/telemetry-writer/insert";

/// The header that says of the rows of an insert that they are of a history, which the writer
/// writes apart from others' rows. A writer of an earlier release does not know it.
pub const TELEMETRY_WRITER_HISTORY_HEADER: &str = "x-oneuptime-history";

/// Where a replica takes the rows another hands it as it stops, into its own write-ahead log
/// (#14872): the insert route inserts into ClickHouse before it answers, so it takes nothing
/// while ClickHouse is away, which is when a stopping replica has rows left.
pub const TELEMETRY_WAL_HANDOFF_ROUTE: &str = "/telemetry-writer/handoff";

/// The header a handoff names the process that sends it with, so that a replica refuses the
/// rows it would hand itself as it stops.
pub const TELEMETRY_WAL_HANDOFF_FROM_HEADER: &str = "x-oneuptime-handoff-from";

/// The header a handoff says with how long ago, in milliseconds, its rows were received: they
/// wait to be stored since then, whichever replica's log they are in (#18654).
pub const TELEMETRY_WAL_HANDOFF_WAITED_HEADER: &str = "x-oneuptime-handoff-waited-ms";

/// How long one post may take by default: the writer holds it until ClickHouse
/// took the rows.
const DEFAULT_REQUEST_TIMEOUT_MS: i64 = 90_000;

/// The most bytes of a post by default, before compression: well under the 50
/// MB a writer reads.
const DEFAULT_MAX_BODY_BYTES: i64 = 30_000_000;

/// A post smaller than this is not worth compressing
/// (`TELEMETRY_WRITER_GZIP_THRESHOLD_BYTES`).
const GZIP_THRESHOLD_BYTES: usize = 4096;

/// How this process posts to the telemetry writers (`TELEMETRY_WRITER_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryWriterSettings {
    /// `TELEMETRY_WRITER_URL`, without a slash at its end.
    pub url: String,
    /// `TELEMETRY_WRITER_REQUEST_TIMEOUT_MS`: how long a post may take
    /// (default 90 s).
    pub request_timeout: Duration,
    /// `TELEMETRY_WRITER_MAX_BODY_BYTES`: a batch of more goes in several
    /// posts (default 30 MB).
    pub max_body_bytes: usize,
    /// `TELEMETRY_WRITER_COMPRESS`: whether posts are gzipped (default true).
    pub compresses: bool,
    /// `TELEMETRY_WRITER_NDJSON`: whether rows go as NDJSON (default), or in
    /// one JSON envelope.
    pub posts_ndjson: bool,
}

impl TelemetryWriterSettings {
    /// The settings `env` gives, when `TELEMETRY_WRITER_URL` names writers.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Option<Self> {
        Self::from_env_at("TELEMETRY_WRITER_URL", env, warnings)
    }

    /// The settings a replica hands what its log holds with as it stops, when
    /// `TELEMETRY_WAL_HANDOFF_URL` names the replicas (#14872): posted as the writers'
    /// inserts are (`TELEMETRY_WRITER_*`).
    pub fn handoff_from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Option<Self> {
        Self::from_env_at("TELEMETRY_WAL_HANDOFF_URL", env, warnings)
    }

    fn from_env_at(
        url_key: &str,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Option<Self> {
        let url = env.get_non_empty(url_key)?;
        let mut whole = |key: &str, default: i64| {
            let value = env.parse_int(key, default, Some(1), None, warnings);
            u64::try_from(value).unwrap_or(1)
        };
        let timeout_ms = whole(
            "TELEMETRY_WRITER_REQUEST_TIMEOUT_MS",
            DEFAULT_REQUEST_TIMEOUT_MS,
        );
        let max_body_bytes = whole("TELEMETRY_WRITER_MAX_BODY_BYTES", DEFAULT_MAX_BODY_BYTES);
        Some(Self {
            url: url.trim_end_matches('/').to_string(),
            request_timeout: Duration::from_millis(timeout_ms),
            max_body_bytes: usize::try_from(max_body_bytes).unwrap_or(usize::MAX),
            compresses: env.parse_switch("TELEMETRY_WRITER_COMPRESS", true, false, warnings),
            posts_ndjson: env.parse_switch("TELEMETRY_WRITER_NDJSON", true, false, warnings),
        })
    }
}

/// What a post sends.
struct PostBody {
    bytes: Vec<u8>,
    is_gzipped: bool,
    /// How long it is before it is gzipped.
    plain_bytes: usize,
}

/// Posts batches of rows to the telemetry writers.
#[derive(Debug, Clone)]
pub struct TelemetryWriterClient {
    settings: TelemetryWriterSettings,
    http: InternalServiceClient,
}

impl TelemetryWriterClient {
    /// A client of the writers `settings` names, presenting `cluster_key`.
    pub fn new(
        settings: TelemetryWriterSettings,
        cluster_key: &str,
    ) -> Result<Self, ClickHouseError> {
        let http = InternalServiceClient::new(cluster_key, settings.request_timeout)
            .map_err(|error| ClickHouseError::Http(format!("the telemetry writers: {error}")))?;
        Ok(Self { settings, http })
    }

    /// Where the writers are.
    pub fn url(&self) -> &str {
        &self.settings.url
    }

    /// Has the writers insert `rows`, the JSONEachRow lines of `table`: in
    /// posts of at most `max_body_bytes`, one after the other, each halved
    /// between two rows while it is larger. Rows `of_a_history` it writes
    /// apart from others.
    pub async fn insert(
        &self,
        table: &str,
        rows: &[u8],
        of_a_history: bool,
    ) -> Result<(), ClickHouseError> {
        let posts = self.posts_of(rows).await;
        if posts.len() > 1 {
            // A batch too large for one post (Node's `countSplit`).
            telemetry_ingest::WRITER_FORWARD_SPLITS_COUNT.add(
                (posts.len() - 1) as f64,
                &[("db.collection.name", collection_name(table))],
            );
        }
        let says = of_a_history.then_some((TELEMETRY_WRITER_HISTORY_HEADER, "true"));
        for rows in posts {
            self.post(TELEMETRY_WRITER_INSERT_ROUTE, says.as_slice(), table, &rows)
                .await?;
        }
        Ok(())
    }

    /// Hands `rows`, the JSONEachRow lines of `table`, to another replica, which keeps them in
    /// its own write-ahead log and writes them to ClickHouse once it can (#14872). `from` names
    /// this process: a replica refuses rows from itself, and the post is sent again, to another.
    /// `waited` is how long ago the rows were received. `Ok` once that replica holds them on its
    /// disk.
    pub async fn hand_off(
        &self,
        table: &str,
        rows: &[u8],
        from: &str,
        waited: Duration,
    ) -> Result<(), ClickHouseError> {
        let waited = waited.as_millis().to_string();
        let says = [
            (TELEMETRY_WAL_HANDOFF_FROM_HEADER, from),
            (TELEMETRY_WAL_HANDOFF_WAITED_HEADER, &waited),
            // Each handoff on a connection of its own: one a replica refused is posted again,
            // and the Service may send the next connection to another replica.
            ("Connection", "close"),
        ];
        for rows in self.posts_of(rows).await {
            self.post(TELEMETRY_WAL_HANDOFF_ROUTE, &says, table, &rows)
                .await?;
        }
        Ok(())
    }

    /// `rows` in posts of at most `max_body_bytes`, each halved between two rows while it is
    /// larger.
    async fn posts_of<'a>(&self, rows: &'a [u8]) -> Vec<Cow<'a, [u8]>> {
        let max_bytes = self.settings.max_body_bytes;
        if rows.len() <= max_bytes {
            return vec![Cow::Borrowed(rows)];
        }
        let split = || {
            let (mut posts, mut rest) = (Vec::new(), vec![Cow::Borrowed(rows)]);
            while let Some(rows) = rest.pop() {
                let is_larger = rows.len() > max_bytes;
                match is_larger.then(|| split_ndjson_bytes(&rows)).flatten() {
                    Some((first, second)) => rest.extend([second.into(), first.into()]),
                    None => posts.push(rows),
                }
            }
            posts
        };
        out_of_the_way(rows.len(), split).await
    }

    /// The post of `rows`.
    async fn body_of(&self, table: &str, rows: &[u8]) -> Result<PostBody, ClickHouseError> {
        let write = || {
            let plain = if self.settings.posts_ndjson {
                ndjson_body(table, rows)?
            } else {
                envelope_body(table, rows)?
            };
            let plain_bytes = plain.len();
            let is_gzipped = self.settings.compresses && plain_bytes >= GZIP_THRESHOLD_BYTES;
            let bytes = if is_gzipped {
                let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
                encoder.write_all(&plain)?;
                encoder.finish()?
            } else {
                plain
            };
            Ok(PostBody {
                bytes,
                is_gzipped,
                plain_bytes,
            })
        };
        out_of_the_way(rows.len(), write).await
    }

    /// Posts `rows`, of which the headers of the post say `says`.
    async fn post(
        &self,
        route: &str,
        says: &[(&str, &str)],
        table: &str,
        rows: &[u8],
    ) -> Result<(), ClickHouseError> {
        let body = self.body_of(table, rows).await?;
        let content_type = if self.settings.posts_ndjson {
            "application/x-ndjson"
        } else {
            "application/json"
        };
        let endpoint = format!("{}{route}", self.settings.url);
        let mut request = self
            .http
            .post(&endpoint)
            .header("Content-Type", content_type);
        if let Some(traceparent) =
            ou_runtime::own_telemetry::traceparent_for_outbound_url(&endpoint)
        {
            request = request.header("traceparent", traceparent);
        }
        for (name, value) in says {
            request = request.header(*name, *value);
        }
        // The bytes handed to the writers, as written and, gzipped, as sent.
        let collection = collection_name(table);
        telemetry_ingest::WRITER_FORWARD_BYTES.add(
            body.plain_bytes as f64,
            &[("db.collection.name", collection), ("encoding", "raw")],
        );
        if body.is_gzipped {
            request = request.header("Content-Encoding", "gzip");
            telemetry_ingest::WRITER_FORWARD_BYTES.add(
                body.bytes.len() as f64,
                &[("db.collection.name", collection), ("encoding", "gzip")],
            );
        }
        let answer = request
            .body(body.bytes)
            .send_measured_as(ClientTarget::Internal)
            .await?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let said = answer.text().await.unwrap_or_default();
        Err(refusal(status.as_u16(), &said))
    }
}

/// What a writer's refusal means for the rows: the rows refused
/// ([`ROWS_REFUSED`]), or too many of them (413), is what
/// `is_permanent_clickhouse_insert_error` reads from ClickHouse's own such
/// answers. Anything else - busy, away, the wrong address or key - is worded
/// so that it is not, and the rows are posted again.
fn refusal(status: u16, said: &str) -> ClickHouseError {
    let are_rows_refused = status == 400
        && serde_json::from_str::<serde_json::Value>(said)
            .is_ok_and(|answer| answer[ROWS_REFUSED] == true);
    let said: String = said.chars().take(500).collect();
    match status {
        413 => ClickHouseError::Http(format!("telemetry writer HTTP 413: {said}")),
        400 if are_rows_refused => {
            ClickHouseError::Http(format!("telemetry writer HTTP 400: {said}"))
        }
        504 => ClickHouseError::Timeout(format!("the telemetry writer answered 504: {said}")),
        _ => ClickHouseError::Http(format!("the telemetry writer answered {status}: {said}")),
    }
}

/// A token that names these rows, the same however often they are posted. The writers up to 18.7
/// refuse a post without one, and take posts of this release while an upgrade rolls through. None
/// since reads it.
fn token_of(table: &str, rows: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(table.as_bytes());
    hash.update([0]);
    hash.update(rows);
    hex::encode(hash.finalize())
}

/// The rows as NDJSON, after the line that names their table, a token and
/// their count (`encodeWriterNdjsonHeader`).
fn ndjson_body(table: &str, rows: &[u8]) -> Result<Vec<u8>, ClickHouseError> {
    let header = json!({
        "tableName": table,
        "dedupToken": token_of(table, rows),
        "rowCount": ndjson_rows(rows).count(),
    });
    let mut body = Vec::with_capacity(rows.len() + 256);
    serde_json::to_writer(&mut body, &header)
        .map_err(|error| ClickHouseError::Protocol(error.to_string()))?;
    body.push(b'\n');
    body.extend_from_slice(rows);
    Ok(body)
}

/// The rows in one JSON object (`TelemetryWriterInsertRequest`).
fn envelope_body(table: &str, rows: &[u8]) -> Result<Vec<u8>, ClickHouseError> {
    let say = |error: serde_json::Error| ClickHouseError::Protocol(error.to_string());
    let mut body = Vec::with_capacity(rows.len() + 256);
    body.extend_from_slice(b"{\"tableName\":");
    serde_json::to_writer(&mut body, table).map_err(say)?;
    body.extend_from_slice(b",\"dedupToken\":");
    serde_json::to_writer(&mut body, &token_of(table, rows)).map_err(say)?;
    body.extend_from_slice(b",\"rows\":[");
    for (index, row) in ndjson_rows(rows).enumerate() {
        if index > 0 {
            body.push(b',');
        }
        body.extend_from_slice(row);
    }
    body.extend_from_slice(b"]}");
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::is_permanent_clickhouse_insert_error;
    use ou_runtime::testing::OtherWork;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn the_settings_are_read_as_the_node_release_read_them() {
        let read = |pairs: &[(&str, &str)]| {
            let mut warnings = Vec::new();
            let env = EnvSource::from_pairs(pairs.iter().copied());
            let settings = TelemetryWriterSettings::from_env(&env, &mut warnings);
            let keys: Vec<String> = warnings.into_iter().map(|warning| warning.key).collect();
            (settings, keys)
        };
        // No address, or a blank one: this process inserts into ClickHouse itself.
        assert_eq!(read(&[]).0, None);
        assert_eq!(read(&[("TELEMETRY_WRITER_URL", " ")]).0, None);
        let url = ("TELEMETRY_WRITER_URL", "http://telemetry-writer:3002/");
        assert_eq!(
            read(&[url]),
            (
                Some(TelemetryWriterSettings {
                    url: "http://telemetry-writer:3002".to_string(),
                    request_timeout: Duration::from_secs(90),
                    max_body_bytes: 30_000_000,
                    compresses: true,
                    posts_ndjson: true,
                }),
                vec![]
            )
        );
        let (set, warned) = read(&[
            url,
            ("TELEMETRY_WRITER_REQUEST_TIMEOUT_MS", "5000"),
            ("TELEMETRY_WRITER_MAX_BODY_BYTES", "0"),
            ("TELEMETRY_WRITER_COMPRESS", "false"),
            ("TELEMETRY_WRITER_NDJSON", " FALSE "),
        ]);
        assert_eq!(
            set.map(|set| (
                set.request_timeout,
                set.max_body_bytes,
                set.compresses,
                set.posts_ndjson
            )),
            Some((Duration::from_secs(5), 30_000_000, false, false))
        );
        assert_eq!(warned, ["TELEMETRY_WRITER_MAX_BODY_BYTES"]);
    }

    #[test]
    fn rows_a_writer_calls_malformed_are_not_posted_again_for_ever_and_the_others_are() {
        let rows_refused = json!({ "message": "Cannot parse input", ROWS_REFUSED: true });
        for (status, said) in [(400, rows_refused.to_string()), (413, String::new())] {
            let error = refusal(status, &said);
            assert!(is_permanent_clickhouse_insert_error(&error), "{status}");
        }
        // Busy, away, not a writer at all, or the wrong key: the rows are kept.
        let said = json!({ "message": "Cluster key not found." }).to_string();
        for status in [400, 401, 403, 404, 429, 500, 502, 503, 504] {
            let error = refusal(status, &said);
            assert!(!is_permanent_clickhouse_insert_error(&error), "{status}");
        }
    }

    #[test]
    fn a_batch_is_the_rows_under_a_line_or_in_an_envelope_that_names_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rows = b"{\"a\":1}\n{\"a\":\"x\\ny\"}\n";
        let ndjson = String::from_utf8(ndjson_body("LogItemV3", rows)?)?;
        let (header, rest) = ndjson.split_once('\n').ok_or("a header line")?;
        let header: serde_json::Value = serde_json::from_str(header)?;
        assert_eq!(header["tableName"], "LogItemV3");
        assert_eq!(header["rowCount"], 2);
        assert_eq!(rest.as_bytes(), rows);

        let envelope: serde_json::Value =
            serde_json::from_slice(&envelope_body("LogItemV3", rows)?)?;
        assert_eq!(envelope["tableName"], "LogItemV3");
        assert_eq!(envelope["rows"], json!([{ "a": 1 }, { "a": "x\ny" }]));
        // The same rows have the same token each time, and others another.
        assert_eq!(envelope["dedupToken"], header["dedupToken"]);
        assert_ne!(
            token_of("LogItemV3", rows),
            token_of("LogItemV3", b"{\"a\":2}\n")
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_a_large_batch_is_made_ready_to_post(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let writes = async {
            let others = OtherWork::begin();
            let rows = b"{\"body\":\"GET /\"}\n".repeat(200_000);
            for (posts_ndjson, compresses) in [(true, true), (false, false)] {
                let settings = TelemetryWriterSettings {
                    url: "http://127.0.0.1:1".to_string(),
                    request_timeout: Duration::from_secs(5),
                    max_body_bytes: 1_000_000,
                    compresses,
                    posts_ndjson,
                };
                let writer = TelemetryWriterClient::new(settings, "key")?;
                let is_split = others.goes_on_during(|| writer.posts_of(&rows)).await;
                assert!(is_split, "into posts");
                for (rows, goes_on) in [(&rows[..2_000], false), (&rows, true)] {
                    let writes = || writer.body_of("LogItemV3", rows);
                    let went_on = others.goes_on_during(writes).await;
                    assert_eq!(went_on, goes_on, "{} bytes, {posts_ndjson}", rows.len());
                }
                // What fits one post is not copied for it.
                let posts = writer.posts_of(&rows[..2_000]).await;
                assert!(matches!(posts[..], [Cow::Borrowed(_)]));
            }
            Ok(())
        };
        tokio::spawn(writes).await?
    }

    #[tokio::test]
    async fn handoff_settings_and_split_delivery_send_from_header_and_close_connection(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut warnings = Vec::new();
        let empty = EnvSource::from_pairs([("", ""); 0]);
        assert_eq!(
            TelemetryWriterSettings::handoff_from_env(&empty, &mut warnings),
            None
        );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let received: Arc<Mutex<Vec<[String; 4]>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&received);
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                        let header = |name: &str| {
                            head.lines()
                                .filter_map(|l| l.split_once(':'))
                                .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
                                .map(|(_, v)| v.trim().to_string())
                                .unwrap_or_default()
                        };
                        let len: usize = header("content-length").parse().unwrap_or(0);
                        let body_start = pos + 4;
                        while raw.len() < body_start + len {
                            let Ok(m) = sock.read(&mut buf).await else {
                                break;
                            };
                            if m == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buf[..m]);
                        }
                        let path = head
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or_default()
                            .to_string();
                        seen.lock().push([
                            path,
                            header(TELEMETRY_WAL_HANDOFF_FROM_HEADER),
                            header(TELEMETRY_WAL_HANDOFF_WAITED_HEADER),
                            header("connection"),
                        ]);
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                            )
                            .await;
                        break;
                    }
                }
            }
        });

        let env = EnvSource::from_pairs([
            ("TELEMETRY_WAL_HANDOFF_URL", format!("http://{addr}/")),
            ("TELEMETRY_WRITER_MAX_BODY_BYTES", "20".to_string()),
            ("TELEMETRY_WRITER_COMPRESS", "false".to_string()),
        ]);
        let settings = TelemetryWriterSettings::handoff_from_env(&env, &mut warnings)
            .ok_or("handoff settings expected")?;
        let client = TelemetryWriterClient::new(settings, "cluster-key")?;
        assert_eq!(client.url(), format!("http://{addr}"));

        // 4 lines > 20 bytes forces splitting across multiple handoff POSTs.
        let rows = b"{\"n\":1}\n{\"n\":2}\n{\"n\":3}\n{\"n\":4}\n";
        let waited = Duration::from_secs(90);
        client
            .hand_off("LogItemV3", rows, "replica-1", waited)
            .await?;

        let posts = received.lock().clone();
        assert_eq!(posts.len(), 2);
        for [path, from, waited, conn] in &posts {
            assert_eq!(path, TELEMETRY_WAL_HANDOFF_ROUTE);
            assert_eq!(from, "replica-1");
            assert_eq!(waited, "90000");
            assert!(conn.eq_ignore_ascii_case("close"));
        }

        server.abort();
        Ok(())
    }
}
