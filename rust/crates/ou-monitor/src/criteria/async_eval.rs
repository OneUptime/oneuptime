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
            CheckJudgement::from,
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
        // A window says how long the server may be silent, too.
        let offline_minutes = Some(filter)
            .filter(|filter| is_judged_over_time(filter))
            .map(|filter| FilterWindow::of_filter(filter, ctx.monitor.monitor_type).minutes)
            .filter(|minutes| *minutes > 0.0)
            .unwrap_or(3.0);
        if let Some(received_at) = date_at(response.get("requestReceivedAt")) {
            let checked_at = date_at(response.get("timeNow")).unwrap_or(ctx.monitor.now);
            let silence = ReceivingSilence::measure(
                ctx.receiving_coverage,
                received_at,
                checked_at,
                offline_minutes,
            )
            .await;
            let is_online = (silence.receiving_minutes as f64) < offline_minutes;
            return Ok(compare_boolean(
                check_on_str,
                Some(&Value::Bool(is_online)),
                text_of(effective_filter, "filterType"),
            )
            .into());
        }
        return Ok(compare_boolean(
            check_on_str,
            Some(&Value::Bool(false)),
            text_of(effective_filter, "filterType"),
        )
        .into());
    }

    if let Some(coverage) = ctx.receiving_coverage {
        if ctx.monitor.monitor_type == INCOMING_REQUEST
            && check_on_str == check_on::INCOMING_REQUEST
        {
            let finding = judge_incoming_request_filter_with_coverage(
                response,
                effective_filter,
                ctx.monitor.now,
                Some(coverage),
            )
            .await?;
            return Ok(finding.into());
        }
        if ctx.monitor.monitor_type == monitor_type::INCOMING_EMAIL
            && check_on_str == extra_check_on::EMAIL_RECEIVED_AT
        {
            let received_at = date_at(response.get("emailReceivedAt"));
            let checked_at = date_at(response.get("checkedAt")).unwrap_or(ctx.monitor.now);
            let ft = text_of(effective_filter, "filterType");
            let finding = match (
                heartbeat_minutes(effective_filter.get("value")),
                received_at,
            ) {
                (Some(minutes), Some(received_at)) => {
                    let silence =
                        ReceivingSilence::measure(Some(coverage), received_at, checked_at, minutes)
                            .await;
                    let last_received = ReceivingSilence::describe(&silence, "received", "emails");
                    let window = js_number(minutes);
                    let receiving = silence.receiving_minutes as f64;
                    match ft {
                        filter_type::RECEIVED_IN_MINUTES if receiving <= minutes => Some(format!(
                            "Incoming email received in {window} minutes. {last_received}"
                        )),
                        filter_type::NOT_RECEIVED_IN_MINUTES if receiving > minutes => {
                            Some(format!(
                                "Incoming email not received in {window} minutes. {last_received}"
                            ))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            return Ok(finding.into());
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
        self.result.met = true;
        self.result.message = message;
    }
}

/// Judges every filter of a criteria.
pub(super) async fn judge_criteria_async(
    ctx: &AsyncJudgeContext<'_>,
    input: &AsyncCriteriaEvalInput<'_>,
) -> Result<JudgedCriteria, NotJudged> {
    let criteria = input.criteria;
    let filters: Vec<&Map<String, Value>> = criteria
        .get("filters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    let filter_condition = match text_of(criteria, "filterCondition") {
        "Any" => "Any".to_string(),
        _ => "All".to_string(),
    };

    let mut filter_results = Vec::with_capacity(filters.len());
    let mut met_findings: Vec<String> = Vec::new();
    let mut unread_count = 0;
    for filter in &filters {
        let judgement = judge_filter_async(ctx, input, filter).await?;
        unread_count += usize::from(judgement.is_unread);
        if judgement.is_met {
            met_findings.push(judgement.message.clone());
        }
        filter_results.push(MonitorEvaluationFilterResult {
            check_on: text_of(filter, "checkOn").to_string(),
            filter_type: text_of(filter, "filterType").to_string(),
            value: filter.get("value").cloned(),
            met: judgement.is_met,
            message: judgement.message,
        });
    }

    let summary_text = if filter_condition == "Any" {
        met_findings
            .first()
            .map(|finding| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(finding)]))
            .map(MarkdownText::into_string)
    } else if filters.is_empty() || met_findings.len() < filters.len() {
        None
    } else {
        let items: Vec<MarkdownText> = met_findings
            .iter()
            .map(|finding| FeedMarkdown::template(&["\n- ", ""], &[MarkdownArg::Text(finding)]))
            .collect();
        let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&args, "");
        Some(
            FeedMarkdown::template(&["All filters met.", ""], &[MarkdownArg::Markdown(&joined)])
                .into_string(),
        )
    };

    // With "Any", one more filter that is met is enough; with "All", every other one has to be.
    let is_undecided = summary_text.is_none()
        && unread_count > 0
        && (filter_condition == "Any" || met_findings.len() + unread_count == filters.len());
    let result = MonitorEvaluationCriteriaResult {
        criteria_id: stored_id(criteria.get("id")),
        criteria_name: criteria
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        filter_condition,
        met: summary_text.is_some(),
        message: summary_text.clone().unwrap_or_default(),
        filters: filter_results,
    };
    Ok(JudgedCriteria {
        finding: summary_text,
        result,
        is_undecided,
        has_recovered: false,
    })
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

    let instances: Vec<&Map<String, Value>> = step
        .get("monitorCriteria")
        .and_then(|criteria| criteria.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|instance| instance.get("value").and_then(Value::as_object))
        .collect();

    let mut verdict = StepVerdict::default();
    let mut summary = MonitorEvaluationSummary::new(ctx.monitor.now);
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
        for criteria in &instances {
            if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
                continue;
            }
            if !is_criteria_active(criteria, ctx.monitor.now) {
                summary
                    .criteria_results
                    .push(MonitorEvaluationCriteriaResult {
                        criteria_id: stored_id(criteria.get("id")),
                        criteria_name: criteria
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        filter_condition: match text_of(criteria, "filterCondition") {
                            "Any" => "Any".to_string(),
                            _ => "All".to_string(),
                        },
                        met: false,
                        message: "Skipped: outside configured active hours.".to_string(),
                        filters: Vec::new(),
                    });
                continue;
            }

            let judged_past_first = !verdict.met.is_empty();
            if judged_past_first
                && (verdict.status_met.is_some() || !changes_monitor_status(criteria))
            {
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
                let recovery = judge_criteria_async(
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

                judged.take_in_recovery(&recovery);
            }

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
            }
            verdict.first_met = Some(met.clone());
            verdict.met.push(met);
        }
    }

    check.keep_matches(ctx, &step_id).await;
    Ok((verdict, summary))
}
