use super::silent::WindowOfStep;
use super::*;
use crate::criteria::date_at;
use crate::criteria_types::is_only_missed;
use crate::evaluation_events::probe_agreement;
use crate::heartbeat_state::HeartbeatArrivalKind;
use crate::incoming_request::{from_kept_text, iso_time};
use crate::probe_agreement::{left_out_event, take_out_late, AssignedProbeRow};
use crate::telemetry_monitor::exceptions::window_with_late_ones;
use ou_model_hooks::latest_incoming_request::readers_copy_for;
use ou_model_hooks::probe_disagreement::{self, ProbeCheck};
use ou_runtime::turns::out_of_the_way;
use ou_wire::storable_json;

/// How long the cache may take to count a check among those of the other probes.
const COUNTED_WITHIN: Duration = Duration::from_secs(2);

impl PgMonitorEvaluator {
    /// `MonitorEvaluationLock.acquire`: one evaluation of a monitor at a
    /// time; a check that cannot have it in Node's window is tried again.
    /// Starts background lease renewal when a [`LockLeaseRenewer`] is configured.
    pub(crate) async fn hold_lock(
        &self,
        monitor_id: Uuid,
    ) -> Result<EvaluationLockGuard, EvaluationError> {
        let key = evaluation_lock_key(monitor_id);
        for attempt in 1..=EVALUATION_LOCK_ATTEMPTS {
            let acquired = self.lock.acquire(&key, EVALUATION_LOCK_TTL).await;
            match acquired.map_err(|error| EvaluationError::Locked(error.to_string()))? {
                Some(lease) => {
                    return Ok(EvaluationLockGuard::start(
                        Arc::clone(&self.lock),
                        lease,
                        EVALUATION_LOCK_TTL,
                        EVALUATION_LOCK_REFRESH_INTERVAL,
                        self.lock_renewer.clone(),
                    ));
                }
                None if attempt < EVALUATION_LOCK_ATTEMPTS => {
                    tokio::time::sleep(EVALUATION_LOCK_RETRY).await
                }
                None => {}
            }
        }
        tracing::debug!(
            "{monitor_id} - Could not acquire per-monitor processing lock within the acquire window; another worker is processing this monitor. Deferring to retry to preserve serialization."
        );
        Err(EvaluationError::Locked(
            "another evaluation of the monitor holds it".to_string(),
        ))
    }

    /// Counts a check of `probe` against what the other enabled probes of the monitor see, which
    /// shows a probe that fails what they pass. The check does not wait for it.
    fn count_among_probes(
        &self,
        (monitor, probe): (Uuid, Uuid),
        probes: &[AssignedProbeRow],
        check: &Value,
        at: DateTime<Utc>,
    ) {
        let is_online = check.get("isOnline").and_then(Value::as_bool);
        let has_others = probes.iter().filter(|probe| probe.is_enabled).count() > 1;
        let (Some(is_online), Some(cache), true) = (is_online, self.cache.clone(), has_others)
        else {
            return;
        };
        tokio::spawn(async move {
            let check = ProbeCheck {
                probe,
                monitor,
                is_online,
                at,
            };
            let counted = probe_disagreement::count_check(cache.as_ref(), check);
            match tokio::time::timeout(COUNTED_WITHIN, counted).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::debug!(%probe, %error, "could not count a check"),
                Err(_) => tracing::debug!(%probe, "the cache was too slow to count a check"),
            }
        });
    }

    pub(super) async fn evaluate_held(
        &self,
        monitor_id: Uuid,
        response: &Value,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if !is_probed_monitor_type(&monitor.identity.monitor_type) {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
        }
        let monitor = monitor.unless_paused()?;
        let raw_response = response;
        // What the check carries of the secrets it was made with is hidden before anything reads
        // it (`MonitorCheckSecretValues.hideInMonitorCheck`, #10825).
        let hidden = self
            .with_monitor_secret_values_hidden(monitor_id, &monitor, response, now)
            .await?;
        let response: &Value = &hidden;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        let mut probes = read_assigned_probes(&self.pool, monitor_id).await?;
        // What one finds that is switched off for the monitor does not count, not even while
        // nobody else checks it.
        let checks_it = |probe: &&AssignedProbeRow, id| probe.probe_id == id && probe.is_enabled;
        let Some(reporting) = id_in(response, "probeId")
            .and_then(|reporting| probes.iter().find(|probe| checks_it(probe, reporting)))
        else {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
        };
        let reporting_probe_id = reporting.probe_id;

        let reported_step_id = stored_id(response.get("monitorStepId"));
        let Some(step) = find_step_to_judge(&monitor.steps, reported_step_id.as_deref()) else {
            return Ok(evaluation);
        };
        if !check_matches_step_destination(&monitor.identity.monitor_type, step, raw_response) {
            return Ok(evaluation);
        }
        let effective_step_id = stored_id(step.get("id"))
            .or(reported_step_id)
            .unwrap_or_else(|| "default".to_string());
        let ids = (monitor_id, effective_step_id.as_str());
        let read = self
            .heard_of_host(&monitor, ids, (reporting, &probes), response, now)
            .await;
        let Some(response) = read.as_deref() else {
            return Ok(evaluation);
        };
        self.count_among_probes((monitor_id, reporting_probe_id), &probes, response, now);
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        self.note_answer(&monitor, ids, &probes).await;
        let fence = self.last_log_fence.as_ref();
        let left_out = take_out_late(
            &mut probes,
            reporting_probe_id,
            &effective_step_id,
            (monitor_id, monitor.monitoring_interval.as_deref()),
            fence.map_or(Duration::ZERO, ProbeLastLogWriteFence::interval),
            now,
        );

        // Persist the reporting probe's latest check to MonitorProbe.lastMonitoringLog
        // so peer probes and UI readers observe it — unless the steady-state write fence
        // (MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS, #14693) throttles an unchanged
        // probe response while compact verdict caching is active.
        let can_reuse_verdict = self.verdict_store.is_some() && can_reuse_compact_verdict(step);
        let probe_state_fingerprint = compute_probe_state_fingerprint(response);
        let was_last_log_throttled = match (&self.last_log_fence, can_reuse_verdict) {
            (Some(fence), true) => {
                !fence
                    .should_persist(
                        monitor_id,
                        reporting_probe_id,
                        &effective_step_id,
                        &probe_state_fingerprint,
                    )
                    .await
            }
            _ => false,
        };
        if !was_last_log_throttled {
            persist_probe_last_monitoring_log(
                &self.pool,
                monitor_id,
                reporting_probe_id,
                &effective_step_id,
                response,
                now,
            )
            .await?;
        }

        let reporting_probe_name = probes
            .iter()
            .find(|p| p.probe_id == reporting_probe_id)
            .map(|p| p.probe_name.as_str());
        let measured = self
            .persist_monitor_metrics(PersistMonitorMetricsInput {
                monitor: &monitor,
                monitor_id,
                probe_id: Some(reporting_probe_id),
                probe_name: reporting_probe_name,
                step_id: Some(&effective_step_id),
                response,
                now,
            })
            .await;
        let series = self.series_with(&measured, now);

        let started = Instant::now();
        let configured_dest = configured_destination_of_step(step);
        let criteria_in_effect = self
            .load_criteria_in_effect_if_needed(&monitor, monitor_id, step, now)
            .await?;
        let async_ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: &monitor.identity.monitor_type,
                now,
            },
            project_id: monitor.project_id,
            monitor_id,
            probe_id: Some(reporting_probe_id),
            monitoring_interval: monitor.monitoring_interval.as_deref(),
            monitor_steps: &monitor.steps,
            keep_response_content: monitor.keep_response_content,
            series_reader: series
                .as_ref()
                .map(|series| series as &dyn MonitorSeriesReader),
            criteria_in_effect: criteria_in_effect.as_ref(),
            receiving_coverage: self.receiving_coverage.as_ref(),
        };
        let (mut verdict, mut summary) = judge_step_async(&async_ctx, step, response).await?;

        // If a steady-state write was throttled before judging, flush lastMonitoringLog now
        // whenever the evaluated verdict changed (e.g. response body changed at HTTP 200),
        // and keep the compact verdict cache updated for both single- and multi-probe monitors
        // (Node's `MonitorResource.ts`, `#14693`).
        if let Some(store) = self.verdict_store.as_deref().filter(|_| can_reuse_verdict) {
            let criteria_hash = criteria_hash_of_step(step);
            let monitor_id_str = monitor_id.to_string();
            let probe_id_str = reporting_probe_id.to_string();
            let probe_id_lower = probe_id_str.to_ascii_lowercase();
            let current_criteria_id = verdict
                .first_met
                .as_ref()
                .filter(|m| !m.criteria_id.is_empty())
                .map(|m| m.criteria_id.clone());
            let current_status_id = verdict
                .status_met
                .as_ref()
                .filter(|m| !m.criteria_id.is_empty())
                .map(|m| m.criteria_id.clone());

            if was_last_log_throttled {
                let prev = store
                    .get_verdicts(
                        &monitor_id_str,
                        &effective_step_id,
                        std::slice::from_ref(&probe_id_str),
                        &criteria_hash,
                    )
                    .await;
                let verdict_changed = match prev.get(&probe_id_lower) {
                    Some(previous) if previous.has_result => {
                        previous.criteria_met_id != current_criteria_id
                            || previous.status_criteria_id != current_status_id
                    }
                    _ => true,
                };
                if verdict_changed {
                    persist_probe_last_monitoring_log(
                        &self.pool,
                        monitor_id,
                        reporting_probe_id,
                        &effective_step_id,
                        response,
                        now,
                    )
                    .await?;
                    if let Some(fence) = &self.last_log_fence {
                        fence
                            .refresh(
                                monitor_id,
                                reporting_probe_id,
                                &effective_step_id,
                                &probe_state_fingerprint,
                            )
                            .await;
                    }
                }
            }

            store
                .set_verdicts(&[CompactProbeVerdict {
                    probe_id: probe_id_lower,
                    monitor_id: monitor_id_str.to_ascii_lowercase(),
                    step_id: effective_step_id.clone(),
                    criteria_hash,
                    has_result: true,
                    criteria_met_id: current_criteria_id,
                    status_criteria_id: current_status_id,
                    root_cause: verdict.first_met.as_ref().map(|m| m.root_cause.clone()),
                    status_root_cause: verdict.status_met.as_ref().map(|m| m.root_cause.clone()),
                    // The clock the check itself was stored by.
                    checked_at: now.timestamp_millis(),
                }])
                .await;
        }

        summary.events.extend(left_out_event(&left_out, now));
        let active_probes_count = probes.iter().filter(|p| p.is_active()).count();
        let reporting_is_active = probes
            .iter()
            .find(|p| p.probe_id == reporting_probe_id)
            .is_some_and(AssignedProbeRow::is_active);
        let mut agreement = None;
        if active_probes_count > 1 || (active_probes_count == 1 && !reporting_is_active) {
            let of_probes = check_probe_agreement(
                &ProbeAgreementInput {
                    monitor_id,
                    monitor_type: &monitor.identity.monitor_type,
                    minimum_probe_agreement: monitor.minimum_probe_agreement,
                    step,
                    reporting_probe_id,
                    current_verdict: &verdict,
                    assigned_probes: &probes,
                    now,
                    async_ctx: Some(async_ctx),
                },
                self.verdict_store.as_deref(),
            )
            .await;

            let agreed = of_probes.agreed_criteria_id.as_deref();
            let sets_status = decides_status_of(&monitor.steps, agreed);
            let told = probe_agreement(&of_probes, sets_status, now);
            summary.events.extend(told);
            if !of_probes.has_agreement && !of_probes.status_agreement.has_agreement {
                let previous_status = self.read_current_status(&monitor, monitor_id).await?;
                end_evaluation(&mut summary, &monitor, started);
                self.write_monitor_log(WriteMonitorLogRequest {
                    monitor: &monitor,
                    monitor_id,
                    check_payload: response,
                    acted_on: HashSet::new(),
                    now,
                    previous_status: previous_status.as_deref(),
                    evaluation: &evaluation,
                    agreement: Some(&of_probes),
                    agreement_pending: true,
                    evaluation_summary: Some(summary),
                    configured_destination: configured_dest,
                })
                .await;
                return Ok(evaluation);
            }

            verdict = build_agreed_verdict(&monitor.steps, &verdict, &of_probes);
            agreement = Some(of_probes);
        }

        let agreement = agreement.as_ref();
        if agreement.is_none() {
            let alone = ProbeAgreementResult::of_one_probe(active_probes_count);
            let met = verdict.first_met.as_ref();
            let met = met.map(|met| met.criteria_id.as_str());
            let sets_status = decides_status_of(&monitor.steps, met);
            let told = probe_agreement(&alone, sets_status, now);
            summary.events.extend(told);
        }
        self.apply_verdict(ApplyVerdictRequest {
            monitor: &monitor,
            monitor_id,
            step,
            probe_name: reporting_probe_name.map(str::to_string),
            response,
            verdict,
            hold_status: agreement.is_some_and(|one| !one.status_agreement.has_agreement),
            sets_status_only: agreement.is_some_and(|one| !one.has_agreement),
            agreement,
            now,
            evaluation,
            guard,
            summary,
            configured_destination: configured_dest,
            started,
            attach_incoming_summary: true,
            cannot_run: Vec::new(),
        })
        .await
    }

    pub(super) async fn evaluate_incoming_held(
        &self,
        monitor_id: Uuid,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        skipped: Option<&SkippedIncomingRequestsNote>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self
            .checked_monitor(monitor_id, presented_key.map(|key| key.column))
            .await?;
        if let Some(key) = presented_key {
            if !key.secrets.holds(key.key, monitor.stored_key.as_deref()) {
                tracing::debug!(
                    "{monitor_id} - The secret key this result came in with is no longer the monitor's."
                );
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        self.evaluate_incoming_of(monitor, monitor_id, request, skipped, now, guard)
            .await
    }

    /// [`Self::evaluate_incoming_held`] once its `monitor` is read.
    async fn evaluate_incoming_of(
        &self,
        monitor: CheckedMonitor,
        monitor_id: Uuid,
        request: &Value,
        skipped: Option<&SkippedIncomingRequestsNote>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let is_incoming = monitor.identity.monitor_type == INCOMING_REQUEST;
        let only_check =
            request.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true));
        let is_judged =
            monitor.pause_reason.is_none() && !self.is_project_blocked(monitor.project_id).await?;
        // Kept for a paused monitor and in a blocked project too: once the monitor is checked
        // again, silence is counted from the last request that came.
        let wrote_latest_request = is_incoming
            && !only_check
            && truthy(request.get("incomingRequestReceivedAt"))
            && self
                .keep_arrived_request(
                    &monitor,
                    monitor_id,
                    request,
                    skipped.is_some(),
                    is_judged,
                    now,
                )
                .await?;
        if let Some(reason) = monitor.pause_reason {
            self.record_not_evaluated(NotEvaluatedRecord {
                project_id: monitor.project_id,
                monitor_id,
                monitor_type: &monitor.identity.monitor_type,
                keep_response_content: monitor.keep_response_content,
                check_payload: request,
                reason,
                now,
            })
            .await;
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if !is_judged {
            return Ok(evaluation);
        }
        if !only_check {
            self.stamp_first_measured(&monitor, monitor_id, now).await;
        }
        let result = self
            .judge_check_with_options(JudgeCheckRequest {
                monitor: &monitor,
                monitor_id,
                response: request,
                step_id: None,
                now,
                evaluation,
                guard,
                skipped,
                judged_window: None,
                attach_incoming_summary: only_check || wrote_latest_request,
                measured: &[],
            })
            .await?;
        if is_incoming {
            self.mark_heartbeat_evaluated(&monitor, monitor_id, request, &result)
                .await;
        }
        Ok(result)
    }

    /// [`Self::evaluate_latest_request`] with the monitor held, and with `room` for the request; or
    /// how much it needs, when that is more.
    pub(super) async fn evaluate_latest_request_held(
        &self,
        monitor_id: Uuid,
        check: &Value,
        room: &Room,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<ControlFlow<Evaluation, usize>, EvaluationError> {
        let latest: Option<(Option<i32>, Option<String>)> = sqlx::query_as(
            r#"WITH "latest" AS MATERIALIZED (
                   SELECT "incomingMonitorRequestAsReceived"::text AS "request"
                   FROM "Monitor" WHERE "_id" = $1
               )
               SELECT octet_length("request"),
                      CASE WHEN octet_length("request") <= $2 THEN "request" END
               FROM "latest""#,
        )
        .bind(monitor_id)
        .bind(room.longest())
        .fetch_optional(&self.pool)
        .await?;
        let (length, text) = latest.unwrap_or_default();
        let length = usize::try_from(length.unwrap_or(0)).unwrap_or(0);
        if let Some(needed) = room.needed_by(length, text.as_deref()).await {
            return Ok(ControlFlow::Continue(needed));
        }
        let read = || text.as_deref().and_then(from_kept_text);
        let request = out_of_the_way(length, read).await;
        drop(text);
        let request = request.unwrap_or_else(|| json!({}));
        // It may wait for memory, and so comes before the look at when the last request came.
        let monitor = self.checked_monitor(monitor_id, None).await?;
        let request = self.as_checked_by(check, monitor_id, request, now).await;
        let evaluated = self
            .evaluate_incoming_of(monitor, monitor_id, &request, None, now, guard)
            .await?;
        Ok(ControlFlow::Break(evaluated))
    }

    /// The latest `request` of a monitor, checked for when it came as `check` says: one that came
    /// while the check waited for its turn is never taken for silence.
    async fn as_checked_by(
        &self,
        check: &Value,
        monitor_id: Uuid,
        mut request: Value,
        now: DateTime<Utc>,
    ) -> Value {
        const RECEIVED_AT: &str = "incomingRequestReceivedAt";
        let kind = HeartbeatArrivalKind::IncomingRequest;
        let arrived = match &self.heartbeat_state {
            Some(state) => state.get_latest_arrivals(kind, &[monitor_id]).await,
            None => HashMap::new(),
        };
        let written = [&request, check].map(|known| date_at(known.get(RECEIVED_AT)));
        let latest = written
            .into_iter()
            .chain([arrived.get(&monitor_id).copied()]);
        let latest = latest.flatten().max();
        let checked_at = date_at(check.get("checkedAt")).unwrap_or(now);
        let received_at = latest.map_or(checked_at, |latest| latest.min(checked_at));
        if let (Some(request), Some(check)) = (request.as_object_mut(), check.as_object()) {
            request.extend(check.clone());
            request.insert(RECEIVED_AT.to_string(), json!(iso_time(received_at)));
        }
        request
    }

    /// Has a check for silence judge the latest report there is (`keepServerReport`): one that came
    /// while the check waited for its turn is never taken for silence.
    async fn take_latest_server_report(
        &self,
        monitor_id: Uuid,
        check: &mut Value,
        now: DateTime<Utc>,
    ) {
        let (Some(state), true) = (&self.heartbeat_state, is_only_missed(check)) else {
            return;
        };
        let Some(latest) = state.get_server_report_received_at(monitor_id).await else {
            return;
        };
        if date_at(check.get("requestReceivedAt")).is_some_and(|known| known >= latest) {
            return;
        }
        if let Some(check) = check.as_object_mut() {
            check.insert("requestReceivedAt".to_string(), json!(iso_time(latest)));
            check.insert("timeNow".to_string(), json!(iso_time(now)));
        }
    }

    pub(super) async fn evaluate_server_held(
        &self,
        monitor_id: Uuid,
        response: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self
            .checked_monitor(monitor_id, presented_key.map(|key| key.column))
            .await?;
        if let Some(key) = presented_key {
            if !key.secrets.holds(key.key, monitor.stored_key.as_deref()) {
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        if monitor.identity.monitor_type != monitor_type::SERVER {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let mut clean_response = strip_agent_credentials(response);
        self.take_latest_server_report(monitor_id, &mut clean_response, now)
            .await;
        if let Some(reason) = monitor.pause_reason {
            self.record_not_evaluated(NotEvaluatedRecord {
                project_id: monitor.project_id,
                monitor_id,
                monitor_type: &monitor.identity.monitor_type,
                keep_response_content: monitor.keep_response_content,
                check_payload: &clean_response,
                reason,
                now,
            })
            .await;
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        let only_check =
            clean_response.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true));
        let mut measured = Vec::new();
        if !only_check {
            self.stamp_first_measured(&monitor, monitor_id, now).await;
            if let Some(hb) = &self.heartbeat_state {
                hb.record_server_report(monitor_id, now).await;
                if hb
                    .is_write_due(monitor_id, HeartbeatWrite::ServerReport, None)
                    .await
                {
                    persist_server_monitor_response_with_options(
                        &self.pool,
                        monitor_id,
                        &clean_response,
                        monitor.keep_response_content,
                        now,
                    )
                    .await?;
                    hb.mark_written(
                        monitor_id,
                        HeartbeatWrite::ServerReport,
                        None,
                        SERVER_REPORT_WRITE_EVERY_SECONDS,
                    )
                    .await;
                }
            } else {
                persist_server_monitor_response_with_options(
                    &self.pool,
                    monitor_id,
                    &clean_response,
                    monitor.keep_response_content,
                    now,
                )
                .await?;
            }
            let first_step_id =
                find_step_to_judge(&monitor.steps, None).and_then(|s| stored_id(s.get("id")));
            measured = self
                .persist_monitor_metrics(PersistMonitorMetricsInput {
                    monitor: &monitor,
                    monitor_id,
                    probe_id: None,
                    probe_name: None,
                    step_id: first_step_id.as_deref(),
                    response: &clean_response,
                    now,
                })
                .await;
        }
        self.judge_check_with_options(JudgeCheckRequest {
            monitor: &monitor,
            monitor_id,
            response: &clean_response,
            step_id: None,
            now,
            evaluation,
            guard,
            skipped: None,
            judged_window: None,
            attach_incoming_summary: true,
            measured: &measured,
        })
        .await
    }

    pub(super) async fn evaluate_incoming_email_held(
        &self,
        monitor_id: Uuid,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self
            .checked_monitor(monitor_id, presented_key.map(|key| key.column))
            .await?;
        if let Some(key) = presented_key {
            if !key.secrets.holds(key.key, monitor.stored_key.as_deref()) {
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        if monitor.identity.monitor_type != monitor_type::INCOMING_EMAIL {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let only_check =
            request.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true));
        // Kept for a paused monitor too: once it is checked again, the time without an email is
        // counted from its last one.
        if !only_check {
            persist_incoming_email_request(
                &self.pool,
                monitor_id,
                request,
                monitor.keep_response_content,
                now,
            )
            .await?;
        }
        if let Some(reason) = monitor.pause_reason {
            self.record_not_evaluated(NotEvaluatedRecord {
                project_id: monitor.project_id,
                monitor_id,
                monitor_type: &monitor.identity.monitor_type,
                keep_response_content: monitor.keep_response_content,
                check_payload: request,
                reason,
                now,
            })
            .await;
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        if !only_check {
            self.stamp_first_measured(&monitor, monitor_id, now).await;
        }
        let result = self
            .judge_check_with_options(JudgeCheckRequest {
                monitor: &monitor,
                monitor_id,
                response: request,
                step_id: None,
                now,
                evaluation,
                guard,
                skipped: None,
                judged_window: None,
                attach_incoming_summary: true,
                measured: &[],
            })
            .await?;
        self.mark_heartbeat_evaluated(&monitor, monitor_id, request, &result)
            .await;
        Ok(result)
    }

    pub(super) async fn evaluate_network_device_held(
        &self,
        monitor_id: Uuid,
        response: &Value,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if monitor.identity.monitor_type != monitor_type::NETWORK_DEVICE {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        let is_event = response
            .get("snmpTrapResponse")
            .is_some_and(|v| !v.is_null());
        let reported_step_id = stored_id(response.get("monitorStepId"));
        let step_id = reported_step_id.as_deref().unwrap_or("default");
        if says_nothing(response) {
            self.record_without_answer(&monitor, (monitor_id, step_id), response, &[], now)
                .await;
            return Ok(evaluation);
        }
        let is_poll = !is_event && response.get("isStalePoll") != Some(&Value::Bool(true));
        if is_poll {
            self.note_device_answer(&monitor, (monitor_id, step_id), response)
                .await;
        }
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        let mut measured = Vec::new();
        if !is_event {
            let probe_id = id_in(response, "probeId");
            if let Some(probe_id) = probe_id {
                let kept = persist_probe_last_monitoring_log(
                    &self.pool, monitor_id, probe_id, step_id, response, now,
                )
                .await;
                if let Err(error) = kept {
                    tracing::warn!(%monitor_id, %probe_id, %error, "could not keep a device's last check for the monitor's page");
                }
            }
            let effective_step_id = reported_step_id.clone().or_else(|| {
                find_step_to_judge(&monitor.steps, None).and_then(|s| stored_id(s.get("id")))
            });
            measured = self
                .persist_monitor_metrics(PersistMonitorMetricsInput {
                    monitor: &monitor,
                    monitor_id,
                    probe_id,
                    probe_name: None,
                    step_id: effective_step_id.as_deref(),
                    response,
                    now,
                })
                .await;
        }
        self.judge_check_with_options(JudgeCheckRequest {
            monitor: &monitor,
            monitor_id,
            response,
            step_id: reported_step_id.as_deref(),
            now,
            evaluation,
            guard,
            skipped: None,
            judged_window: None,
            attach_incoming_summary: true,
            measured: &measured,
        })
        .await
    }

    pub(super) async fn evaluate_typed_held(
        &self,
        monitor_id: Uuid,
        expected_type: Option<&str>,
        step_id: Option<&str>,
        response: &Value,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if let Some(expected) = expected_type {
            if monitor.identity.monitor_type != expected {
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        let mut measured = Vec::new();
        if monitor.identity.monitor_type == monitor_type::PROBE_STATUS {
            let effective_step_id = step_id.map(ToString::to_string).or_else(|| {
                find_step_to_judge(&monitor.steps, step_id).and_then(|s| stored_id(s.get("id")))
            });
            measured = self
                .persist_monitor_metrics(PersistMonitorMetricsInput {
                    monitor: &monitor,
                    monitor_id,
                    probe_id: None,
                    probe_name: None,
                    step_id: effective_step_id.as_deref(),
                    response,
                    now,
                })
                .await;
        }
        self.judge_check_with_options(JudgeCheckRequest {
            monitor: &monitor,
            monitor_id,
            response,
            step_id,
            now,
            evaluation,
            guard,
            skipped: None,
            judged_window: None,
            attach_incoming_summary: true,
            measured: &measured,
        })
        .await
    }

    pub(super) async fn evaluate_telemetry_held(
        &self,
        monitor_id: Uuid,
        step_id: Option<&str>,
        response: &Value,
        judged_window: Option<MonitorEvaluationWindow>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if !is_telemetry_monitor_type(&monitor.identity.monitor_type) {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        self.judge_check_with_options(JudgeCheckRequest {
            monitor: &monitor,
            monitor_id,
            response,
            step_id,
            now,
            evaluation,
            guard,
            skipped: None,
            judged_window,
            attach_incoming_summary: true,
            measured: &[],
        })
        .await
    }

    /// Keeps what the check measured (`oneuptime.monitor.*` and `custom.monitor.*` metrics), as
    /// far as it can, and answers it for the criteria that look back over time.
    pub(super) async fn persist_monitor_metrics(
        &self,
        input: PersistMonitorMetricsInput<'_>,
    ) -> Vec<MonitorMetricPoint> {
        let PersistMonitorMetricsInput {
            monitor,
            monitor_id,
            probe_id,
            probe_name,
            step_id,
            response,
            now,
        } = input;
        let Some(reader) = &self.series_reader else {
            return Vec::new();
        };
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;
        let step = find_step_to_judge(&monitor.steps, step_id);
        let looked_back_on = step.map(PortLookedBackOn::of_step).unwrap_or_default();
        let mut points = extract_monitor_metric_points(
            &monitor.identity.monitor_type,
            monitor.project_id,
            monitor_id,
            monitor.identity.name.as_deref(),
            probe_id,
            probe_name,
            step_id,
            response,
            now,
            retention_days,
            &looked_back_on,
        );
        // On each of them, so that a chart by a label or a site finds every metric of the monitor.
        for point in &mut points {
            point.attributes.extend(monitor.resource_attributes.clone());
            if let Some(site) = &monitor.site {
                site.name_in(&mut point.attributes);
            }
        }
        if points.is_empty() {
            return points;
        }
        match reader.write_monitor_metrics(&points).await {
            Ok(()) => self.metric_list.enter(&points).await,
            Err(err) => tracing::warn!(
                monitor_id = %monitor_id,
                point_count = points.len(),
                error = %err,
                "failed to persist monitor metrics to ClickHouse"
            ),
        }
        points
    }

    /// The series that the criteria of a check made at `now` read, with what the check measured
    /// in them.
    fn series_with<'a>(
        &'a self,
        measured: &'a [MonitorMetricPoint],
        now: DateTime<Utc>,
    ) -> Option<WithThisCheck<'a>> {
        let kept = self.series_reader.as_deref()?;
        let coverage = self.receiving_coverage.as_ref();
        Some(WithThisCheck::new(kept, measured).when_stored(coverage, now))
    }

    /// Keeps a request that came: when it did, and what it said as the monitor's latest. One that
    /// says the same as the last is written only once in a while, unless it stands for others
    /// that were skipped. Answers whether it was written.
    async fn keep_arrived_request(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        request: &Value,
        stands_for_others: bool,
        is_judged: bool,
        now: DateTime<Utc>,
    ) -> Result<bool, EvaluationError> {
        let keep_content = monitor.keep_response_content;
        let checked_at = is_judged.then_some(now);
        let Some(state) = &self.heartbeat_state else {
            self.keep_latest_request(monitor_id, request, keep_content, checked_at)
                .await?;
            return Ok(true);
        };
        let received_at =
            parse_payload_timestamp(request.get("incomingRequestReceivedAt")).unwrap_or(now);
        state.record_incoming_request(monitor_id, received_at).await;
        let mut says =
            MonitorHeartbeatState::get_incoming_request_fingerprint(request, &monitor.steps);
        if !is_judged {
            // The first that is judged again is written at once, with what comes of it.
            says.push_str(" not judged");
        }
        let write = HeartbeatWrite::IncomingRequest;
        if !stands_for_others && !state.is_write_due(monitor_id, write, Some(&says)).await {
            tracing::debug!(
                "{monitor_id} - Incoming request not written: the same request was written moments ago."
            );
            return Ok(false);
        }
        self.keep_latest_request(monitor_id, request, keep_content, checked_at)
            .await?;
        let every = MonitorHeartbeatState::get_incoming_request_write_every_seconds(&monitor.steps);
        state
            .mark_written(monitor_id, write, Some(&says), every)
            .await;
        Ok(true)
    }

    /// Writes down a request as the monitor's latest
    /// (`persistLatestMonitorPayload`): when it was checked, if it is, the copy the
    /// monitor's readers see ([`readers_copy_for`]) and the request as it arrived, which the
    /// heartbeat sweep judges again.
    ///
    /// `keeps_content` is what the monitor's switch said when the monitor was read. The copy goes
    /// by what it says when it is written.
    pub(super) async fn keep_latest_request(
        &self,
        monitor_id: Uuid,
        request: &Value,
        keeps_content: bool,
        checked_at: Option<DateTime<Utc>>,
    ) -> Result<(), EvaluationError> {
        let as_received = storable_json(request);
        for keeps_content in [keeps_content, !keeps_content] {
            let written = sqlx::query(
                r#"UPDATE "Monitor" SET "incomingRequestMonitorHeartbeatCheckedAt" =
                              COALESCE($2, "incomingRequestMonitorHeartbeatCheckedAt"),
                          "incomingMonitorRequest" = $3, "incomingMonitorRequestAsReceived" = $4,
                          "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $1 AND "keepResponseContent" = $5"#,
            )
            .bind(monitor_id)
            .bind(checked_at)
            .bind(readers_copy_for(&as_received, keeps_content))
            .bind(as_received.as_ref())
            .bind(keeps_content)
            .execute(&self.pool)
            .await?;
            if written.rows_affected() > 0 {
                break;
            }
        }
        Ok(())
    }

    /// Attaches the completed [`MonitorEvaluationSummary`] onto
    /// `"Monitor"."incomingMonitorRequest"` so Dashboard's monitor summary card
    /// displays criteria & event results alongside the latest request (#14211).
    pub(super) async fn attach_incoming_evaluation_summary(
        &self,
        monitor_id: Uuid,
        summary: &MonitorEvaluationSummary,
    ) {
        let summary_json = to_storable_json(&redact_json(&summary.to_json_value()));
        let res = sqlx::query(
            r#"UPDATE "Monitor"
               SET "incomingMonitorRequest" = jsonb_set(
                       "incomingMonitorRequest",
                       '{evaluationSummary}',
                       $2::jsonb,
                       true
                   )
               WHERE "_id" = $1
                 AND "incomingMonitorRequest" IS NOT NULL"#,
        )
        .bind(monitor_id)
        .bind(summary_json)
        .execute(&self.pool)
        .await;
        if let Err(err) = res {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "failed to attach evaluationSummary to Monitor.incomingMonitorRequest"
            );
        }
    }

    pub(super) async fn read_current_status(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
    ) -> Result<Option<String>, EvaluationError> {
        Ok(
            match self.status.current_status(&monitor_id.to_string()).await? {
                Some(current) => Some(current),
                None => monitor.current_status.map(|status| status.to_string()),
            },
        )
    }

    /// Judges a check against its step's criteria and acts on what was met.
    /// A monitor without steps changes nothing.
    pub(super) async fn judge_check_with_options(
        &self,
        req: JudgeCheckRequest<'_>,
    ) -> Result<Evaluation, EvaluationError> {
        let JudgeCheckRequest {
            monitor,
            monitor_id,
            response,
            step_id,
            now,
            evaluation,
            guard,
            skipped,
            judged_window,
            attach_incoming_summary,
            measured,
        } = req;
        let Some(step) = find_step_to_judge(&monitor.steps, step_id) else {
            return Ok(evaluation);
        };
        let started = Instant::now();
        let configured_dest = configured_destination_of_step(step);
        let mut criteria_in_effect = self
            .load_criteria_in_effect_if_needed(monitor, monitor_id, step, now)
            .await?;
        if let Some(window) = &judged_window {
            let of = WindowOfStep {
                monitor,
                monitor_id,
                step,
                check: response,
                window,
            };
            criteria_in_effect = self.with_silent_series(criteria_in_effect, &of).await?;
        }
        let probe_id = id_in(response, "probeId");
        let series = self.series_with(measured, now);
        let async_ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: &monitor.identity.monitor_type,
                now,
            },
            project_id: monitor.project_id,
            monitor_id,
            probe_id,
            monitoring_interval: monitor.monitoring_interval.as_deref(),
            monitor_steps: &monitor.steps,
            keep_response_content: monitor.keep_response_content,
            series_reader: series
                .as_ref()
                .map(|series| series as &dyn MonitorSeriesReader),
            criteria_in_effect: criteria_in_effect.as_ref(),
            receiving_coverage: self.receiving_coverage.as_ref(),
        };
        let (mut verdict, mut summary) = judge_step_async(&async_ctx, step, response).await?;
        let window = judged_window.as_ref();
        if let Some(window) = window.and_then(MonitorEvaluationWindow::in_words) {
            verdict.name_window(&window_with_late_ones(window, response));
        }
        summary.judged_window = judged_window;
        if let Some(note) = skipped {
            let mut skipped_events =
                MonitorEvaluationSummary::describe_skipped_incoming_requests(note, now);
            skipped_events.append(&mut summary.events);
            summary.events = skipped_events;
        }
        let cannot_run = self.step_cannot_run_for(monitor, step, response).await?;
        let probe_name = match probe_id {
            Some(pid) => self.lookup_probe_name(pid).await,
            None => None,
        };
        self.apply_verdict(ApplyVerdictRequest {
            monitor,
            monitor_id,
            step,
            probe_name,
            response,
            verdict,
            hold_status: false,
            sets_status_only: false,
            agreement: None,
            now,
            evaluation,
            guard,
            summary,
            configured_destination: configured_dest,
            started,
            attach_incoming_summary,
            cannot_run,
        })
        .await
    }

    /// Records what a heartbeat monitor evaluation judged in [`MonitorHeartbeatState`] so
    /// subsequent sweeps skip it while unchanged and within its shortest heartbeat window.
    pub(super) async fn mark_heartbeat_evaluated(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        request: &Value,
        evaluation: &Evaluation,
    ) {
        let Some(hb) = &self.heartbeat_state else {
            return;
        };
        let (kind, received_at) = if monitor.identity.monitor_type == INCOMING_REQUEST {
            (
                HeartbeatKind::IncomingRequest,
                parse_payload_timestamp(request.get("incomingRequestReceivedAt")),
            )
        } else if monitor.identity.monitor_type == monitor_type::INCOMING_EMAIL {
            (
                HeartbeatKind::IncomingEmail,
                parse_payload_timestamp(request.get("emailReceivedAt")),
            )
        } else {
            return;
        };
        let status_owned = evaluation
            .status_changed_to
            .clone()
            .or_else(|| monitor.current_status.map(|s| s.to_string()));
        hb.mark_evaluated(&HeartbeatEvaluation {
            kind,
            monitor_id,
            received_at,
            monitor_steps: &monitor.steps,
            monitor_status_id: status_owned.as_deref(),
        })
        .await;
    }

    pub(super) async fn lookup_probe_name(&self, probe_id: Uuid) -> Option<String> {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "Probe" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .filter(|s| !s.trim().is_empty())
    }

    /// Which criteria are in effect already, and which series the monitor has its status from,
    /// when a criteria of the step asks. A read that fails fails the check, and it is tried again:
    /// without the answer a criteria that holds a record open would look as if it had recovered.
    pub(super) async fn load_criteria_in_effect_if_needed(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Option<CriteriaInEffect>, EvaluationError> {
        let default = stored_id(monitor.steps.pointer("/value/defaultMonitorStatusId"));
        let default = default.as_deref();
        let reads_records = step_needs_criteria_in_effect(step);
        let waits = may_wait_for_series(&monitor.identity.monitor_type, step, default);
        if !reads_records && !waits {
            return Ok(None);
        }
        let current = self.read_current_status(monitor, monitor_id).await?;
        let steps = self
            .read_status_of_steps(monitor, monitor_id, step, current.as_deref(), now)
            .await?;
        let current = steps.of_judged_step().map(str::to_string).or(current);
        let is_off_default = current.is_some()
            && default.is_some_and(|default| !same_id(current.as_deref(), default));
        let mut in_effect = if reads_records {
            let project_id = monitor.project_id;
            CriteriaInEffect::load_for_monitor(&self.pool, project_id, monitor_id, current).await?
        } else {
            CriteriaInEffect::from_open(current, [])
        };
        if waits && is_off_default {
            let series = self.read_series_behind_status(monitor_id, step).await?;
            in_effect = in_effect.with_series_behind_status(series);
        }
        Ok(Some(in_effect))
    }
}
