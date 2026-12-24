use super::*;

/// Monitor types whose payloads arrive from outside OneUptime (`SENT_FROM_OUTSIDE`).
pub(super) fn is_sent_from_outside(monitor_type_str: &str) -> bool {
    matches!(
        monitor_type_str,
        INCOMING_REQUEST | monitor_type::INCOMING_EMAIL | monitor_type::SERVER
    )
}

/// Whether `payload` is OneUptime's own heartbeat/online re-check (`MonitorNotEvaluated.isOwnCheck`).
pub(super) fn is_own_sweep_check(payload: &Value) -> bool {
    payload.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true))
        || payload.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true))
        || payload.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
}

pub(super) fn parse_payload_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let val = value?;
    let text = val.get("value").unwrap_or(val).as_str()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Converts a consensus [`ProbeAgreementResult`] back into a [`StepVerdict`]
/// so the evaluator acts on the agreed criteria (even if the reporting probe
/// itself voted for a minority outcome).
pub(super) fn build_agreed_verdict(
    steps: &Value,
    reporting_verdict: &StepVerdict,
    agreement: &ProbeAgreementResult,
) -> StepVerdict {
    let all_criteria = criteria_of_steps(steps);
    let lookup_criteria = |cid: &str| -> Map<String, Value> {
        all_criteria
            .iter()
            .find(|c| stored_id(c.get("id")).as_deref() == Some(cid))
            .map(|c| (*c).clone())
            .or_else(|| {
                reporting_verdict
                    .first_met
                    .as_ref()
                    .filter(|m| m.criteria_id == cid)
                    .map(|m| m.criteria.clone())
            })
            .or_else(|| {
                reporting_verdict
                    .status_met
                    .as_ref()
                    .filter(|m| m.criteria_id == cid)
                    .map(|m| m.criteria.clone())
            })
            .unwrap_or_default()
    };

    let first_met = agreement.agreed_criteria_id.as_ref().map(|cid| {
        let rc = agreement
            .agreed_root_cause
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Multi-probe agreement met criteria.".to_string());
        MetCriteria {
            criteria_id: cid.clone(),
            root_cause: with_agreeing_probes(&rc, &agreement.agreed_probe_names),
            criteria: lookup_criteria(cid),
        }
    });

    let status_met = if agreement.status_agreement.has_agreement {
        agreement
            .status_agreement
            .agreed_criteria_id
            .as_ref()
            .map(|scid| {
                let src = agreement
                    .status_agreement
                    .agreed_root_cause
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| agreement.agreed_root_cause.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Multi-probe agreement met status criteria.".to_string());
                let probes = &agreement.status_agreement.agreed_probe_names;
                MetCriteria {
                    criteria_id: scid.clone(),
                    root_cause: with_agreeing_probes(&src, probes),
                    criteria: lookup_criteria(scid),
                }
            })
    } else {
        None
    };

    let met = first_met.iter().cloned().collect();
    StepVerdict {
        first_met,
        status_met,
        met,
        undecided_criteria_ids: reporting_verdict.undecided_criteria_ids.clone(),
        ..StepVerdict::default()
    }
}

/// A root cause that several probes agree on, with their names below it.
fn with_agreeing_probes(root_cause: &str, probes: &[String]) -> String {
    if probes.is_empty() {
        return root_cause.to_string();
    }
    let names: Vec<MarkdownArg<'_>> = probes.iter().map(|name| MarkdownArg::Text(name)).collect();
    let names = FeedMarkdown::join(&names, ", ");
    format!("{root_cause}\n**Probes in Agreement**: {names}\n")
}

pub(super) fn step_position(steps: &Value, current_step: &Map<String, Value>) -> (usize, usize) {
    let list: Vec<&Map<String, Value>> = steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("value").and_then(Value::as_object))
        .collect();
    let count = list.len().max(1);
    let current_id = stored_id(current_step.get("id"));
    let idx = current_id
        .as_deref()
        .and_then(|cid| {
            list.iter()
                .position(|s| stored_id(s.get("id")).as_deref() == Some(cid))
        })
        .unwrap_or(0);
    (idx + 1, count)
}

/// The criteria of the steps of a monitor that are not `step`. That what one of them opened is
/// over, only the checks of its own step say.
pub(super) fn criteria_of_other_steps(steps: &Value, step: &Map<String, Value>) -> Vec<String> {
    let id = |criteria: &Map<String, Value>| stored_id(criteria.get("id"));
    let own: HashSet<String> = criteria_of_step(step).filter_map(id).collect();
    let all = criteria_of_steps(steps).into_iter().filter_map(id);
    all.filter(|id| !own.contains(id)).collect()
}

/// The series that met a criteria.
pub(super) fn fingerprints_of(matches: &[PerSeriesMatch]) -> HashSet<&str> {
    matches.iter().map(|one| one.fingerprint.as_str()).collect()
}

/// The check, for what is to keep a copy of it.
pub(super) fn check_to_keep<'a>(judged: &'a Judged<'_>) -> CheckToKeep<'a> {
    CheckToKeep {
        check: judged.check,
        monitor_type: &judged.monitor.identity.monitor_type,
        configured_destination: judged.configured_destination.as_deref(),
        keeps_response_content: judged.monitor.keep_response_content,
    }
}

/// Builds `RecordEvidence` (`monitorSummary`, `telemetryQuery`) matching Node's
/// `MonitorSummarySnapshotUtil` schema (`#14433`): what every record of the evaluation keeps of
/// it. Its `evaluationDetails` are each criteria's own ([`build_evaluation_details`]).
pub(super) fn build_record_evidence<'a>(
    judged: &'a Judged<'_>,
    summary: &MonitorEvaluationSummary,
) -> RecordEvidence<'a> {
    RecordEvidence {
        keep_response_content: judged.monitor.keep_response_content,
        configured_destination: judged.configured_destination.as_deref(),
        monitor_summary: build_monitor_summary_snapshot(judged, summary),
        evaluation_details: None,
        telemetry_query: telemetry_query(
            (
                judged.monitor.project_id,
                &judged.monitor.identity.monitor_type,
            ),
            judged.step,
            judged.check,
        ),
        probe_name: judged.probe_name.as_deref(),
        root_cause: None,
    }
}

pub(super) fn build_monitor_summary_snapshot(
    judged: &Judged<'_>,
    summary: &MonitorEvaluationSummary,
) -> Option<Value> {
    let mtype = judged.monitor.identity.monitor_type.as_str();
    if mtype.is_empty() || mtype == "Manual" {
        return None;
    }
    let stored_check = || {
        to_stored_check(
            judged.check,
            Some(mtype),
            judged.configured_destination.as_deref(),
            judged.monitor.keep_response_content,
            judged.monitor.keep_response_content,
        )
    };
    let mut snap = Map::new();
    snap.insert("version".to_string(), json!(1));
    snap.insert("source".to_string(), json!("Captured"));
    snap.insert("monitorType".to_string(), json!(mtype));
    snap.insert(
        "monitorId".to_string(),
        json!(judged.monitor_id.to_string()),
    );
    if let Some(name) = judged
        .monitor
        .identity
        .name
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        snap.insert("monitorName".to_string(), json!(name));
    }
    snap.insert("capturedAt".to_string(), json!(judged.now.to_rfc3339()));
    if let Some(pname) = judged.probe_name.as_deref().filter(|s| !s.is_empty()) {
        snap.insert("probeName".to_string(), json!(pname));
    }

    if is_telemetry_monitor_type(mtype) {
        let mut tel = Map::new();
        tel.insert("monitoredAt".to_string(), json!(judged.now.to_rfc3339()));
        for (key, title) in [
            ("logCount", "Log Records"),
            ("securityEventCount", "Security Events"),
            ("llmBadAnswerCount", "Bad AI Answers"),
            ("spanCount", "Spans"),
            ("exceptionCount", "Exceptions"),
            ("profileCount", "Profiles"),
        ] {
            if let Some(count) = judged.check.get(key).and_then(Value::as_f64) {
                tel.insert("observedCount".to_string(), json!(count));
                tel.insert("observedCountTitle".to_string(), json!(title));
                break;
            }
        }
        snap.insert("telemetryMonitorSummary".to_string(), Value::Object(tel));
    } else if mtype == monitor_type::SERVER {
        snap.insert("serverMonitorResponse".to_string(), stored_check());
    } else if mtype == INCOMING_REQUEST {
        snap.insert("incomingMonitorRequest".to_string(), stored_check());
    } else if mtype == monitor_type::INCOMING_EMAIL {
        snap.insert("incomingEmailMonitorRequest".to_string(), stored_check());
    } else if mtype == monitor_type::PROBE_STATUS {
        snap.insert("probeStatusMonitorResponse".to_string(), stored_check());
    } else {
        if let Some(pid) = stored_id(judged.check.get("probeId")) {
            snap.insert("probeId".to_string(), json!(pid));
        }
        snap.insert("probeMonitorResponse".to_string(), stored_check());
    }

    snap.insert(
        "evaluationSummary".to_string(),
        redact_json(&summary.to_json_value()),
    );
    if !judged.monitor.keep_response_content
        && matches!(mtype, "Website" | "API" | "Incoming Request")
    {
        snap.insert("isResponseContentOmitted".to_string(), json!(true));
    }
    crate::stored_check::fit_summary(&mut snap);
    Some(Value::Object(snap))
}

/// Why the criteria was met, as Node's `MonitorEvaluationDetailsUtil` keeps it.
pub(super) fn build_evaluation_details(
    judged: &Judged<'_>,
    criteria: &Map<String, Value>,
    summary: &MonitorEvaluationSummary,
) -> Option<Value> {
    let mtype = judged.monitor.identity.monitor_type.as_str();
    if mtype.is_empty() || mtype == "Manual" {
        return None;
    }
    let criteria_id = stored_id(criteria.get("id"));
    let criteria_name = criteria
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let filter_condition = criteria
        .get("filterCondition")
        .and_then(Value::as_str)
        .unwrap_or("All")
        .to_string();

    let matched_summary = criteria_id.as_deref().and_then(|cid| {
        summary
            .criteria_results
            .iter()
            .find(|cr| cr.criteria_id.as_deref() == Some(cid))
    });

    let mut filters: Vec<Value> = Vec::new();
    if let Some(cr) = matched_summary {
        for f in cr.filters.iter().take(20) {
            let mut fobj = Map::new();
            fobj.insert("checkOn".to_string(), json!(f.check_on));
            if !f.filter_type.is_empty() {
                fobj.insert("filterType".to_string(), json!(f.filter_type));
            }
            if let Some(val) = &f.value {
                match val {
                    Value::String(s) => {
                        let truncated: String = redact_text(s).chars().take(300).collect();
                        fobj.insert("value".to_string(), json!(truncated));
                    }
                    Value::Number(n) => {
                        fobj.insert("value".to_string(), Value::Number(n.clone()));
                    }
                    _ => {}
                }
            }
            fobj.insert("met".to_string(), json!(f.met));
            let msg: String = redact_text(&f.message).chars().take(1000).collect();
            fobj.insert("message".to_string(), json!(msg));
            filters.push(Value::Object(fobj));
        }
    } else if let Some(raw_filters) = criteria.get("filters").and_then(Value::as_array) {
        for rf in raw_filters.iter().take(20) {
            let Some(check_on_str) = rf.get("checkOn").and_then(Value::as_str) else {
                continue;
            };
            let mut fobj = Map::new();
            fobj.insert("checkOn".to_string(), json!(check_on_str));
            if let Some(ft) = rf.get("filterType").and_then(Value::as_str) {
                fobj.insert("filterType".to_string(), json!(ft));
            }
            if let Some(v) = rf.get("value") {
                match v {
                    Value::String(s) => {
                        let truncated: String = redact_text(s).chars().take(300).collect();
                        fobj.insert("value".to_string(), json!(truncated));
                    }
                    Value::Number(n) => {
                        fobj.insert("value".to_string(), Value::Number(n.clone()));
                    }
                    _ => {}
                }
            }
            fobj.insert("met".to_string(), json!(true));
            fobj.insert("message".to_string(), json!(format!("{check_on_str} met")));
            filters.push(Value::Object(fobj));
        }
    }

    if filters.is_empty() {
        return None;
    }

    let mut details = Map::new();
    details.insert("version".to_string(), json!(1));
    details.insert("monitorType".to_string(), json!(mtype));
    details.insert("evaluatedAt".to_string(), json!(judged.now.to_rfc3339()));
    if let Some(pname) = judged.probe_name.as_deref().filter(|s| !s.is_empty()) {
        details.insert("probeName".to_string(), json!(pname));
    }
    if judged.step_count > 1 {
        details.insert("stepNumber".to_string(), json!(judged.step_number));
        details.insert("stepCount".to_string(), json!(judged.step_count));
    }
    if let Some(cid) = criteria_id {
        details.insert("criteriaId".to_string(), json!(cid));
    }
    if let Some(cname) = criteria_name {
        details.insert("criteriaName".to_string(), json!(cname));
    }
    details.insert("filterCondition".to_string(), json!(filter_condition));
    let total_filters = matched_summary
        .map(|cr| cr.filters.len())
        .or_else(|| {
            criteria
                .get("filters")
                .and_then(Value::as_array)
                .map(Vec::len)
        })
        .unwrap_or(filters.len());
    if total_filters > 20 {
        details.insert("areFiltersTruncated".to_string(), json!(true));
    }
    details.insert("filters".to_string(), Value::Array(filters));

    // Request block
    let mut req = Map::new();
    if let Some(method) = judged
        .check
        .get("requestHttpMethod")
        .or_else(|| judged.step.get("requestType"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        req.insert("method".to_string(), json!(method));
    }
    if let Some(dest) = judged.configured_destination.as_deref() {
        if dest.contains("://") {
            let safe_url: String = redact_url(dest).chars().take(500).collect();
            req.insert("url".to_string(), json!(safe_url));
        } else {
            let safe_dest: String = redact_text(dest).chars().take(500).collect();
            req.insert("destination".to_string(), json!(safe_dest));
        }
    }
    if let Some(port) = judged
        .step
        .get("monitorDestinationPort")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.get("value").and_then(Value::as_u64))
                .or_else(|| {
                    v.get("value")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok())
                })
        })
        .filter(|&p| p > 0)
    {
        req.insert("port".to_string(), json!(port));
    }
    if !req.is_empty() {
        details.insert("request".to_string(), Value::Object(req));
    }

    // Response block
    let mut resp = Map::new();
    if let Some(code) = judged.check.get("responseCode").and_then(Value::as_i64) {
        resp.insert("statusCode".to_string(), json!(code));
    }
    if let Some(rt) = judged.check.get("responseTimeInMs").and_then(Value::as_f64) {
        resp.insert("responseTimeInMs".to_string(), json!(rt));
    }
    if let Some(online) = judged.check.get("isOnline").and_then(Value::as_bool) {
        resp.insert("isOnline".to_string(), json!(online));
    }
    if let Some(timeout) = judged.check.get("isTimeout").and_then(Value::as_bool) {
        resp.insert("isTimeout".to_string(), json!(timeout));
    }
    if let Some(cause) = judged
        .check
        .get("failureCause")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let safe: String = redact_text(cause).chars().take(500).collect();
        resp.insert("failureCause".to_string(), json!(safe));
    }
    if !resp.is_empty() {
        details.insert("response".to_string(), Value::Object(resp));
    }

    if !judged.monitor.keep_response_content
        && matches!(mtype, "Website" | "API" | "Incoming Request")
    {
        details.insert("areResponseExcerptsOff".to_string(), json!(true));
    }

    Some(Value::Object(details))
}

/// Returns `true` when any enabled criteria on `step` configures recovery filters
/// or metric window coverage (`All Values` / `Average` on `Metric Value`), so
/// `CriteriaInEffect` is loaded to hold already-firing incidents across brief gaps.
pub(super) fn step_needs_criteria_in_effect(step: &Map<String, Value>) -> bool {
    step.get("monitorCriteria")
        .and_then(|mc| mc.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|inst| inst.get("value").and_then(Value::as_object))
        .any(|c| {
            if c.get("isEnabled") == Some(&Value::Bool(false)) {
                return false;
            }
            if has_recovery_condition(c) {
                return true;
            }
            c.get("filters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .any(|f| {
                    f.get("checkOn").and_then(Value::as_str) == Some(extra_check_on::METRIC_VALUE)
                        && waits_for_window(f)
                })
        })
}

/// The criteria that look at more than traps. That what one of them opened is over, the device's
/// next poll says, and no trap.
pub(super) fn criteria_that_polls_decide(criteria: &[&Map<String, Value>]) -> Vec<String> {
    let looks_at_a_poll = |criteria: &Map<String, Value>| {
        let filters = criteria.get("filters").and_then(Value::as_array);
        filters.into_iter().flatten().any(|filter| {
            let check_on = filter.get("checkOn").and_then(Value::as_str);
            !check_on.is_some_and(is_check_of_trap)
        })
    };
    criteria
        .iter()
        .filter(|criteria| looks_at_a_poll(criteria))
        .filter_map(|criteria| stored_id(criteria.get("id")))
        .collect()
}

/// Whether the monitor has its status from a criteria that could not be judged now. A criteria
/// before that one decides on the status all the same, and so does any that finds a problem with
/// a device that does not answer: its ports cannot be read because it is down.
pub(super) fn is_status_undecided(
    criteria: &[&Map<String, Value>],
    verdict: &StepVerdict,
    check: &Value,
    current_status: Option<&str>,
    default_status: Option<&str>,
) -> bool {
    let deciding = verdict.status_met.as_ref();
    if check.pointer("/snmpResponse/isOnline") == Some(&Value::Bool(false))
        && deciding.is_some_and(|met| sets_a_problem_status(&met.criteria, default_status))
    {
        return false;
    }
    criteria
        .iter()
        .map(|criteria| (stored_id(criteria.get("id")).unwrap_or_default(), criteria))
        .take_while(|(id, _)| deciding.is_none_or(|deciding| deciding.criteria_id != *id))
        .filter(|(id, criteria)| {
            verdict.undecided_criteria_ids.contains(id) && changes_monitor_status(criteria)
        })
        .filter_map(|(_, criteria)| stored_id(criteria.get("monitorStatusId")))
        .any(|status| same_id(current_status, &status))
}

/// Records structured outcome events and duration onto [`MonitorEvaluationSummary`].
pub(super) fn populate_summary_events(
    summary: &mut MonitorEvaluationSummary,
    evaluation: &Evaluation,
    agreement: Option<&ProbeAgreementResult>,
    agreement_pending: bool,
    now: DateTime<Utc>,
    started: Instant,
) {
    let empty_fps = HashMap::new();
    populate_summary_events_with_series(
        summary,
        evaluation,
        agreement,
        agreement_pending,
        &empty_fps,
        now,
        started,
    );
}

pub(super) fn populate_summary_events_with_series(
    summary: &mut MonitorEvaluationSummary,
    evaluation: &Evaluation,
    agreement: Option<&ProbeAgreementResult>,
    agreement_pending: bool,
    record_fingerprints: &HashMap<Uuid, String>,
    now: DateTime<Utc>,
    started: Instant,
) {
    summary.duration_in_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));

    if let Some(ag) = agreement {
        let (event_type, title) = if agreement_pending {
            ("probe-agreement-pending", "Waiting for probe agreement")
        } else {
            ("probe-agreement-reached", "Probe agreement reached")
        };
        summary.push_event(MonitorEvaluationEvent {
            event_type: event_type.to_string(),
            title: title.to_string(),
            message: Some(format!(
                "{} of {} active probes agreed (required {}).",
                ag.agreement_count, ag.total_active_probes, ag.required_count
            )),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        });
    }

    if let Some(status_id) = &evaluation.status_changed_to {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "status-changed".to_string(),
            title: "Monitor status changed".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: Some(status_id.clone()),
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        });
    }

    for inc_id in &evaluation.incidents_opened {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "incident-opened".to_string(),
            title: "Incident created".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: Some(inc_id.to_string()),
            related_alert_id: None,
            series_fingerprint: record_fingerprints.get(inc_id).cloned(),
            not_evaluated_reason: None,
        });
    }

    for alert_id in &evaluation.alerts_opened {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "alert-opened".to_string(),
            title: "Alert created".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: Some(alert_id.to_string()),
            series_fingerprint: record_fingerprints.get(alert_id).cloned(),
            not_evaluated_reason: None,
        });
    }

    for inc_id in &evaluation.incidents_resolved {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "incident-resolved".to_string(),
            title: "Incident resolved".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: Some(inc_id.to_string()),
            related_alert_id: None,
            series_fingerprint: record_fingerprints.get(inc_id).cloned(),
            not_evaluated_reason: None,
        });
    }

    for alert_id in &evaluation.alerts_resolved {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "alert-resolved".to_string(),
            title: "Alert resolved".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: Some(alert_id.to_string()),
            series_fingerprint: record_fingerprints.get(alert_id).cloned(),
            not_evaluated_reason: None,
        });
    }
}

#[cfg(test)]
mod helpers_unit_tests {
    use super::*;
    use crate::probe_agreement::{ProbeAgreementResult, VerdictAgreement};

    #[test]
    fn a_criteria_that_looks_at_more_than_traps_is_decided_by_polls() {
        let criteria = |id: &str, check_ons: &[&str]| {
            let filters = check_ons
                .iter()
                .map(|check_on| json!({ "checkOn": check_on }));
            let filters: Vec<Value> = filters.collect();
            Map::from_iter([
                ("id".to_string(), json!(id)),
                ("filters".to_string(), json!(filters)),
            ])
        };
        let (trap, varbind) = (
            extra_check_on::SNMP_TRAP_RECEIVED,
            extra_check_on::SNMP_TRAP_VARBIND,
        );
        let all = [
            criteria("traps", &[trap, varbind]),
            criteria("poll", &[extra_check_on::SNMP_IS_ONLINE]),
            criteria("both", &[trap, extra_check_on::SNMP_INTERFACE_IS_DOWN]),
        ];
        let all: Vec<&Map<String, Value>> = all.iter().collect();
        assert_eq!(criteria_that_polls_decide(&all), ["poll", "both"]);
    }

    #[test]
    fn a_root_cause_names_the_probes_that_agree_on_it() {
        let probes = ["Frankfurt", "Ohio *2*", "Ohio [3]"].map(str::to_string);
        assert_eq!(
            with_agreeing_probes("**Request Details**\n- Port: 443", &probes),
            "**Request Details**\n- Port: 443\n**Probes in Agreement**: Frankfurt, Ohio \\*2\\*, Ohio \\[3\\]\n"
        );
        assert_eq!(with_agreeing_probes("found", &[]), "found");
    }

    #[test]
    fn agreed_verdict_and_evaluation_details_cover_fallback_branches() {
        assert!(is_sent_from_outside(INCOMING_REQUEST));
        assert!(is_sent_from_outside(monitor_type::INCOMING_EMAIL));
        assert!(is_sent_from_outside(monitor_type::SERVER));
        assert!(!is_sent_from_outside("Website"));
        assert!(is_own_sweep_check(
            &json!({ "onlyCheckForIncomingRequestReceivedAt": true })
        ));
        assert!(is_own_sweep_check(
            &json!({ "onlyCheckForIncomingEmailReceivedAt": true })
        ));
        assert!(is_own_sweep_check(
            &json!({ "onlyCheckRequestReceivedAt": true })
        ));
        assert!(!is_own_sweep_check(&json!({})));
        assert!(
            parse_payload_timestamp(Some(&json!({ "value": "2026-06-15T12:00:00Z" }))).is_some()
        );

        let mut c1 = Map::new();
        c1.insert("id".to_string(), json!("c1"));
        let mut c2 = Map::new();
        c2.insert("id".to_string(), json!("c2"));
        let rep = StepVerdict {
            first_met: Some(MetCriteria {
                criteria_id: "c1".to_string(),
                criteria: c1,
                root_cause: "rc1".to_string(),
            }),
            status_met: Some(MetCriteria {
                criteria_id: "c2".to_string(),
                criteria: c2,
                root_cause: "rc2".to_string(),
            }),
            ..StepVerdict::default()
        };
        let ag = ProbeAgreementResult {
            has_agreement: true,
            agreement_count: 2,
            required_count: 2,
            total_active_probes: 2,
            agreed_criteria_id: Some("c1".to_string()),
            agreed_root_cause: Some(String::new()),
            agreed_probe_names: vec!["P1".to_string(), "P2".to_string()],
            status_agreement: VerdictAgreement {
                has_agreement: true,
                agreement_count: 2,
                agreed_criteria_id: Some("c2".to_string()),
                agreed_root_cause: Some(String::new()),
                agreed_probe_names: vec!["P1".to_string()],
            },
        };
        let v = build_agreed_verdict(&json!({}), &rep, &ag);
        let root_cause = |met: Option<&MetCriteria>| met.map(|met| met.root_cause.clone());
        assert_eq!(
            root_cause(v.first_met.as_ref()).as_deref(),
            Some("Multi-probe agreement met criteria.\n**Probes in Agreement**: P1, P2\n")
        );
        assert_eq!(
            root_cause(v.status_met.as_ref()).as_deref(),
            Some("Multi-probe agreement met status criteria.\n**Probes in Agreement**: P1\n")
        );

        let ag_no_status = ProbeAgreementResult {
            status_agreement: VerdictAgreement {
                has_agreement: false,
                ..ag.status_agreement.clone()
            },
            ..ag
        };
        assert!(build_agreed_verdict(&json!({}), &rep, &ag_no_status)
            .status_met
            .is_none());

        // Exercise raw filters (>20 truncated), numeric/string/wrapped ports, destination vs URL
        let mut raw_filters = Vec::new();
        for i in 0..22 {
            raw_filters.push(json!({
                "checkOn": format!("Check{i}"),
                "filterType": "Equal To",
                "value": if i % 3 == 0 { json!("val") } else if i % 3 == 1 { json!(i) } else { json!(true) }
            }));
        }
        raw_filters.push(json!({ "noCheckOn": true }));
        let mut crit = Map::new();
        crit.insert("id".to_string(), json!("c-raw"));
        crit.insert("name".to_string(), json!("Raw"));
        crit.insert("filterCondition".to_string(), json!("Any"));
        crit.insert("filters".to_string(), Value::Array(raw_filters));

        let monitor = CheckedMonitor {
            project_id: Uuid::new_v4(),
            identity: MonitorIdentity {
                id: Uuid::new_v4().to_string(),
                name: Some("M".to_string()),
                description: None,
                slug: None,
                monitor_type: "Port".to_string(),
            },
            resource_attributes: BTreeMap::new(),
            current_status: None,
            steps: json!({}),
            minimum_probe_agreement: None,
            keep_response_content: true,
            refusal: None,
            pause_reason: None,
            says_nobody_checks: false,
            stored_key: None,
            first_measured_at: None,
            monitoring_interval: None,
        };
        for (port_val, dest) in [
            (json!(443), Some("https://u:p@example.com/a")),
            (json!({ "value": 8443 }), Some("db.internal")),
            (json!({ "value": "9443" }), None),
        ] {
            let mut step = Map::new();
            step.insert("requestType".to_string(), json!("GET"));
            step.insert("monitorDestinationPort".to_string(), port_val);
            let check = json!({ "responseCode": 503, "responseTimeInMs": 120.5, "failureCause": "timeout" });
            let judged = Judged {
                monitor: &monitor,
                monitor_id: Uuid::new_v4(),
                probe_name: Some("US-East".to_string()),
                configured_destination: dest.map(ToString::to_string),
                step_number: 2,
                step_count: 3,
                step: &step,
                check: &check,
                now: Utc::now(),
                criteria: HashMap::new(),
                criteria_list: Vec::new(),
                templates: AutoResolveTemplates::default(),
                current: None,
                status_of_steps: StatusOfSteps::default(),
                default_status: None,
                hold_status: false,
                keeping_status: None,
                reasons: ReasonsOfCheck::default(),
                resources: MonitorRecordResources::for_evaluation(None),
                acted_on: HashSet::new(),
                is_event: false,
                is_status_left: AtomicBool::new(false),
            };
            let summary = MonitorEvaluationSummary::new(Utc::now());
            let details = build_evaluation_details(&judged, &crit, &summary);
            assert!(details.is_some());
        }
    }
}
