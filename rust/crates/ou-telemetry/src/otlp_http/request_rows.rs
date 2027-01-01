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

use super::*;
use crate::decode_budget::DecodeByteLease;
use crate::otlp_codec::ExceptionItemV3;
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
    /// The turns in which the request's records are read.
    turns: Turns,
}

impl<'a> RequestRows<'a> {
    /// The rows of a request that come to about `whole`, once there is room for a part of them.
    pub(super) async fn of_request(
        service: &'a OtlpIngestService,
        project_id: &'a str,
        now: DateTime<Utc>,
        whole: RowsBytes,
    ) -> Result<Self, WalWriterError> {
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
        let index = self.lines.iter().position(|(name, ..)| *name == table);
        let index = index.unwrap_or_else(|| {
            self.lines.push((table, Vec::new(), 0));
            self.lines.len() - 1
        });
        let (_, lines, rows) = &mut self.lines[index];
        let before = lines.len();
        serde_json::to_writer(&mut *lines, row)?;
        lines.push(b'\n');
        *rows += 1;
        self.bytes += lines.len() - before;
        Ok(())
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

    async fn store(&mut self) -> Result<(), IngestProcessError> {
        let mut exceptions = std::mem::take(&mut self.exceptions);
        let stored_only = std::mem::take(&mut self.stored_only);
        let pool = self.service.service_resolver.pg_pool();
        let issues = match pool {
            Some(pool) => resolve_exception_items_in_pg(pool, &mut exceptions, &stored_only).await,
            None => Vec::new(),
        };
        for (row, _) in exceptions {
            self.add(TABLE_EXCEPTION_V3, &row)?;
        }

        let part = std::mem::take(&mut self.lines).into_iter();
        let part = part.map(|(table, lines, rows)| (table.to_string(), lines, rows));
        self.bytes = 0;
        self.service
            .wal_writer
            .commit_request_part(self.project_id, part.collect(), self.whole.take())
            .await?;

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
