use super::opening::{
    criteria_name, opens_for, record_values_left_out, series_by_criteria, tell_of_maintenance,
    OpeningPass, SeriesClaims, SeriesOfCriteria, ToOpen,
};
use super::status_of_steps::WorseStep;
use super::*;
use crate::evaluation_events::{status_changed, RecordEvent, ResolvedBy, StatusChangedBy};
use crate::records::{steps_of_row, OpenRecord, SeriesToOpen};
use ou_telemetry::resource_attributes::resource_attributes;

/// What a check does to its monitor's status.
#[derive(Debug, Default)]
struct StatusOfCheck {
    /// The status written, when it changed.
    changed_to: Option<String>,
    /// Whether the monitor stands where the check puts it, or will once its records resolved: an
    /// incident that the check resolves then does not give it back to operational.
    is_decided: bool,
    /// Whether it stands at its default status because no criteria sets one.
    is_back: bool,
}

impl StatusOfCheck {
    const ALREADY_SET: Self = Self {
        changed_to: None,
        is_decided: true,
        is_back: false,
    };
}

/// The criteria that a check judged as a whole met.
struct MetByCheck<'a> {
    criteria: &'a MetCriteria,
    /// The one that sets the status, when one of them does.
    status: Option<&'a MetCriteria>,
    /// How the first takes a request that it groups.
    grouping: Option<GroupingDecision>,
}

/// A status of the monitor's project.
struct ProjectStatus {
    id: Uuid,
    is_operational: bool,
    name: Option<String>,
}

/// Notes the records of `kind` that resolved, and tells why each did.
fn note_resolved(
    kind: RecordKind,
    resolved: &[OpenRecord],
    by: impl Fn(&OpenRecord) -> ResolvedBy,
    (criteria_id, at): (Option<&str>, DateTime<Utc>),
    summary: &mut MonitorEvaluationSummary,
    evaluation: &mut Evaluation,
) {
    let ids = match kind {
        RecordKind::Incident => &mut evaluation.incidents_resolved,
        RecordKind::Alert => &mut evaluation.alerts_resolved,
    };
    for record in resolved {
        ids.push(record.named.id);
        let about = RecordEvent {
            kind,
            criteria_id,
            series: record.series(),
            at,
        };
        summary.push_event(about.resolved(&record.named, by(record)));
    }
}

/// Whether what the check does not see has not recovered for that: it is a discrete event (an
/// SNMP trap), silence on an infrastructure monitor, or an unmeasured or stale Network Device
/// sweep (`#14425` Findings 5 & 6, `#14428` Finding 5). Open records and the status stay.
fn says_nothing_of_recovery(judged: &Judged<'_>) -> bool {
    let monitor_type = &judged.monitor.identity.monitor_type;
    judged.is_event
        || is_silent_infrastructure_window(monitor_type, judged.check)
        || is_unmeasured_network_device_check(monitor_type, judged.check)
}

/// The criteria that was met, as the monitor has it now.
fn criteria_of<'a>(judged: &Judged<'a>, met: &'a MetCriteria) -> &'a Map<String, Value> {
    let known = judged.criteria.get(met.criteria_id.as_str());
    known.copied().unwrap_or(&met.criteria)
}

/// How the criteria that was met takes a request when it groups by a field of it, which the
/// evaluation tells.
fn take_request(
    judged: &Judged<'_>,
    met: &MetCriteria,
    summary: &mut MonitorEvaluationSummary,
) -> Option<GroupingDecision> {
    let criteria = criteria_of(judged, met);
    let is_grouped = judged.monitor.identity.monitor_type == INCOMING_REQUEST
        && is_grouping_configured(criteria);
    let taken = is_grouped.then(|| {
        let matched_on_silence = criteria_has_silence_filter(criteria);
        decide_for_matched_criteria(judged.check, criteria, matched_on_silence)
    })?;
    if let Some(note) = taken.note {
        summary.push_event(note.into_event(&met.criteria_id, judged.now));
    }
    Some(taken.decision)
}

impl PgMonitorEvaluator {
    pub(super) async fn apply_verdict(
        &self,
        req: ApplyVerdictRequest<'_>,
    ) -> Result<Evaluation, EvaluationError> {
        let ApplyVerdictRequest {
            monitor,
            monitor_id,
            step,
            probe_name,
            response,
            verdict,
            hold_status,
            sets_status_only,
            agreement,
            now,
            mut evaluation,
            guard,
            mut summary,
            configured_destination,
            started,
            attach_incoming_summary,
        } = req;
        ensure_lock_held(guard)?;
        let current = self.read_current_status(monitor, monitor_id).await?;
        let status_of_steps = self
            .read_status_of_steps(monitor, monitor_id, step, current.as_deref(), now)
            .await?;
        let previous_status = current.clone();
        let criteria_list = criteria_of_steps(&monitor.steps);
        let criteria_map: HashMap<String, &Map<String, Value>> = criteria_list
            .iter()
            .copied()
            .map(|criteria| (stored_id(criteria.get("id")).unwrap_or_default(), criteria))
            .collect();
        let is_event = monitor.identity.monitor_type == monitor_type::NETWORK_DEVICE
            && response
                .get("snmpTrapResponse")
                .is_some_and(|v| !v.is_null());
        let (step_number, step_count) = step_position(&monitor.steps, step);
        let default_status = stored_id(monitor.steps.pointer("/value/defaultMonitorStatusId"));
        let hold_status = hold_status
            || is_status_undecided(
                &criteria_list,
                &verdict,
                response,
                status_of_steps.of_judged_step().or(current.as_deref()),
                default_status.as_deref(),
            );
        let mut templates = AutoResolveTemplates::of_steps(&monitor.steps);
        templates.keep_open(&criteria_of_other_steps(&monitor.steps, step));
        templates.keep_open(&verdict.undecided_criteria_ids);
        if is_event {
            templates.keep_open(&criteria_that_polls_decide(&criteria_list));
        }
        let mut judged = Judged {
            monitor,
            monitor_id,
            check: response,
            now,
            criteria: criteria_map,
            criteria_list,
            templates,
            current,
            status_of_steps,
            default_status,
            hold_status,
            keeping_status: verdict
                .per_series_mode
                .then_some(verdict.series_keeping_status.as_slice()),
            reasons: ReasonsOfCheck::new(&verdict, &summary),
            is_event,
            configured_destination: configured_destination.clone(),
            step,
            step_number,
            step_count,
            probe_name,
            resources: MonitorRecordResources::for_evaluation(Some(&monitor.steps)),
            acted_on: fingerprints_of(&verdict.series_matches),
            is_status_left: AtomicBool::new(false),
        };
        let keeping = verdict.series_keeping_status.iter();
        judged
            .acted_on
            .extend(keeping.map(|series| series.fingerprint.as_str()));

        if sets_status_only {
            let status_met = verdict.status_met.as_ref();
            let status = self
                .set_status(&judged, status_met, "", &mut summary)
                .await?;
            evaluation.status_changed_to = status.changed_to;
        } else if verdict.per_series_mode {
            let is_back = self
                .apply_per_series_verdict(&judged, &verdict, &mut summary, &mut evaluation, guard)
                .await?;
            let behind = verdict.series_behind_status.as_deref();
            let resources = &verdict.resources_of_series;
            if behind.is_some() || !resources.is_empty() {
                ensure_lock_held(guard)?;
                let behind = behind.filter(|_| !is_back).unwrap_or_default();
                self.keep_series_behind_status(monitor_id, step, behind, resources)
                    .await;
            }
        } else {
            let first_met = verdict
                .first_met
                .as_ref()
                .filter(|met| !met.criteria_id.is_empty());
            let grouping = first_met.and_then(|met| take_request(&judged, met, &mut summary));

            // For grouped Incoming Request monitors, resolve any explicitly recovered
            // grouping keys first before opening new records or changing status.
            let is_grouped_incoming = monitor.identity.monitor_type == INCOMING_REQUEST
                && groups_incidents(&monitor.steps);
            if is_grouped_incoming {
                let recoveries = collect_recoveries(
                    response,
                    &judged.criteria_list,
                    first_met.map(|m| m.criteria_id.as_str()),
                );
                if !recoveries.fingerprints.is_empty()
                    || !recoveries.whole_monitor_criteria_ids.is_empty()
                {
                    ensure_lock_held(guard)?;
                    let status_is_decided = self.decides_status(&judged).await?;
                    let recovery_cause = first_met
                        .map(|m| m.root_cause.as_str())
                        .unwrap_or("Incoming request reported recovery.");
                    for kind in [RecordKind::Incident, RecordKind::Alert] {
                        let reported = self
                            .records
                            .resolve_grouped_recoveries_with_log(
                                kind,
                                Resolving {
                                    monitor_id: judged.monitor_id,
                                    project_id: judged.monitor.project_id,
                                    templates: &judged.templates,
                                    criteria_id: first_met.map(|m| m.criteria_id.as_str()),
                                    root_cause: recovery_cause,
                                    series_resolved_explicitly: true,
                                    status_is_decided,
                                },
                                &recoveries,
                                Some(check_to_keep(&judged, &summary)),
                            )
                            .await?;
                        let by = |record: &OpenRecord| match record.series_fingerprint {
                            Some(_) => ResolvedBy::ReportedValue,
                            None => ResolvedBy::ReportedMonitor,
                        };
                        let of = (None, now);
                        note_resolved(
                            kind,
                            &reported.resolved,
                            by,
                            of,
                            &mut summary,
                            &mut evaluation,
                        );
                        summary
                            .events
                            .extend(reported.left_open.iter().map(|record| {
                                let about = RecordEvent {
                                    kind,
                                    criteria_id: record.created_criteria_id.as_deref(),
                                    series: record.series(),
                                    at: now,
                                };
                                about.left_open(&record.named)
                            }));
                    }
                    if !status_is_decided {
                        // The last incident on the monitor gives it back to operational.
                        judged.current = self.read_current_status(monitor, monitor_id).await?;
                    }
                }
            }

            // Node acts on a met criteria with its root cause
            // (`criteriaMetId && rootCause`); the root cause of one is never
            // empty (`render_root_cause`).
            match first_met {
                Some(met) => {
                    evaluation.criteria_met_id = Some(met.criteria_id.clone());
                    evaluation.root_cause = Some(met.root_cause.clone());
                    let status_met = verdict
                        .status_met
                        .as_ref()
                        .filter(|status| !status.criteria_id.is_empty());
                    let met = MetByCheck {
                        criteria: met,
                        status: status_met,
                        grouping,
                    };
                    self.criteria_met(&judged, met, &mut summary, &mut evaluation, guard)
                        .await?;
                }
                None => {
                    self.no_criteria_met(&judged, &mut summary, &mut evaluation, guard)
                        .await?
                }
            }
        }
        // The next check of a probe changes the status, but no message comes twice.
        if self.records.message().is_some() && judged.is_status_left.load(Ordering::Relaxed) {
            return Err(EvaluationError::Locked(
                "somebody else is changing the monitor's status".to_string(),
            ));
        }

        // The evaluation says once what is known of its metrics. Each event of the log keeps the
        // reason that says which conditions were met.
        let mut whole_reason = None;
        if let Some(root_cause) = evaluation.root_cause.clone() {
            whole_reason = Some(judged.reasons.whole(root_cause).await);
        }
        end_evaluation(&mut summary, judged.monitor, started);
        if monitor.identity.monitor_type == INCOMING_REQUEST && attach_incoming_summary {
            self.attach_incoming_evaluation_summary(monitor_id, &summary)
                .await;
        }
        evaluation.root_cause = whole_reason;
        self.write_monitor_log(WriteMonitorLogRequest {
            monitor,
            monitor_id,
            check_payload: response,
            acted_on: judged.acted_on.clone(),
            now,
            previous_status: previous_status.as_deref(),
            evaluation: &evaluation,
            agreement,
            agreement_pending: sets_status_only,
            evaluation_summary: Some(summary),
            configured_destination,
        })
        .await;
        self.note_what_is_not_judged(&judged, &verdict.undecided_criteria_ids)
            .await;

        Ok(evaluation)
    }

    /// Per-series evaluation application (`#14430` Server `*` wildcard disks,
    /// `#14431` Metric/Infra `seriesBreakdown` and Logs/Traces `groupBreakdown`/`resolvedGroups`):
    /// priority-claims each `seriesFingerprint` across criteria so higher-priority
    /// criteria suppress lower-priority ones for the same series, resolves only
    /// recovered/explicitly-resolved series while keeping breaching peer series open,
    /// opens independent incidents/alerts with `seriesFingerprint` + `seriesLabels`,
    /// and preserves monitor status while any per-series record remains open.
    ///
    /// Answers whether the monitor stands at its default status because no criteria sets one:
    /// no series is behind that.
    pub(super) async fn apply_per_series_verdict(
        &self,
        judged: &Judged<'_>,
        verdict: &StepVerdict,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<bool, EvaluationError> {
        let met = series_by_criteria(judged, &verdict.series_matches);
        let mut breaching_by_criteria_id: HashMap<String, HashSet<String>> = HashMap::new();
        for of_criteria in met.iter().filter(|met| !met.criteria_id.is_empty()) {
            let breaching = of_criteria
                .matches
                .iter()
                .map(|one| one.fingerprint.clone());
            breaching_by_criteria_id
                .entry(of_criteria.criteria_id.to_string())
                .or_default()
                .extend(breaching);
        }
        if !verdict.series_not_judged.is_empty() {
            // Nobody knows whether these are still what their records were opened for.
            for criteria_id in &verdict.evaluated_criteria_ids {
                let breaching = breaching_by_criteria_id.entry(criteria_id.clone());
                let not_judged = verdict.series_not_judged.iter().cloned();
                breaching.or_default().extend(not_judged);
            }
        }
        // Nor how those are that nothing is heard of any more.
        for (criteria_id, silent) in &verdict.silent_series {
            let breaching = breaching_by_criteria_id.entry(criteria_id.clone());
            breaching.or_default().extend(silent.iter().cloned());
        }

        if let Some(first_met) = verdict
            .first_met
            .as_ref()
            .filter(|m| !m.criteria_id.is_empty())
        {
            evaluation.criteria_met_id = Some(first_met.criteria_id.clone());
            evaluation.root_cause = Some(first_met.root_cause.clone());
        }

        // A criteria that is met without any series says that they are all gone.
        let is_met = !met.is_empty() || verdict.first_met.is_some();
        let says_nothing = says_nothing_of_recovery(judged);
        if !is_met && verdict.explicit_resolved_fingerprints.is_none() && says_nothing {
            return Ok(false);
        }

        let evaluated_set: HashSet<String> = verdict
            .evaluated_criteria_ids
            .iter()
            .filter(|id| !id.is_empty())
            .cloned()
            .collect();
        let explicit_resolved_set: Option<HashSet<String>> = verdict
            .explicit_resolved_fingerprints
            .as_ref()
            .map(|fps| fps.iter().cloned().collect());

        let kept_for = judged.keeps_status_for().filter(|_| !is_met);
        // One resolved for not being met any more says which series recovered.
        let resolve_root_cause = "Matching resolution event received for this series.";

        let opening_matches: Vec<&PerSeriesMatch> = met
            .iter()
            .filter(|met| met.opens(RecordKind::Incident) || met.opens(RecordKind::Alert))
            .flat_map(|met| met.matches.iter().copied())
            .collect();
        let any_opens = !opening_matches.is_empty();
        let maintenance = if any_opens {
            self.maintenance_suppression
                .evaluate(
                    &self.pool,
                    judged.monitor.project_id,
                    &judged.monitor.identity.monitor_type,
                    &judged.monitor.steps,
                    &opening_matches,
                    || async {
                        judged
                            .resources
                            .resolve_configured(
                                &self.pool,
                                judged.monitor.project_id,
                                judged.monitor_id,
                                &judged.monitor.identity.monitor_type,
                            )
                            .await
                            .clone()
                    },
                )
                .await?
        } else {
            MonitorMaintenanceSuppressionResult::default()
        };

        // The monitor's status comes first: an incident that resolves then finds it as this check
        // decides it. On a check that meets nothing it comes last, when it is known whether an
        // incident is over.
        let mut status = self.leave_status(judged).await?;
        if is_met {
            ensure_lock_held(guard)?;
            let status_met = verdict.status_met.as_ref();
            let status_met = status_met.filter(|status| !status.criteria_id.is_empty());
            let status_criteria =
                status_met.and_then(|status| judged.criteria.get(status.criteria_id.as_str()));
            let breaching: HashSet<String> = opening_matches
                .iter()
                .map(|one| one.fingerprint.clone())
                .collect();
            let is_every_breach_maintained = is_every_breach_under_maintenance(
                &judged.monitor.identity.monitor_type,
                true,
                status_criteria.copied(),
                &breaching,
                &maintenance.suppressed_series_fingerprints,
            );
            if !is_every_breach_maintained {
                let root_cause = evaluation.root_cause.as_deref();
                let root_cause = root_cause.unwrap_or("Per-series criteria met.");
                status = self
                    .set_status(judged, status_met, root_cause, summary)
                    .await?;
            }
        } else if !says_nothing {
            status.is_decided = self.decides_status(judged).await?;
        }
        evaluation.status_changed_to = status.changed_to;
        let suppression = if any_opens {
            self.parents_in_the_way(judged).await?
        } else {
            DependencySuppression::default()
        };

        ensure_lock_held(guard)?;
        let resolving = Resolving {
            monitor_id: judged.monitor_id,
            project_id: judged.monitor.project_id,
            templates: &judged.templates,
            criteria_id: None,
            root_cause: resolve_root_cause,
            series_resolved_explicitly: explicit_resolved_set.is_some(),
            status_is_decided: status.is_decided,
        };
        let resolve = |kind| {
            self.records.resolve_open_per_series_with_log(
                kind,
                resolving,
                &evaluated_set,
                &breaching_by_criteria_id,
                explicit_resolved_set.as_ref(),
                Some(check_to_keep(judged, summary)),
            )
        };
        let incidents = resolve(RecordKind::Incident).await?;
        let alerts = resolve(RecordKind::Alert).await?;
        let is_explicit = explicit_resolved_set.is_some();
        let by = |record: &OpenRecord| match record.series_fingerprint {
            Some(_) if is_explicit => ResolvedBy::Log,
            _ => ResolvedBy::Recovery,
        };
        let first_met = evaluation.criteria_met_id.clone();
        for (kind, resolved) in [
            (RecordKind::Incident, &incidents.resolved),
            (RecordKind::Alert, &alerts.resolved),
        ] {
            let of = (first_met.as_deref(), judged.now);
            note_resolved(kind, resolved, by, of, summary, evaluation);
        }

        ensure_lock_held(guard)?;
        let pass = OpeningPass {
            open_incidents: &incidents.open,
            open_alerts: &alerts.open,
            suppression: &suppression,
            maintenance: &maintenance,
            guard,
        };
        self.open_per_series_records(judged, &pass, &met, summary, evaluation)
            .await?;

        if let Some(kept_for) = kept_for {
            kept_for.record(summary, false, judged.now);
        } else if !is_met && !says_nothing {
            ensure_lock_held(guard)?;
            let cause = default_status_root_causes::NO_CRITERIA_MET;
            let tells_owners = !evaluation.incidents_resolved.is_empty();
            let because = (cause, StatusChangedBy::Nothing { is_met: false });
            let back = self
                .move_to_default(judged, because, tells_owners, summary)
                .await?;
            evaluation.status_changed_to = back.changed_to;
            return Ok(back.is_back);
        }
        Ok(status.is_back)
    }

    /// Opens the records of the series that met a criteria, but of those under maintenance, which
    /// the evaluation says it left out.
    async fn open_per_series_records(
        &self,
        judged: &Judged<'_>,
        pass: &OpeningPass<'_>,
        met: &[SeriesOfCriteria<'_>],
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        let maintenance = pass.maintenance;
        if maintenance.is_monitor_suppressed() {
            for of_criteria in met {
                let criteria = (of_criteria.criteria_id, of_criteria.criteria);
                tell_of_maintenance(summary, criteria, maintenance, judged.now);
            }
            return Ok(());
        }

        let mut to_open = Vec::new();
        // An incident and an alert of one series may come from two criteria, when one of them
        // opens only the other kind: each kind has claims of its own, and a criteria that opens
        // none of a kind claims nothing of it.
        let mut incident_claims = SeriesClaims::default();
        let mut alert_claims = SeriesClaims::default();
        for of_criteria in met {
            for (kind, claims) in [
                (RecordKind::Incident, &mut incident_claims),
                (RecordKind::Alert, &mut alert_claims),
            ] {
                if of_criteria.opens(kind) {
                    let now = judged.now;
                    let of_series = ToOpen::of_series(kind, of_criteria, claims, maintenance, now);
                    to_open.push(of_series);
                }
            }
        }
        self.open_records(judged, pass, to_open, summary, evaluation)
            .await
    }

    /// Node's path for a check that met a criteria: the status it sets (or
    /// the default one), then the records it resolves, then those it opens.
    async fn criteria_met(
        &self,
        judged: &Judged<'_>,
        MetByCheck {
            criteria: met,
            status: status_met,
            grouping: grouping_decision,
        }: MetByCheck<'_>,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
        let criteria = criteria_of(judged, met);
        let opens = !matches!(grouping_decision, Some(GroupingDecision::NoNew))
            && (truthy(criteria.get("createIncidents")) || truthy(criteria.get("createAlerts")));

        let maintenance = if opens {
            self.maintenance_suppression
                .evaluate(
                    &self.pool,
                    judged.monitor.project_id,
                    &judged.monitor.identity.monitor_type,
                    &judged.monitor.steps,
                    &[],
                    || async {
                        judged
                            .resources
                            .resolve_configured(
                                &self.pool,
                                judged.monitor.project_id,
                                judged.monitor_id,
                                &judged.monitor.identity.monitor_type,
                            )
                            .await
                            .clone()
                    },
                )
                .await?
        } else {
            MonitorMaintenanceSuppressionResult::default()
        };

        // A request that only reports recoveries puts the monitor in no status: it goes back to
        // its default one, below, once nothing is open.
        let is_recovery = matches!(grouping_decision, Some(GroupingDecision::NoNew));
        let status = if is_recovery {
            StatusOfCheck {
                is_decided: self.decides_status(judged).await?,
                ..StatusOfCheck::default()
            }
        } else {
            ensure_lock_held(guard)?;
            self.set_status(judged, status_met, &met.root_cause, summary)
                .await?
        };
        evaluation.status_changed_to = status.changed_to;
        let suppression = if opens {
            self.parents_in_the_way(judged).await?
        } else {
            DependencySuppression::default()
        };

        ensure_lock_held(guard)?;
        let resolve = |kind| {
            self.resolve(
                judged,
                kind,
                Some(&met.criteria_id),
                &met.root_cause,
                status.is_decided,
                summary,
            )
        };
        let incidents = resolve(RecordKind::Incident).await?;
        let alerts = resolve(RecordKind::Alert).await?;
        for (kind, resolved) in [
            (RecordKind::Incident, &incidents.resolved),
            (RecordKind::Alert, &alerts.resolved),
        ] {
            let of = (Some(met.criteria_id.as_str()), judged.now);
            let by = |_: &OpenRecord| ResolvedBy::Recovery;
            note_resolved(kind, resolved, by, of, summary, evaluation);
        }

        if is_recovery {
            if incidents.open.is_empty() && alerts.open.is_empty() {
                ensure_lock_held(guard)?;
                let cause = "All grouped incidents resolved. Change to default status.";
                let tells_owners = !evaluation.incidents_resolved.is_empty();
                let because = (cause, StatusChangedBy::Nothing { is_met: false });
                let status = self
                    .move_to_default(judged, because, tells_owners, summary)
                    .await?;
                evaluation.status_changed_to = status.changed_to;
            }
            return Ok(());
        }

        ensure_lock_held(guard)?;
        if opens && maintenance.is_monitor_suppressed() {
            let criteria = (met.criteria_id.as_str(), criteria);
            tell_of_maintenance(summary, criteria, &maintenance, judged.now);
            return Ok(());
        }
        if let Some(GroupingDecision::PerKeys { left_out, .. }) = &grouping_decision {
            if opens && !suppression.is_suppressed() {
                record_values_left_out(summary, *left_out, judged.now);
            }
        }
        let is_open_for_every_email = judged.monitor.identity.monitor_type
            == monitor_type::INCOMING_EMAIL
            && judged.check.get("onlyCheckForIncomingEmailReceivedAt") != Some(&Value::Bool(true))
            && truthy(criteria.get("openForEveryEmail"));
        let (open_incidents, open_alerts): (&[OpenRecord], &[OpenRecord]) =
            if is_open_for_every_email {
                // Each email opens its own, whatever is open.
                (&[], &[])
            } else {
                (&incidents.open, &alerts.open)
            };
        let pass = OpeningPass {
            open_incidents,
            open_alerts,
            suppression: &suppression,
            maintenance: &maintenance,
            guard,
        };
        if is_open_for_every_email {
            return self
                .open_for_every_email(judged, &pass, (met, criteria), summary, evaluation)
                .await;
        }

        let keys = opens_for(grouping_decision, &met.root_cause);
        let series: Vec<SeriesToOpen<'_>> = keys
            .iter()
            .map(|(key, root_cause)| {
                let fingerprint = key.as_ref().map(|key| key.fingerprint.as_str());
                let labels = key.as_ref().map(|key| &key.labels);
                SeriesToOpen::new(fingerprint, labels, None, root_cause)
            })
            .collect();
        if series.is_empty() {
            // The note of how the request was taken says why it gives nothing to open.
            return Ok(());
        }
        let kinds = [RecordKind::Incident, RecordKind::Alert].into_iter();
        let kinds = kinds.filter(|kind| truthy(criteria.get(kind.creates_key())));
        let to_open = kinds.map(|kind| ToOpen {
            kind,
            criteria_id: &met.criteria_id,
            criteria,
            root_cause: &met.root_cause,
            series: series.clone(),
            events: Vec::new(),
        });
        self.open_records(judged, &pass, to_open.collect(), summary, evaluation)
            .await
    }

    /// Node's path for a check that met no criteria, with a default status:
    /// the open records resolve, and the monitor goes back to its default
    /// status unless it has it, or waits for a criteria that brings it back.
    pub(super) async fn no_criteria_met(
        &self,
        judged: &Judged<'_>,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
        if says_nothing_of_recovery(judged) {
            return Ok(());
        }
        let Some(default) = judged.default_status.as_deref() else {
            return Ok(());
        };
        let kept_for = judged.keeps_status_for();
        let goes_back = !same_id(judged.current.as_deref(), default)
            && self.worse_step(judged, default).await?.is_none();
        let root_cause = match &kept_for {
            Some(kept_for) => kept_for.root_cause(),
            None if goes_back => no_criteria_root_causes::BACK_TO_DEFAULT,
            None => no_criteria_root_causes::AT_DEFAULT,
        };
        ensure_lock_held(guard)?;
        let status_is_decided = self.decides_status(judged).await?;
        let so_far = &*summary;
        let resolve = |kind: RecordKind| {
            self.resolve(judged, kind, None, root_cause, status_is_decided, so_far)
        };
        let incidents = resolve(RecordKind::Incident).await?;
        let alerts = resolve(RecordKind::Alert).await?;
        for (kind, resolved) in [
            (RecordKind::Incident, &incidents.resolved),
            (RecordKind::Alert, &alerts.resolved),
        ] {
            let by = |_: &OpenRecord| ResolvedBy::Recovery;
            note_resolved(kind, resolved, by, (None, judged.now), summary, evaluation);
        }
        if let Some(kept_for) = kept_for {
            kept_for.record(summary, false, judged.now);
            return Ok(());
        }

        // If grouped incoming-request records remain open, keep current status until they recover.
        let has_open_grouped = judged.monitor.identity.monitor_type == INCOMING_REQUEST
            && (incidents
                .open
                .iter()
                .any(|r| r.series_fingerprint.is_some())
                || alerts.open.iter().any(|r| r.series_fingerprint.is_some()));

        if !has_open_grouped {
            ensure_lock_held(guard)?;
            let cause = default_status_root_causes::NO_CRITERIA_MET;
            let tells_owners = !evaluation.incidents_resolved.is_empty();
            let because = (cause, StatusChangedBy::Nothing { is_met: false });
            let status = self
                .move_to_default(judged, because, tells_owners, summary)
                .await?;
            evaluation.status_changed_to = status.changed_to;
        }
        Ok(())
    }

    pub(super) async fn resolve(
        &self,
        judged: &Judged<'_>,
        kind: RecordKind,
        criteria_id: Option<&str>,
        root_cause: &str,
        status_is_decided: bool,
        summary: &MonitorEvaluationSummary,
    ) -> Result<Resolution, EvaluationError> {
        // isSeriesResolvedExplicitly: an Incoming Request monitor's series
        // resolve when a request says so; no monitor a probe checks resolves
        // its series by itself.
        let resolving = Resolving {
            monitor_id: judged.monitor_id,
            project_id: judged.monitor.project_id,
            templates: &judged.templates,
            criteria_id,
            root_cause,
            series_resolved_explicitly: judged.monitor.identity.monitor_type == INCOMING_REQUEST,
            status_is_decided,
        };
        let resolution = self
            .records
            .resolve_open_with_log(kind, resolving, Some(check_to_keep(judged, summary)))
            .await?;
        Ok(resolution)
    }

    /// The status a criteria or the monitor's settings name by `status_id`; `None` when
    /// `project_id` has no such status.
    async fn status_of_project(
        &self,
        status_id: &str,
        project_id: Uuid,
    ) -> Result<Option<ProjectStatus>, EvaluationError> {
        let Ok(id) = Uuid::parse_str(status_id) else {
            return Ok(None);
        };
        let status: Option<(Option<bool>, Option<String>)> = sqlx::query_as(
            r#"SELECT "isOperationalState", "name" FROM "MonitorStatus"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(status.map(|(is_operational, name)| ProjectStatus {
            id,
            is_operational: is_operational.unwrap_or(false),
            name: name.filter(|name| !name.is_empty()),
        }))
    }

    /// Whether a check that no criteria sets the status of decides it all the same: the monitor
    /// is at its default status, can go back to it, or keeps the one it has.
    async fn decides_status(&self, judged: &Judged<'_>) -> Result<bool, EvaluationError> {
        let default = judged.default_status.as_deref();
        let Some(default) = default.filter(|_| !judged.hold_status) else {
            return Ok(self.leave_status(judged).await?.is_decided);
        };
        if judged.keeps_status_for().is_some() {
            return Ok(true);
        }
        if same_id(judged.current.as_deref(), default) {
            return Ok(true);
        }
        let project_id = judged.monitor.project_id;
        Ok(self.status_of_project(default, project_id).await?.is_some())
    }

    /// What a check that does not decide the status does to it: the monitor keeps the one it has
    /// until the last of its incidents is over. Another step that is worse keeps it beyond that.
    async fn leave_status(&self, judged: &Judged<'_>) -> Result<StatusOfCheck, EvaluationError> {
        let is_decided = match judged.default_status.as_deref() {
            Some(default) => self.worse_step(judged, default).await?.is_some(),
            None => false,
        };
        Ok(StatusOfCheck {
            is_decided,
            ..StatusOfCheck::default()
        })
    }

    /// `setStatusOfCheck`: the monitor takes the status of the criteria that sets one
    /// (`status_met`), or its default status when none of those met does, unless it waits for a
    /// criteria that brings it back.
    async fn set_status(
        &self,
        judged: &Judged<'_>,
        status_met: Option<&MetCriteria>,
        root_cause: &str,
        summary: &mut MonitorEvaluationSummary,
    ) -> Result<StatusOfCheck, EvaluationError> {
        if judged.hold_status {
            return self.leave_status(judged).await;
        }
        let status_criteria = status_met.and_then(|status| {
            let criteria = judged.criteria.get(status.criteria_id.as_str())?;
            Some((status, *criteria))
        });
        if let Some((status, criteria)) = status_criteria {
            // `statusRootCause || rootCause`.
            let root_cause = Some(status.root_cause.as_str())
                .filter(|cause| !cause.is_empty())
                .unwrap_or(root_cause);
            return self
                .apply_status(judged, criteria, root_cause, summary)
                .await;
        }
        if says_nothing_of_recovery(judged) {
            return self.leave_status(judged).await;
        }
        if let Some(kept_for) = judged.keeps_status_for() {
            kept_for.record(summary, true, judged.now);
            return Ok(StatusOfCheck::ALREADY_SET);
        }
        let cause = default_status_root_causes::NO_STATUS_CRITERIA_MET;
        let because = (cause, StatusChangedBy::Nothing { is_met: true });
        self.move_to_default(judged, because, false, summary).await
    }

    /// Node's `MonitorStatusTimelineUtil.updateMonitorStatusTimeline`: the
    /// monitor takes the criteria's status unless it has it, or its latest
    /// status event does, and only a status of the monitor's project. A worse
    /// one that another of its steps led to goes before it.
    async fn apply_status(
        &self,
        judged: &Judged<'_>,
        criteria: &Map<String, Value>,
        root_cause: &str,
        summary: &mut MonitorEvaluationSummary,
    ) -> Result<StatusOfCheck, EvaluationError> {
        // A criteria that sets the status names one (`changes_monitor_status`).
        let wanted = stored_id(criteria.get("monitorStatusId")).unwrap_or_default();
        self.keep_status_of_step(judged, &wanted, Some(criteria))
            .await;
        if let Some(worse) = self.worse_step(judged, &wanted).await? {
            return self.take_status_of(judged, &worse, summary).await;
        }
        if self.has_status(judged, &wanted).await? {
            return Ok(StatusOfCheck::ALREADY_SET);
        }
        let project_id = judged.monitor.project_id;
        let Some(status) = self.status_of_project(&wanted, project_id).await? else {
            let monitor_id = judged.monitor_id;
            let name = criteria_name(criteria).unwrap_or_default();
            tracing::error!(
                "{monitor_id} - Criteria \"{name}\" changes the monitor status to {wanted}, which does not exist in project {project_id}. Skipping the status change. Please pick a monitor status that exists in this project."
            );
            return Ok(StatusOfCheck::default());
        };
        // A criteria that gives the monitor back found nothing that is wrong.
        let is_back = same_id(judged.default_status.as_deref(), &wanted);
        let whole = if is_back {
            None
        } else {
            Some(self.whole_reason(judged, criteria, root_cause).await)
        };
        let root_cause = whole.as_deref().unwrap_or(root_cause);
        let id = stored_id(criteria.get("id"));
        let by = StatusChangedBy::Criteria(id.as_deref(), criteria_name(criteria));
        self.change_status(judged, status, (root_cause, by), true, summary)
            .await
    }

    /// Node's `moveToDefaultStatus`: the monitor takes its default status,
    /// unless it has it, its latest status event does, or its project has no
    /// such status. That is no news to its owners, unless it ends an incident
    /// (`tells_owners`). While another step of the monitor is worse, it has the
    /// status of that.
    async fn move_to_default(
        &self,
        judged: &Judged<'_>,
        because: (&str, StatusChangedBy<'_>),
        tells_owners: bool,
        summary: &mut MonitorEvaluationSummary,
    ) -> Result<StatusOfCheck, EvaluationError> {
        let default = judged.default_status.as_deref();
        let Some(default) = default.filter(|_| !judged.hold_status) else {
            return self.leave_status(judged).await;
        };
        self.keep_status_of_step(judged, default, None).await;
        if let Some(worse) = self.worse_step(judged, default).await? {
            let status = self.take_status_of(judged, &worse, summary).await?;
            return Ok(StatusOfCheck {
                is_back: status.is_decided,
                ..status
            });
        }
        if self.has_status(judged, default).await? {
            return Ok(StatusOfCheck {
                is_back: true,
                ..StatusOfCheck::ALREADY_SET
            });
        }
        let project_id = judged.monitor.project_id;
        let Some(status) = self.status_of_project(default, project_id).await? else {
            let monitor_id = judged.monitor_id;
            tracing::error!(
                "{monitor_id} - The default monitor status {default} does not exist in project {project_id}. Skipping revert to default status. Please pick a default monitor status that exists in this project."
            );
            return Ok(StatusOfCheck::default());
        };
        let status = self
            .change_status(judged, status, because, tells_owners, summary)
            .await?;
        Ok(StatusOfCheck {
            is_back: status.is_decided,
            ..status
        })
    }

    /// The monitor has the status of another step, which is worse than where this check leads.
    async fn take_status_of(
        &self,
        judged: &Judged<'_>,
        worse: &WorseStep<'_>,
        summary: &mut MonitorEvaluationSummary,
    ) -> Result<StatusOfCheck, EvaluationError> {
        if self.has_status(judged, worse.status_id()).await? {
            worse.record_kept(summary, judged.now);
            return Ok(StatusOfCheck::ALREADY_SET);
        }
        let project_id = judged.monitor.project_id;
        let status = self.status_of_project(worse.status_id(), project_id);
        let Some(status) = status.await? else {
            return Ok(StatusOfCheck::default());
        };
        let root_cause = worse.root_cause();
        let because = (root_cause.as_str(), StatusChangedBy::OtherSteps);
        self.change_status(judged, status, because, true, summary)
            .await
    }

    /// Whether the monitor is in `status` as the check found it, or by its latest status event.
    async fn has_status(&self, judged: &Judged<'_>, status: &str) -> Result<bool, EvaluationError> {
        if same_id(judged.current.as_deref(), status) {
            return Ok(true);
        }
        let last = self
            .status
            .last_status(&judged.monitor_id.to_string())
            .await?;
        Ok(same_id(last.as_deref(), status))
    }

    /// Writes the monitor's new status with its root cause, and tells what changed it.
    async fn change_status(
        &self,
        judged: &Judged<'_>,
        status: ProjectStatus,
        (root_cause, by): (&str, StatusChangedBy<'_>),
        tells_owners: bool,
        summary: &mut MonitorEvaluationSummary,
    ) -> Result<StatusOfCheck, EvaluationError> {
        let monitor_id = judged.monitor_id;
        let kept_check = check_to_keep(judged, summary).copy_for(None, &judged.acted_on);
        let written = self
            .status
            .change_status(StatusChange {
                project_id: judged.monitor.project_id.to_string(),
                monitor_id: monitor_id.to_string(),
                monitor_status_id: status.id.to_string(),
                is_operational: status.is_operational,
                starts_at: judged.now,
                root_cause: root_cause.to_string(),
                is_owner_notified: !tells_owners,
                status_change_log: Some(kept_check),
            })
            .await?;
        match written {
            StatusWrite::Written => {
                summary.push_event(status_changed(status.name.as_deref(), by, judged.now));
                Ok(StatusOfCheck {
                    changed_to: Some(status.id.to_string()),
                    ..StatusOfCheck::ALREADY_SET
                })
            }
            StatusWrite::AlreadySet => Ok(StatusOfCheck::ALREADY_SET),
            StatusWrite::Locked => {
                let skipped = match by {
                    StatusChangedBy::Criteria(..) | StatusChangedBy::OtherSteps => {
                        "this status change"
                    }
                    StatusChangedBy::Nothing { .. } => "revert to default status",
                };
                tracing::error!(
                    "{monitor_id} - Could not acquire the monitor status timeline lock; skipping {skipped}. It will be retried on the next probe result."
                );
                judged.is_status_left.store(true, Ordering::Relaxed);
                Ok(StatusOfCheck::default())
            }
        }
    }

    /// Writes a `MonitorLogV4` entry with `monitorSummary`, `evaluationDetails`,
    /// and `evaluationSummary` when a [`MonitorLogWriter`] is attached
    /// (best-effort; never fails evaluation).
    pub(super) async fn write_monitor_log(&self, req: WriteMonitorLogRequest<'_>) {
        let WriteMonitorLogRequest {
            monitor,
            monitor_id,
            check_payload,
            acted_on,
            now,
            previous_status,
            evaluation,
            agreement,
            agreement_pending,
            evaluation_summary,
            configured_destination,
        } = req;
        let Some(writer) = &self.monitor_log else {
            return;
        };
        let retention_days = read_monitor_log_retention_days(&self.pool).await;
        let agreement_json = agreement.map(|ag| {
            json!({
                "hasAgreement": ag.has_agreement,
                "agreementCount": ag.agreement_count,
                "requiredCount": ag.required_count,
                "totalActiveProbes": ag.total_active_probes,
                "agreedCriteriaId": ag.agreed_criteria_id,
                "agreedProbeNames": ag.agreed_probe_names,
            })
        });
        let monitor_summary = json!({
            "monitorId": monitor_id.to_string(),
            "monitorName": monitor.identity.name,
            "monitorType": monitor.identity.monitor_type,
            "projectId": monitor.project_id.to_string(),
            "previousStatusId": previous_status,
            "newStatusId": evaluation.status_changed_to,
            "evaluatedAt": now.to_rfc3339(),
            "probeAgreement": agreement_json,
        });
        let evaluation_details = json!({
            "criteriaMetId": evaluation.criteria_met_id,
            "rootCause": evaluation.root_cause,
            "statusChangedTo": evaluation.status_changed_to,
            "incidentsOpened": evaluation.incidents_opened.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "alertsOpened": evaluation.alerts_opened.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "incidentsResolved": evaluation.incidents_resolved.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "alertsResolved": evaluation.alerts_resolved.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "agreementPending": agreement_pending,
        });
        let record = MonitorLogRecord {
            project_id: monitor.project_id,
            monitor_id,
            evaluated_at: now,
            keep_response_content: monitor.keep_response_content,
            retention_days,
            check_payload: with_fewer_series(check_payload, &acted_on).into_owned(),
            monitor_summary,
            evaluation_details,
            evaluation_summary,
            monitor_type: Some(monitor.identity.monitor_type.clone()),
            configured_destination,
            is_not_evaluated: false,
        };
        if let Err(err) = writer.write_log(&record).await {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "failed to write MonitorLogV4 row"
            );
        } else {
            self.records.reach_milestone_in_background(
                monitor.project_id.to_string(),
                ActivationMilestone::FirstCheckResultReceived,
                Some(now),
            );
        }
    }

    /// The monitor a check is for, with the key column `key` when the check
    /// came with a key; a monitor that is not there is refused.
    pub(super) async fn checked_monitor(
        &self,
        monitor_id: Uuid,
        key: Option<MonitorKeyColumn>,
    ) -> Result<CheckedMonitor, EvaluationError> {
        let key_column = key.map_or("NULL::text".to_string(), |key| {
            format!(r#""{}""#, key.column())
        });
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "projectId", "name", "description", "slug", "monitorType", "monitorSteps",
                      "monitoringInterval", "customFields",
                      ARRAY(SELECT l."name"::text FROM "MonitorLabel" ml
                            JOIN "Label" l ON l."_id" = ml."labelId" AND l."deletedAt" IS NULL
                            WHERE ml."monitorId" = "Monitor"."_id") AS "labels",
                      "currentMonitorStatusId", "firstMeasuredAt", "minimumProbeAgreement",
                      COALESCE("keepResponseContent", true) AS "keepResponseContent",
                      ("noProbeCanCheckReason" IS NOT NULL) AS "saysNobodyChecks",
                      "updatedAt", {key_column} AS "storedKey",
                      "isArchived", "disableActiveMonitoring",
                      "disableActiveMonitoringBecauseOfManualIncident",
                      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"
               FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let flag = |column: &str| -> Result<bool, sqlx::Error> {
            Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
        };
        // In the order Node checks them.
        let mut refusal = None;
        let mut pause_reason = None;
        for (column, refused, reason) in [
            (
                "isArchived",
                refusals::MONITOR_ARCHIVED,
                PauseReason::Archived,
            ),
            (
                "disableActiveMonitoring",
                refusals::MONITOR_DISABLED,
                PauseReason::Disabled,
            ),
            (
                "disableActiveMonitoringBecauseOfManualIncident",
                refusals::MONITOR_DISABLED_BY_MANUAL_INCIDENT,
                PauseReason::ManualIncident,
            ),
            (
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
                refusals::MONITOR_DISABLED_BY_MAINTENANCE,
                PauseReason::ScheduledMaintenance,
            ),
        ] {
            if refusal.is_none() && flag(column)? {
                refusal = Some(refused);
                pause_reason = Some(reason);
            }
        }
        let labels: Vec<String> = row.try_get("labels")?;
        let custom_fields: Option<Value> = row.try_get("customFields")?;
        Ok(CheckedMonitor {
            project_id: row.try_get("projectId")?,
            resource_attributes: resource_attributes(&labels, custom_fields.as_ref()),
            identity: MonitorIdentity {
                id: monitor_id.to_string(),
                name: row.try_get("name")?,
                description: row.try_get("description")?,
                slug: row.try_get("slug")?,
                monitor_type: row
                    .try_get::<Option<String>, _>("monitorType")?
                    .unwrap_or_default(),
            },
            steps: steps_of_row(&row)?,
            monitoring_interval: row.try_get("monitoringInterval")?,
            current_status: row.try_get("currentMonitorStatusId")?,
            first_measured_at: row.try_get("firstMeasuredAt")?,
            minimum_probe_agreement: row.try_get("minimumProbeAgreement")?,
            keep_response_content: row.try_get("keepResponseContent")?,
            stored_key: row.try_get("storedKey")?,
            refusal,
            pause_reason,
            says_nobody_checks: row.try_get("saysNobodyChecks")?,
            updated_at: row.try_get("updatedAt")?,
        })
    }

    /// Whether the monitor's project is blocked, which no check of it is
    /// judged for (`ProjectService.isProjectBlocked`).
    pub(super) async fn is_project_blocked(
        &self,
        project_id: Uuid,
    ) -> Result<bool, EvaluationError> {
        let blocked: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(blocked.flatten().unwrap_or(false))
    }

    /// `MonitorFirstMeasured.stampIfFirst`: stamps `firstMeasuredAt` to exact
    /// millisecond precision (matching JavaScript `Date`), guarded on being
    /// `NULL` with `FOR UPDATE SKIP LOCKED`, and announces the `Monitor` update
    /// via `realtime_emitter` when the stamp actually took (`rows_affected() > 0`).
    pub(super) async fn stamp_first_measured(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) {
        if monitor.first_measured_at.is_some() {
            return;
        }
        let stamped_at = to_millisecond(now);
        let stamped = sqlx::query(
            r#"UPDATE "Monitor" SET "firstMeasuredAt" = $2 WHERE "_id" IN (
                 SELECT "_id" FROM "Monitor" WHERE "_id" = $1 AND "firstMeasuredAt" IS NULL
                 FOR UPDATE SKIP LOCKED)"#,
        )
        .bind(monitor_id)
        .bind(stamped_at)
        .execute(&self.pool)
        .await;
        match stamped {
            Ok(result) => {
                if result.rows_affected() > 0 {
                    if let Some(emitter) = &self.realtime_emitter {
                        emitter
                            .emit_realtime(RealtimeEvent {
                                table_name: "Monitor".to_string(),
                                event_type: "update".to_string(),
                                record_id: monitor_id.to_string(),
                                tenant_id: Some(monitor.project_id.to_string()),
                            })
                            .await;
                    }
                }
            }
            Err(error) => {
                tracing::error!(%error, "Could not record that monitor {monitor_id} has been measured. The next result records it.");
            }
        }
    }
}
