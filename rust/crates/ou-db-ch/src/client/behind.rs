//! Rows written behind whoever makes them.
//!
//! A check of a monitor leaves a log row and its metrics, and nobody waits for either. While
//! ClickHouse hangs, a check that waited for its log row would hold its monitor for up to 58
//! seconds, and a site that goes down in that time would open no incident. So a client made to
//! write behind ([`ClickHouseClient::writing_behind`]) takes such rows at once
//! ([`ClickHouseClient::insert_behind`]), keeps them in memory and writes the rows of about a
//! second together, as Node's `MonitorLogUtil` and `MonitorMetricBuffer` did.
//!
//! Rows ClickHouse does not take for now are written again once it answers. When it is away for
//! so long that [`Limits::most_waiting`] bytes wait, further rows are left out, and the server's
//! log says how many. What waits as the server stops is written by
//! [`ClickHouseClient::finish_behind`]; what ClickHouse has not by the end of that,
//! [`ClickHouseClient::take_behind`] gives to be written by others.

use super::{ClickHouseClient, ClickHouseError};
use crate::insert_refusals;
use bytes::Bytes;
use ou_wire::ndjson_rows;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify};

/// How often the server's log says that rows are left out.
const LEFT_OUT_SAID_EVERY: Duration = Duration::from_secs(60);

/// Rows that came within this time of each other count as received together.
const TOGETHER: Duration = Duration::from_secs(1);

/// How long ClickHouse has to answer that it is there.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// The longest wait before ClickHouse is asked again as the server stops.
const PAUSE_WHILE_STOPPING: Duration = Duration::from_millis(500);

/// How rows are gathered, and how many may wait.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// How long a row waits for others to be written with it.
    pub(super) gathered_for: Duration,
    /// The bytes of one insert. A table with as many waiting is written at once.
    pub(super) one_insert: usize,
    /// The most bytes that wait, of all tables together.
    pub(super) most_waiting: usize,
    /// How long after it did not take rows ClickHouse is asked again: twice as long each time.
    pub(super) asked_again_after: Duration,
    /// The longest it is left alone.
    pub(super) asked_again_at_most: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            gathered_for: Duration::from_secs(1),
            one_insert: 4 * 1024 * 1024,
            most_waiting: 64 * 1024 * 1024,
            asked_again_after: Duration::from_secs(1),
            asked_again_at_most: Duration::from_secs(30),
        }
    }
}

/// Rows ClickHouse had not when the server stopped: those of one insert, a JSON object a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowsLeft {
    /// The table they are of.
    pub table: String,
    /// The rows.
    pub rows: Bytes,
}

/// How far the server is with its stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopping {
    /// It runs.
    No,
    /// It stops: rows no longer wait for others.
    Finishing,
    /// Others write what was left. Nothing is written here any more.
    Taken,
}

/// The rows a client keeps, to write them behind whoever made them.
pub(super) struct RowsBehind {
    limits: Limits,
    kept: Mutex<Kept>,
    /// Told when a table has the rows of a whole insert.
    full: Notify,
    /// Told when rows were written.
    written: Notify,
    stopping: watch::Sender<Stopping>,
}

/// The rows of a table that wait.
#[derive(Debug, Default)]
struct Waiting {
    rows: Vec<u8>,
    /// When they came: where in `rows` those begin that came at a time.
    came: VecDeque<(usize, Instant)>,
}

impl Waiting {
    fn add(&mut self, rows: &[u8], now: Instant) {
        let last = self.came.back();
        if last.is_none_or(|(_, came)| now.duration_since(*came) >= TOGETHER) {
            self.came.push_back((self.rows.len(), now));
        }
        self.rows.extend_from_slice(rows);
    }

    fn since(&self) -> Option<Instant> {
        self.came.front().map(|(_, came)| *came)
    }

    /// Takes the first `length` bytes.
    fn take(&mut self, length: usize) -> Vec<u8> {
        let later = self.rows.split_off(length);
        while self.came.get(1).is_some_and(|(begin, _)| *begin <= length) {
            self.came.pop_front();
        }
        for (begin, _) in &mut self.came {
            *begin = begin.saturating_sub(length);
        }
        if later.is_empty() {
            self.came.clear();
        }
        std::mem::replace(&mut self.rows, later)
    }
}

/// The rows of an insert that is on its way.
struct OnItsWay {
    rows: Bytes,
    since: Option<Instant>,
}

#[derive(Default)]
struct Kept {
    /// The rows that wait, by table. A table is here while a task writes its rows.
    tables: HashMap<String, Waiting>,
    /// The rows of the insert that is on its way, by table.
    on_their_way: HashMap<String, OnItsWay>,
    /// The bytes of all rows kept, those that are being written among them.
    bytes: usize,
    /// The rows left out since the log last said so.
    left_out: usize,
    left_out_said_at: Option<Instant>,
}

impl Kept {
    /// Counts rows there is no room for, and says so once a minute.
    fn leave_out(&mut self, rows: usize) {
        self.left_out = self.left_out.saturating_add(rows);
        let said_lately = self
            .left_out_said_at
            .is_some_and(|at| at.elapsed() < LEFT_OUT_SAID_EVERY);
        if said_lately {
            return;
        }
        tracing::error!(
            rows = self.left_out,
            "ClickHouse has not taken rows for so long that no more are kept in memory. These monitor logs and metrics are lost"
        );
        self.left_out = 0;
        self.left_out_said_at = Some(Instant::now());
    }
}

impl RowsBehind {
    pub(super) fn new(limits: Limits) -> Self {
        Self {
            limits,
            kept: Mutex::new(Kept::default()),
            full: Notify::new(),
            written: Notify::new(),
            stopping: watch::Sender::new(Stopping::No),
        }
    }

    /// Keeps `rows` of `table`. Whether a task has to be started that writes them: there is one
    /// for each table that has rows.
    fn keep(&self, table: &str, mut rows: Vec<u8>) -> bool {
        if !rows.ends_with(b"\n") {
            rows.push(b'\n');
        }
        let mut kept = self.kept.lock();
        let bytes = kept.bytes.saturating_add(rows.len());
        if bytes > self.limits.most_waiting {
            kept.leave_out(ndjson_rows(&rows).count());
            drop(kept);
            insert_refusals::rows_left_out(table);
            return false;
        }
        kept.bytes = bytes;
        let is_new = !kept.tables.contains_key(table);
        let waiting = kept.tables.entry(table.to_string()).or_default();
        waiting.add(&rows, Instant::now());
        if is_new {
            return true;
        }
        let is_full = waiting.rows.len() >= self.limits.one_insert;
        drop(kept);
        if is_full {
            self.full.notify_waiters();
        }
        false
    }

    /// Waits for more rows of `table` to be written with the ones that wait: for no longer than
    /// [`Limits::gathered_for`], and not once they fill an insert or the server stops.
    async fn gather(&self, table: &str) {
        let is_over = tokio::time::sleep(self.limits.gathered_for);
        tokio::pin!(is_over);
        let mut stops = self.stopping.subscribe();
        loop {
            let full = self.full.notified();
            if self.is_full(table) {
                return;
            }
            tokio::select! {
                () = &mut is_over => return,
                _ = stops.wait_for(|stopping| *stopping != Stopping::No) => return,
                () = full => {}
            }
        }
    }

    fn is_full(&self, table: &str) -> bool {
        let kept = self.kept.lock();
        kept.tables
            .get(table)
            .is_some_and(|waiting| waiting.rows.len() >= self.limits.one_insert)
    }

    /// The next rows of `table` to write. `None` when none wait: its task is then over.
    fn next(&self, table: &str) -> Option<Bytes> {
        let mut kept = self.kept.lock();
        let waiting = kept.tables.get_mut(table)?;
        if waiting.rows.is_empty() {
            kept.tables.remove(table);
            return None;
        }
        let since = waiting.since();
        let end = end_of_insert(&waiting.rows, self.limits.one_insert);
        let rows = Bytes::from(waiting.take(end));
        let on_its_way = OnItsWay {
            rows: rows.clone(),
            since,
        };
        kept.on_their_way.insert(table.to_string(), on_its_way);
        Some(rows)
    }

    /// Since when the oldest row of `table` waits.
    fn since(&self, table: &str) -> Option<Instant> {
        let kept = self.kept.lock();
        let on_its_way = kept.on_their_way.get(table).and_then(|rows| rows.since);
        let waiting = kept.tables.get(table).and_then(Waiting::since);
        on_its_way.into_iter().chain(waiting).min()
    }

    /// Takes all rows kept. Those of an insert on its way are among them, as ClickHouse has not
    /// said that it has them: it may have them twice then.
    fn take(&self) -> Vec<RowsLeft> {
        self.stopping.send_replace(Stopping::Taken);
        let (on_their_way, waiting) = {
            let mut kept = self.kept.lock();
            kept.bytes = 0;
            let on_their_way = std::mem::take(&mut kept.on_their_way);
            (on_their_way, std::mem::take(&mut kept.tables))
        };
        let mut left: Vec<RowsLeft> = on_their_way
            .into_iter()
            .map(|(table, OnItsWay { rows, .. })| RowsLeft { table, rows })
            .collect();
        for (table, waiting) in waiting {
            let mut rows = Bytes::from(waiting.rows);
            while !rows.is_empty() {
                let one_insert = rows.split_to(end_of_insert(&rows, self.limits.one_insert));
                left.push(RowsLeft {
                    table: table.clone(),
                    rows: one_insert,
                });
            }
        }
        left
    }

    /// Writes the rows of `table` with `client`, until none wait or others take them.
    async fn write(self: Arc<Self>, client: ClickHouseClient, table: String) {
        let mut stops = self.stopping.subscribe();
        tokio::select! {
            _ = stops.wait_for(|stopping| *stopping == Stopping::Taken) => {}
            () = self.write_all(&client, &table) => {}
        }
    }

    async fn write_all(&self, client: &ClickHouseClient, table: &str) {
        loop {
            self.gather(table).await;
            let Some(rows) = self.next(table) else {
                return;
            };
            let bytes = rows.len();
            self.deliver(client, table, rows).await;
            {
                let mut kept = self.kept.lock();
                kept.on_their_way.remove(table);
                kept.bytes = kept.bytes.saturating_sub(bytes);
            }
            self.written.notify_waiters();
        }
    }

    /// Writes `rows` into `table`, again and again while ClickHouse does not take them for now.
    ///
    /// After a failure it first has to answer that it is there: a server that hangs reads what
    /// was sent to it once it goes on, so rows sent every minute until then would all be written.
    async fn deliver(&self, client: &ClickHouseClient, table: &str, mut rows: Bytes) {
        let mut pause = self.limits.asked_again_after;
        loop {
            let Err((left, error)) = client.insert_left(table, rows).await else {
                return;
            };
            tracing::warn!(
                table,
                bytes = left.len(),
                %error,
                "ClickHouse does not take rows for now. They are kept and written again"
            );
            {
                let mut kept = self.kept.lock();
                if let Some(on_its_way) = kept.on_their_way.get_mut(table) {
                    on_its_way.rows = left.clone();
                }
            }
            rows = left;
            loop {
                self.pause(pause).await;
                pause = pause.saturating_mul(2).min(self.limits.asked_again_at_most);
                if client.is_there().await {
                    break;
                }
            }
        }
    }

    /// Waits before ClickHouse is asked again: not for long once the server stops.
    async fn pause(&self, how_long: Duration) {
        let mut stops = self.stopping.subscribe();
        if *stops.borrow_and_update() != Stopping::No {
            return tokio::time::sleep(how_long.min(PAUSE_WHILE_STOPPING)).await;
        }
        tokio::select! {
            () = tokio::time::sleep(how_long) => {}
            _ = stops.changed() => {}
        }
    }
}

/// Where the rows of one insert end: whole rows of no more than `most` bytes, and at least one.
fn end_of_insert(rows: &[u8], most: usize) -> usize {
    if rows.len() <= most {
        return rows.len();
    }
    let ends_in_time = rows[..most].iter().rposition(|byte| *byte == b'\n');
    ends_in_time
        .or_else(|| rows.iter().position(|byte| *byte == b'\n'))
        .map_or(rows.len(), |end| end + 1)
}

impl ClickHouseClient {
    /// This client, keeping the rows of [`Self::insert_behind`] and writing them behind whoever
    /// made them. Its clones share what is kept.
    #[must_use]
    pub fn writing_behind(self) -> Self {
        self.writing_behind_within(Limits::default())
    }

    pub(super) fn writing_behind_within(mut self, limits: Limits) -> Self {
        self.behind = Some(Arc::new(RowsBehind::new(limits)));
        self
    }

    /// Writes `ndjson`, rows of `table` nobody waits for: a client made to write behind
    /// ([`Self::writing_behind`]) takes them at once, and writes them about a second later
    /// together with others. Any other client writes them before this returns.
    ///
    /// Rows written behind may be there twice when ClickHouse has several shards and hung as it
    /// was sent them ([`super::shards`]).
    pub async fn insert_behind(&self, table: &str, ndjson: Vec<u8>) -> Result<(), ClickHouseError> {
        let Some(behind) = &self.behind else {
            return self.insert_json_each_row_bytes(table, &ndjson).await;
        };
        if ndjson_rows(&ndjson).next().is_some() && behind.keep(table, ndjson) {
            let mut client = self.clone();
            client.behind = None;
            client.writer = None;
            tokio::spawn(Arc::clone(behind).write(client, table.to_string()));
        }
        Ok(())
    }

    /// Writes the rows that wait since [`Self::insert_behind`] took them, and ends once none
    /// does: for as long as ClickHouse is away, so the caller gives it a time. Rows that come
    /// later wait for no others.
    pub async fn finish_behind(&self) {
        let Some(behind) = &self.behind else {
            return;
        };
        behind.stopping.send_replace(Stopping::Finishing);
        loop {
            let written = behind.written.notified();
            if self.bytes_behind() == 0 {
                return;
            }
            written.await;
        }
    }

    /// Takes the rows [`Self::insert_behind`] took and ClickHouse has not, for others to write
    /// ([`Self::insert_left`]). This client writes no rows behind after that.
    pub fn take_behind(&self) -> Vec<RowsLeft> {
        self.behind
            .as_ref()
            .map_or_else(Vec::new, |behind| behind.take())
    }

    /// Inserts `rows` of `table` now. Rows ClickHouse refuses for good are left out, and the
    /// server's log says so. The error comes with the rows that are left when it does not take
    /// them for now.
    pub async fn insert_left(
        &self,
        table: &str,
        rows: Bytes,
    ) -> Result<(), (Bytes, ClickHouseError)> {
        self.insert_in_parts(table, rows, &|_, _| {}, &|refused, error| {
            tracing::error!(
                table,
                rows = ndjson_rows(&refused).count(),
                %error,
                "ClickHouse refused rows for good, and they are left out"
            );
        })
        .await
        .map(|_| ())
    }

    /// The bytes of the rows [`Self::insert_behind`] took and ClickHouse has not.
    pub fn bytes_behind(&self) -> usize {
        self.behind
            .as_ref()
            .map_or(0, |behind| behind.kept.lock().bytes)
    }

    /// How long the oldest of the rows of `table` waits that [`Self::insert_behind`] took and
    /// ClickHouse has not.
    pub fn oldest_behind(&self, table: &str) -> Option<Duration> {
        let since = self.behind.as_ref()?.since(table)?;
        Some(since.elapsed())
    }

    /// Whether ClickHouse answers, and its tables can be written to.
    pub async fn is_there(&self) -> bool {
        if self.may_insert().is_err() {
            return false;
        }
        let asked = tokio::time::timeout(ANSWERS_WITHIN, self.ping_at(&self.config.url));
        matches!(asked.await, Ok(Ok(())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{ClickHouseConfig, ReleaseTables};
    use crate::settings::InsertCompression;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the ClickHouse of these tests does with an insert.
    #[derive(Debug, Clone, Copy)]
    enum Does {
        Takes,
        /// Reads it, and never answers.
        Hangs,
        /// Has no memory for it just now.
        RefusesForNow,
        /// Refuses an insert with a row that says `bad`, for good.
        RefusesBadRows,
    }

    struct FakeClickHouse {
        url: String,
        does: Arc<Mutex<Does>>,
        /// Each insert it took: the table and the rows.
        taken: Arc<Mutex<Vec<(String, String)>>>,
        /// The inserts it was sent.
        sent: Arc<Mutex<usize>>,
        serving: tokio::task::JoinHandle<()>,
    }

    impl Drop for FakeClickHouse {
        fn drop(&mut self) {
            self.serving.abort();
        }
    }

    /// One request's first line and body.
    async fn request(socket: &mut TcpStream) -> std::io::Result<(String, String)> {
        let mut raw = Vec::new();
        let mut chunk = [0_u8; 16 * 1024];
        loop {
            let read = socket.read(&mut chunk).await?;
            raw.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&raw).to_string();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                if read == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                continue;
            };
            let length = head
                .lines()
                .filter_map(|line| line.split_once(": "))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, length)| length.parse::<usize>().ok())
                .unwrap_or(0);
            if body.len() >= length || read == 0 {
                let line = head.lines().next().unwrap_or_default();
                return Ok((line.to_string(), body.to_string()));
            }
        }
    }

    async fn clickhouse(does: Does) -> std::io::Result<FakeClickHouse> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let does = Arc::new(Mutex::new(does));
        let taken = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(0));
        let (doing, taking, counting) = (Arc::clone(&does), Arc::clone(&taken), Arc::clone(&sent));
        let serving = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (doing, taking) = (Arc::clone(&doing), Arc::clone(&taking));
                let counting = Arc::clone(&counting);
                tokio::spawn(async move {
                    let Ok((line, rows)) = request(&mut socket).await else {
                        return;
                    };
                    let now = *doing.lock();
                    if matches!(now, Does::Hangs) {
                        *counting.lock() += usize::from(!line.contains("/ping"));
                        return std::future::pending().await;
                    }
                    let (status, answer) = if line.contains("/ping") {
                        ("200 OK", "Ok.\n")
                    } else {
                        *counting.lock() += 1;
                        match now {
                            Does::RefusesForNow => (
                                "500 Internal Server Error",
                                "Code: 241. DB::Exception: no memory. (MEMORY_LIMIT_EXCEEDED)",
                            ),
                            Does::RefusesBadRows if rows.contains("bad") => (
                                "400 Bad Request",
                                "Code: 27. DB::Exception: a row. (CANNOT_PARSE_INPUT_ASSERTION_FAILED)",
                            ),
                            _ => {
                                let table = line
                                    .split("INSERT+INTO+")
                                    .nth(1)
                                    .and_then(|rest| rest.split('+').next())
                                    .unwrap_or_default();
                                taking.lock().push((table.to_string(), rows));
                                ("200 OK", "")
                            }
                        }
                    };
                    let answer = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    let _ = socket.write_all(answer.as_bytes()).await;
                });
            }
        });
        Ok(FakeClickHouse {
            url,
            does,
            taken,
            sent,
            serving,
        })
    }

    /// Limits a test does not wait for.
    fn quick() -> Limits {
        Limits {
            gathered_for: Duration::from_millis(50),
            asked_again_after: Duration::from_millis(20),
            asked_again_at_most: Duration::from_millis(100),
            ..Limits::default()
        }
    }

    impl FakeClickHouse {
        fn client(&self) -> Result<ClickHouseClient, ClickHouseError> {
            let mut config = ClickHouseConfig::new(self.url.clone());
            config.insert_compression = InsertCompression::None;
            config.request_timeout = Duration::from_millis(300);
            ClickHouseClient::new(config)
        }

        fn taken(&self) -> Vec<(String, String)> {
            self.taken.lock().clone()
        }
    }

    async fn finished(client: &ClickHouseClient) -> TestResult {
        Ok(tokio::time::timeout(Duration::from_secs(20), client.finish_behind()).await?)
    }

    /// #18654: the rows that wait are as old as the oldest of them, also once others were taken.
    #[test]
    fn rows_that_wait_say_since_when() {
        let begun = Instant::now();
        let at = |millis| begun + Duration::from_millis(millis);
        let mut waiting = Waiting::default();
        assert_eq!(waiting.since(), None);
        waiting.add(b"1234\n", at(0));
        waiting.add(b"5678\n", at(900));
        waiting.add(b"9012\n", at(30_000));
        waiting.add(b"3456\n", at(60_000));
        assert_eq!(waiting.since(), Some(at(0)));
        assert_eq!(waiting.take(5), b"1234\n");
        // The second came with the first.
        assert_eq!(waiting.since(), Some(at(0)));
        assert_eq!(waiting.take(5), b"5678\n");
        assert_eq!(waiting.since(), Some(at(30_000)));
        assert_eq!(waiting.take(10), b"9012\n3456\n");
        assert_eq!(waiting.since(), None);
        waiting.add(b"7\n", at(90_000));
        assert_eq!(waiting.since(), Some(at(90_000)));
    }

    /// #17211: a check's log row made the check wait for as long as ClickHouse hung.
    #[tokio::test]
    async fn nobody_waits_for_rows_while_clickhouse_hangs() -> TestResult {
        let server = clickhouse(Does::Hangs).await?;
        let client = server.client()?.writing_behind_within(quick());
        let started = Instant::now();
        for row in ["{\"a\":1}\n", "{\"a\":2}\n", "{\"a\":3}\n"] {
            client.insert_behind("MonitorLogV4", row.into()).await?;
        }
        let took = started.elapsed();
        assert!(took < Duration::from_millis(40), "{took:?}");

        // It hangs through several tries: only the first of them sent the rows.
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        assert_eq!((server.taken(), *server.sent.lock()), (Vec::new(), 1));
        *server.does.lock() = Does::Takes;
        finished(&client).await?;
        let rows = "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n".to_string();
        assert_eq!(server.taken(), [("MonitorLogV4".to_string(), rows)]);
        assert_eq!(client.bytes_behind(), 0);
        Ok(())
    }

    /// #17777: ClickHouse answers, and its tables are not this release's yet.
    #[tokio::test]
    async fn nothing_is_written_or_read_until_the_tables_are_this_releases() -> TestResult {
        let server = clickhouse(Does::Takes).await?;
        let tables = ReleaseTables::default();
        let client = server.client()?.needing(tables.clone());
        let client = client.writing_behind_within(quick());
        tables.are_missing("ClickHouse was away as this server started");

        let kept = "{\"a\":1}\n";
        client.insert_behind("MonitorLogV4", kept.into()).await?;
        let patient = client.with_request_timeout(Duration::from_secs(1))?;
        for refused in [
            client
                .insert_json_each_row_bytes("LogItemV3", b"{}\n")
                .await,
            client.execute("SELECT 1 FROM LogItemV3").await.map(drop),
            patient.execute("TRUNCATE TABLE LogItemV3").await.map(drop),
        ] {
            assert!(
                matches!(&refused, Err(ClickHouseError::Away(why)) if why.contains("was away")),
                "{refused:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!((server.taken(), *server.sent.lock()), (Vec::new(), 0));
        // What is wrong with ClickHouse itself can be asked all the while.
        client.execute("SELECT 1").await?;
        client.execute("SELECT 1 FROM system.disks").await?;
        assert_eq!(*server.sent.lock(), 2);

        tables.are_there();
        finished(&client).await?;
        let written = ("MonitorLogV4".to_string(), kept.to_string());
        assert_eq!(server.taken().last(), Some(&written));
        Ok(())
    }

    #[tokio::test]
    async fn the_rows_of_a_table_are_written_together_and_in_order() -> TestResult {
        let server = clickhouse(Does::Takes).await?;
        let client = server.client()?.writing_behind_within(quick());
        let mut rows = String::new();
        for at in 0..50 {
            let row = format!("{{\"a\":{at}}}");
            client
                .clone()
                .insert_behind("MetricItemV3", row.clone().into())
                .await?;
            rows.push_str(&row);
            rows.push('\n');
        }
        client
            .insert_behind("MonitorLogV4", b"{\"b\":1}".to_vec())
            .await?;
        // Nothing to write is nothing.
        client.insert_behind("MonitorLogV4", b"\n".to_vec()).await?;
        // Both tables' tasks write by themselves, without being asked to finish.
        tokio::time::timeout(Duration::from_secs(20), async {
            while client.bytes_behind() > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let mut taken = server.taken();
        taken.sort();
        let expected = [
            ("MetricItemV3".to_string(), rows),
            ("MonitorLogV4".to_string(), "{\"b\":1}\n".to_string()),
        ];
        assert_eq!(taken, expected);
        Ok(())
    }

    #[tokio::test]
    async fn rows_clickhouse_does_not_take_for_now_are_written_again() -> TestResult {
        let server = clickhouse(Does::RefusesForNow).await?;
        let client = server.client()?.writing_behind_within(quick());
        client
            .insert_behind("MonitorLogV4", b"{\"a\":1}\n".to_vec())
            .await?;
        tokio::time::timeout(Duration::from_secs(20), async {
            while *server.sent.lock() < 3 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        assert!(server.taken().is_empty());
        *server.does.lock() = Does::Takes;
        // A server that stops does not wait out the pause before the next try.
        finished(&client).await?;
        let rows = "{\"a\":1}\n".to_string();
        assert_eq!(server.taken(), [("MonitorLogV4".to_string(), rows)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_row_clickhouse_refuses_for_good_costs_no_other() -> TestResult {
        let server = clickhouse(Does::RefusesBadRows).await?;
        let client = server.client()?.writing_behind_within(quick());
        for row in ["one", "two", "bad", "four", "five"] {
            let row = format!("{{\"a\":\"{row}\"}}\n");
            client.insert_behind("MonitorLogV4", row.into()).await?;
        }
        finished(&client).await?;
        let taken: String = server.taken().into_iter().map(|(_, rows)| rows).collect();
        let expected = "{\"a\":\"one\"}\n{\"a\":\"two\"}\n{\"a\":\"four\"}\n{\"a\":\"five\"}\n";
        assert_eq!(taken, expected);
        Ok(())
    }

    /// Memory stays bounded however long ClickHouse is away, and rows are written again after.
    #[tokio::test]
    async fn no_more_rows_wait_than_there_is_room_for() -> TestResult {
        let server = clickhouse(Does::Hangs).await?;
        let limits = Limits {
            one_insert: 30,
            most_waiting: 100,
            ..quick()
        };
        let client = server.client()?.writing_behind_within(limits);
        for at in 10..60 {
            // 9 bytes each, with the line's end.
            let row = format!("{{\"a\":{at}}}\n");
            client.insert_behind("MonitorLogV4", row.into()).await?;
        }
        assert_eq!(client.bytes_behind(), 99);
        *server.does.lock() = Does::Takes;
        finished(&client).await?;
        // The eleven oldest rows, in inserts of whole rows that stay within the limit.
        let taken = server.taken();
        assert!(taken.iter().all(|(_, rows)| rows.len() <= 30), "{taken:?}");
        let rows: String = taken.into_iter().map(|(_, rows)| rows).collect();
        let expected: String = (10..21).map(|at| format!("{{\"a\":{at}}}\n")).collect();
        assert_eq!(rows, expected);

        // There is room again.
        client
            .insert_behind("MonitorLogV4", b"{\"a\":99}\n".to_vec())
            .await?;
        finished(&client).await?;
        let last = server.taken().pop().map(|(_, rows)| rows);
        assert_eq!(last.as_deref(), Some("{\"a\":99}\n"));
        Ok(())
    }

    /// The rows that wait as the server stops are not kept for others to come, and a table with
    /// the rows of a whole insert does not wait either.
    #[tokio::test]
    async fn a_full_table_and_a_server_that_stops_write_at_once() -> TestResult {
        let server = clickhouse(Does::Takes).await?;
        let limits = Limits {
            gathered_for: Duration::from_secs(3_600),
            one_insert: 20,
            ..quick()
        };
        let client = server.client()?.writing_behind_within(limits);
        for at in 1..=3 {
            let row = format!("{{\"a\":{at}}}\n");
            client.insert_behind("MonitorLogV4", row.into()).await?;
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            while server.taken().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        finished(&client).await?;
        let rows: String = server.taken().into_iter().map(|(_, rows)| rows).collect();
        assert_eq!(rows, "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n");
        Ok(())
    }

    #[tokio::test]
    async fn any_other_client_writes_the_rows_before_it_returns() -> TestResult {
        let server = clickhouse(Does::Takes).await?;
        let client = server.client()?;
        client
            .insert_behind("MonitorLogV4", b"{\"a\":1}\n".to_vec())
            .await?;
        assert_eq!(server.taken().len(), 1);
        assert_eq!(client.bytes_behind(), 0);
        // Nothing is behind, so there is nothing to finish.
        finished(&client).await?;
        *server.does.lock() = Does::RefusesForNow;
        let refused = client.insert_behind("MonitorLogV4", b"{\"a\":2}\n".to_vec());
        assert!(refused.await.is_err());
        Ok(())
    }

    /// #17336: what ClickHouse has not when the server has to end is given to others to write,
    /// the rows of an insert it does not answer among them. This server writes none of it then.
    #[tokio::test]
    async fn rows_clickhouse_has_not_are_given_to_others() -> TestResult {
        let server = clickhouse(Does::Hangs).await?;
        // Two rows of eight bytes fit in an insert.
        let limits = Limits {
            one_insert: 20,
            ..quick()
        };
        let client = server.client()?.writing_behind_within(limits);
        let row = |number: u8| format!("{{\"n\":{number}}}").into_bytes();
        client.insert_behind("MonitorLogV4", row(1)).await?;
        while *server.sent.lock() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        for number in 2..=4 {
            client.insert_behind("MonitorLogV4", row(number)).await?;
        }
        client.insert_behind("MetricItemV2", row(5)).await?;
        let finished = client.finish_behind();
        let finished = tokio::time::timeout(Duration::from_millis(100), finished).await;
        assert!(finished.is_err());
        let waited = Duration::from_millis(100);
        for table in ["MonitorLogV4", "MetricItemV2"] {
            let oldest = client.oldest_behind(table);
            assert!(oldest.is_some_and(|oldest| oldest >= waited), "{oldest:?}");
        }
        assert_eq!(client.oldest_behind("LogItemV3"), None);

        let left = client.take_behind();
        assert_eq!(client.bytes_behind(), 0);
        assert_eq!(client.oldest_behind("MonitorLogV4"), None);
        let mut rows: Vec<_> = left
            .iter()
            .map(|left| (left.table.as_str(), &left.rows[..]))
            .collect();
        rows.sort();
        let expected = [
            ("MetricItemV2", "{\"n\":5}\n"),
            ("MonitorLogV4", "{\"n\":1}\n"),
            ("MonitorLogV4", "{\"n\":2}\n{\"n\":3}\n"),
            ("MonitorLogV4", "{\"n\":4}\n"),
        ];
        assert_eq!(rows, expected.map(|(table, rows)| (table, rows.as_bytes())));

        *server.does.lock() = Does::Takes;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(server.taken().is_empty());
        for RowsLeft { table, rows } in left {
            let written = client.insert_left(&table, rows).await;
            written.map_err(|(_, error)| error)?;
        }
        assert_eq!(server.taken().len(), 4);
        Ok(())
    }
}
