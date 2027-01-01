//! The rows of a request on their way to the write-ahead log.
//!
//! A request of some megabytes can come to some hundred megabytes of rows, as each of them has its
//! own copy of the attributes of its resource. So a row is kept as the line the log writes, and the
//! log takes what there is whenever it comes to a part. A request of one part, as nearly every
//! request is, is stored whole or not at all; Node stored a large one in parts too
//! (`TELEMETRY_METRIC_FLUSH_BATCH_SIZE`).
//!
//! The rows that all requests hold are held to a limit together. A request waits for room before
//! its first row is made, and never while it has some: the others wait for what it holds.
//!
//! A request whose rows are of many days long past may have to come again later
//! ([`crate::past_days`]).

use super::*;
use crate::decode_budget::DecodeByteLease;
use crate::otlp_codec::ExceptionItemV3;
use crate::past_days::{PastDays, MAX_PAST_DAYS_OF_PUBLIC_REQUEST, MAX_PAST_DAYS_OF_REQUEST};
use ou_runtime::turns::Turns;

/// The rows of a request that the log does not have yet.
pub(super) struct RequestRows<'a> {
    service: &'a OtlpIngestService,
    project_id: &'a str,
    now: DateTime<Utc>,
    /// About what the rows of the whole request come to, until its first part is stored.
    whole: Option<usize>,
    /// The lines of each table, and how many they are.
    lines: Vec<(&'static str, Vec<u8>, usize)>,
    /// The exceptions, whose rows are made once it is known which issue each belongs to.
    exceptions: Vec<(ExceptionItemV3, OccurrenceFingerprints)>,
    stored_only: Vec<Vec<String>>,
    /// About what the lines and the exceptions come to.
    bytes: usize,
    /// The room there is for them beside the rows of other requests, and how many bytes of them it
    /// is for. A few rows take none.
    room: Option<(DecodeByteLease, usize)>,
    /// The days long past that the rows are of, and how many those of its parts before were of.
    past_days: PastDays,
    opened_days: usize,
    /// Whether the request was let in with rows of past days.
    is_let_in: bool,
    /// Whether the request was sent with a key that anyone can read; `None` for rows that
    /// OneUptime adds, which are of no day that a sender chose.
    is_public: Option<bool>,
    /// The turns in which the request's records are read.
    turns: Turns,
}

/// Adds `row` to the `lines` of `table`. Returns its line.
fn add_line<'l>(
    lines: &'l mut Vec<(&'static str, Vec<u8>, usize)>,
    table: &'static str,
    row: &impl Serialize,
) -> Result<&'l [u8], serde_json::Error> {
    let index = lines.iter().position(|(name, ..)| *name == table);
    let index = index.unwrap_or_else(|| {
        lines.push((table, Vec::new(), 0));
        lines.len() - 1
    });
    let (_, lines, rows) = &mut lines[index];
    let before = lines.len();
    serde_json::to_writer(&mut *lines, row)?;
    lines.push(b'\n');
    *rows += 1;
    Ok(lines[before..].trim_ascii_end())
}

impl<'a> RequestRows<'a> {
    /// The rows of a request that come to about `whole`, once there is room for a part of them.
    pub(super) async fn of_request(
        service: &'a OtlpIngestService,
        policy: &'a TelemetryIngestionKeyPolicy,
        now: DateTime<Utc>,
        whole: RowsBytes,
    ) -> Result<Self, WalWriterError> {
        let project_id = &policy.project_id;
        let log = &service.wal_writer;
        let part = whole.all.min(log.max_batch_bytes());
        // One record is there twice: its row, and that as it was sent, or its line. That counts
        // within the part, so that a large batch fits in beside a project that holds its share:
        // whoever comes after one that has to wait waits behind it.
        let bytes = part.max(whole.largest.saturating_mul(2));
        let room = log.room_for_rows(project_id, bytes).await?;
        Ok(Self {
            whole: Some(whole.all),
            room: Some((room, part)),
            is_public: Some(policy.key_type.is_public()),
            ..Self::few(service, project_id, now)
        })
    }

    /// A few rows that OneUptime adds to those of a request.
    pub(super) fn few(
        service: &'a OtlpIngestService,
        project_id: &'a str,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            service,
            project_id,
            now,
            whole: Some(0),
            lines: Vec::new(),
            exceptions: Vec::new(),
            stored_only: Vec::new(),
            bytes: 0,
            room: None,
            past_days: PastDays::before(now),
            opened_days: 0,
            is_let_in: false,
            is_public: None,
            turns: Turns::start(),
        }
    }

    /// Before each of the request's records: lets what else the server does have its turn.
    pub(super) async fn next_record(&mut self) {
        self.turns.next().await;
    }

    /// Adds a row of `table`.
    pub(super) fn add(
        &mut self,
        table: &'static str,
        row: &impl Serialize,
    ) -> Result<(), WalWriterError> {
        let line = add_line(&mut self.lines, table, row)?;
        self.past_days.add_line(table, line);
        self.bytes += line.len() + 1;
        Ok(())
    }

    /// Counts the day of a row of `table` that is written once the request is stored.
    pub(super) fn add_day(&mut self, table: &'static str, time: DateTime<Utc>) {
        self.past_days.add(table, &time.to_rfc3339());
    }

    /// Adds an exception, whose row comes to about `bytes`, with the fingerprints it is only
    /// stored under.
    pub(super) fn add_exception(
        &mut self,
        exception: ExceptionItemV3,
        fingerprints: OccurrenceFingerprints,
        stored_only: Vec<String>,
        bytes: usize,
    ) {
        self.past_days.add(TABLE_EXCEPTION_V3, &exception.time);
        self.exceptions.push((exception, fingerprints));
        self.stored_only.push(stored_only);
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// Stores what there is once it comes to a part, or to more than there is room for.
    pub(super) async fn store_part(&mut self) -> Result<(), IngestProcessError> {
        if self.bytes < self.service.wal_writer.max_batch_bytes() && self.has_room() {
            return Ok(());
        }
        self.store().await
    }

    /// Whether there is room for what there is, which may come to more than was counted.
    fn has_room(&mut self) -> bool {
        let Some((room, bytes)) = &mut self.room else {
            return true;
        };
        let more = self.bytes.saturating_sub(*bytes);
        let has_room = more == 0 || room.grow(room.bytes().saturating_add(more));
        if has_room {
            *bytes += more;
        }
        has_room
    }

    /// Stores the rest, with what the scrub rules counted.
    pub(super) async fn finish(
        mut self,
        sidecars: &ScrubSidecars,
    ) -> Result<(), IngestProcessError> {
        for count in &sidecars.value_counts {
            self.add(TABLE_SCRUB_RULE_VALUE_COUNT_V1, count)?;
        }
        self.store().await
    }

    /// Refuses a request whose rows are of too many past days, and one whose project has to wait:
    /// before its first part is stored, as far as its size tells that there are others.
    fn open_past_days(&mut self) -> Result<(), IngestProcessError> {
        let Some(is_public) = self.is_public else {
            return Ok(());
        };
        let log = &self.service.wal_writer;
        let days = self.past_days.len();
        self.opened_days += days;
        // Before the first part, as if each part had as many: none is stored of a request that
        // would be refused after it.
        let parts = self
            .whole
            .map_or(0, |whole| whole.div_ceil(log.max_batch_bytes()));
        let of_parts = days.saturating_mul(parts);
        let most = if is_public {
            MAX_PAST_DAYS_OF_PUBLIC_REQUEST
        } else {
            MAX_PAST_DAYS_OF_REQUEST
        };
        if self.opened_days.max(of_parts) > most {
            return Err(UnpackedTooLarge::PastDays.into());
        }
        // Which days the other parts are of is only known once they are made.
        if !self.is_let_in && (days > 0 || parts > 1) {
            log.open_past_days(self.project_id, is_public, &self.past_days)?;
            self.is_let_in = true;
        }
        Ok(())
    }

    async fn store(&mut self) -> Result<(), IngestProcessError> {
        self.open_past_days()?;
        let mut exceptions = std::mem::take(&mut self.exceptions);
        let stored_only = std::mem::take(&mut self.stored_only);
        let pool = self.service.service_resolver.pg_pool();
        let issues = match pool {
            Some(pool) => resolve_exception_items_in_pg(pool, &mut exceptions, &stored_only).await,
            None => Vec::new(),
        };
        for (row, _) in exceptions {
            add_line(&mut self.lines, TABLE_EXCEPTION_V3, &row).map_err(WalWriterError::from)?;
        }

        let part = std::mem::take(&mut self.lines).into_iter();
        let part = part.map(|(table, lines, rows)| (table.to_string(), lines, rows));
        self.bytes = 0;
        self.service
            .wal_writer
            .commit_request_part(self.project_id, part.collect(), self.whole.take())
            .await?;
        if let Some(is_public) = self.is_public {
            let log = &self.service.wal_writer;
            log.count_past_days(self.project_id, is_public, &self.past_days);
        }
        self.past_days.clear();

        if let Some(pool) = pool.filter(|_| !issues.is_empty()) {
            if let Err(err) =
                save_or_update_telemetry_exceptions_batch(pool, &issues, self.now).await
            {
                tracing::warn!(
                    project_id = self.project_id,
                    count = issues.len(),
                    error = %err,
                    "Failed to upsert the TelemetryException issues of a request"
                );
            }
        }
        Ok(())
    }
}
