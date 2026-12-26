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

/// Whether the monitor's status is what `met`, the criteria that the probes agree is met, makes of
/// it: one that sets none leaves it to a later one. None met decides it too.
pub(super) fn decides_status_of(steps: &Value, met: Option<&str>) -> bool {
    met.is_none_or(|met| {
        criteria_of_steps(steps).into_iter().any(|criteria| {
            stored_id(criteria.get("id")).as_deref() == Some(met)
                && changes_monitor_status(criteria)
        })
    })
}

/// The check with its evaluation so far, for what is to keep a copy of it.
pub(super) fn check_to_keep<'a>(
    judged: &'a Judged<'_>,
    summary: &'a MonitorEvaluationSummary,
) -> CheckToKeep<'a> {
    CheckToKeep {
        check: judged.check,
        monitor_type: &judged.monitor.identity.monitor_type,
        configured_destination: judged.configured_destination.as_deref(),
        keeps_response_content: judged.monitor.keep_response_content,
        summary: Some(summary),
    }
}

/// Builds `RecordEvidence` (`monitorSummary`, `telemetryQuery`) matching Node's
/// `MonitorSummarySnapshotUtil` schema (`#14433`): what every record of the evaluation keeps of
/// it. Its `evaluationDetails` are each criteria's own ([`details_of`]).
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
        // One snapshot is for every record of the evaluation, whatever series each is about.
        redact_json(&summary.kept_with(None).to_json_value()),
    );
    if !judged.monitor.keep_response_content
        && matches!(mtype, "Website" | "API" | "Incoming Request")
    {
        snap.insert("isResponseContentOmitted".to_string(), json!(true));
    }
    crate::stored_check::fit_summary(&mut snap);
    Some(Value::Object(snap))
}

/// Why the criteria was met, for the records it opens.
pub(super) fn details_of(
    judged: &Judged<'_>,
    criteria: &Map<String, Value>,
    summary: &MonitorEvaluationSummary,
) -> Option<Value> {
    let described = DescribedCheck {
        monitor_type: &judged.monitor.identity.monitor_type,
        keeps_response_content: judged.monitor.keep_response_content,
        step: judged.step,
        step_position: (judged.step_number, judged.step_count),
        probe_name: judged.probe_name.as_deref(),
        check: judged.check,
    };
    evaluation_details(described, criteria, summary)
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
/// a device or a server that does not answer: what it has to say cannot be read because it is
/// down. That no email comes is a problem too, and takes back that the last one was fine, but not
/// a problem which that one told of.
pub(super) fn is_status_undecided(
    criteria: &[&Map<String, Value>],
    verdict: &StepVerdict,
    check: &Value,
    current_status: Option<&str>,
    default_status: Option<&str>,
) -> bool {
    let deciding = verdict.status_met.as_ref();
    let is_a_problem =
        |criteria: &Map<String, Value>| sets_a_problem_status(criteria, default_status);
    let is_down = check.pointer("/snmpResponse/isOnline") == Some(&Value::Bool(false))
        || is_unheard_of(check);
    if is_down && deciding.is_some_and(|met| is_a_problem(&met.criteria)) {
        return false;
    }
    let is_silence_a_problem = is_look_for_email(check)
        && deciding.is_some_and(|met| default_status.is_none() || is_a_problem(&met.criteria));
    criteria
        .iter()
        .map(|criteria| (stored_id(criteria.get("id")).unwrap_or_default(), criteria))
        .take_while(|(id, _)| deciding.is_none_or(|deciding| deciding.criteria_id != *id))
        .filter(|(id, criteria)| {
            verdict.undecided_criteria_ids.contains(id) && changes_monitor_status(criteria)
        })
        .filter(|(_, criteria)| !is_silence_a_problem || is_a_problem(criteria))
        .filter_map(|(_, criteria)| stored_id(criteria.get("monitorStatusId")))
        .any(|status| same_id(current_status, &status))
}

/// Says in `summary` how long the evaluation took and how often `monitor` is checked, by which
/// the monitor's logs call one slow (`MonitorEvaluationClock.end`).
pub(super) fn end_evaluation(
    summary: &mut MonitorEvaluationSummary,
    monitor: &CheckedMonitor,
    started: Instant,
) {
    let took = started.elapsed().as_millis();
    summary.duration_in_ms = Some(u64::try_from(took).unwrap_or(u64::MAX));
    summary.interval_in_ms = checked_every_ms(monitor, summary.evaluated_at);
}

/// How often `monitor` is checked. `None` for one that is judged as its data arrives, and for an
/// interval that cannot be read, with which a telemetry monitor is checked every minute.
fn checked_every_ms(monitor: &CheckedMonitor, now: DateTime<Utc>) -> Option<u64> {
    let monitor_type = monitor.identity.monitor_type.as_str();
    let is_telemetry = is_telemetry_monitor_type(monitor_type);
    if !is_telemetry && !PROBED_MONITOR_TYPES.contains(&monitor_type) {
        return None;
    }
    let interval = monitor.monitoring_interval.as_deref();
    let every = interval.and_then(|interval| interval_in_ms(interval, now));
    every
        .and_then(|every| u64::try_from(every).ok())
        .or(is_telemetry.then_some(60_000))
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
    fn agreed_verdict_covers_fallback_branches() {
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
    }
}
