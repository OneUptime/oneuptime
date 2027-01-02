//! Records that a check decided to open and that could not be written: a connection broke, or
//! PostgreSQL was away for a moment (#17754). A probe checks again a minute later, but a request,
//! an email or an SNMP trap comes once. So each of these records waits, with all it is opened
//! with, until [`crate::waiting_records`] has written it or gives it up.
//!
//! It counts as open until then: a later check opens no second one, and one that finds that its
//! criteria is over takes it back.

use super::series_pass::fingerprint_of_a_series;
use super::*;
use ou_jobs::ListItems;
use ou_workers::executors::monitors::not_judged_job;
use std::time::Duration;

/// The queue of the jobs that write them, one at a time for each monitor: a monitor's records
/// wait in a list that is named by its id.
pub(crate) const WAITING_RECORDS_QUEUE: &str = "monitor-waiting-record";

/// The most of a monitor's that wait: far more than it opens before the first is given up.
const MOST_WAITING: u32 = 10_000;

/// A record to be created, with all its create is given.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NewRecord {
    pub(crate) kind: RecordKind,
    pub(crate) project_id: Uuid,
    pub(crate) monitor_id: Uuid,
    /// The id it is written with, so that it is never written twice.
    pub(crate) id: Uuid,
    /// What opens it ([`RecordToOpen::source`]).
    pub(crate) source: String,
    pub(super) columns: PgRow,
    pub(super) misc: Map<String, Value>,
    /// When the data came that it is opened for: its page counts from then.
    pub(super) received_at: Option<DateTime<Utc>>,
}

/// A record that waits to be written.
#[derive(Debug, Clone)]
pub(crate) struct WaitingRecord {
    /// Its item in the job queue's lists.
    pub(crate) item_id: i64,
    /// How often its write was tried since it waits.
    pub(crate) tries: i32,
    /// How long it is not to be tried yet.
    pub(crate) wait: Duration,
    pub(crate) record: NewRecord,
}

/// Whether a create failed only because the row with its id is there already.
pub(super) fn is_written(error: &DbError) -> bool {
    matches!(error, DbError::ValueTaken { key_columns, .. } if key_columns == &["_id"])
}

impl NewRecord {
    fn text(&self, column: &str) -> Option<String> {
        let text = self.columns.get(column).and_then(Value::as_str);
        text.filter(|text| !text.is_empty()).map(str::to_string)
    }

    pub(crate) fn title(&self) -> String {
        self.text("title").unwrap_or_default()
    }

    /// The check that it was opened by, as it keeps it.
    pub(crate) fn check(&self) -> Value {
        let check = self.columns.get("createdStateLog").cloned();
        check.unwrap_or_else(|| json!({}))
    }

    /// The series it is about, when it is about one.
    pub(crate) fn series(&self) -> Option<String> {
        let is_of_many = !self.as_open().rolled_up_fingerprints.is_empty();
        let own = self.text("seriesFingerprint").filter(|_| !is_of_many)?;
        fingerprint_of_a_series(Some(&own)).map(str::to_string)
    }

    /// Whether nobody is paged for it: an alert whose cause somebody was paged for starts
    /// acknowledged, and every other record in the state its project gives a new one.
    fn starts_acknowledged(&self) -> bool {
        self.columns.contains_key(self.kind.current_state_column())
    }

    /// What names it before it is written: its id. Only once it is written does it have a number,
    /// and is it known whether it is private.
    fn named(&self) -> NamedRecord {
        NamedRecord {
            id: self.id,
            ..NamedRecord::default()
        }
    }

    /// The memory to write it, if there is as much now.
    pub(crate) fn memory(&self) -> Option<TextMemory> {
        let texts = self.columns.values().filter_map(Value::as_str);
        TextMemory::of_filled_in(texts.map(str::len).sum()).ok()
    }

    /// It, as one that is open.
    pub(crate) fn as_open(&self) -> OpenRecord {
        let stands_for = items(self.columns.get("rolledUpSeriesFingerprints")).iter();
        OpenRecord {
            named: self.named(),
            created_criteria_id: self.text("createdCriteriaId"),
            created_template_id: self.text("createdIncidentTemplateId"),
            series_fingerprint: self.text("seriesFingerprint"),
            series_labels: self
                .columns
                .get("seriesLabels")
                .and_then(Value::as_object)
                .cloned(),
            rolled_up_fingerprints: stands_for
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        }
    }
}

impl MonitorRecords {
    /// Has a record that cannot be written wait in `queue`. Without it, it is lost.
    #[must_use]
    pub fn with_waiting_records(mut self, queue: PgJobQueue) -> Self {
        self.waiting = Some(queue);
        self
    }

    /// Where records wait, and what tells the owners of one that is given up.
    pub(crate) fn queue(&self) -> Option<&PgJobQueue> {
        self.waiting.as_ref()
    }

    /// Writes a record. One that is there already, because the answer of an earlier try did not
    /// come through, is not written again: whoever pages for it knows of it since it is there.
    pub(crate) async fn write(&self, record: &NewRecord) -> Result<NamedRecord, DbError> {
        let create = self.create(
            record.kind.table(),
            record.columns.clone(),
            record.misc.clone(),
        );
        let created =
            ou_delivery_ledger::timing::run_as_monitor_triggered(record.received_at, create).await;
        let created = match created {
            Ok(row) => NamedRecord::of_created(record.kind, &row),
            Err(error) if is_written(&error) => return Ok(self.named_as_written(record).await),
            Err(error) => return Err(error),
        };
        let created = created.unwrap_or_else(|| record.named());
        if record.starts_acknowledged() {
            return Ok(created);
        }
        let scheduled =
            self.schedule_on_call_policies_if_unstarted(record.kind, record.project_id, record.id);
        if let Err(error) = scheduled.await {
            tracing::error!(
                monitor_id = %record.monitor_id,
                project_id = %record.project_id,
                record_id = %record.id,
                %error,
                "Failed scheduling on-call policies for monitor-created {}",
                record.kind.noun()
            );
        }
        Ok(created)
    }

    /// What names a record that is there already; its id, when it cannot be read.
    async fn named_as_written(&self, record: &NewRecord) -> NamedRecord {
        let sql = format!(
            r#"SELECT {} FROM "{}" r WHERE r."_id" = $1"#,
            record.kind.name_columns(),
            record.kind.table()
        );
        let read = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(record.id)
            .fetch_optional(&self.pool)
            .await;
        read.and_then(|row| row.as_ref().map(NamedRecord::of_row).transpose())
            .unwrap_or_else(|error| {
                tracing::warn!(monitor_id = %record.monitor_id, record_id = %record.id, %error, "could not read how an incident or alert is named");
                None
            })
            .unwrap_or_else(|| record.named())
    }

    /// Writes a record, or has it wait. An error when it could be neither written nor kept.
    pub(super) async fn write_or_wait(&self, record: NewRecord) -> Result<Opened, RecordsError> {
        let error = match self.write(&record).await {
            Ok(record) => return Ok(Opened::Record(record)),
            Err(error) => error,
        };
        let Some(queue) = &self.waiting else {
            return Err(error.into());
        };
        let (monitor_id, noun) = (record.monitor_id, record.kind.noun());
        let of_series = record
            .series()
            .map(|series| format!(" for series {series}"));
        let of_series = of_series.unwrap_or_default();
        tracing::error!(
            "{monitor_id} - Failed to create {noun}{of_series}. It is tried again: {error}"
        );
        let item = ListItems {
            list: monitor_id.to_string(),
            items: vec![json!(record)],
        };
        let dropped = queue
            .push_to_lists(WAITING_RECORDS_QUEUE, &[item], MOST_WAITING)
            .await?;
        for (_, count) in dropped {
            tracing::error!(
                "{monitor_id} - More than {MOST_WAITING} incidents and alerts wait to be written, so the oldest {count} are dropped."
            );
        }
        Ok(Opened::Waits)
    }

    /// The monitor's records that wait to be written, the oldest first.
    pub(crate) async fn waiting_records(
        &self,
        monitor_id: Uuid,
    ) -> Result<Vec<WaitingRecord>, RecordsError> {
        let Some(queue) = &self.waiting else {
            return Ok(Vec::new());
        };
        let list = monitor_id.to_string();
        let items = queue.items_of_list(WAITING_RECORDS_QUEUE, &list).await?;
        let mut waiting = Vec::with_capacity(items.len());
        for (item, wait) in items {
            match serde_json::from_value(item.payload) {
                Ok(record) => waiting.push(WaitingRecord {
                    item_id: item.id,
                    tries: item.attempts,
                    wait,
                    record,
                }),
                Err(error) => {
                    tracing::error!(%error, "{monitor_id} - An incident or alert that waits to be written cannot be read. It is given up.");
                    queue.enqueue(&not_judged_job(monitor_id)).await?;
                    queue.remove_from_list(item.id).await?;
                }
            }
        }
        Ok(waiting)
    }

    /// Takes a waiting record out: it is written, or given up, or what it was to be opened for is
    /// over.
    pub(crate) async fn take_back(&self, waiting: &WaitingRecord) -> Result<(), RecordsError> {
        if let Some(queue) = &self.waiting {
            queue.remove_from_list(waiting.item_id).await?;
        }
        Ok(())
    }

    /// Has a waiting record stand for the series `left` of those it stood for.
    pub(super) async fn stand_for(
        &self,
        waiting: &mut WaitingRecord,
        left: &[String],
    ) -> Result<(), RecordsError> {
        let columns = &mut waiting.record.columns;
        columns.insert("rolledUpSeriesFingerprints".to_string(), json!(left));
        self.try_again_in(waiting, waiting.wait).await
    }

    /// Leaves a waiting record in its list, as it is now, to be tried again after `wait`.
    pub(crate) async fn try_again_in(
        &self,
        waiting: &WaitingRecord,
        wait: Duration,
    ) -> Result<(), RecordsError> {
        if let Some(queue) = &self.waiting {
            let (record, tries) = (json!(waiting.record), waiting.tries);
            queue
                .try_again_in_list(waiting.item_id, &record, tries, wait)
                .await?;
        }
        Ok(())
    }
}
