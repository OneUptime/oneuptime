use super::opening::{
    opening_of, opens_for, record_kept_by_parents, series_by_criteria, series_to_open, OpeningPass,
    SeriesClaims, SeriesOfCriteria, ToOpen,
};
use super::*;
use crate::records::{steps_of_row, EmailReplyNote, SeriesToOpen};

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
        let hold_status =
            hold_status || is_status_undecided(&criteria_list, &verdict, current.as_deref());
        let mut templates = AutoResolveTemplates::of_steps(&monitor.steps);
        templates.keep_open(&verdict.undecided_criteria_ids);
        let judged = Judged {
            monitor,
            monitor_id,
            check: response,
            now,
            criteria: criteria_map,
            criteria_list,
            templates,
            current,
            default_status: stored_id(monitor.steps.pointer("/value/defaultMonitorStatusId")),
            hold_status,
            is_event,
            configured_destination: configured_destination.clone(),
            step,
            step_number,
            step_count,
            probe_name,
            resources: MonitorRecordResources::for_evaluation(Some(&monitor.steps)),
        };
        let mut record_fingerprints: HashMap<Uuid, String> = HashMap::new();

        if verdict.per_series_mode {
            self.apply_per_series_verdict(
                &judged,
                &verdict,
                &mut summary,
                &mut evaluation,
                &mut record_fingerprints,
                guard,
            )
            .await?;
        } else {
            let first_met = verdict
                .first_met
                .as_ref()
                .filter(|met| !met.criteria_id.is_empty());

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
                    let recovery_cause = first_met
                        .map(|m| m.root_cause.as_str())
                        .unwrap_or("Incoming request reported recovery.");
                    let state_log = build_state_change_log(&judged);
                    let inc_rec = self
                        .records
                        .resolve_grouped_recoveries_with_log(
                            RecordKind::Incident,
                            Resolving {
                                monitor_id: judged.monitor_id,
                                project_id: judged.monitor.project_id,
                                templates: &judged.templates,
                                criteria_id: first_met.map(|m| m.criteria_id.as_str()),
                                root_cause: recovery_cause,
                                series_resolved_explicitly: true,
                            },
                            &recoveries,
                            Some(&state_log),
                        )
                        .await?;
                    let alert_rec = self
                        .records
                        .resolve_grouped_recoveries_with_log(
                            RecordKind::Alert,
                            Resolving {
                                monitor_id: judged.monitor_id,
                                project_id: judged.monitor.project_id,
                                templates: &judged.templates,
                                criteria_id: first_met.map(|m| m.criteria_id.as_str()),
                                root_cause: recovery_cause,
                                series_resolved_explicitly: true,
                            },
                            &recoveries,
                            Some(&state_log),
                        )
                        .await?;
                    evaluation.incidents_resolved.extend(inc_rec.resolved);
                    evaluation.alerts_resolved.extend(alert_rec.resolved);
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
                    self.criteria_met(
                        &judged,
                        met,
                        status_met,
                        &mut summary,
                        &mut evaluation,
                        guard,
                    )
                    .await?;
                }
                None => {
                    self.no_criteria_met(&judged, &mut evaluation, guard)
                        .await?
                }
            }
        }

        populate_summary_events_with_series(
            &mut summary,
            &evaluation,
            agreement,
            false,
            &record_fingerprints,
            now,
            started,
        );
        if monitor.identity.monitor_type == INCOMING_REQUEST && attach_incoming_summary {
            self.attach_incoming_evaluation_summary(monitor_id, &summary)
                .await;
        }
        self.write_monitor_log(WriteMonitorLogRequest {
            monitor,
            monitor_id,
            check_payload: response,
            now,
            previous_status: previous_status.as_deref(),
            evaluation: &evaluation,
            agreement,
            agreement_pending: false,
            evaluation_summary: Some(summary),
            configured_destination,
        })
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
    pub(super) async fn apply_per_series_verdict(
        &self,
        judged: &Judged<'_>,
        verdict: &StepVerdict,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        record_fingerprints: &mut HashMap<Uuid, String>,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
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

        if let Some(first_met) = verdict
            .first_met
            .as_ref()
            .filter(|m| !m.criteria_id.is_empty())
        {
            evaluation.criteria_met_id = Some(first_met.criteria_id.clone());
            evaluation.root_cause = Some(first_met.root_cause.clone());
        }

        let preserve_on_silence = judged.is_event
            || is_silent_infrastructure_window(&judged.monitor.identity.monitor_type, judged.check)
            || is_unmeasured_network_device_check(
                &judged.monitor.identity.monitor_type,
                judged.check,
            );

        // A criteria that is met without any series says that they are all gone.
        let is_met = !met.is_empty() || verdict.first_met.is_some();
        if !is_met && verdict.explicit_resolved_fingerprints.is_none() && preserve_on_silence {
            return Ok(());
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

        let resolve_root_cause = if explicit_resolved_set.is_some() {
            "Matching resolution event received for this series."
        } else if !is_met {
            no_criteria_root_causes::BACK_TO_DEFAULT
        } else {
            "Series condition is no longer met."
        };

        ensure_lock_held(guard)?;
        let (incidents, alerts) = if judged.is_event {
            let inc = self
                .records
                .load_open_without_resolving(
                    RecordKind::Incident,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            let al = self
                .records
                .load_open_without_resolving(
                    RecordKind::Alert,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            (inc, al)
        } else {
            let state_log = build_state_change_log(judged);
            let inc = self
                .records
                .resolve_open_per_series_with_log(
                    RecordKind::Incident,
                    Resolving {
                        monitor_id: judged.monitor_id,
                        project_id: judged.monitor.project_id,
                        templates: &judged.templates,
                        criteria_id: None,
                        root_cause: resolve_root_cause,
                        series_resolved_explicitly: explicit_resolved_set.is_some(),
                    },
                    &evaluated_set,
                    &breaching_by_criteria_id,
                    explicit_resolved_set.as_ref(),
                    Some(&state_log),
                )
                .await?;
            let al = self
                .records
                .resolve_open_per_series_with_log(
                    RecordKind::Alert,
                    Resolving {
                        monitor_id: judged.monitor_id,
                        project_id: judged.monitor.project_id,
                        templates: &judged.templates,
                        criteria_id: None,
                        root_cause: resolve_root_cause,
                        series_resolved_explicitly: explicit_resolved_set.is_some(),
                    },
                    &evaluated_set,
                    &breaching_by_criteria_id,
                    explicit_resolved_set.as_ref(),
                    Some(&state_log),
                )
                .await?;
            (inc, al)
        };
        evaluation.incidents_resolved.extend(incidents.resolved);
        evaluation.alerts_resolved.extend(alerts.resolved);

        let opening_matches: Vec<&PerSeriesMatch> = met
            .iter()
            .filter(|met| met.opens(RecordKind::Incident) || met.opens(RecordKind::Alert))
            .flat_map(|met| met.matches.iter().copied())
            .collect();
        let any_opens = !opening_matches.is_empty();
        let suppression = if any_opens {
            self.parents_in_the_way(judged).await?
        } else {
            DependencySuppression::default()
        };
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
                .await
        } else {
            MonitorMaintenanceSuppressionResult::default()
        };

        ensure_lock_held(guard)?;
        let pass = OpeningPass {
            open_incidents: &incidents.open,
            open_alerts: &alerts.open,
            suppression: &suppression,
            maintenance: &maintenance,
            guard,
        };
        self.open_per_series_records(
            judged,
            &pass,
            &met,
            summary,
            evaluation,
            record_fingerprints,
        )
        .await?;

        if !judged.hold_status {
            ensure_lock_held(guard)?;
            let status_met = verdict
                .status_met
                .as_ref()
                .filter(|s| !s.criteria_id.is_empty());
            let status_criteria = status_met.and_then(|status| {
                judged
                    .criteria
                    .get(status.criteria_id.as_str())
                    .map(|criteria| (status, *criteria))
            });
            let breaching_opening_fps: HashSet<String> = opening_matches
                .iter()
                .map(|m| m.fingerprint.clone())
                .collect();
            let hold_for_openstack_maintenance = any_opens
                && is_every_breach_under_maintenance(
                    &judged.monitor.identity.monitor_type,
                    true,
                    status_criteria.map(|(_, c)| c),
                    &breaching_opening_fps,
                    &maintenance.suppressed_series_fingerprints,
                );
            if let Some((status, status_criteria)) = status_criteria {
                if !hold_for_openstack_maintenance {
                    let root_cause = Some(status.root_cause.as_str())
                        .filter(|cause| !cause.is_empty())
                        .or(evaluation.root_cause.as_deref())
                        .unwrap_or("Per-series criteria met.");
                    evaluation.status_changed_to = self
                        .apply_status(judged, status_criteria, root_cause)
                        .await?;
                }
            } else if !preserve_on_silence {
                // What is still open does not say where the monitor stands (`setStatusOfCheck`):
                // an incident can wait for somebody to close it, and a criteria that only alerts
                // changes no status.
                if let Some(default) = judged
                    .default_status
                    .as_deref()
                    .filter(|default| !same_id(judged.current.as_deref(), default))
                {
                    let cause = if !is_met {
                        default_status_root_causes::NO_CRITERIA_MET
                    } else {
                        default_status_root_causes::NO_STATUS_CRITERIA_MET
                    };
                    evaluation.status_changed_to =
                        self.move_to_default(judged, default, cause).await?;
                }
            }
        }

        Ok(())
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
        record_fingerprints: &mut HashMap<Uuid, String>,
    ) -> Result<(), EvaluationError> {
        let maintenance = pass.maintenance;
        if maintenance.is_monitor_suppressed() {
            for of_criteria in met {
                record_monitor_suppressed(summary, of_criteria.criteria, maintenance, judged.now);
            }
            return Ok(());
        }

        let suppressed = &maintenance.suppressed_series_fingerprints;
        let mut to_open = Vec::new();
        let mut left_out = Vec::new();
        let mut kept_by_parents = Vec::new();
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
                if !of_criteria.opens(kind) {
                    continue;
                }
                let (under_maintenance, series): (Vec<_>, Vec<_>) = claims
                    .claim(of_criteria)
                    .into_iter()
                    .partition(|one| suppressed.contains(&one.fingerprint));
                left_out.extend(under_maintenance.into_iter().map(|one| (kind, one)));
                if pass.suppression.is_of_every_series() {
                    kept_by_parents.push((kind, None));
                } else {
                    let waiting = series.iter();
                    let waiting =
                        waiting.filter(|one| pass.suppression.speaks_for(Some(&one.labels)));
                    kept_by_parents
                        .extend(waiting.map(|one| (kind, Some(one.fingerprint.as_str()))));
                }
                to_open.push(ToOpen {
                    kind,
                    criteria: of_criteria.criteria,
                    root_cause: of_criteria.root_cause(),
                    series: series.into_iter().map(series_to_open).collect(),
                });
            }
        }
        self.open_records(
            judged,
            pass,
            &to_open,
            summary,
            evaluation,
            record_fingerprints,
        )
        .await?;
        for (kind, one) in left_out {
            record_series_suppressed(summary, kind, &one.fingerprint, judged.now);
        }
        for (kind, series) in kept_by_parents {
            record_kept_by_parents(summary, kind, pass.suppression, series, judged.now);
        }
        Ok(())
    }

    /// Node's path for a check that met a criteria: the status it sets (or
    /// the default one), then the records it resolves, then those it opens.
    pub(super) async fn criteria_met(
        &self,
        judged: &Judged<'_>,
        met: &MetCriteria,
        status_met: Option<&MetCriteria>,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
        let criteria = judged
            .criteria
            .get(met.criteria_id.as_str())
            .copied()
            .unwrap_or(&met.criteria);

        let is_grouped_criteria = judged.monitor.identity.monitor_type == INCOMING_REQUEST
            && is_grouping_configured(criteria);
        let grouping_decision = if is_grouped_criteria {
            let matched_on_silence = criteria_has_silence_filter(criteria);
            Some(decide_for_matched_criteria(
                judged.check,
                criteria,
                matched_on_silence,
            ))
        } else {
            None
        };

        let opens = !matches!(grouping_decision, Some(GroupingDecision::NoNew))
            && (truthy(criteria.get("createIncidents")) || truthy(criteria.get("createAlerts")));

        let suppression = if opens {
            self.parents_in_the_way(judged).await?
        } else {
            DependencySuppression::default()
        };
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
                .await
        } else {
            MonitorMaintenanceSuppressionResult::default()
        };

        ensure_lock_held(guard)?;
        let (incidents, alerts) = if judged.is_event {
            let inc = self
                .records
                .load_open_without_resolving(
                    RecordKind::Incident,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            let al = self
                .records
                .load_open_without_resolving(
                    RecordKind::Alert,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            (inc, al)
        } else {
            let inc = self
                .resolve(
                    judged,
                    RecordKind::Incident,
                    Some(&met.criteria_id),
                    &met.root_cause,
                )
                .await?;
            let al = self
                .resolve(
                    judged,
                    RecordKind::Alert,
                    Some(&met.criteria_id),
                    &met.root_cause,
                )
                .await?;
            (inc, al)
        };
        evaluation.incidents_resolved.extend(incidents.resolved);
        evaluation.alerts_resolved.extend(alerts.resolved);

        // When a grouped Incoming Request reported only recoveries (`NoNew`), do not
        // drive the monitor into an error status: revert to default once all grouped
        // records are resolved, otherwise keep the current status while peer keys remain open.
        if matches!(grouping_decision, Some(GroupingDecision::NoNew)) {
            if !judged.hold_status && incidents.open.is_empty() && alerts.open.is_empty() {
                if let Some(default) = judged
                    .default_status
                    .as_deref()
                    .filter(|default| !same_id(judged.current.as_deref(), default))
                {
                    ensure_lock_held(guard)?;
                    evaluation.status_changed_to = self
                        .move_to_default(
                            judged,
                            default,
                            "All grouped incidents resolved. Change to default status.",
                        )
                        .await?;
                }
            }
            return Ok(());
        }

        // setStatusOfCheck.
        let preserve_status_on_alert_only = judged.is_event
            || is_silent_infrastructure_window(&judged.monitor.identity.monitor_type, judged.check)
            || is_unmeasured_network_device_check(
                &judged.monitor.identity.monitor_type,
                judged.check,
            );
        if !judged.hold_status {
            ensure_lock_held(guard)?;
            let status_criteria = status_met.and_then(|status| {
                judged
                    .criteria
                    .get(status.criteria_id.as_str())
                    .map(|criteria| (status, *criteria))
            });
            if let Some((status, status_criteria)) = status_criteria {
                // `statusRootCause || rootCause`.
                let root_cause = Some(&status.root_cause)
                    .filter(|cause| !cause.is_empty())
                    .unwrap_or(&met.root_cause);
                evaluation.status_changed_to = self
                    .apply_status(judged, status_criteria, root_cause)
                    .await?;
            } else if !preserve_status_on_alert_only {
                if let Some(default) = judged
                    .default_status
                    .as_deref()
                    .filter(|default| !same_id(judged.current.as_deref(), default))
                {
                    evaluation.status_changed_to = self
                        .move_to_default(
                            judged,
                            default,
                            default_status_root_causes::NO_STATUS_CRITERIA_MET,
                        )
                        .await?;
                }
            }
        }

        ensure_lock_held(guard)?;
        if opens && maintenance.is_monitor_suppressed() {
            record_monitor_suppressed(summary, criteria, &maintenance, judged.now);
            return Ok(());
        }
        if suppression.is_suppressed() {
            for kind in [RecordKind::Incident, RecordKind::Alert] {
                if truthy(criteria.get(kind.creates_key())) {
                    record_kept_by_parents(summary, kind, &suppression, None, judged.now);
                }
            }
        }
        let is_open_for_every_email = judged.monitor.identity.monitor_type
            == monitor_type::INCOMING_EMAIL
            && judged.check.get("onlyCheckForIncomingEmailReceivedAt") != Some(&Value::Bool(true))
            && truthy(criteria.get("openForEveryEmail"));

        if is_open_for_every_email {
            let mut evidence = build_record_evidence(judged, summary);
            evidence.evaluation_details = build_evaluation_details(judged, criteria, summary);
            self.open_for_every_email(
                judged,
                criteria,
                &met.root_cause,
                &suppression,
                &evidence,
                evaluation,
            )
            .await?;
            return Ok(());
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
        let to_open = [RecordKind::Incident, RecordKind::Alert].map(|kind| ToOpen {
            kind,
            criteria,
            root_cause: &met.root_cause,
            series: series.clone(),
        });
        let pass = OpeningPass {
            open_incidents: &incidents.open,
            open_alerts: &alerts.open,
            suppression: &suppression,
            maintenance: &maintenance,
            guard,
        };
        // The evaluation's events do not say which value of a request a record is about.
        let mut series_of_records = HashMap::new();
        self.open_records(
            judged,
            &pass,
            &to_open,
            summary,
            evaluation,
            &mut series_of_records,
        )
        .await
    }

    /// Implements `IncomingEmailOpenForEveryEmail` (`#14433`):
    /// - skips automated replies / bounces (`Auto-Submitted`, `Precedence: bulk|auto_reply`, etc.)
    /// - computes `email:<sha256>` fingerprint from `Message-ID` (or deterministic fallback)
    /// - deduplicates redeliveries against ANY existing record (open or resolved)
    /// - threads replies (`In-Reply-To` / `References`) as private internal notes onto open records
    /// - enforces `MAX_OPENED_FROM_EMAILS_PER_HOUR` per monitor & record kind
    /// - opens an independent record for each distinct incoming email.
    pub(super) async fn open_for_every_email(
        &self,
        judged: &Judged<'_>,
        criteria: &Map<String, Value>,
        root_cause: &str,
        suppression: &DependencySuppression,
        evidence: &RecordEvidence<'_>,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        let headers = judged.check.get("emailHeaders");
        if is_auto_reply_email(headers) {
            tracing::debug!(
                monitor_id = %judged.monitor_id,
                "skipping openForEveryEmail for auto-reply / bounce email"
            );
            return Ok(());
        }
        let (msg_fp, ancestor_fps) = extract_email_thread_fingerprints(headers);
        let email_from = judged.check.get("emailFrom").and_then(Value::as_str);
        let email_subject = judged.check.get("emailSubject").and_then(Value::as_str);
        let email_body = judged.check.get("emailBody").and_then(Value::as_str);
        let email_received_at = judged
            .check
            .get("emailReceivedAt")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let fallback_key = format!(
            "{}|{}|{}",
            email_from.unwrap_or_default(),
            email_subject.unwrap_or_default(),
            email_received_at
        );
        let Some(fp) = msg_fp.or_else(|| email_message_fingerprint(&fallback_key)) else {
            return Ok(());
        };

        let opening = opening_of(judged, criteria, root_cause);

        for kind in [RecordKind::Incident, RecordKind::Alert] {
            if !truthy(criteria.get(kind.creates_key())) {
                continue;
            }
            if self
                .records
                .has_any_record_for_fingerprint(kind, judged.monitor_id, &fp)
                .await?
            {
                continue;
            }
            if !ancestor_fps.is_empty() {
                let states = self
                    .records
                    .project_states(kind, judged.monitor.project_id)
                    .await?;
                let thread_open = self
                    .records
                    .find_open_records_by_fingerprints(
                        kind,
                        judged.monitor_id,
                        &states.unresolved,
                        &ancestor_fps,
                    )
                    .await?;
                if !thread_open.is_empty() {
                    for existing in thread_open {
                        if let Err(err) = self
                            .records
                            .add_email_reply_internal_note(&EmailReplyNote {
                                kind,
                                project_id: judged.monitor.project_id,
                                record_id: existing.id,
                                email_from,
                                email_subject,
                                email_body,
                                now: judged.now,
                            })
                            .await
                        {
                            tracing::warn!(
                                monitor_id = %judged.monitor_id,
                                record_id = %existing.id,
                                error = %err,
                                "failed adding email reply note to open thread record"
                            );
                        }
                    }
                    continue;
                }
            }
            let recent_count = self
                .records
                .count_email_opened_in_last_hour(kind, judged.monitor_id, judged.now)
                .await?;
            if recent_count >= MAX_OPENED_FROM_EMAILS_PER_HOUR {
                tracing::warn!(
                    monitor_id = %judged.monitor_id,
                    recent_count,
                    limit = MAX_OPENED_FROM_EMAILS_PER_HOUR,
                    "skipping openForEveryEmail: hourly rate limit reached"
                );
                continue;
            }
            let opened = self
                .records
                .open_for_criteria_with_evidence(
                    kind,
                    opening,
                    &[],
                    suppression,
                    Some(&fp),
                    None,
                    None,
                    Some(evidence),
                )
                .await;
            match kind {
                RecordKind::Incident => evaluation.incidents_opened.extend(opened),
                RecordKind::Alert => evaluation.alerts_opened.extend(opened),
            }
        }
        Ok(())
    }

    /// Node's path for a check that met no criteria, with a default status:
    /// the open records resolve, and the monitor goes back to its default
    /// status unless it has it.
    pub(super) async fn no_criteria_met(
        &self,
        judged: &Judged<'_>,
        evaluation: &mut Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
        // Discrete events (SNMP traps), silence on an infrastructure monitor, or an
        // unmeasured/stale Network Device sweep are NOT recovery (`#14425` Findings 5 & 6,
        // `#14428` Finding 5): keep open incidents and alerts open and preserve status.
        if judged.is_event
            || is_silent_infrastructure_window(&judged.monitor.identity.monitor_type, judged.check)
            || is_unmeasured_network_device_check(
                &judged.monitor.identity.monitor_type,
                judged.check,
            )
        {
            return Ok(());
        }
        let Some(default) = judged.default_status.as_deref() else {
            return Ok(());
        };
        let at_default = same_id(judged.current.as_deref(), default);
        let root_cause = if at_default {
            no_criteria_root_causes::AT_DEFAULT
        } else {
            no_criteria_root_causes::BACK_TO_DEFAULT
        };
        ensure_lock_held(guard)?;
        let incidents = self
            .resolve(judged, RecordKind::Incident, None, root_cause)
            .await?;
        let alerts = self
            .resolve(judged, RecordKind::Alert, None, root_cause)
            .await?;
        evaluation.incidents_resolved.extend(incidents.resolved);
        evaluation.alerts_resolved.extend(alerts.resolved);

        // If grouped incoming-request records remain open, keep current status until they recover.
        let has_open_grouped = judged.monitor.identity.monitor_type == INCOMING_REQUEST
            && (incidents
                .open
                .iter()
                .any(|r| r.series_fingerprint.is_some())
                || alerts.open.iter().any(|r| r.series_fingerprint.is_some()));

        if !at_default && !judged.hold_status && !has_open_grouped {
            ensure_lock_held(guard)?;
            evaluation.status_changed_to = self
                .move_to_default(judged, default, default_status_root_causes::NO_CRITERIA_MET)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn resolve(
        &self,
        judged: &Judged<'_>,
        kind: RecordKind,
        criteria_id: Option<&str>,
        root_cause: &str,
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
        };
        let state_log = build_state_change_log(judged);
        let resolution = self
            .records
            .resolve_open_with_log(kind, resolving, Some(&state_log))
            .await?;
        Ok(resolution)
    }

    /// The monitor's status `status_id` of its project, and whether it is an
    /// operational one; `None` when the project has no such status.
    pub(super) async fn status_of_project(
        &self,
        status_id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<bool>, EvaluationError> {
        let operational: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "isOperationalState" FROM "MonitorStatus"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(status_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(operational.map(|operational| operational.unwrap_or(false)))
    }

    /// Node's `MonitorStatusTimelineUtil.updateMonitorStatusTimeline`: the
    /// monitor takes the criteria's status unless its latest timeline row
    /// has it already, and only a status of the monitor's project.
    pub(super) async fn apply_status(
        &self,
        judged: &Judged<'_>,
        criteria: &Map<String, Value>,
        root_cause: &str,
    ) -> Result<Option<String>, EvaluationError> {
        let monitor_id = judged.monitor_id;
        // A criteria that sets the status names one (`changes_monitor_status`).
        let wanted = stored_id(criteria.get("monitorStatusId")).unwrap_or_default();
        let last = self.status.last_status(&monitor_id.to_string()).await?;
        if same_id(last.as_deref(), &wanted) {
            return Ok(None);
        }
        let project_id = judged.monitor.project_id;
        // An id that is no UUID is no status of the project either.
        let status = match Uuid::parse_str(&wanted) {
            Ok(status) => self
                .status_of_project(status, project_id)
                .await?
                .map(|operational| (status, operational)),
            Err(_) => None,
        };
        let Some((status, is_operational)) = status else {
            let name = criteria
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            tracing::error!(
                "{monitor_id} - Criteria \"{name}\" changes the monitor status to {wanted}, which does not exist in project {project_id}. Skipping the status change. Please pick a monitor status that exists in this project."
            );
            return Ok(None);
        };
        self.change_status(
            judged,
            status,
            is_operational,
            root_cause,
            StatusMove::Criteria,
        )
        .await
    }

    /// Node's `moveToDefaultStatus`: the monitor takes its default status,
    /// unless its latest status is that already, or its project has no such
    /// status.
    pub(super) async fn move_to_default(
        &self,
        judged: &Judged<'_>,
        default: &str,
        root_cause: &str,
    ) -> Result<Option<String>, EvaluationError> {
        let monitor_id = judged.monitor_id;
        let last = self.status.last_status(&monitor_id.to_string()).await?;
        if same_id(last.as_deref(), default) {
            return Ok(None);
        }
        let project_id = judged.monitor.project_id;
        let status = match Uuid::parse_str(default) {
            Ok(status) => self
                .status_of_project(status, project_id)
                .await?
                .map(|operational| (status, operational)),
            Err(_) => None,
        };
        let Some((status, is_operational)) = status else {
            tracing::error!(
                "{monitor_id} - The default monitor status {default} does not exist in project {project_id}. Skipping revert to default status. Please pick a default monitor status that exists in this project."
            );
            return Ok(None);
        };
        self.change_status(
            judged,
            status,
            is_operational,
            root_cause,
            StatusMove::BackToDefault,
        )
        .await
    }

    /// The status written, `None` when it was not.
    pub(super) async fn change_status(
        &self,
        judged: &Judged<'_>,
        status: Uuid,
        is_operational: bool,
        root_cause: &str,
        why: StatusMove,
    ) -> Result<Option<String>, EvaluationError> {
        let monitor_id = judged.monitor_id;
        let redacted_check = to_stored_check(
            judged.check,
            Some(&judged.monitor.identity.monitor_type),
            judged.configured_destination.as_deref(),
            judged.monitor.keep_response_content,
            false,
        );
        let written = self
            .status
            .change_status(StatusChange {
                project_id: judged.monitor.project_id.to_string(),
                monitor_id: monitor_id.to_string(),
                monitor_status_id: status.to_string(),
                is_operational,
                starts_at: judged.now,
                root_cause: root_cause.to_string(),
                is_owner_notified: why == StatusMove::BackToDefault,
                status_change_log: Some(redacted_check),
            })
            .await?;
        match written {
            StatusWrite::Written => Ok(Some(status.to_string())),
            StatusWrite::AlreadySet => Ok(None),
            StatusWrite::Locked => {
                let skipped = why.skipped();
                tracing::error!(
                    "{monitor_id} - Could not acquire the monitor status timeline lock; skipping {skipped}. It will be retried on the next probe result."
                );
                Ok(None)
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
            check_payload: check_payload.clone(),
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
                      "monitoringInterval",
                      "currentMonitorStatusId", "firstMeasuredAt", "minimumProbeAgreement",
                      COALESCE("keepResponseContent", true) AS "keepResponseContent",
                      {key_column} AS "storedKey",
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
        Ok(CheckedMonitor {
            project_id: row.try_get("projectId")?,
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
