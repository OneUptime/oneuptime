//! Opening the records of the criteria a check met: one for each series that met one and has
//! none open, and no more at once than an evaluation opens.

use super::*;
use crate::criteria::SILENT_SERIES;
use crate::criteria_bands::band_key;
use crate::evaluation_events::{NotOpened, RecordEvent};
use crate::evaluation_summary::MonitorEvaluationEventType;
use crate::grouping::PerKeyMatch;
use crate::json::items;
use crate::records::NamedExceptions;
use crate::records::{OpenRecord, Opened, OwnRecords, RecordToOpen, SeriesToOpen};
use ou_monitor_text::evaluation_sentence::EvaluationSentence;
use ou_runtime::turns::Turns;
use ou_workers::executors::monitors::{not_opened_job, NotOpened as NotOpenedNotice};
use std::collections::hash_map::Entry;

/// Of how many series of a criteria the evaluation tells one by one that nothing was opened for
/// them, for each reason.
const SERIES_TOLD: usize = 50;

/// The series that met one criteria, in the order they were judged.
pub(super) struct SeriesOfCriteria<'a> {
    pub(super) criteria_id: &'a str,
    pub(super) criteria: &'a Map<String, Value>,
    pub(super) matches: Vec<&'a PerSeriesMatch>,
}

impl<'a> SeriesOfCriteria<'a> {
    /// Whether the criteria opens records of the kind.
    pub(super) fn opens(&self, kind: RecordKind) -> bool {
        truthy(self.criteria.get(kind.creates_key()))
    }

    /// Why the first series met the criteria.
    pub(super) fn root_cause(&self) -> &'a str {
        self.matches.first().map_or("", |one| &one.root_cause)
    }
}

/// The criteria that were met, in their order, each with the series that met it.
pub(super) fn series_by_criteria<'a>(
    judged: &Judged<'a>,
    matches: &'a [PerSeriesMatch],
) -> Vec<SeriesOfCriteria<'a>> {
    let mut met: Vec<SeriesOfCriteria<'a>> = Vec::new();
    for one in matches {
        match met.last_mut() {
            Some(last) if last.criteria_id == one.criteria_id => last.matches.push(one),
            _ => met.push(SeriesOfCriteria {
                criteria_id: &one.criteria_id,
                criteria: judged
                    .criteria
                    .get(one.criteria_id.as_str())
                    .copied()
                    .unwrap_or(&one.criteria),
                matches: vec![one],
            }),
        }
    }
    met
}

/// Which series have a record of an earlier band of a criteria, by band, and which criteria that
/// is: a host that is past "critical" and "warning" of one check gets one record, from the first
/// of them in the criteria's order. Criteria that check something else share no band with it.
#[derive(Default)]
pub(super) struct SeriesClaims<'a>(HashMap<String, HashMap<&'a str, &'a SeriesOfCriteria<'a>>>);

/// The series that met a criteria: its own, and those that an earlier band has.
#[derive(Default)]
struct Claimed<'a> {
    own: Vec<&'a PerSeriesMatch>,
    of_earlier: Vec<(&'a PerSeriesMatch, &'a SeriesOfCriteria<'a>)>,
}

impl<'a> SeriesClaims<'a> {
    /// The series of `met` that no earlier band has claimed are claimed now.
    fn claim(&mut self, met: &'a SeriesOfCriteria<'a>) -> Claimed<'a> {
        let claims = self.0.entry(band_key(met.criteria)).or_default();
        let mut claimed = Claimed::default();
        for one in met.matches.iter().copied() {
            match claims.entry(one.fingerprint.as_str()) {
                Entry::Vacant(free) => {
                    free.insert(met);
                    claimed.own.push(one);
                }
                Entry::Occupied(earlier) if earlier.get().criteria_id != met.criteria_id => {
                    claimed.of_earlier.push((one, earlier.get()));
                }
                Entry::Occupied(_) => {}
            }
        }
        claimed
    }
}

/// The records of one kind a criteria opens for the series that met it.
pub(super) struct ToOpen<'a> {
    pub(super) kind: RecordKind,
    pub(super) criteria_id: &'a str,
    pub(super) criteria: &'a Map<String, Value>,
    /// Why the criteria was met, for a series that has no reason of its own.
    pub(super) root_cause: &'a str,
    pub(super) series: Vec<SeriesToOpen<'a>>,
    /// What the evaluation tells of besides the records that it opens: the series it opens none
    /// for, and why.
    pub(super) events: Vec<MonitorEvaluationEvent>,
}

/// The records that are opened of each, in their order.
pub(super) type Planned<'a> = Vec<(ToOpen<'a>, Vec<RecordToOpen<'a>>)>;

impl<'a> ToOpen<'a> {
    /// What `met` opens of `kind`: nothing for the series that an earlier band has, or whose
    /// resource is under maintenance.
    pub(super) fn of_series(
        kind: RecordKind,
        met: &'a SeriesOfCriteria<'a>,
        claims: &mut SeriesClaims<'a>,
        maintenance: &MonitorMaintenanceSuppressionResult,
        now: DateTime<Utc>,
    ) -> Self {
        let told = |one: &PerSeriesMatch, why: NotOpened<'_>| {
            let event = RecordEvent {
                kind,
                criteria_id: Some(met.criteria_id),
                series: Some(&one.fingerprint),
                at: now,
            };
            event.not_opened(why)
        };
        let claimed = claims.claim(met);
        let of_earlier = claimed.of_earlier.iter().take(SERIES_TOLD);
        let mut events: Vec<MonitorEvaluationEvent> = of_earlier
            .map(|(one, earlier)| {
                let (criteria, series) = (criteria_name(earlier.criteria), name_of_match(one));
                let series = series.as_deref();
                told(one, NotOpened::EarlierBand { criteria, series })
            })
            .collect();
        let suppressed = &maintenance.suppressed_series_fingerprints;
        let (maintained, own): (Vec<_>, Vec<_>) = claimed
            .own
            .into_iter()
            .partition(|one| suppressed.contains(&one.fingerprint));
        let maintained = maintained.into_iter().take(SERIES_TOLD);
        events.extend(maintained.map(|one| told(one, NotOpened::SeriesInMaintenance)));
        Self {
            kind,
            criteria_id: met.criteria_id,
            criteria: met.criteria,
            root_cause: met.root_cause(),
            series: own.into_iter().map(SeriesToOpen::of_match).collect(),
            events,
        }
    }

    /// An event about the series with the fingerprint `series`, or about the monitor as a whole.
    pub(super) fn event<'e>(
        &'e self,
        series: Option<&'e str>,
        at: DateTime<Utc>,
    ) -> RecordEvent<'e> {
        RecordEvent {
            kind: self.kind,
            criteria_id: Some(self.criteria_id),
            series,
            at,
        }
    }

    /// What the evaluation tells of `record`, which became `opened`: nothing of one that waits
    /// to be written.
    fn told(
        &self,
        record: &RecordToOpen<'_>,
        opened: &Opened,
        now: DateTime<Utc>,
    ) -> Option<MonitorEvaluationEvent> {
        let event = self.event(record.series_fingerprint(), now);
        Some(match opened {
            Opened::Record(named) => {
                let stands_for = record.stands_for_the_rest();
                event.opened(named, criteria_name(self.criteria), stands_for)
            }
            Opened::NoTitle => event.not_opened(NotOpened::NoTitle),
            Opened::NoSeverity => event.not_opened(NotOpened::NoSeverity),
            Opened::Waits => return None,
        })
    }
}

/// The name that the project gave a criteria.
pub(super) fn criteria_name(criteria: &Map<String, Value>) -> Option<&str> {
    criteria.get("name").and_then(Value::as_str)
}

fn name_of_match(one: &PerSeriesMatch) -> Option<String> {
    SeriesToOpen::of_match(one).name()
}

/// Tells that a criteria opens nothing while all that the monitor watches is under maintenance.
pub(super) fn tell_of_maintenance(
    summary: &mut MonitorEvaluationSummary,
    (criteria_id, criteria): (&str, &Map<String, Value>),
    maintenance: &MonitorMaintenanceSuppressionResult,
    now: DateTime<Utc>,
) {
    let watched = maintenance.describe_suppressing_resources();
    for kind in [RecordKind::Incident, RecordKind::Alert] {
        if truthy(criteria.get(kind.creates_key())) {
            let event = RecordEvent {
                kind,
                criteria_id: Some(criteria_id),
                series: None,
                at: now,
            };
            summary.push_event(event.not_opened(NotOpened::MonitorInMaintenance(&watched)));
        }
    }
}

/// What keeps a check from opening a record.
pub(super) struct OpeningPass<'a> {
    /// The records still open once those that ended are resolved.
    pub(super) open_incidents: &'a [OpenRecord],
    pub(super) open_alerts: &'a [OpenRecord],
    pub(super) suppression: &'a DependencySuppression,
    pub(super) maintenance: &'a MonitorMaintenanceSuppressionResult,
    pub(super) guard: &'a EvaluationLockGuard,
}

/// What a criteria judged on the check as a whole opens records for, and why: the monitor, or
/// each value a request is grouped by.
pub(super) fn opens_for(
    grouping: Option<GroupingDecision>,
    root_cause: &str,
) -> Vec<(Option<PerKeyMatch>, String)> {
    match grouping {
        Some(GroupingDecision::NoNew) => Vec::new(),
        Some(GroupingDecision::PerKeys { matches, .. }) => matches
            .into_iter()
            .map(|key| {
                let root_cause = key.root_cause.clone();
                (Some(key), root_cause)
            })
            .collect(),
        Some(GroupingDecision::WholeMonitor {
            root_cause_note: Some(note),
        }) => vec![(None, format!("{root_cause} {note}"))],
        Some(GroupingDecision::WholeMonitor {
            root_cause_note: None,
        })
        | None => vec![(None, root_cause.to_string())],
    }
}

impl PgMonitorEvaluator {
    /// The monitors this one depends on that keep it from opening records.
    pub(super) async fn parents_in_the_way(
        &self,
        judged: &Judged<'_>,
    ) -> Result<DependencySuppression, EvaluationError> {
        let monitor = judged.monitor;
        let parents = self.records.parents_in_the_way(
            judged.monitor_id,
            monitor.project_id,
            &monitor.identity,
            &monitor.steps,
            judged.now,
        );
        Ok(parents.await?)
    }

    /// Opens the records in `to_open` that are not open yet, in their order, and tells what
    /// became of each. A message that is judged again opened some of them the first time: they are
    /// its own as well.
    pub(super) async fn open_records(
        &self,
        judged: &Judged<'_>,
        pass: &OpeningPass<'_>,
        to_open: Vec<ToOpen<'_>>,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        let mut planned = self.plan_records(judged, pass, to_open).await;
        for (one, records) in &mut planned {
            let opened = self
                .records
                .take_out_opened(one.kind, judged.monitor_id, records)
                .await?;
            let told = opened.iter().map(|record| {
                let event = one.event(None, judged.now);
                event.opened(record, criteria_name(one.criteria), None)
            });
            let told: Vec<MonitorEvaluationEvent> = told.collect();
            one.events.extend(told);
            let ids = opened.iter().map(|record| record.id);
            evaluation.opened(one.kind).extend(ids);
        }
        self.open_planned(judged, pass.guard, planned, summary, evaluation)
            .await
    }

    /// The records in `to_open` that are not open yet. What keeps one from opening others is
    /// among its events then.
    pub(super) async fn plan_records<'a>(
        &self,
        judged: &Judged<'_>,
        pass: &OpeningPass<'a>,
        to_open: Vec<ToOpen<'a>>,
    ) -> Planned<'a> {
        let mut planned = Vec::with_capacity(to_open.len());
        for one in to_open {
            planned.push(self.plan(judged, pass, one).await);
        }
        planned
    }

    async fn plan<'a>(
        &self,
        judged: &Judged<'_>,
        pass: &OpeningPass<'a>,
        mut one: ToOpen<'a>,
    ) -> (ToOpen<'a>, Vec<RecordToOpen<'a>>) {
        let opens_none = if self.records.is_disabled(one.kind) {
            Some(NotOpened::TurnedOff)
        } else if pass.suppression.is_of_every_series() {
            Some(NotOpened::Parents(pass.suppression))
        } else {
            None
        };
        if let Some(why) = opens_none {
            one.events = vec![one.event(None, judged.now).not_opened(why)];
            return (one, Vec::new());
        }
        let own_records = if items(judged.check.get(SILENT_SERIES)).is_empty() {
            OwnRecords::OfTheFirst
        } else {
            OwnRecords::AllAreSilent
        };
        let open = match one.kind {
            RecordKind::Incident => pass.open_incidents,
            RecordKind::Alert => pass.open_alerts,
        };
        let (kind, criteria) = (one.kind, one.criteria);
        let plan_for = |series: &[SeriesToOpen<'a>]| {
            let parents = pass.suppression;
            self.records
                .records_to_open(kind, criteria, open, parents, series, own_records)
        };
        let mut plan = plan_for(&one.series);
        // Of tables that are late together, the ones the others are built from come first: the
        // alerts on the others are then their consequences.
        if kind == RecordKind::Alert && plan.to_open.len() > 1 {
            let monitor = judged.monitor;
            let in_order =
                self.records
                    .in_order_of_lineage(monitor.project_id, &monitor.steps, &one.series);
            if let Some(series) = in_order.await {
                plan = plan_for(&series);
            }
        }

        let told = |series: &SeriesToOpen<'_>, why: NotOpened<'_>| {
            one.event(series.fingerprint(), judged.now).not_opened(why)
        };
        let kept_by_parents = plan.kept_by_parents.iter().take(SERIES_TOLD);
        let kept_by_parents =
            kept_by_parents.map(|series| told(series, NotOpened::Parents(pass.suppression)));
        let is_open = plan.is_open.iter().take(SERIES_TOLD);
        let is_open = is_open.map(|(record, series)| {
            let (record, name) = (&record.named, series.name());
            let name = name.as_deref();
            told(
                series,
                NotOpened::AlreadyOpen {
                    record,
                    series: name,
                },
            )
        });
        let events: Vec<MonitorEvaluationEvent> = kept_by_parents.chain(is_open).collect();
        one.events.extend(events);
        (one, plan.to_open)
    }

    /// Opens the `planned` records and tells what became of each. What a record keeps of the
    /// evaluation is put together only when one opens: a monitor that stays down is checked every
    /// minute with its incident open already.
    pub(super) async fn open_planned(
        &self,
        judged: &Judged<'_>,
        guard: &EvaluationLockGuard,
        planned: Planned<'_>,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        // What the series are about is read for all of them together, one read for each kind of
        // resource (Node's `SeriesResourcesOfEvaluation.resolve`, #10315, #15517).
        let labels: Vec<&Map<String, Value>> = planned
            .iter()
            .flat_map(|(_, records)| records)
            .filter_map(RecordToOpen::series_identity)
            .collect();
        if !labels.is_empty() {
            let monitor = judged.monitor;
            judged
                .resources
                .resolve_series(
                    &self.pool,
                    monitor.project_id,
                    &monitor.identity.monitor_type,
                    &labels,
                )
                .await;
        }

        let mut evidence = None;
        let monitor = judged.monitor;
        let monitor = (monitor.project_id, monitor.identity.monitor_type.as_str());
        let mut exceptions = NamedExceptions::of_check(self, monitor, judged.step, judged.now);
        let mut turns = Turns::start();
        for (mut one, records) in planned {
            summary.events.append(&mut one.events);
            if records.is_empty() {
                continue;
            }
            let evidence = evidence.get_or_insert_with(|| build_record_evidence(judged, summary));
            evidence.evaluation_details = details_of(judged, one.criteria, summary);
            let named = exceptions.for_records(one.criteria, &records).await;
            judged.resources.name_exceptions(named);
            evidence.root_cause = self.whole_reason_of_record(judged, &one).await;
            let opening = opening_of(judged, one.criteria, one.root_cause);
            for record in &records {
                // Each may read a large answer for its texts, and then have no title to open with.
                turns.next().await;
                // A lost lock stops all of it: another server judges the monitor now.
                ensure_lock_held(guard)?;
                let (evidence, so_far) = (Some(&*evidence), Some(&*summary));
                let opened = self
                    .records
                    .open_planned_record(one.kind, &opening, record, evidence, so_far)
                    .await;
                match opened {
                    Ok(opened) => {
                        summary.events.extend(one.told(record, &opened, judged.now));
                        if let Opened::Record(opened) = opened {
                            evaluation.opened(one.kind).push(opened.id);
                        }
                    }
                    // The database is away. The check is judged again, which opens the rest.
                    Err(error) if error.may_pass() && self.records.queue().is_some() => {
                        return Err(error.into());
                    }
                    // One series must not keep the others from having their record.
                    Err(error) => {
                        self.tell_not_opened(one.kind, &opening, record, &error)
                            .await;
                        let event = one.event(record.series_fingerprint(), judged.now);
                        let error = error.in_words();
                        summary.push_event(event.not_opened(NotOpened::Failed(&error)));
                    }
                }
            }
        }
        Ok(())
    }

    /// Says in the server's log that a record cannot be opened, and has the monitor's owners told:
    /// nobody is paged for it.
    async fn tell_not_opened(
        &self,
        kind: RecordKind,
        opening: &Opening<'_>,
        record: &RecordToOpen<'_>,
        error: &RecordsError,
    ) {
        let (monitor_id, noun) = (opening.monitor_id, kind.noun());
        let of_series = record.series_fingerprint();
        let of_series = of_series.map(|series| format!(" for series {series}"));
        let of_series = of_series.unwrap_or_default();
        tracing::error!("{monitor_id} - Failed to create {noun}{of_series}: {error}");
        let Some(queue) = self.records.queue() else {
            return;
        };
        let what = not_opened(kind, record.title(kind, opening));
        let notice = not_opened_job(monitor_id, &what, &record.source(kind, opening.criteria));
        if let Err(error) = queue.enqueue(&notice).await {
            tracing::error!(%monitor_id, %error, "The owners could not be told that an incident or alert cannot be opened");
        }
    }
}

/// What the owners of a monitor are told of a record with this title that is not opened.
pub(super) fn not_opened(kind: RecordKind, title: String) -> NotOpenedNotice {
    match kind {
        RecordKind::Incident => NotOpenedNotice::Incident(title),
        RecordKind::Alert => NotOpenedNotice::Alert(title),
    }
}

/// Notes in the evaluation that `left_out` values of a request fire and open nothing, because as
/// many as may open an incident or alert stand before them.
pub(super) fn record_values_left_out(
    summary: &mut MonitorEvaluationSummary,
    left_out: usize,
    now: DateTime<Utc>,
) {
    if left_out == 0 {
        return;
    }
    let title = EvaluationSentence::new("Values left out: {{count}}");
    summary.push_event(MonitorEvaluationEvent::new(
        MonitorEvaluationEventType::SeriesLeftOut,
        title.with("count", left_out.to_string()),
        EvaluationSentence::new(
            "More values of this request fire than Max incidents per request allows, so nothing \
             new opened for the last ones. Raise the number in the criteria's settings, or group \
             by a field with fewer values.",
        ),
        now,
    ));
}

/// What the records of a criteria are opened with.
pub(super) fn opening_of<'a>(
    judged: &'a Judged<'_>,
    criteria: &'a Map<String, Value>,
    root_cause: &'a str,
) -> Opening<'a> {
    Opening {
        monitor: &judged.monitor.identity,
        monitor_id: judged.monitor_id,
        project_id: judged.monitor.project_id,
        criteria,
        root_cause,
        check: judged.check,
        resources: &judged.resources,
    }
}
