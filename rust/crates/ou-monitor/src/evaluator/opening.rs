//! Opening the records of the criteria a check met: one for each series that met one and has
//! none open, and no more at once than an evaluation opens.

use super::*;
use crate::criteria::SILENT_SERIES;
use crate::criteria_bands::band_key;
use crate::grouping::PerKeyMatch;
use crate::json::items;
use crate::records::NamedExceptions;
use crate::records::{OpenRecord, OwnRecords, RecordToOpen, SeriesToOpen};
use ou_workers::executors::monitors::{not_opened_job, NotOpened};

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

/// Which series have a record of an earlier band of a criteria, by band: a host that is past
/// "critical" and "warning" of one check gets one record, from the first of them in the
/// criteria's order. Criteria that check something else share no band with it.
#[derive(Default)]
pub(super) struct SeriesClaims<'a>(HashMap<String, HashSet<&'a str>>);

impl<'a> SeriesClaims<'a> {
    /// The series of `met` that no earlier band has claimed; they are claimed now.
    pub(super) fn claim(&mut self, met: &SeriesOfCriteria<'a>) -> Vec<&'a PerSeriesMatch> {
        let claimed = self.0.entry(band_key(met.criteria)).or_default();
        let unclaimed = met.matches.iter().copied();
        unclaimed
            .filter(|one| claimed.insert(one.fingerprint.as_str()))
            .collect()
    }
}

/// The records of one kind a criteria opens for the series that met it.
pub(super) struct ToOpen<'a> {
    pub(super) kind: RecordKind,
    pub(super) criteria: &'a Map<String, Value>,
    /// Why the criteria was met, for a series that has no reason of its own.
    pub(super) root_cause: &'a str,
    pub(super) series: Vec<SeriesToOpen<'a>>,
}

/// The records that are opened of each, in their order.
pub(super) type Planned<'a> = Vec<(&'a ToOpen<'a>, Vec<RecordToOpen<'a>>)>;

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
                let root_cause = format!("{root_cause} {}", key.root_cause);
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

    /// Opens the records in `to_open` that are not open yet, in their order, and notes them in
    /// the evaluation and, by record, the series each is about. A message that is judged again
    /// opened some of them the first time: they are its own as well.
    pub(super) async fn open_records(
        &self,
        judged: &Judged<'_>,
        pass: &OpeningPass<'_>,
        to_open: &[ToOpen<'_>],
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        record_fingerprints: &mut HashMap<Uuid, String>,
    ) -> Result<(), EvaluationError> {
        let mut planned = self.plan_records(judged, pass, to_open).await;
        for (one, records) in &mut planned {
            let opened = self
                .records
                .take_out_opened(one.kind, judged.monitor_id, records);
            evaluation.opened(one.kind).extend(opened.await?);
        }
        self.open_planned(
            judged,
            pass.guard,
            &planned,
            summary,
            evaluation,
            record_fingerprints,
        )
        .await
    }

    /// The records in `to_open` that are not open yet.
    pub(super) async fn plan_records<'a>(
        &self,
        judged: &Judged<'_>,
        pass: &OpeningPass<'_>,
        to_open: &'a [ToOpen<'a>],
    ) -> Planned<'a> {
        let own_records = if items(judged.check.get(SILENT_SERIES)).is_empty() {
            OwnRecords::OfTheFirst
        } else {
            OwnRecords::AllAreSilent
        };
        let mut planned = Vec::with_capacity(to_open.len());
        for one in to_open {
            let open = match one.kind {
                RecordKind::Incident => pass.open_incidents,
                RecordKind::Alert => pass.open_alerts,
            };
            let to_open_for = |series| {
                self.records.records_to_open(
                    one.kind,
                    one.criteria,
                    open,
                    pass.suppression,
                    series,
                    own_records,
                )
            };
            let mut records = to_open_for(&one.series);
            // Of tables that are late together, the ones the others are built from come first: the
            // alerts on the others are then their consequences.
            if one.kind == RecordKind::Alert && records.len() > 1 {
                let monitor = judged.monitor;
                let in_order = self.records.in_order_of_lineage(
                    monitor.project_id,
                    &monitor.steps,
                    &one.series,
                );
                if let Some(series) = in_order.await {
                    records = to_open_for(&series);
                }
            }
            planned.push((one, records));
        }
        planned
    }

    /// Opens the `planned` records. What a record keeps of the evaluation is put together only
    /// when one opens: a monitor that stays down is checked every minute with its incident open
    /// already.
    pub(super) async fn open_planned(
        &self,
        judged: &Judged<'_>,
        guard: &EvaluationLockGuard,
        planned: &Planned<'_>,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        record_fingerprints: &mut HashMap<Uuid, String>,
    ) -> Result<(), EvaluationError> {
        if planned.iter().all(|(_, records)| records.is_empty()) {
            return Ok(());
        }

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

        let monitor = judged.monitor;
        let monitor = (monitor.project_id, monitor.identity.monitor_type.as_str());
        let mut exceptions = NamedExceptions::of_check(self, monitor, judged.step, judged.now);
        let mut evidence = build_record_evidence(judged, summary);
        let mut not_opened = Vec::new();
        for (one, records) in planned {
            evidence.evaluation_details = build_evaluation_details(judged, one.criteria, summary);
            let named = exceptions.for_records(one.criteria, records).await;
            judged.resources.name_exceptions(named);
            let mut reasons = self.whole_reasons(judged, one, records).await.into_iter();
            let opening = opening_of(judged, one.criteria, one.root_cause);
            for record in records {
                evidence.root_cause = reasons.next().flatten();
                // A lost lock stops all of it: another server judges the monitor now.
                ensure_lock_held(guard)?;
                let opened = self
                    .records
                    .open_planned_record(one.kind, &opening, record, Some(&evidence))
                    .await;
                match opened {
                    Ok(Some(id)) => {
                        if let Some(series) = record.series_fingerprint() {
                            record_fingerprints.insert(id, series.to_string());
                        }
                        evaluation.opened(one.kind).push(id);
                    }
                    Ok(None) => {}
                    // The database is away. The check is judged again, which opens the rest.
                    Err(error) if error.may_pass() && self.records.queue().is_some() => {
                        return Err(error.into());
                    }
                    // One series must not keep the others from having their record.
                    Err(error) => {
                        self.tell_not_opened(one.kind, &opening, record, &error)
                            .await;
                        let series = record.series_fingerprint();
                        not_opened.push(record_not_opened(one.kind, series, &error, judged.now));
                    }
                }
            }
        }
        summary.events.extend(not_opened);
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
pub(super) fn not_opened(kind: RecordKind, title: String) -> NotOpened {
    match kind {
        RecordKind::Incident => NotOpened::Incident(title),
        RecordKind::Alert => NotOpened::Alert(title),
    }
}

/// What the monitor's log says of a record of `kind` that could not be opened, for a series or for
/// the monitor as a whole.
pub(super) fn record_not_opened(
    kind: RecordKind,
    series: Option<&str>,
    error: &RecordsError,
    now: DateTime<Utc>,
) -> MonitorEvaluationEvent {
    let (noun, title) = match kind {
        RecordKind::Incident => ("incident", "Incident creation failed"),
        RecordKind::Alert => ("alert", "Alert creation failed"),
    };
    let error = error.in_words();
    let message = match series {
        Some(series) => format!("Could not create an {noun} for series {series}: {error}"),
        None => format!("Could not create an {noun}: {error}"),
    };
    MonitorEvaluationEvent {
        event_type: format!("{noun}-skipped"),
        title: title.to_string(),
        message: Some(message),
        at: Some(now),
        related_status_id: None,
        related_incident_id: None,
        related_alert_id: None,
        series_fingerprint: series.map(str::to_string),
        not_evaluated_reason: None,
    }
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

/// Notes in the evaluation that nothing of `kind` was opened for a series, or for the monitor as
/// a whole, because of the monitors it depends on.
pub(super) fn record_kept_by_parents(
    summary: &mut MonitorEvaluationSummary,
    kind: RecordKind,
    suppression: &DependencySuppression,
    series: Option<&str>,
    now: DateTime<Utc>,
) {
    let (noun, title) = match kind {
        RecordKind::Incident => ("incident", "Incident suppressed by monitor dependency"),
        RecordKind::Alert => ("alert", "Alert suppressed by monitor dependency"),
    };
    let skipped = match series {
        Some(_) => format!("an {noun} for this series"),
        None => format!("{noun}s"),
    };
    let reason = suppression.reason();
    summary.push_event(MonitorEvaluationEvent {
        event_type: format!("{noun}-skipped"),
        title: title.to_string(),
        message: Some(format!(
            "Skipped creating {skipped} because {reason}. This monitor's status still updates normally; open {noun}s still auto-resolve."
        )),
        at: Some(now),
        related_status_id: None,
        related_incident_id: None,
        related_alert_id: None,
        series_fingerprint: series.map(str::to_string),
        not_evaluated_reason: None,
    });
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
    summary.push_event(MonitorEvaluationEvent {
        event_type: "series-left-out".to_string(),
        title: format!("Values left out: {left_out}"),
        message: Some(
            "More values of this request fire than Max incidents per request allows, so nothing \
             new opened for the last ones. Raise the number in the criteria's settings, or group \
             by a field with fewer values."
                .to_string(),
        ),
        at: Some(now),
        related_status_id: None,
        related_incident_id: None,
        related_alert_id: None,
        series_fingerprint: None,
        not_evaluated_reason: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::SuppressingParent;

    /// The sentences are those the Dashboard has translations of.
    #[test]
    fn an_evaluation_says_which_parent_kept_a_record_from_being_opened() {
        let now = DateTime::<Utc>::UNIX_EPOCH;
        let suppression = DependencySuppression {
            suppressing_parents: vec![SuppressingParent {
                monitor_id: Uuid::nil(),
                monitor_name: "RabbitMQ Down".to_string(),
                status_name: "Offline".to_string(),
            }],
            ..DependencySuppression::default()
        };
        let mut summary = MonitorEvaluationSummary::new(now);
        for (kind, series) in [
            (RecordKind::Incident, None),
            (RecordKind::Alert, Some("worker")),
        ] {
            record_kept_by_parents(&mut summary, kind, &suppression, series, now);
        }
        let told: Vec<_> = summary
            .events
            .iter()
            .map(|event| {
                (
                    event.event_type.as_str(),
                    event.title.as_str(),
                    event.message.as_deref().unwrap_or_default(),
                    event.series_fingerprint.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                (
                    "incident-skipped",
                    "Incident suppressed by monitor dependency",
                    "Skipped creating incidents because parent monitor \"RabbitMQ Down\" is Offline. This monitor's status still updates normally; open incidents still auto-resolve.",
                    None,
                ),
                (
                    "alert-skipped",
                    "Alert suppressed by monitor dependency",
                    "Skipped creating an alert for this series because parent monitor \"RabbitMQ Down\" is Offline. This monitor's status still updates normally; open alerts still auto-resolve.",
                    Some("worker"),
                ),
            ]
        );
    }
}
