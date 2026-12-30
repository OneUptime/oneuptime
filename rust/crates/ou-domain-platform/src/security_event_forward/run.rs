//! One destination's run (`forwardDestination`): what arrived since the run before is sent, and
//! where the run got to, what came of it and what the SIEM did not take are written.
//!
//! The run's place moves behind each event the SIEM answered for, and is written before more is
//! sent, so what a SIEM took is never sent to it again. An event it refused waits to be sent
//! again ([`NotSent`]). A SIEM that refuses every event keeps the place where it is until it takes
//! one: each run asks it with a few of the events that come next, from all over their page, as a
//! long row of events it cannot take must not hold up those behind it.
//!
//! A run goes no further than all that arrived is stored ([`Storing`]), and leaves out what arrived
//! while the destination was turned off ([`TurnedOff`]).

use super::arrivals::{Arrivals, PAGE_SIZE};
use super::not_sent::{moment, NotSent, MOST_IN_A_ROW};
use super::send::{DestinationTransport, SendResult, RETRY_DELAYS};
use super::siems::{self, DestinationSettings, Siem};
use super::turned_off::TurnedOff;
use crate::security_arrivals::{iso, read_iso, ArrivalPlace, ReadsSince};
use crate::security_automatic_response::owners;
use chrono::{DateTime, TimeDelta, Utc};
use ou_db_ch::ClickHouseClient;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::DashboardUrl;
use ou_security::siem_events::SecurityEventRecord;
use ou_wire::{storable_json, storable_text};
use ou_workers::stored_telemetry::Storing;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use tokio::time::Instant;
use uuid::Uuid;

/// Events younger than this wait for the next run.
const SETTLE: TimeDelta = TimeDelta::seconds(30);
/// The longest window one read covers.
const WINDOW: TimeDelta = TimeDelta::minutes(5);
/// The most windows of one run.
const MAX_WINDOWS: u64 = 12;
/// The most events of one run.
const MAX_EVENTS: usize = 50_000;
/// A destination further behind than this starts again from here.
const MAX_BACKLOG: TimeDelta = TimeDelta::hours(24);
/// How many events a SIEM that refuses every event is asked with.
const SENT_AHEAD: usize = 5;
/// How many events that wait may be refused again in a row before the rest wait for the next run.
const REFUSED_AGAIN_IN_A_ROW: usize = 5;
/// How long a destination fails before its owners are told, and how long before they are told
/// again of one that failed anew.
const TOLD_AFTER: TimeDelta = TimeDelta::hours(1);
const TOLD_AGAIN_AFTER: TimeDelta = TimeDelta::hours(24);
const MAX_ERROR_LENGTH: usize = 1000;

/// An enabled destination, as a run reads it.
#[derive(Debug)]
pub(super) struct Destination {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) name: String,
    /// Its settings, or why they cannot be read.
    pub(super) settings: Result<DestinationSettings, String>,
    pub(super) findings_only: bool,
    pub(super) cursor: Option<String>,
    pub(super) turned_off: TurnedOff,
    pub(super) last_send_result: Map<String, Value>,
}

/// What a run came to.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    /// Events the SIEM took.
    pub(super) sent: u64,
    /// Events it refused.
    pub(super) refused: u64,
    /// Whether it stopped before the end, or the SIEM refuses every event.
    pub(super) is_failing: bool,
    /// Whether it stopped since its time was over.
    pub(super) is_out_of_time: bool,
}

/// Where a run stopped in a window (`keepPlace`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct StoppedAt {
    window_start: Option<DateTime<Utc>>,
    processed: u64,
    after: Option<ArrivalPlace>,
}

impl StoppedAt {
    /// Where the run before stopped, when its window starts at `cursor` (`readStoppedAt`).
    fn read(previous: &Map<String, Value>, cursor: DateTime<Utc>) -> Self {
        if previous.get("partialWindowStart").and_then(Value::as_str) != Some(iso(cursor).as_str())
        {
            return Self::default();
        }
        let id = previous
            .get("partialWindowLastId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        Self {
            window_start: Some(cursor),
            processed: previous
                .get("partialWindowProcessed")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && *n > 0.0)
                .map_or(0, |n| n.trunc() as u64),
            after: read_iso(previous.get("partialWindowLastArrivedAt"))
                .zip(id)
                .map(|(created_at, id)| ArrivalPlace {
                    created_at,
                    keys: vec![id.to_string()],
                }),
        }
    }

    fn write(&self, result: &mut Map<String, Value>) {
        let after = self.after.as_ref();
        for (key, value) in [
            (
                "partialWindowStart",
                json!(self.window_start.map(iso).unwrap_or_default()),
            ),
            ("partialWindowProcessed", json!(self.processed)),
            (
                "partialWindowLastArrivedAt",
                json!(after.map(|a| iso(a.created_at)).unwrap_or_default()),
            ),
            (
                "partialWindowLastId",
                json!(after
                    .and_then(|a| a.keys.first().cloned())
                    .unwrap_or_default()),
            ),
        ] {
            result.insert(key.to_string(), value);
        }
    }

    /// The place in a window that starts later, at `cursor`: none when it lies before that.
    fn in_window_from(self, cursor: DateTime<Utc>) -> Self {
        if self
            .after
            .as_ref()
            .is_none_or(|after| after.created_at <= cursor)
        {
            return Self::default();
        }
        Self {
            window_start: Some(cursor),
            ..self
        }
    }
}

/// Since when a destination has failed without taking an event, and when its owners were last
/// told of one that did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Failing {
    since: Option<DateTime<Utc>>,
    told_at: Option<DateTime<Utc>>,
}

impl Failing {
    fn read(previous: &Map<String, Value>) -> Self {
        Self {
            since: read_iso(previous.get("failingSince")),
            told_at: read_iso(previous.get("toldAt")),
        }
    }

    /// After a run at `now`, which took events or not. True when its owners are to be told.
    fn after_run(&mut self, is_failing: bool, took_events: bool, now: DateTime<Utc>) -> bool {
        if !is_failing {
            self.since = None;
            return false;
        }
        let since = self.since.filter(|_| !took_events).unwrap_or(now);
        self.since = Some(since);
        let is_told = self
            .told_at
            .is_some_and(|told| told >= since || now - told < TOLD_AGAIN_AFTER);
        let tells = now - since >= TOLD_AFTER && !is_told;
        if tells {
            self.told_at = Some(now);
        }
        tells
    }

    fn write(&self, result: &mut Map<String, Value>) {
        for (key, at) in [("failingSince", self.since), ("toldAt", self.told_at)] {
            if let Some(at) = at {
                result.insert(key.to_string(), json!(iso(at)));
            }
        }
    }
}

/// Where a run got to, and what came of it.
struct Progress {
    sent_from: DateTime<Utc>,
    cursor: DateTime<Utc>,
    reads_since: ReadsSince,
    stopped: StoppedAt,
    not_sent: NotSent,
    /// The events behind the place that a SIEM which refused every other took ahead of their turn.
    sent_ahead: Vec<String>,
    windows: u64,
    skipped_backlog: bool,
    sent: u64,
    refused: u64,
    first_reason: String,
}

impl Progress {
    /// Where the run before got to; a destination that never ran starts at `until`.
    fn read(destination: &Destination, until: DateTime<Utc>) -> Self {
        let previous = &destination.last_send_result;
        let cursor = destination
            .cursor
            .as_deref()
            .and_then(|cursor| DateTime::parse_from_rfc3339(cursor).ok())
            .map_or(until, |cursor| cursor.with_timezone(&Utc));
        let sent_ahead = previous.get("sentAhead").and_then(Value::as_array);
        Self {
            sent_from: cursor,
            cursor,
            reads_since: ReadsSince::read(previous, cursor),
            stopped: StoppedAt::read(previous, cursor),
            not_sent: NotSent::read(previous),
            sent_ahead: sent_ahead
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect(),
            windows: 0,
            skipped_backlog: false,
            sent: 0,
            refused: 0,
            first_reason: String::new(),
        }
    }

    fn write_place(&self, result: &mut Map<String, Value>) {
        self.reads_since.write(self.cursor, result);
        self.stopped.write(result);
        self.not_sent.write(result);
        result.insert("sentAhead".to_string(), json!(self.sent_ahead));
    }

    /// Goes on from `later`, without what arrived before it.
    fn go_on_from(&mut self, later: DateTime<Utc>) {
        self.stopped = std::mem::take(&mut self.stopped).in_window_from(later);
        self.cursor = later;
        if self.windows == 0 {
            self.sent_from = later;
        }
    }

    /// Notes what arrived before the place and was not stored when the run passed it.
    fn note_stored_too_late(&mut self, storing: &Storing, now: DateTime<Utc>) {
        if let Some(arrived) = self.reads_since.of(storing.passed(self.cursor)) {
            self.not_sent.stored_too_late(arrived, now);
        }
    }

    /// Notes what became of events of a page. Returns how many of them are dealt with: behind the
    /// last of those stays the place.
    fn note(
        &mut self,
        records: &[SecurityEventRecord],
        sent: &SendResult,
        now: DateTime<Utc>,
    ) -> usize {
        let taken_through = sent.taken_through();
        for refusal in &sent.refused {
            let Some(record) = records.get(refusal.index) else {
                continue;
            };
            if refusal.index < taken_through {
                self.not_sent.refused_alone(record, &refusal.reason, now);
            } else if !self.not_sent.refused(record, &refusal.reason, now) {
                return refusal.index;
            }
        }
        sent.processed
    }
}

/// How far a page of events got.
enum Page {
    /// All of it is dealt with.
    Done,
    /// The events up to the place are.
    Begun,
    /// None is: the SIEM refuses every event.
    Refused,
}

/// A run while it sends.
struct Run<'a> {
    deps: &'a ExecutorDeps,
    destination: &'a Destination,
    transport: &'a dyn DestinationTransport,
    settings: &'a DestinationSettings,
    arrivals: Arrivals<'a>,
    progress: &'a mut Progress,
    now: DateTime<Utc>,
    /// How far what arrived is stored.
    storing: Storing,
    /// The clock of what arrives: an earlier one while something waits to be stored.
    clock: DateTime<Utc>,
    deadline: Instant,
    /// The events read.
    read: usize,
    /// Whether anything was sent since the place was written.
    has_sent: bool,
    is_out_of_time: bool,
}

impl Run<'_> {
    /// Sends what arrived since the run before, then what waits to be sent again. An error is why
    /// the run stopped.
    async fn send(&mut self, until: DateTime<Utc>) -> Result<(), String> {
        siems::validate_settings(self.settings)?;
        let oldest = self.clock - MAX_BACKLOG;
        while self.progress.cursor < until && self.progress.windows < MAX_WINDOWS {
            let cursor = self.progress.cursor;
            let turned_off = &self.destination.turned_off;
            if let Some(on_again) = turned_off.on_again(cursor) {
                self.progress.note_stored_too_late(&self.storing, self.now);
                self.progress.reads_since = ReadsSince::since(on_again);
                self.progress.go_on_from(on_again);
                continue;
            }
            let on_until = turned_off
                .next_after(cursor)
                .map_or(until, |off| off.min(until));
            if cursor < oldest {
                self.skip_until(oldest.min(on_until)).await?;
                continue;
            }
            let window_end = (cursor + WINDOW).min(on_until);
            if !self.send_window(window_end).await? {
                break;
            }
            self.count_what_came_late(window_end).await;
            self.progress.cursor = window_end;
            self.progress.stopped = StoppedAt::default();
            self.progress.windows += 1;
        }
        if self.is_out_of_time {
            return Ok(());
        }
        self.send_again().await
    }

    /// A destination that fell more than a day behind goes on from a day ago, and says what it was
    /// not sent for it: here what arrived until `skipped_until`.
    async fn skip_until(&mut self, skipped_until: DateTime<Utc>) -> Result<(), String> {
        let cursor = self.progress.cursor;
        let after = self.progress.stopped.after.as_ref();
        let skipped = self.arrivals.arrived(cursor, skipped_until, after).await?;
        if let Some(old) = skipped {
            let arrived = (old.from, old.to);
            self.progress.not_sent.skipped(old.count, arrived, self.now);
        }
        self.count_what_came_late(skipped_until).await;
        tracing::warn!(destination_id = %self.destination.id, "SecurityEventForwarder: the destination fell more than a day behind; the events before were not sent");
        self.progress.go_on_from(skipped_until);
        self.progress.skipped_backlog = true;
        Ok(())
    }

    /// Counts what arrived until `arrived_until` too long after it happened to be sent. The rest
    /// is sent whether it can be counted or not.
    async fn count_what_came_late(&mut self, arrived_until: DateTime<Utc>) {
        let cursor = self.progress.cursor;
        match self.arrivals.came_late(cursor, arrived_until).await {
            Ok(None) => {}
            Ok(Some(late)) => {
                let arrived = (late.from, late.to);
                let not_sent = &mut self.progress.not_sent;
                not_sent.came_late(late.count, arrived, self.now);
            }
            Err(error) => {
                tracing::error!(destination_id = %self.destination.id, error, "SecurityEventForwarder: the events that arrived more than a day after they happened could not be counted");
            }
        }
    }

    /// Sends the rest of the window that ends at `window_end`. False when the run stops in it.
    async fn send_window(&mut self, window_end: DateTime<Utc>) -> Result<bool, String> {
        let cursor = self.progress.cursor;
        let stopped = &mut self.progress.stopped;
        stopped.window_start = Some(cursor);
        if stopped.after.is_none() && stopped.processed > 0 {
            let place = self
                .arrivals
                .place_of(cursor, window_end, stopped.processed);
            stopped.after = place.await?;
            if stopped.after.is_none() {
                return Ok(true);
            }
        }
        loop {
            self.is_out_of_time = Instant::now() >= self.deadline;
            if self.read >= MAX_EVENTS || self.is_out_of_time {
                return Ok(false);
            }
            let after = self.progress.stopped.after.as_ref();
            let page = self.arrivals.page(cursor, window_end, after).await?;
            let is_last = page.len() < PAGE_SIZE;
            self.read += page.len();
            match self.send_page(page).await? {
                Page::Done if is_last => return Ok(true),
                Page::Refused => return Ok(false),
                Page::Done | Page::Begun => {}
            }
        }
    }

    /// Sends the next events of a window and moves the place behind those that are dealt with.
    async fn send_page(
        &mut self,
        page: Vec<(ArrivalPlace, SecurityEventRecord)>,
    ) -> Result<Page, String> {
        // Elasticsearch says of each event of a request what became of it: it is asked with all.
        let refuses_every_event = self.progress.not_sent.in_a_row() >= MOST_IN_A_ROW;
        if refuses_every_event
            && self.settings.siem != Siem::ElasticSecurity
            && !self.takes_any(&page).await?
        {
            return Ok(Page::Refused);
        }
        let end = page.last().map(|(place, _)| place.clone());
        let sent_ahead = &self.progress.sent_ahead;
        let (places, records): (Vec<_>, Vec<_>) = page
            .into_iter()
            .filter(|(_, record)| !sent_ahead.contains(&record.id))
            .unzip();
        let in_a_row = self.progress.not_sent.in_a_row();
        let room = MOST_IN_A_ROW.saturating_sub(in_a_row).max(1);
        let sent = self.send_events(&records, room).await?;
        let dealt_with = self.progress.note(&records, &sent, self.now);
        let is_done = dealt_with == records.len();
        let place = if is_done {
            self.progress.sent_ahead.clear();
            end
        } else {
            dealt_with
                .checked_sub(1)
                .and_then(|last| places.get(last).cloned())
        };
        let has_moved = place.is_some();
        if has_moved {
            self.progress.stopped.after = place;
            self.progress.stopped.processed += dealt_with as u64;
        }
        if !sent.failure.is_empty() {
            return Err(sent.failure);
        }
        Ok(if is_done {
            Page::Done
        } else if has_moved {
            Page::Begun
        } else {
            Page::Refused
        })
    }

    /// Whether a SIEM that refused every event of late takes any of a page: a few of them, from
    /// all over it, are sent ahead of their turn.
    async fn takes_any(
        &mut self,
        page: &[(ArrivalPlace, SecurityEventRecord)],
    ) -> Result<bool, String> {
        let sent_ahead = &self.progress.sent_ahead;
        let unsent: Vec<&SecurityEventRecord> = page
            .iter()
            .map(|(_, record)| record)
            .filter(|record| !sent_ahead.contains(&record.id))
            .collect();
        let apart = unsent.len().div_ceil(SENT_AHEAD).max(1);
        let few: Vec<SecurityEventRecord> = unsent.into_iter().step_by(apart).cloned().collect();
        if few.is_empty() {
            return Ok(true);
        }
        let sent = self.send_events(&few, usize::MAX).await?;
        let refused: Vec<usize> = sent.refused.iter().map(|refusal| refusal.index).collect();
        let answered = few.into_iter().take(sent.processed).enumerate();
        let taken = answered.filter(|(index, _)| !refused.contains(index));
        let taken = taken.map(|(_, record)| record.id);
        self.progress.sent_ahead.extend(taken);
        if !sent.failure.is_empty() {
            return Err(sent.failure);
        }
        Ok(sent.sent > 0)
    }

    /// Sends the waiting events whose time has come.
    async fn send_again(&mut self) -> Result<(), String> {
        let due = self.progress.not_sent.due(self.now);
        let held = self.arrivals.refused(&due).await?;
        let mut held: HashMap<String, SecurityEventRecord> = held
            .into_iter()
            .map(|record| (record.id.clone(), record))
            .collect();
        let mut records = Vec::new();
        for event in due {
            match held.remove(&event.id) {
                Some(record) if self.arrivals.holds(&record) => records.push(record),
                Some(_) => self.progress.not_sent.settled(&event.id),
                None => self.progress.not_sent.gone(&event.id, self.now),
            }
        }
        let sent = self.send_events(&records, REFUSED_AGAIN_IN_A_ROW).await?;
        let refused: BTreeMap<usize, &str> = sent
            .refused
            .iter()
            .map(|refusal| (refusal.index, refusal.reason.as_str()))
            .collect();
        for (index, record) in records.iter().take(sent.processed).enumerate() {
            let not_sent = &mut self.progress.not_sent;
            match refused.get(&index) {
                Some(reason) => not_sent.refused_again(record, reason, self.now),
                None => not_sent.settled(&record.id),
            }
        }
        if sent.failure.is_empty() {
            Ok(())
        } else {
            Err(sent.failure)
        }
    }

    /// Sends events until the SIEM refused `in_a_row` of them one after the other. What was sent
    /// before them is written first.
    async fn send_events(
        &mut self,
        records: &[SecurityEventRecord],
        in_a_row: usize,
    ) -> Result<SendResult, String> {
        if records.is_empty() {
            return Ok(SendResult::default());
        }
        if self.has_sent {
            self.keep_place().await?;
        }
        self.has_sent = true;
        let sent = siems::send_until_refused(
            self.transport,
            self.settings,
            records,
            &RETRY_DELAYS,
            in_a_row,
        )
        .await?;
        let progress = &mut *self.progress;
        progress.sent += sent.sent;
        progress.refused += sent.refused.len() as u64;
        if let Some(first) = sent.refused.first() {
            if progress.first_reason.is_empty() {
                progress.first_reason.clone_from(&first.reason);
            }
        }
        if sent.sent > 0 {
            progress.not_sent.took_one(self.now);
        }
        Ok(sent)
    }

    /// Writes where the run got to, beside what the run before said.
    async fn keep_place(&self) -> Result<(), String> {
        let mut place = Map::new();
        self.progress.write_place(&mut place);
        sqlx::query(
            r#"UPDATE "SecurityEventDestination"
               SET "cursor" = $2, "lastSendResult" = COALESCE("lastSendResult", '{}') || $3
               WHERE "_id" = $1"#,
        )
        .bind(self.destination.id)
        .bind(iso(self.progress.cursor))
        .bind(&*storable_json(&Value::Object(place)))
        .execute(&self.deps.pool)
        .await
        .map_err(|error| format!("Where the send got to could not be written: {error}"))?;
        Ok(())
    }
}

/// One destination's run (`forwardDestination`), until `deadline`: the events that arrived since
/// the run before are sent, and its place and result are written.
pub(super) async fn forward_destination(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    transport: &dyn DestinationTransport,
    destination: &Destination,
    deadline: Instant,
    now: DateTime<Utc>,
    storing: Storing,
) -> Outcome {
    let clock = storing.clock(now, SETTLE);
    let until = clock - SETTLE;
    let mut progress = Progress::read(destination, until);
    let mut is_out_of_time = false;
    let failure = match &destination.settings {
        Err(error) => {
            tracing::error!(destination_id = %destination.id, error = %error, "SecurityEventForwarder: the destination's settings could not be read");
            Some(error.clone())
        }
        Ok(settings) => {
            let mut run = Run {
                deps,
                destination,
                transport,
                settings,
                arrivals: Arrivals::new(
                    clickhouse,
                    destination.project_id,
                    destination.findings_only,
                    settings.siem.imported_product_name(),
                ),
                progress: &mut progress,
                now,
                storing,
                clock,
                deadline,
                read: 0,
                has_sent: false,
                is_out_of_time: false,
            };
            let failure = run.send(until).await.err();
            is_out_of_time = run.is_out_of_time;
            failure.map(|failure| failure.chars().take(MAX_ERROR_LENGTH).collect())
        }
    };
    progress.note_stored_too_late(&storing, now);
    progress.not_sent.tidy(now);
    let siem = match &destination.settings {
        Ok(settings) => settings.siem.title(),
        Err(_) => "The SIEM",
    };
    let failure = failure
        .or_else(|| progress.not_sent.refuses_every_event(siem))
        .unwrap_or_default();
    let is_failing = !failure.is_empty();
    let mut failing = Failing::read(&destination.last_send_result);
    let tells_owners = failing.after_run(is_failing, progress.sent > 0, now);
    let error = [failure.clone(), progress.not_sent.words(siem)]
        .into_iter()
        .filter(|said| !said.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut result = Map::new();
    for (key, value) in [
        ("sent", json!(progress.sent)),
        ("rejected", json!(progress.refused)),
        ("rejectionReason", json!(progress.first_reason)),
        ("windows", json!(progress.windows)),
        ("skippedBacklog", json!(progress.skipped_backlog)),
        ("failure", json!(failure)),
        ("sentFrom", json!(iso(progress.sent_from))),
        ("sentTo", json!(iso(progress.cursor))),
    ] {
        result.insert(key.to_string(), value);
    }
    progress.write_place(&mut result);
    failing.write(&mut result);
    // An update may have turned the destination off since the run began: when it was off is the
    // row's to say, until a run has passed it.
    let written = sqlx::query(
        r#"UPDATE "SecurityEventDestination"
           SET "cursor" = $2::text, "lastAttemptAt" = $3, "lastError" = $5,
               "lastSendResult" = $4 || jsonb_build_object('turnedOff', jsonb_path_query_array(
                   COALESCE("lastSendResult", '{}'),
                   '$.turnedOff[*] ? (!exists (@.to) || @.to > $place)',
                   jsonb_build_object('place', $2::text))),
               "lastSentAt" = CASE WHEN $6 THEN $3 ELSE "lastSentAt" END, "updatedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(destination.id)
    .bind(iso(progress.cursor))
    .bind(now)
    .bind(&*storable_json(&Value::Object(result)))
    .bind(
        Some(error)
            .filter(|error| !error.is_empty())
            .map(|error| storable_text(&error).into_owned()),
    )
    .bind(progress.sent > 0)
    .execute(&deps.pool)
    .await;
    match written {
        Err(error) => {
            tracing::error!(destination_id = %destination.id, %error, "SecurityEventForwarder: what came of the run could not be written");
        }
        Ok(_) => {
            if let Some(since) = failing.since.filter(|_| tells_owners) {
                tell_owners(deps, destination, siem, &failure, since).await;
            }
        }
    }
    Outcome {
        sent: progress.sent,
        refused: progress.refused,
        is_failing,
        is_out_of_time,
    }
}

/// Tells the project's security owners that a SIEM has taken no event `since` a time, and why.
async fn tell_owners(
    deps: &ExecutorDeps,
    destination: &Destination,
    siem: &str,
    failure: &str,
    since: DateTime<Utc>,
) {
    let name = match destination.name.trim() {
        "" => siem,
        name => name,
    };
    let route = format!("/{}/security-events/connections", destination.project_id);
    let page = DashboardUrl::from_env(&deps.env).add_route(&route);
    let message = FeedMarkdown::builder()
        .lit("**")
        .text(name)
        .lit("** has taken no security event since ")
        .text(&moment(since))
        .lit(".\n\n")
        .text(failure)
        .lit(
            "\n\nWhat arrives meanwhile is sent when it takes events again: up to a day of it.\n\n",
        )
        .markdown(&FeedMarkdown::link(
            MarkdownArg::Text("Open Connections"),
            &page,
        ))
        .build()
        .into_string();
    let subject = format!("Security events no longer reach {name}");
    owners::tell(deps, destination.project_id, &subject, &message).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH + TimeDelta::days(20_000) + TimeDelta::minutes(minutes)
    }

    #[test]
    fn a_run_goes_on_from_the_event_after_the_last_one_dealt_with() {
        let stopped = StoppedAt {
            window_start: Some(at(0)),
            processed: 12,
            after: Some(ArrivalPlace {
                created_at: at(3),
                keys: vec!["e-12".to_string()],
            }),
        };
        let mut result = Map::new();
        stopped.write(&mut result);
        assert_eq!(StoppedAt::read(&result, at(0)), stopped);
        assert_eq!(StoppedAt::read(&result, at(5)), StoppedAt::default());

        // A window that starts later goes on from there too, unless it starts after it.
        let later = stopped.clone().in_window_from(at(2));
        assert_eq!(
            (later.window_start, &later.after),
            (Some(at(2)), &stopped.after)
        );
        assert_eq!(stopped.in_window_from(at(3)), StoppedAt::default());
    }

    #[test]
    fn owners_are_told_once_of_a_destination_that_fails_for_an_hour() {
        let mut failing = Failing::default();
        let mut told = Vec::new();
        let mut run = |minute: i64, is_failing: bool, took_events: bool| {
            if failing.after_run(is_failing, took_events, at(minute)) {
                told.push(minute);
            }
            let mut result = Map::new();
            failing.write(&mut result);
            assert_eq!(Failing::read(&result), failing);
        };
        // An hour without an event, then an hour in which some got through.
        for minute in 0..=300 {
            run(minute, true, minute == 30);
        }
        run(301, false, true);
        // It fails anew on the same day, and still does on the next.
        for minute in 302..3000 {
            run(minute, true, false);
        }
        assert_eq!(told, [90, 90 + 24 * 60]);
    }
}
