use super::nearness::Nearness;
use super::words::explained::{about_series, met, name_of_series, not_met};
use super::words::observed::Judged;
use super::words::quoted::in_short;
use super::*;

/// Full asynchronous context for judging a monitor step, including ClickHouse
/// over-time/match-history series, `ou-sandbox` JS expressions, active hours,
/// `ReceivingCoverage`, and `CriteriaRecovery` / `CriteriaInEffect`.
#[derive(Debug, Clone, Copy)]
pub struct AsyncJudgeContext<'a> {
    pub monitor: JudgedMonitor<'a>,
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub probe_id: Option<Uuid>,
    pub monitoring_interval: Option<&'a str>,
    pub monitor_steps: &'a Value,
    pub keep_response_content: bool,
    pub series_reader: Option<&'a dyn MonitorSeriesReader>,
    pub criteria_in_effect: Option<&'a CriteriaInEffect>,
    pub receiving_coverage: Option<&'a ReceivingCoverage>,
}

/// Evaluates one filter instantaneously (ignoring `evaluateOverTime`), handling
/// JavaScript expressions via `ou-sandbox`, receiving-aware silence filters, interfaces judged
/// by their own history, and all standard & extended checks.
pub(super) async fn judge_filter_instantaneous(
    ctx: &AsyncJudgeContext<'_>,
    step_scope: &MonitorStepSeriesScope,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> Result<CheckJudgement, NotJudged> {
    let check_on_str = text_of(filter, "checkOn");
    if check_on_str == check_on::JAVASCRIPT_EXPRESSION {
        let expr = filter
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let evaluated = evaluate_javascript_expression(
            ctx.project_id,
            ctx.monitor.monitor_type,
            response,
            expr,
            ctx.keep_response_content,
        )
        .await;
        return Ok(evaluated.map_or_else(
            |why| {
                CheckJudgement::unread(format!(
                    "JavaScript Expression - {expr} - could not be evaluated: {why}"
                ))
            },
            |finding| finding.map(EvaluationText::from).into(),
        ));
    }

    // Strip evaluateOverTime flags so the instantaneous check runs cleanly.
    let stripped_owned;
    let effective_filter = if is_judged_over_time(filter) {
        stripped_owned = without_window(filter);
        &stripped_owned
    } else {
        filter
    };

    if ctx.monitor.monitor_type == monitor_type::SERVER
        && check_on_str == check_on::IS_ONLINE
        && response.get("isOnline").and_then(Value::as_bool).is_none()
    {
        return Ok(judge_whether_server_reports(ctx, response, filter).await);
    }

    if ctx.receiving_coverage.is_some() {
        let awaited = match (ctx.monitor.monitor_type, check_on_str) {
            (INCOMING_REQUEST, check_on::INCOMING_REQUEST) => Some(REQUESTS),
            (monitor_type::INCOMING_EMAIL, extra_check_on::EMAIL_RECEIVED_AT) => Some(EMAILS),
            _ => None,
        };
        if let Some(awaited) = awaited {
            return Ok(awaited.judge(ctx, response, effective_filter).await);
        }
    }

    if ctx.monitor.monitor_type == monitor_type::NETWORK_DEVICE
        && check_on_str == extra_check_on::SNMP_INTERFACE_UTILIZATION
        && is_anomaly_filter_type(text_of(effective_filter, "filterType"))
    {
        return Ok(judge_interfaces_by_history(ctx, step_scope, response, effective_filter).await);
    }

    judge_filter_with_in_effect(
        ctx.monitor,
        response,
        effective_filter,
        criteria_already_in_effect,
    )
}

/// Whether an interface carries more or less than is normal for it in this hour of the week
/// (`SnmpMonitorCriteria.evaluateUtilizationAnomaly`).
async fn judge_interfaces_by_history(
    ctx: &AsyncJudgeContext<'_>,
    step_scope: &MonitorStepSeriesScope,
    response: &Value,
    filter: &Map<String, Value>,
) -> CheckJudgement {
    let interfaces = interfaces_with_utilization(response, filter);
    let Some(reader) = ctx.series_reader.filter(|_| !interfaces.is_empty()) else {
        return None.into();
    };
    let window = BaselineWindow::of(&AnomalySettings::of(filter));
    let query = InterfaceHistoryQuery {
        project_id: ctx.project_id,
        monitor_id: ctx.monitor_id,
        step_scope,
        interfaces: &interfaces,
        measured_at: ctx.monitor.now,
        window_days: window.days,
        min_samples: window.min_samples,
    };
    match reader.read_interface_baselines(&query).await {
        Ok(normal) => judge_interface_anomaly(response, filter, &normal),
        Err(error) => {
            tracing::warn!(
                monitor_id = %ctx.monitor_id,
                %error,
                "the earlier weeks of a device's interfaces could not be read"
            );
            unread()
        }
    }
}

/// Resolves entity-pinning ClickHouse metric attributes (`extra_attrs`) for over-time
/// series evaluation. Returns `None` for entity-scoped SNMP CheckOns when no specific
/// entity is pinned (wildcard `*`, missing, or ambiguous), refusing unscoped aggregation
/// across unrelated OIDs/interfaces (`MonitorMetricType.ts:175-260`).
pub(super) fn resolve_over_time_extra_attrs(
    check_on_str: &str,
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<Vec<(String, String)>> {
    match check_on_str {
        extra_check_on::SNMP_OID_VALUE => {
            let wanted = filter
                .get("snmpMonitorOptions")
                .and_then(|v| v.get("oid"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*")?;
            let normalized = normalize_snmp_oid(wanted);
            if normalized.is_empty() {
                return None;
            }
            let resolved = response
                .pointer("/snmpResponse/oidResponses")
                .and_then(Value::as_array)
                .and_then(|oids| {
                    oids.iter().find_map(|entry| {
                        let oid_str = entry.get("oid").and_then(Value::as_str)?;
                        (normalize_snmp_oid(oid_str) == normalized).then(|| oid_str.to_string())
                    })
                })
                .unwrap_or(normalized);
            Some(vec![("oid".to_string(), resolved)])
        }
        extra_check_on::SNMP_INTERFACE_UTILIZATION | extra_check_on::SNMP_INTERFACE_ERRORS => {
            let wanted = filter
                .get("snmpMonitorOptions")
                .and_then(|v| v.get("interfaceName"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*")?;
            let ifaces = response
                .pointer("/snmpResponse/interfaces")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let matches: Vec<&Value> = ifaces
                .iter()
                .filter(|iface| interface_matches_scope(iface, Some(wanted)))
                .collect();
            if matches.len() > 1 {
                return None;
            }
            let resolved = matches
                .first()
                .and_then(|iface| {
                    iface
                        .get("name")
                        .or_else(|| iface.get("interfaceName"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| wanted.to_string());
            Some(vec![("interfaceName".to_string(), resolved)])
        }
        _ => Some(Vec::new()),
    }
}

pub(super) struct AsyncCriteriaEvalInput<'a> {
    pub(super) step_id: &'a str,
    pub(super) step_scope: &'a MonitorStepSeriesScope,
    pub(super) check: &'a StepCheck,
    pub(super) response: &'a Value,
    pub(super) criteria: &'a Map<String, Value>,
    pub(super) criteria_already_in_effect: bool,
}

/// What a check made of a criteria.
pub(super) struct JudgedCriteria {
    /// Why it is met, when it is.
    pub(super) finding: Option<String>,
    /// Its row of the monitor's log.
    pub(super) result: MonitorEvaluationCriteriaResult,
    /// Whether it might be met, had what its filters look back on been read.
    pub(super) is_undecided: bool,
    /// Whether it was in effect until now, and its recovery condition ends that.
    pub(super) has_recovered: bool,
    /// Whether it is met only because its recovery condition is not met yet.
    pub(super) is_held: bool,
    /// How near each filter on a metric that is not met yet is to it, by its place.
    pub(super) nearness: Vec<(usize, Nearness)>,
}

impl JudgedCriteria {
    /// Takes in what the check made of the recovery condition of a criteria that is in effect,
    /// and whose filters no longer match: until that is met, the criteria still is.
    pub(super) fn take_in_recovery(&mut self, recovery: &Self) {
        self.is_undecided = false;
        if recovery.finding.is_some() {
            self.has_recovered = true;
            self.result.message = describe_recovered(&recovery.result);
            return;
        }
        let (finding, message) = describe_recovery_held(&recovery.result);
        self.finding = Some(finding);
        self.is_held = true;
        self.result.met = true;
        self.result.message = message;
    }
}

/// What a check made of one filter of a criteria.
pub(super) struct JudgedFilter<'a> {
    pub(super) filter: &'a Map<String, Value>,
    pub(super) judgement: CheckJudgement,
    /// `false` for one that the monitor's log only shows: it is not about what the criteria is
    /// judged on.
    pub(super) counts: bool,
}

/// Judges every filter of a criteria.
pub(super) async fn judge_criteria_async(
    ctx: &AsyncJudgeContext<'_>,
    input: &AsyncCriteriaEvalInput<'_>,
) -> Result<JudgedCriteria, NotJudged> {
    let criteria = input.criteria;
    let mut judged = Vec::new();
    for filter in filters_of(criteria) {
        judged.push(JudgedFilter {
            filter,
            judgement: judge_filter_async(ctx, input, filter).await?,
            counts: true,
        });
    }
    Ok(sum_up(
        criteria,
        text_of(criteria, "filterCondition"),
        judged,
    ))
}

/// What the filters that a criteria is met by found: with "Any" what the first of them did, with
/// "All" a list of them all.
pub(super) fn told_by_filters(condition: &str, findings: &[&str]) -> Option<String> {
    let first = findings.first()?;
    if condition == "Any" {
        let told = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(first)]);
        return Some(told.into_string());
    }
    let items: Vec<MarkdownText> = findings
        .iter()
        .map(|finding| FeedMarkdown::template(&["\n- ", ""], &[MarkdownArg::Text(finding)]))
        .collect();
    let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, "");
    let told = FeedMarkdown::template(&["All filters met.", ""], &[MarkdownArg::Markdown(&joined)]);
    Some(told.into_string())
}

/// What a list of filters of a criteria comes to, by the judgement of each of them.
pub(super) fn sum_up(
    criteria: &Map<String, Value>,
    condition: &str,
    filters: Vec<JudgedFilter<'_>>,
) -> JudgedCriteria {
    let filter_condition = match condition {
        "Any" => "Any".to_string(),
        _ => "All".to_string(),
    };
    let filter_count = filters.iter().filter(|filter| filter.counts).count();
    let mut filter_results: Vec<MonitorEvaluationFilterResult> = Vec::with_capacity(filters.len());
    let mut met_places = Vec::new();
    let mut unread_count = 0;
    let mut nearness = Vec::new();
    for (place, judged) in filters.into_iter().enumerate() {
        let JudgedFilter {
            filter,
            judgement,
            counts,
        } = judged;
        unread_count += usize::from(counts && judgement.is_unread);
        nearness.extend(judgement.nearness.map(|nearness| (place, nearness)));
        let message = judgement.message.map(EvaluationText::into_parts);
        let (message, message_sentence) = message.unwrap_or_default();
        if counts && judgement.is_met {
            met_places.push(place);
        }
        filter_results.push(MonitorEvaluationFilterResult {
            check_on: text_of(filter, "checkOn").to_string(),
            filter_type: text_of(filter, "filterType").to_string(),
            value: filter.get("value").cloned(),
            met: judgement.is_met,
            message,
            message_sentence,
        });
    }

    let met_findings = met_places
        .iter()
        .filter_map(|place| filter_results.get(*place));
    let met_findings: Vec<&str> = met_findings.map(|told| told.message.as_str()).collect();
    let are_enough = filter_condition == "Any" || met_findings.len() == filter_count;
    let summary_text = are_enough
        .then(|| told_by_filters(&filter_condition, &met_findings))
        .flatten();

    // With "Any", one more filter that is met is enough; with "All", every other one has to be.
    let is_undecided = summary_text.is_none()
        && unread_count > 0
        && (filter_condition == "Any" || met_findings.len() + unread_count == filter_count);
    let message = summary_text.as_deref();
    let result = MonitorEvaluationCriteriaResult {
        met: summary_text.is_some(),
        filters: filter_results,
        ..not_met_result(
            criteria,
            message.unwrap_or_else(|| not_enough_met(criteria)),
        )
    };
    JudgedCriteria {
        finding: summary_text,
        result,
        is_undecided,
        has_recovered: false,
        is_held: false,
        nearness,
    }
}

/// Why a criteria is not met, in a word: its filters say more.
pub(super) fn not_enough_met(criteria: &Map<String, Value>) -> &'static str {
    match text_of(criteria, "filterCondition") {
        "Any" => "No filters met the configured conditions.",
        _ => "One or more filters did not meet the configured conditions.",
    }
}

/// What the monitor's log says of a criteria that is not met, and why.
pub(super) fn not_met_result(
    criteria: &Map<String, Value>,
    why: &str,
) -> MonitorEvaluationCriteriaResult {
    let name = criteria.get("name").and_then(Value::as_str);
    let filter_condition = match text_of(criteria, "filterCondition") {
        "Any" => "Any",
        _ => "All",
    };
    MonitorEvaluationCriteriaResult {
        criteria_id: stored_id(criteria.get("id")),
        criteria_name: name.map(str::to_string),
        filter_condition: filter_condition.to_string(),
        met: false,
        message: why.to_string(),
        filters: Vec::new(),
        skipped: None,
        skip_reason: None,
        skip_cause: None,
    }
}

/// What the monitor's log says of a criteria that was not judged.
pub(super) fn left_out(
    criteria: &Map<String, Value>,
    cause: CriteriaSkipCause,
) -> MonitorEvaluationCriteriaResult {
    MonitorEvaluationCriteriaResult {
        skipped: Some(true),
        skip_reason: Some(cause.reason().to_string()),
        skip_cause: Some(cause),
        ..not_met_result(criteria, cause.reason())
    }
}

/// Why a criteria is not judged at `now`, whatever the check found: it is off, or outside its
/// active hours.
pub(super) fn why_left_out(
    criteria: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<CriteriaSkipCause> {
    if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
        return Some(CriteriaSkipCause::Disabled);
    }
    (!is_criteria_active(criteria, now)).then_some(CriteriaSkipCause::OutsideActiveHours)
}

/// What an evaluation notes of a criteria it judged.
pub(super) fn judged_event(
    result: &MonitorEvaluationCriteriaResult,
    now: DateTime<Utc>,
) -> MonitorEvaluationEvent {
    let name = result.criteria_name.as_deref();
    let name = name
        .filter(|name| !name.is_empty())
        .unwrap_or("Unnamed criteria");
    let (kind, title) = if result.met {
        let title = format!("Criteria met: {name}");
        (MonitorEvaluationEventType::CriteriaMet, title)
    } else {
        let title = format!("Criteria not met: {name}");
        (MonitorEvaluationEventType::CriteriaNotMet, title)
    };
    MonitorEvaluationEvent {
        related_criteria_id: result.criteria_id.clone(),
        ..MonitorEvaluationEvent::new(kind, title, result.message.as_str(), now)
    }
}

pub(super) fn filters_of(
    criteria: &Map<String, Value>,
) -> impl Iterator<Item = &Map<String, Value>> {
    let filters = criteria.get("filters").and_then(Value::as_array);
    filters.into_iter().flatten().filter_map(Value::as_object)
}

/// Puts the criteria of a step in the order in which `response` is judged by them: the one they
/// stand in, but for a host that answered no ping. That has lost every packet, too, but is
/// offline and not only degraded: the criteria on packet loss come after those that ask whether
/// it is offline.
fn put_in_order_of_judging(
    monitor_type: &str,
    response: &Value,
    criteria: &mut [&Map<String, Value>],
) {
    let is_pinged = matches!(monitor_type, "Ping" | "IP");
    let has_no_reply = response.pointer("/pingResponse/packetsReceived") == Some(&json!(0));
    if !is_pinged || !has_no_reply {
        return;
    }
    let is_offline = |filter: &Map<String, Value>| {
        text_of(filter, "checkOn") == check_on::IS_ONLINE
            && text_of(filter, "filterType") == filter_type::FALSE
    };
    let is_lossy =
        |filter: &Map<String, Value>| text_of(filter, "checkOn") == check_on::PACKET_LOSS_PERCENT;
    let asks_if_offline = |criteria: &Map<String, Value>| filters_of(criteria).any(is_offline);
    if let Some(last) = criteria.iter().rposition(|one| asks_if_offline(one)) {
        // All others stay in the order they stand in.
        criteria[..=last].sort_by_key(|one| !asks_if_offline(one) && filters_of(one).any(is_lossy));
    }
}

/// Has each filter of `result` say what it found, as [`in_words`] does. `response` is the check as
/// `criteria` was judged on it, in a step that is judged on `check`.
pub(super) async fn explain(
    ctx: &AsyncJudgeContext<'_>,
    check: &StepCheck,
    response: &Value,
    criteria: &Map<String, Value>,
    result: &mut MonitorEvaluationCriteriaResult,
) {
    for (filter, told) in filters_of(criteria).zip(&mut result.filters) {
        check.next_turn().await;
        explain_filter(ctx, response, filter, told);
    }
}

/// [`explain`] of one filter.
pub(super) fn explain_filter(
    ctx: &AsyncJudgeContext<'_>,
    response: &Value,
    filter: &Map<String, Value>,
    told: &mut MonitorEvaluationFilterResult,
) {
    let said = std::mem::take(&mut told.message);
    let said = match told.message_sentence.take() {
        Some(sentence) => Some(sentence.into()),
        None => (!said.is_empty()).then(|| said.into()),
    };
    let found = in_words(ctx, response, filter, told.met, said);
    (told.message, told.message_sentence) = found.into_parts();
}

/// What a filter says of the check it was judged on, and of which series: what its judge said, or
/// what it found and what it expected when that was nothing.
pub(super) fn in_words(
    ctx: &AsyncJudgeContext<'_>,
    response: &Value,
    filter: &Map<String, Value>,
    is_met: bool,
    said: Option<EvaluationText>,
) -> EvaluationText {
    let monitor_type = ctx.monitor.monitor_type;
    let found = said.unwrap_or_else(|| {
        let judged = Judged {
            monitor_type,
            filter,
            response,
            quotes_content: ctx.keep_response_content,
            now: ctx.monitor.now,
        };
        if is_met {
            return met(judged);
        }
        let opposite = opposite_of(filter).and_then(|opposite| {
            let judged = judge_filter_with_in_effect(ctx.monitor, response, &opposite, false);
            judged.ok()?.finding()
        });
        not_met(judged, opposite)
    });
    // What is said of a count that is not met names its group.
    let names_group = matches!(monitor_type, monitor_type::LOGS | monitor_type::TRACES);
    let series = name_of_series(monitor_type, response).filter(|_| is_met || !names_group);
    in_short(match series {
        Some(series) if !names_its_series(&found, response) => about_series(&series, found),
        _ => found,
    })
}

/// Whether what a filter says of a series has the series' name in it.
fn names_its_series(found: &EvaluationText, response: &Value) -> bool {
    let labels = response.get("seriesLabels").and_then(Value::as_object);
    let name = labels.map(format_series_label_summary).unwrap_or_default();
    !name.is_empty() && found.to_string().contains(&name)
}

/// The filter that is met where this one is not, of one for True or for False.
fn opposite_of(filter: &Map<String, Value>) -> Option<Map<String, Value>> {
    let opposite = match text_of(filter, "filterType") {
        filter_type::TRUE => filter_type::FALSE,
        filter_type::FALSE => filter_type::TRUE,
        _ => return None,
    };
    let mut filter = without_window(filter);
    filter.insert("filterType".to_string(), Value::from(opposite));
    Some(filter)
}

/// Full asynchronous step evaluator supporting all monitor types, ClickHouse
/// over-time & match-history filters, `ou-sandbox` JS expressions,
/// `CriteriaActiveHours`, `CriteriaRecovery` holds, and `MonitorEvaluationSummary`.
pub async fn judge_step_async(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Result<(StepVerdict, MonitorEvaluationSummary), NotJudged> {
    judge_step_async_inner(ctx, step, response, false).await
}

/// Judges a step on a check that was judged before, when it was made: another probe's last
/// one, for what the probes agree on (`MonitorResource.ts:4910-4922`), or one the Test Monitor
/// button made (`MonitorTestEvaluation.ts:91-106`). Its windows are the ones it had then, and
/// nothing is kept of it.
pub(crate) async fn judge_step_async_read_only(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Result<(StepVerdict, MonitorEvaluationSummary), NotJudged> {
    judge_step_async_inner(ctx, step, response, true).await
}

async fn judge_step_async_inner(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
    is_stored_check: bool,
) -> Result<(StepVerdict, MonitorEvaluationSummary), NotJudged> {
    let step_id = stored_id(step.get("id")).unwrap_or_else(|| "default".to_string());
    let step_scope = MonitorStepSeriesScope::for_step(&step_id, ctx.monitor_steps);

    let mut instances: Vec<&Map<String, Value>> = step
        .get("monitorCriteria")
        .and_then(|criteria| criteria.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|instance| instance.get("value").and_then(Value::as_object))
        .collect();
    put_in_order_of_judging(ctx.monitor.monitor_type, response, &mut instances);

    let mut verdict = StepVerdict::default();
    let mut summary = MonitorEvaluationSummary::new(ctx.monitor.now);
    summary
        .events
        .extend(query_gone::events(ctx, response, &instances));
    let check = if is_stored_check {
        StepCheck::read_back(ctx, response)
    } else {
        StepCheck::made_now(ctx, &step_id, &step_scope, &instances, response).await?
    };

    // Check whether this evaluation runs in per-series mode:
    //   1. Server `*` wildcard disk fan-out (`#14430`)
    //   2. Metric / Infrastructure `seriesBreakdown` (`#14431`)
    //   3. Logs / Traces `groupBreakdown` or `resolvedByAttributes` (`#14431`)
    let per_series_handled = judge_step_per_series(
        &PerSeriesStepInput {
            ctx,
            step,
            step_id: &step_id,
            step_scope: &step_scope,
            check: &check,
            instances: &instances,
            response,
        },
        &mut PerSeriesStepOut {
            verdict: &mut verdict,
            summary: &mut summary,
        },
    )
    .await?;

    if !per_series_handled {
        // Whether the first criteria that was met changes no status, and one after it does: the
        // evaluation goes on for that one.
        let mut goes_on = false;
        for (place, criteria) in instances.iter().enumerate() {
            let judged_past_first = !verdict.met.is_empty();
            let passed_over = match &verdict.status_met {
                _ if !judged_past_first => None,
                _ if !goes_on => Some(CriteriaSkipCause::EarlierCriterionMatched),
                Some(_) => Some(CriteriaSkipCause::StatusAlreadySet),
                None if !changes_monitor_status(criteria) => {
                    Some(CriteriaSkipCause::ChangesNoStatus)
                }
                None => None,
            };
            if let Some(cause) = passed_over.or_else(|| why_left_out(criteria, ctx.monitor.now)) {
                summary.criteria_results.push(left_out(criteria, cause));
                continue;
            }

            let criteria_already_in_effect = ctx
                .criteria_in_effect
                .is_some_and(|cie| cie.is_in_effect(criteria));
            let mut judged = judge_criteria_async(
                ctx,
                &AsyncCriteriaEvalInput {
                    step_id: &step_id,
                    step_scope: &step_scope,
                    check: &check,
                    response,
                    criteria,
                    criteria_already_in_effect,
                },
            )
            .await?;

            // CriteriaRecovery: if trigger filters did NOT match, but this criteria is
            // currently in effect and has recoveryFilters, hold it until recoveryFilters match.
            if judged.finding.is_none()
                && crate::retry_hints::has_recovery_condition(criteria)
                && criteria_already_in_effect
            {
                let recovery_criteria = to_recovery_criteria(criteria);
                let mut recovery = judge_criteria_async(
                    ctx,
                    &AsyncCriteriaEvalInput {
                        step_id: &step_id,
                        step_scope: &step_scope,
                        check: &check,
                        response,
                        criteria: &recovery_criteria,
                        criteria_already_in_effect: false,
                    },
                )
                .await?;

                let recovered = &mut recovery.result;
                explain(ctx, &check, response, &recovery_criteria, recovered).await;
                judged.take_in_recovery(&recovery);
            }

            explain(ctx, &check, response, criteria, &mut judged.result).await;
            summary.push_event(judged_event(&judged.result, ctx.monitor.now));
            summary.criteria_results.push(judged.result);
            let criteria_id = stored_id(criteria.get("id")).unwrap_or_default();
            let Some(filters_met) = judged.finding else {
                if judged.is_undecided {
                    verdict.undecided_criteria_ids.push(criteria_id);
                }
                continue;
            };

            let context = request_context(ctx.monitor, step, response);
            let failure_cause = response.get("failureCause").and_then(Value::as_str);
            let met = MetCriteria {
                criteria_id,
                criteria: (*criteria).clone(),
                root_cause: render_root_cause(
                    criteria,
                    &filters_met,
                    context.as_ref(),
                    failure_cause,
                ),
            };
            if judged_past_first {
                verdict.status_met = Some(met);
                continue;
            }
            if changes_monitor_status(criteria) {
                verdict.status_met = Some(met.clone());
            } else {
                let is_on = |criteria: &&&Map<String, Value>| {
                    criteria.get("isEnabled") != Some(&Value::Bool(false))
                };
                let mut later = instances[place + 1..].iter().filter(is_on);
                goes_on = later.any(|criteria| changes_monitor_status(criteria));
            }
            verdict.first_met = Some(met.clone());
            verdict.met.push(met);
        }
        leave_open_what_was_not_read(ctx, response, &instances, &mut verdict);
    }

    check.keep_matches(ctx, &step_id).await;
    Ok((verdict, summary))
}
