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
/// JavaScript expressions via `ou-sandbox`, receiving-aware silence filters,
/// SNMP interface utilization anomaly baseline lookups, and all standard & extended checks.
pub(super) async fn judge_filter_instantaneous(
    ctx: &AsyncJudgeContext<'_>,
    step_scope: Option<&MonitorStepSeriesScope>,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> Result<Option<String>, NotJudged> {
    let check_on_str = text_of(filter, "checkOn");
    if check_on_str == check_on::JAVASCRIPT_EXPRESSION {
        let expr = filter
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return Ok(evaluate_javascript_expression(
            ctx.monitor.monitor_type,
            response,
            expr,
            ctx.keep_response_content,
        )
        .await);
    }

    // Strip evaluateOverTime flags so the instantaneous check runs cleanly.
    let stripped_owned;
    let effective_filter = if is_judged_over_time(filter) {
        let mut copy = filter.clone();
        copy.remove("evaluateOverTime");
        copy.remove("evaluateOverTimeOptions");
        stripped_owned = copy;
        &stripped_owned
    } else {
        filter
    };

    if ctx.monitor.monitor_type == monitor_type::SERVER
        && check_on_str == check_on::IS_ONLINE
        && response.get("isOnline").and_then(Value::as_bool).is_none()
    {
        let offline_minutes = if is_judged_over_time(filter) {
            filter
                .get("evaluateOverTimeOptions")
                .and_then(|v| v.get("timeValueInMinutes"))
                .and_then(|v| convert_to_number(Some(v)))
                .filter(|&m| m > 0.0)
                .unwrap_or(3.0)
        } else {
            3.0
        };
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
            ));
        }
        return Ok(compare_boolean(
            check_on_str,
            Some(&Value::Bool(false)),
            text_of(effective_filter, "filterType"),
        ));
    }

    if let Some(coverage) = ctx.receiving_coverage {
        if ctx.monitor.monitor_type == INCOMING_REQUEST
            && check_on_str == check_on::INCOMING_REQUEST
        {
            return judge_incoming_request_filter_with_coverage(
                response,
                effective_filter,
                ctx.monitor.now,
                Some(coverage),
            )
            .await;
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
            return Ok(finding);
        }
    }

    if ctx.monitor.monitor_type == monitor_type::NETWORK_DEVICE
        && check_on_str == extra_check_on::SNMP_INTERFACE_UTILIZATION
        && is_anomaly_filter_type(text_of(effective_filter, "filterType"))
        && response.get("snmpInterfaceBaselines").is_none()
        && response
            .pointer("/snmpResponse/interfaceBaselines")
            .is_none()
        && ctx.series_reader.is_some()
    {
        if let Some(enriched) =
            attach_snmp_interface_utilization_baselines(ctx, step_scope, response, effective_filter)
                .await
        {
            return judge_filter_with_in_effect(
                ctx.monitor,
                &enriched,
                effective_filter,
                criteria_already_in_effect,
            );
        }
    }

    judge_filter_with_in_effect(
        ctx.monitor,
        response,
        effective_filter,
        criteria_already_in_effect,
    )
}

/// Loads per-interface historical utilization baselines from `ctx.series_reader`
/// (`oneuptime.monitor.snmp.interface.utilization.percent`) for SNMP interface
/// utilization anomaly evaluation (`SnmpMonitorCriteria.ts:210-310`).
async fn attach_snmp_interface_utilization_baselines(
    ctx: &AsyncJudgeContext<'_>,
    step_scope: Option<&MonitorStepSeriesScope>,
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<Value> {
    let reader = ctx.series_reader?;
    let snmp = response.get("snmpResponse")?;
    let ifaces = snmp.get("interfaces").and_then(Value::as_array)?;
    let iface_scope = filter
        .get("snmpMonitorOptions")
        .and_then(|o| o.get("interfaceName"))
        .and_then(Value::as_str);
    let anom = extract_anomaly_options(filter);
    let window_days = anom
        .window_days
        .unwrap_or(14)
        .clamp(1, MAX_ANOMALY_WINDOW_DAYS);
    let min_samples = anom.min_samples.unwrap_or(5).max(1);
    let judged_day_start = ctx.monitor.now.date_naive().and_hms_opt(0, 0, 0)?.and_utc();
    let history_start = judged_day_start - ChronoDuration::days(window_days);
    let current_hour = iso_hour_of_week(ctx.monitor.now);

    let mut baselines = Map::new();
    for iface in ifaces {
        if !interface_matches_scope(iface, iface_scope) {
            continue;
        }
        let Some(observed) = iface.get("utilizationPercent").and_then(Value::as_f64) else {
            continue;
        };
        if !observed.is_finite() {
            continue;
        }
        let Some(name) = iface
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if baselines.contains_key(name) {
            continue;
        }
        let extra = vec![("interfaceName".to_string(), name.to_string())];
        let Ok(samples) = reader
            .read_window_samples(
                ctx.project_id,
                ctx.monitor_id,
                metric_names::SNMP_INTERFACE_UTILIZATION,
                history_start,
                judged_day_start,
                step_scope,
                &extra,
            )
            .await
        else {
            continue;
        };
        let mut same_hour_vals = Vec::new();
        let mut same_hour_weeks = HashSet::new();
        let mut all_vals = Vec::new();
        let mut all_weeks = HashSet::new();
        for s in samples {
            if !s.value.is_finite() || s.time >= judged_day_start {
                continue;
            }
            let wk = s.time.iso_week().week();
            all_vals.push(s.value);
            all_weeks.insert(wk);
            if iso_hour_of_week(s.time) == current_hour {
                same_hour_vals.push(s.value);
                same_hour_weeks.insert(wk);
            }
        }
        let baseline = if same_hour_vals.len() as u64 >= min_samples {
            build_baseline_from_samples(&same_hour_vals, same_hour_weeks.len() as u32, min_samples)
        } else if all_vals.len() as u64 >= min_samples {
            build_baseline_from_samples(&all_vals, all_weeks.len() as u32, min_samples)
        } else {
            continue;
        };
        baselines.insert(name.to_string(), metric_baseline_to_json(&baseline));
    }

    if baselines.is_empty() {
        return None;
    }
    let mut enriched = response.clone();
    if let Some(obj) = enriched.as_object_mut() {
        obj.insert(
            "snmpInterfaceBaselines".to_string(),
            Value::Object(baselines),
        );
    }
    Some(enriched)
}

/// Resolves entity-pinning ClickHouse metric attributes (`extra_attrs`) for over-time
/// series evaluation. Returns `None` for entity-scoped SNMP CheckOns when no specific
/// entity is pinned (wildcard `*`, missing, or ambiguous), refusing unscoped aggregation
/// across unrelated OIDs/interfaces/table cells (`MonitorMetricType.ts:175-260`).
fn resolve_over_time_extra_attrs(
    monitor_type_str: &str,
    check_on_str: &str,
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<Vec<(String, String)>> {
    if monitor_type_str == monitor_type::SERVER
        && check_on_str == extra_check_on::DISK_USAGE_PERCENT
    {
        let mut extra_attrs = Vec::new();
        if let Some(wanted) = filter
            .get("serverMonitorOptions")
            .and_then(|v| v.get("diskPath"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "*")
        {
            let disks = response
                .pointer("/basicInfrastructureMetrics/diskMetrics")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let resolved = find_disk_metric(disks, Some(wanted))
                .and_then(|d| d.get("diskPath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| to_agent_disk_path(Some(wanted)));
            extra_attrs.push(("diskPath".to_string(), resolved));
        }
        return Some(extra_attrs);
    }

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
        extra_check_on::SNMP_TABLE_VALUE => {
            let opts = filter.get("snmpMonitorOptions")?;
            let table_key = opts
                .get("tableKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*")?;
            let raw_col_oid = opts
                .get("tableColumnOid")
                .or_else(|| opts.get("columnOid"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*")?;
            let norm_col_oid = normalize_snmp_oid(raw_col_oid);
            if norm_col_oid.is_empty() {
                return None;
            }
            let explicit_row_index = opts
                .get("rowIndex")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*");
            let row_scope = opts
                .get("tableRow")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*");
            if explicit_row_index.is_none() && row_scope.is_none() {
                return None;
            }

            let snapshot = response
                .pointer("/snmpResponse/tables")
                .and_then(Value::as_array)
                .and_then(|tables| {
                    tables.iter().find(|t| {
                        t.get("key")
                            .and_then(Value::as_str)
                            .is_some_and(|k| k.trim().eq_ignore_ascii_case(table_key))
                    })
                });

            let resolved_table_key = snapshot
                .and_then(|s| s.get("key").and_then(Value::as_str).map(str::trim))
                .filter(|s| !s.is_empty())
                .unwrap_or(table_key)
                .to_string();

            let resolved_col_oid = snapshot
                .and_then(|s| s.get("columns").and_then(Value::as_array))
                .and_then(|cols| {
                    cols.iter().find_map(|c| {
                        let oid_str = c.get("oid").and_then(Value::as_str)?;
                        (normalize_snmp_oid(oid_str) == norm_col_oid).then(|| oid_str.to_string())
                    })
                })
                .unwrap_or(norm_col_oid);

            let resolved_row_index = if let Some(idx) = explicit_row_index {
                idx.to_string()
            } else {
                let scope = row_scope?;
                if scope.len() >= 6 && scope[..6].eq_ignore_ascii_case("index:") {
                    let stripped = scope[6..].trim();
                    if stripped.is_empty() {
                        return None;
                    }
                    stripped.to_string()
                } else {
                    let rows = snapshot.and_then(|s| s.get("rows").and_then(Value::as_array))?;
                    let matches: Vec<&Value> = rows
                        .iter()
                        .filter(|r| snmp_table_row_matches(r, Some(scope)))
                        .collect();
                    if matches.len() != 1 {
                        return None;
                    }
                    matches[0]
                        .get("index")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?
                        .to_string()
                }
            };

            Some(vec![
                ("tableKey".to_string(), resolved_table_key),
                ("columnOid".to_string(), resolved_col_oid),
                ("rowIndex".to_string(), resolved_row_index),
            ])
        }
        _ => Some(Vec::new()),
    }
}

pub(super) struct AsyncCriteriaEvalInput<'a> {
    pub(super) step_id: &'a str,
    pub(super) step_scope: &'a MonitorStepSeriesScope,
    pub(super) response: &'a Value,
    pub(super) criteria: &'a Map<String, Value>,
    pub(super) criteria_already_in_effect: bool,
}

struct AsyncFilterEvalInput<'a> {
    step_id: &'a str,
    step_scope: &'a MonitorStepSeriesScope,
    response: &'a Value,
    filter: &'a Map<String, Value>,
    criteria_already_in_effect: bool,
}

/// Evaluates one filter with full async support: JavaScript expressions (`ou-sandbox`),
/// ClickHouse `EvaluateOverTime` series windows, `CriteriaFilterMatchHistory`, and
/// instantaneous filters.
async fn judge_filter_async(
    ctx: &AsyncJudgeContext<'_>,
    input: &AsyncFilterEvalInput<'_>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<Option<String>, NotJudged> {
    let AsyncFilterEvalInput {
        step_id,
        step_scope,
        response,
        filter,
        criteria_already_in_effect,
    } = *input;
    let check_on_str = text_of(filter, "checkOn");
    let over_time = is_judged_over_time(filter);
    // Server `Is Online` and Database `Database Is Online` are exempted from
    // `evaluateOverTime` no-data suppression so an unreachable server or database
    // whose window is still filling still trips offline (`DatabaseMonitorCriteria.ts:69-87`).
    let is_online_exempt_from_no_data = (ctx.monitor.monitor_type == monitor_type::SERVER
        && check_on_str == check_on::IS_ONLINE)
        || (ctx.monitor.monitor_type == monitor_type::DATABASE
            && check_on_str == extra_check_on::DATABASE_IS_ONLINE);

    if over_time {
        if has_match_history(ctx.monitor.monitor_type, check_on_str) {
            let instant = judge_filter_instantaneous(
                ctx,
                Some(step_scope),
                response,
                filter,
                criteria_already_in_effect,
            )
            .await?;
            let matched = instant.is_some();
            let fkey = match_history_filter_key(step_id, filter);
            if seen_history_keys.insert(fkey.clone()) {
                match_history_checks.push((fkey.clone(), matched, ctx.monitor.now));
            }
            if let Some(reader) = ctx.series_reader {
                return Ok(judge_match_history_window(
                    reader,
                    ctx.project_id,
                    ctx.monitor_id,
                    ctx.probe_id,
                    &fkey,
                    filter,
                    matched,
                    ctx.monitoring_interval,
                    ctx.monitor.now,
                )
                .await);
            }
            // No ClickHouse series reader attached: return instant result only if no window configured, else None.
            return Ok(None);
        }

        if metric_name_for_filter(filter).is_some() {
            let is_dns_prev_check = check_on_str == extra_check_on::DNS_RECORD_VALUE
                && filter
                    .get("evaluateOverTimeOptions")
                    .and_then(|o| o.get("evaluateOverTimeType"))
                    .and_then(Value::as_str)
                    == Some("Previous Check");
            let current_dns_answer = if is_dns_prev_check {
                let answer = response.get("dnsResponse").and_then(dns_answer_fingerprint);
                if answer.is_none() {
                    // Current DNS check got no answer: skip Previous Check comparison.
                    return Ok(None);
                }
                answer
            } else {
                None
            };

            if let Some(extra_attrs) = resolve_over_time_extra_attrs(
                ctx.monitor.monitor_type,
                check_on_str,
                response,
                filter,
            ) {
                if let Some(reader) = ctx.series_reader {
                    match evaluate_over_time_filter_with_context(
                        reader,
                        &OverTimeFilterRequest {
                            project_id: ctx.project_id,
                            monitor_id: ctx.monitor_id,
                            filter,
                            monitoring_interval: ctx.monitoring_interval,
                            step_scope: Some(step_scope),
                            extra_attributes: &extra_attrs,
                            now: ctx.monitor.now,
                            eval_ctx: OverTimeEvalContext {
                                probe_id: ctx.probe_id,
                                current_dns_answer,
                            },
                        },
                    )
                    .await
                    {
                        OverTimeOutcome::Data(res) => return Ok(res),
                        OverTimeOutcome::NoData(no_data_res) => {
                            if is_online_exempt_from_no_data {
                                return judge_filter_instantaneous(
                                    ctx,
                                    Some(step_scope),
                                    response,
                                    filter,
                                    criteria_already_in_effect,
                                )
                                .await;
                            }
                            return Ok(no_data_res);
                        }
                        OverTimeOutcome::Error(err) => {
                            return Err(NotJudged(format!(
                                "Over-time series query failed for {check_on_str}: {err}"
                            )));
                        }
                    }
                }
                // No series reader attached: Server `Is Online` & Database `Database Is Online`
                // still judge the current check instead of suppressing via NoDataPolicy.
                if is_online_exempt_from_no_data {
                    return judge_filter_instantaneous(
                        ctx,
                        Some(step_scope),
                        response,
                        filter,
                        criteria_already_in_effect,
                    )
                    .await;
                }
                let opts = filter.get("evaluateOverTimeOptions");
                let policy = opts
                    .and_then(|o| o.get("onNoDataPolicy"))
                    .and_then(Value::as_str)
                    .unwrap_or("Ignore");
                let mins = convert_to_number(opts.and_then(|o| o.get("timeValueInMinutes")))
                    .map(|n| n.round() as i64)
                    .unwrap_or(0);
                if policy == "Trigger" {
                    return Ok(Some(format!(
                        "{check_on_str} has no data over the last {mins} minutes."
                    )));
                }
                if is_dns_prev_check && policy == "Treat As Zero" {
                    let ft = text_of(filter, "filterType");
                    if matches!(ft, filter_type::NOT_EQUAL_TO | "Changed") {
                        return Ok(Some(format!(
                            "The DNS answer has no previous check in the last {mins} minutes (Treat As Zero)."
                        )));
                    }
                }
                return Ok(None);
            }
        }
    }

    judge_filter_instantaneous(
        ctx,
        Some(step_scope),
        response,
        filter,
        criteria_already_in_effect,
    )
    .await
}

/// Evaluates all filters of `criteria` asynchronously, returning `(met_summary, criteria_result)`.
pub(super) async fn judge_criteria_async(
    ctx: &AsyncJudgeContext<'_>,
    input: &AsyncCriteriaEvalInput<'_>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<(Option<String>, MonitorEvaluationCriteriaResult), NotJudged> {
    let AsyncCriteriaEvalInput {
        step_id,
        step_scope,
        response,
        criteria,
        criteria_already_in_effect,
    } = *input;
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
    for filter in &filters {
        let finding = judge_filter_async(
            ctx,
            &AsyncFilterEvalInput {
                step_id,
                step_scope,
                response,
                filter,
                criteria_already_in_effect,
            },
            match_history_checks,
            seen_history_keys,
        )
        .await?;
        let is_met = finding.is_some();
        let msg = finding.clone().unwrap_or_default();
        if let Some(f) = finding {
            met_findings.push(f);
        }
        filter_results.push(MonitorEvaluationFilterResult {
            check_on: text_of(filter, "checkOn").to_string(),
            filter_type: text_of(filter, "filterType").to_string(),
            value: filter.get("value").cloned(),
            met: is_met,
            message: msg,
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
    Ok((summary_text, result))
}

/// Full asynchronous step evaluator supporting all monitor types, ClickHouse
/// over-time & match-history filters, `ou-sandbox` JS expressions,
/// `CriteriaActiveHours`, `CriteriaRecovery` holds, and `MonitorEvaluationSummary`.
pub async fn judge_step_async(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Result<(StepVerdict, MonitorEvaluationSummary), NotJudged> {
    judge_step_async_inner(ctx, step, response, true).await
}

/// Read-only asynchronous step evaluator used when re-evaluating peer probes' stored
/// `lastMonitoringLog` during multi-probe agreement (`MonitorResource.ts:4910-4922`):
/// evaluates JS expressions, over-time series, and recovery holds without writing
/// duplicate match-history rows.
pub(crate) async fn judge_step_async_read_only(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Result<(StepVerdict, MonitorEvaluationSummary), NotJudged> {
    judge_step_async_inner(ctx, step, response, false).await
}

async fn judge_step_async_inner(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
    record_match_history: bool,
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
    let mut match_history_checks: Vec<(String, bool, DateTime<Utc>)> = Vec::new();
    let mut seen_history_keys: HashSet<String> = HashSet::new();

    // Check whether this evaluation runs in per-series mode:
    //   1. Server `*` wildcard disk fan-out (`#14430`)
    //   2. Metric / Infrastructure `seriesBreakdown` (`#14431`)
    //   3. Logs / Traces `groupBreakdown` or `resolvedByAttributes` (`#14431`)
    let per_series_handled = judge_step_per_series(
        ctx,
        step,
        &step_id,
        &step_scope,
        &instances,
        response,
        &mut verdict,
        &mut summary,
        &mut match_history_checks,
        &mut seen_history_keys,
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
                // Still record match-history checks for unjudged enabled criteria so
                // recovery on later checks is never missed in ClickHouse!
                record_unjudged_match_history(
                    ctx,
                    &step_id,
                    response,
                    criteria,
                    &mut match_history_checks,
                    &mut seen_history_keys,
                )
                .await;
                continue;
            }

            let criteria_already_in_effect = ctx
                .criteria_in_effect
                .is_some_and(|cie| cie.is_in_effect(criteria));
            let (mut filters_met, mut crit_result) = judge_criteria_async(
                ctx,
                &AsyncCriteriaEvalInput {
                    step_id: &step_id,
                    step_scope: &step_scope,
                    response,
                    criteria,
                    criteria_already_in_effect,
                },
                &mut match_history_checks,
                &mut seen_history_keys,
            )
            .await?;

            // CriteriaRecovery: if trigger filters did NOT match, but this criteria is
            // currently in effect and has recoveryFilters, hold it until recoveryFilters match.
            if filters_met.is_none()
                && crate::retry_hints::has_recovery_condition(criteria)
                && criteria_already_in_effect
            {
                let recovery_criteria = to_recovery_criteria(criteria);
                let (rec_met, rec_result) = judge_criteria_async(
                    ctx,
                    &AsyncCriteriaEvalInput {
                        step_id: &step_id,
                        step_scope: &step_scope,
                        response,
                        criteria: &recovery_criteria,
                        criteria_already_in_effect: false,
                    },
                    &mut match_history_checks,
                    &mut seen_history_keys,
                )
                .await?;

                if rec_met.is_none() {
                    let (held_rc, held_msg) = describe_recovery_held(&rec_result);
                    crit_result.met = true;
                    crit_result.message = held_msg;
                    filters_met = Some(held_rc);
                } else {
                    crit_result.message = describe_recovered(&rec_result);
                }
            }

            summary.criteria_results.push(crit_result);

            let Some(filters_met) = filters_met else {
                continue;
            };

            let context = request_context(ctx.monitor, step, response);
            let failure_cause = response.get("failureCause").and_then(Value::as_str);
            let met = MetCriteria {
                criteria_id: stored_id(criteria.get("id")).unwrap_or_default(),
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

    // Best-effort match-history persistence after evaluation.
    if record_match_history && !match_history_checks.is_empty() {
        if let Some(reader) = ctx.series_reader {
            if let Err(err) = reader
                .record_match_history(
                    ctx.project_id,
                    ctx.monitor_id,
                    ctx.probe_id,
                    Some(&step_id),
                    &match_history_checks,
                )
                .await
            {
                tracing::debug!(error = %err, "failed to record criteria filter match history");
            }
        }
    }

    Ok((verdict, summary))
}

pub(super) async fn record_unjudged_match_history(
    ctx: &AsyncJudgeContext<'_>,
    step_id: &str,
    response: &Value,
    criteria: &Map<String, Value>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) {
    if ctx.series_reader.is_none() {
        return;
    }
    let filters = criteria
        .get("filters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object);
    for filter in filters {
        if is_judged_over_time(filter)
            && has_match_history(ctx.monitor.monitor_type, text_of(filter, "checkOn"))
        {
            let fkey = match_history_filter_key(step_id, filter);
            if seen_history_keys.insert(fkey.clone()) {
                let matched = judge_filter_instantaneous(ctx, None, response, filter, false)
                    .await
                    .ok()
                    .flatten()
                    .is_some();
                match_history_checks.push((fkey, matched, ctx.monitor.now));
            }
        }
    }
}
