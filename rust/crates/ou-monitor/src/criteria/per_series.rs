use super::*;

/// Maximum distinct series / disks / log groups judged in a single per-series evaluation.
pub(super) const MAX_PER_SERIES_EVALUATED: usize = 100;

pub(super) fn criteria_has_wildcard_disk(criteria: &Map<String, Value>) -> bool {
    let check_arr = |key: &str| {
        criteria
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .any(|f| {
                text_of(f, "checkOn") == extra_check_on::DISK_USAGE_PERCENT
                    && f.get("serverMonitorOptions")
                        .and_then(|v| v.get("diskPath"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*")
            })
    };
    check_arr("filters") || check_arr("recoveryFilters")
}

pub(super) fn narrow_wildcard_disk_criteria(
    criteria: &Map<String, Value>,
    disk_path: &str,
) -> Map<String, Value> {
    let mut copy = criteria.clone();
    for arr_key in ["filters", "recoveryFilters"] {
        if let Some(Value::Array(arr)) = copy.get_mut(arr_key) {
            for item in arr.iter_mut() {
                if let Some(fobj) = item.as_object_mut() {
                    if text_of(fobj, "checkOn") == extra_check_on::DISK_USAGE_PERCENT {
                        if let Some(Value::Object(opts)) = fobj.get_mut("serverMonitorOptions") {
                            if opts.get("diskPath").and_then(Value::as_str).map(str::trim)
                                == Some("*")
                            {
                                opts.insert(
                                    "diskPath".to_string(),
                                    Value::String(disk_path.to_string()),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    copy
}

pub(super) fn format_series_label_summary(labels: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = labels.keys().collect();
    keys.sort();
    let mut parts = Vec::with_capacity(keys.len());
    for k in keys {
        let display_k = k.strip_prefix("resource.").unwrap_or(k);
        let val = match labels.get(k) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        parts.push(format!("{display_k}={val}"));
    }
    parts.join(", ")
}

pub(super) fn labels_to_btree(labels: &Map<String, Value>) -> BTreeMap<String, String> {
    labels
        .iter()
        .map(|(k, v)| {
            let val = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            (k.clone(), val)
        })
        .collect()
}

pub(super) fn extract_unique_server_disks(response: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut disks = Vec::new();
    let Some(arr) = response
        .pointer("/basicInfrastructureMetrics/diskMetrics")
        .and_then(Value::as_array)
    else {
        return disks;
    };
    for disk in arr {
        if disks.len() >= MAX_PER_SERIES_EVALUATED {
            break;
        }
        let Some(path) = disk
            .get("diskPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if seen.insert(path.to_string()) {
            disks.push(path.to_string());
        }
    }
    disks
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NetworkDeviceWildcardKind {
    Interface,
    TableRow(String),
    Transceiver,
}

#[derive(Debug, Clone)]
pub(super) struct NetworkDeviceFanOutEntity {
    pub(super) kind: NetworkDeviceWildcardKind,
    pub(super) entity_name: String,
    pub(super) value_kind: &'static str,
    pub(super) heading: &'static str,
    pub(super) display_label: String,
    pub(super) labels: Map<String, Value>,
    pub(super) context: Option<Map<String, Value>>,
}

impl NetworkDeviceFanOutEntity {
    pub(super) fn matches_wildcard_kind(&self, wanted: &NetworkDeviceWildcardKind) -> bool {
        &self.kind == wanted
    }
}

pub(super) fn criteria_network_device_wildcard_kind(
    criteria: &Map<String, Value>,
) -> Option<NetworkDeviceWildcardKind> {
    for arr_key in ["filters", "recoveryFilters"] {
        let Some(filters) = criteria.get(arr_key).and_then(Value::as_array) else {
            continue;
        };
        for f in filters.iter().filter_map(Value::as_object) {
            let co = text_of(f, "checkOn");
            let opts = f.get("snmpMonitorOptions");
            match co {
                extra_check_on::SNMP_INTERFACE_IS_DOWN
                | extra_check_on::SNMP_INTERFACE_UTILIZATION
                | extra_check_on::SNMP_INTERFACE_ERRORS
                | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER => {
                    if opts
                        .and_then(|o| o.get("interfaceName"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*")
                    {
                        return Some(NetworkDeviceWildcardKind::Interface);
                    }
                }
                extra_check_on::SNMP_TABLE_VALUE | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
                    if opts
                        .and_then(|o| o.get("tableRow"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*")
                    {
                        if let Some(tkey) = opts
                            .and_then(|o| o.get("tableKey"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            return Some(NetworkDeviceWildcardKind::TableRow(tkey.to_string()));
                        }
                    }
                }
                extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
                | extra_check_on::SNMP_TRANSCEIVER_ALARM
                | extra_check_on::SNMP_TRANSCEIVER_WARNING
                | extra_check_on::SNMP_TRANSCEIVER_READING
                | extra_check_on::SNMP_TRANSCEIVER_RX_DROP
                    if opts
                        .and_then(|o| o.get("interfaceName"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*") =>
                {
                    return Some(NetworkDeviceWildcardKind::Transceiver);
                }
                _ => {}
            }
        }
    }
    None
}

pub(super) fn collect_network_device_fanout_entities(
    instances: &[&Map<String, Value>],
    response: &Value,
) -> Vec<NetworkDeviceFanOutEntity> {
    let mut want_interfaces = false;
    let mut want_transceivers = false;
    let mut want_tables: Vec<String> = Vec::new();
    for c in instances {
        if c.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        match criteria_network_device_wildcard_kind(c) {
            Some(NetworkDeviceWildcardKind::Interface) => want_interfaces = true,
            Some(NetworkDeviceWildcardKind::Transceiver) => want_transceivers = true,
            Some(NetworkDeviceWildcardKind::TableRow(tkey)) if !want_tables.contains(&tkey) => {
                want_tables.push(tkey);
            }
            Some(NetworkDeviceWildcardKind::TableRow(_)) | None => {}
        }
    }

    let mut entities: Vec<NetworkDeviceFanOutEntity> = Vec::new();
    let snmp = response.get("snmpResponse");

    if want_interfaces {
        let mut seen = HashSet::new();
        if let Some(ifaces) = snmp
            .and_then(|s| s.get("interfaces"))
            .and_then(Value::as_array)
        {
            for iface in ifaces {
                if entities.len() >= MAX_PER_SERIES_EVALUATED {
                    break;
                }
                let Some(name) = iface
                    .get("name")
                    .or_else(|| iface.get("interfaceName"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen.insert(name.to_ascii_lowercase()) {
                    continue;
                }
                let mut labels = Map::new();
                labels.insert("interfaceName".to_string(), Value::String(name.to_string()));
                let alias = iface
                    .get("alias")
                    .or_else(|| iface.get("interfaceAlias"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let context = alias.map(|a| {
                    let mut m = Map::new();
                    m.insert("interfaceAlias".to_string(), Value::String(a.to_string()));
                    m
                });
                let display_label = match alias {
                    Some(a) => format!("{name} ({a})"),
                    None => name.to_string(),
                };
                entities.push(NetworkDeviceFanOutEntity {
                    kind: NetworkDeviceWildcardKind::Interface,
                    entity_name: name.to_string(),
                    value_kind: "interface",
                    heading: "Interface",
                    display_label,
                    labels,
                    context,
                });
            }
        }
    }

    if want_transceivers {
        let mut seen = HashSet::new();
        if let Some(transceivers) = snmp
            .and_then(|s| s.get("transceivers"))
            .and_then(Value::as_array)
        {
            for tr in transceivers {
                if entities.len() >= MAX_PER_SERIES_EVALUATED {
                    break;
                }
                let Some(name) = tr
                    .get("interfaceName")
                    .or_else(|| tr.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen.insert(name.to_ascii_lowercase()) {
                    continue;
                }
                let mut labels = Map::new();
                labels.insert("interfaceName".to_string(), Value::String(name.to_string()));
                entities.push(NetworkDeviceFanOutEntity {
                    kind: NetworkDeviceWildcardKind::Transceiver,
                    entity_name: name.to_string(),
                    value_kind: "transceiver",
                    heading: "Transceiver",
                    display_label: name.to_string(),
                    labels,
                    context: None,
                });
            }
        }
    }

    for table_key in want_tables {
        let mut seen = HashSet::new();
        let snapshot: Option<&Value> = match snmp.and_then(|s| s.get("tables")) {
            Some(Value::Array(arr)) => arr.iter().find(|t| {
                t.get("key")
                    .and_then(Value::as_str)
                    .is_some_and(|k| k.trim().eq_ignore_ascii_case(&table_key))
            }),
            Some(Value::Object(map)) => map.get(&table_key),
            _ => None,
        };
        let Some(snapshot) = snapshot else {
            continue;
        };
        // A table this walk failed to read has no rows to fan out over (`PerEntityCriteriaFanOut.ts:483`).
        if snapshot
            .get("failureCause")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            continue;
        }
        let table_name = snapshot
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&table_key);
        let rows: Vec<&Value> = snapshot
            .get("rows")
            .and_then(Value::as_array)
            .map(|r| r.iter().collect())
            .unwrap_or_default();

        // Extract canonical `(label, index)` for every row so we can compute exact
        // `SnmpTableListUtil.getRowScope` disambiguation on duplicate labels.
        let extracted: Vec<(&str, &str)> = rows
            .iter()
            .filter_map(|row| {
                let row_label = row
                    .get("label")
                    .or_else(|| row.get("name"))
                    .or_else(|| row.get("key"))
                    .or_else(|| row.get("index"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let row_index = row
                    .get("index")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(row_label);
                Some((row_label, row_index))
            })
            .collect();

        for &(row_label, row_index) in &extracted {
            if entities.len() >= MAX_PER_SERIES_EVALUATED {
                break;
            }
            let label_lower = row_label.to_ascii_lowercase();
            let matching_rows = extracted
                .iter()
                .filter(|&&(cand_label, cand_index)| {
                    cand_label.eq_ignore_ascii_case(row_label)
                        || cand_index.eq_ignore_ascii_case(row_label)
                })
                .count();
            let row_scope = if matching_rows == 1 && !label_lower.starts_with("index:") {
                row_label.to_string()
            } else {
                format!("index:{row_index}")
            };
            if !seen.insert(row_scope.to_ascii_lowercase()) {
                continue;
            }
            let mut labels = Map::new();
            labels.insert(
                "snmpTable".to_string(),
                Value::String(table_name.to_string()),
            );
            labels.insert(
                "snmpTableRow".to_string(),
                Value::String(row_label.to_string()),
            );
            if row_label != row_index {
                labels.insert(
                    "snmpTableRowIndex".to_string(),
                    Value::String(row_index.to_string()),
                );
            }
            let display_label = if row_label != row_index {
                format!("{table_name}: {row_label} ({row_index})")
            } else {
                format!("{table_name}: {row_label}")
            };
            entities.push(NetworkDeviceFanOutEntity {
                kind: NetworkDeviceWildcardKind::TableRow(table_key.clone()),
                entity_name: row_scope,
                value_kind: "snmp_table_row",
                heading: "Table Row",
                display_label,
                labels,
                context: None,
            });
        }
    }

    entities
}

pub(super) fn narrow_network_device_wildcard_criteria(
    criteria: &Map<String, Value>,
    entity: &NetworkDeviceFanOutEntity,
) -> Map<String, Value> {
    let mut copy = criteria.clone();
    for arr_key in ["filters", "recoveryFilters"] {
        if let Some(Value::Array(arr)) = copy.get_mut(arr_key) {
            for item in arr.iter_mut() {
                let Some(fobj) = item.as_object_mut() else {
                    continue;
                };
                let co = text_of(fobj, "checkOn").to_string();
                let Some(Value::Object(opts)) = fobj.get_mut("snmpMonitorOptions") else {
                    continue;
                };
                match &entity.kind {
                    NetworkDeviceWildcardKind::Interface => {
                        if matches!(
                            co.as_str(),
                            extra_check_on::SNMP_INTERFACE_IS_DOWN
                                | extra_check_on::SNMP_INTERFACE_UTILIZATION
                                | extra_check_on::SNMP_INTERFACE_ERRORS
                                | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER
                        ) && opts
                            .get("interfaceName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            == Some("*")
                        {
                            opts.insert(
                                "interfaceName".to_string(),
                                Value::String(entity.entity_name.clone()),
                            );
                        }
                    }
                    NetworkDeviceWildcardKind::Transceiver => {
                        if matches!(
                            co.as_str(),
                            extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
                                | extra_check_on::SNMP_TRANSCEIVER_ALARM
                                | extra_check_on::SNMP_TRANSCEIVER_WARNING
                                | extra_check_on::SNMP_TRANSCEIVER_READING
                                | extra_check_on::SNMP_TRANSCEIVER_RX_DROP
                        ) && opts
                            .get("interfaceName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            == Some("*")
                        {
                            opts.insert(
                                "interfaceName".to_string(),
                                Value::String(entity.entity_name.clone()),
                            );
                        }
                    }
                    NetworkDeviceWildcardKind::TableRow(tkey) => {
                        if matches!(
                            co.as_str(),
                            extra_check_on::SNMP_TABLE_VALUE
                                | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY
                        ) && opts.get("tableRow").and_then(Value::as_str).map(str::trim)
                            == Some("*")
                            && opts
                                .get("tableKey")
                                .and_then(Value::as_str)
                                .is_some_and(|k| k.trim().eq_ignore_ascii_case(tkey))
                        {
                            opts.insert(
                                "tableRow".to_string(),
                                Value::String(entity.entity_name.clone()),
                            );
                        }
                    }
                }
            }
        }
    }
    copy
}

struct CriteriaRecoveryInput<'a> {
    step_id: &'a str,
    step_scope: &'a MonitorStepSeriesScope,
    response: &'a Value,
    eval_criteria: &'a Map<String, Value>,
    original_criteria: &'a Map<String, Value>,
    series_fingerprint: Option<&'a str>,
}

async fn judge_criteria_with_recovery(
    ctx: &AsyncJudgeContext<'_>,
    input: &CriteriaRecoveryInput<'_>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<(Option<String>, MonitorEvaluationCriteriaResult), NotJudged> {
    let criteria_already_in_effect = ctx.criteria_in_effect.is_some_and(|cie| {
        cie.is_in_effect_for_series(input.original_criteria, input.series_fingerprint)
    });
    let (mut filters_met, mut crit_result) = judge_criteria_async(
        ctx,
        &AsyncCriteriaEvalInput {
            step_id: input.step_id,
            step_scope: input.step_scope,
            response: input.response,
            criteria: input.eval_criteria,
            criteria_already_in_effect,
        },
        match_history_checks,
        seen_history_keys,
    )
    .await?;

    if filters_met.is_none()
        && crate::retry_hints::has_recovery_condition(input.original_criteria)
        && criteria_already_in_effect
    {
        let recovery_criteria = to_recovery_criteria(input.eval_criteria);
        let (rec_met, rec_result) = judge_criteria_async(
            ctx,
            &AsyncCriteriaEvalInput {
                step_id: input.step_id,
                step_scope: input.step_scope,
                response: input.response,
                criteria: &recovery_criteria,
                criteria_already_in_effect: false,
            },
            match_history_checks,
            seen_history_keys,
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

    Ok((filters_met, crit_result))
}

pub(super) fn record_per_series_hit(
    verdict: &mut StepVerdict,
    criteria: &Map<String, Value>,
    criteria_id: &str,
    fingerprint: String,
    labels: Map<String, Value>,
    context: Option<Map<String, Value>>,
    root_cause: String,
) {
    let met_entry = MetCriteria {
        criteria_id: criteria_id.to_string(),
        criteria: criteria.clone(),
        root_cause: root_cause.clone(),
    };
    if verdict.first_met.is_none() {
        verdict.first_met = Some(met_entry.clone());
    }
    if verdict.status_met.is_none() && changes_monitor_status(criteria) {
        verdict.status_met = Some(met_entry.clone());
    }
    if !verdict.met.iter().any(|m| m.criteria_id == criteria_id) {
        verdict.met.push(met_entry);
    }
    verdict.series_matches.push(PerSeriesMatch {
        criteria_id: criteria_id.to_string(),
        criteria: criteria.clone(),
        fingerprint,
        labels,
        context,
        root_cause,
    });
}

fn skipped_inactive_criteria_result(
    criteria: &Map<String, Value>,
) -> MonitorEvaluationCriteriaResult {
    MonitorEvaluationCriteriaResult {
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
    }
}

struct PerSeriesStepInput<'a> {
    ctx: &'a AsyncJudgeContext<'a>,
    step: &'a Map<String, Value>,
    step_id: &'a str,
    step_scope: &'a MonitorStepSeriesScope,
    instances: &'a [&'a Map<String, Value>],
    response: &'a Value,
}

struct PerSeriesStepOut<'a> {
    verdict: &'a mut StepVerdict,
    summary: &'a mut MonitorEvaluationSummary,
    match_history_checks: &'a mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &'a mut HashSet<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn judge_step_per_series(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    step_id: &str,
    step_scope: &MonitorStepSeriesScope,
    instances: &[&Map<String, Value>],
    response: &Value,
    verdict: &mut StepVerdict,
    summary: &mut MonitorEvaluationSummary,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<bool, NotJudged> {
    let input = PerSeriesStepInput {
        ctx,
        step,
        step_id,
        step_scope,
        instances,
        response,
    };
    let mut out = PerSeriesStepOut {
        verdict,
        summary,
        match_history_checks,
        seen_history_keys,
    };

    // Mode A: Server monitor with `*` wildcard disk path (`#14430`).
    if judge_step_server_wildcard_disks(&input, &mut out).await? {
        return Ok(true);
    }

    // Mode A2: Network Device `*` wildcard per-entity fan-out for interfaces, SNMP table rows,
    // and optical transceivers (`PerEntityCriteriaFanOut`, `#14433` Finding 4).
    if judge_step_network_device_wildcards(&input, &mut out).await? {
        return Ok(true);
    }

    // Mode B: Metric / Infrastructure `seriesBreakdown` (`#14431`).
    if judge_step_metric_series_breakdown(&input, &mut out).await? {
        return Ok(true);
    }

    // Mode C: Logs / Traces `groupBreakdown` or `resolvedByAttributes` (`#14431`).
    judge_step_logs_or_traces_group_breakdown(&input, &mut out).await
}

async fn judge_step_server_wildcard_disks(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<bool, NotJudged> {
    let PerSeriesStepInput {
        ctx,
        step,
        step_id,
        step_scope,
        instances,
        response,
    } = *input;
    let PerSeriesStepOut {
        verdict,
        summary,
        match_history_checks,
        seen_history_keys,
    } = out;
    if ctx.monitor.monitor_type != monitor_type::SERVER
        || response.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
        || !instances.iter().any(|c| {
            c.get("isEnabled") != Some(&Value::Bool(false))
                && is_criteria_active(c, ctx.monitor.now)
                && criteria_has_wildcard_disk(c)
        })
    {
        return Ok(false);
    }

    let disks = extract_unique_server_disks(response);
    if disks.is_empty() {
        return Ok(false);
    }

    verdict.per_series_mode = true;
    let mut series_rows: Vec<MonitorEvaluationSeriesRow> = disks
        .iter()
        .map(|dp| {
            let mut labels = Map::new();
            labels.insert("diskPath".to_string(), Value::String(dp.clone()));
            MonitorEvaluationSeriesRow {
                fingerprint: compute_series_fingerprint(&labels),
                labels: labels_to_btree(&labels),
                value_kind: "disk".to_string(),
                value: None,
                unit: Some("%".to_string()),
                metric_name: Some("Disk Usage (in %)".to_string()),
                met_criteria_ids: Vec::new(),
                is_keeping_status: None,
            }
        })
        .collect();

    for criteria in instances {
        if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if !is_criteria_active(criteria, ctx.monitor.now) {
            summary
                .criteria_results
                .push(skipped_inactive_criteria_result(criteria));
            continue;
        }
        let cid = stored_id(criteria.get("id")).unwrap_or_default();
        if !cid.is_empty() {
            verdict.evaluated_criteria_ids.push(cid.clone());
        }

        if criteria_has_wildcard_disk(criteria) {
            let mut any_disk_met = false;
            let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
            for (idx, disk_path) in disks.iter().enumerate() {
                let narrowed = narrow_wildcard_disk_criteria(criteria, disk_path);
                let mut labels = Map::new();
                labels.insert("diskPath".to_string(), Value::String(disk_path.clone()));
                let fp = compute_series_fingerprint(&labels);
                let (filters_met, crit_result) = judge_criteria_with_recovery(
                    ctx,
                    &CriteriaRecoveryInput {
                        step_id,
                        step_scope,
                        response,
                        eval_criteria: &narrowed,
                        original_criteria: criteria,
                        series_fingerprint: Some(&fp),
                    },
                    match_history_checks,
                    seen_history_keys,
                )
                .await?;
                if first_crit_result.is_none() || filters_met.is_some() {
                    first_crit_result = Some(crit_result);
                }
                if let Some(fm) = filters_met {
                    any_disk_met = true;
                    if let Some(row) = series_rows.get_mut(idx) {
                        row.met_criteria_ids.push(cid.clone());
                    }
                    let label_note = FeedMarkdown::template(
                        &["**Disk**: `", "`\n"],
                        &[MarkdownArg::Text(disk_path)],
                    )
                    .into_string();
                    let combined_fm = format!("{label_note}{fm}");
                    let context = request_context(ctx.monitor, step, response);
                    let failure_cause = response.get("failureCause").and_then(Value::as_str);
                    let rc =
                        render_root_cause(criteria, &combined_fm, context.as_ref(), failure_cause);
                    record_per_series_hit(verdict, criteria, &cid, fp, labels, None, rc);
                }
            }
            if let Some(mut cr) = first_crit_result {
                cr.met = any_disk_met;
                summary.criteria_results.push(cr);
            }
        } else {
            let (filters_met, crit_result) = judge_criteria_with_recovery(
                ctx,
                &CriteriaRecoveryInput {
                    step_id,
                    step_scope,
                    response,
                    eval_criteria: criteria,
                    original_criteria: criteria,
                    series_fingerprint: Some(WHOLE_MONITOR_FINGERPRINT),
                },
                match_history_checks,
                seen_history_keys,
            )
            .await?;
            summary.criteria_results.push(crit_result);
            if let Some(fm) = filters_met {
                let context = request_context(ctx.monitor, step, response);
                let failure_cause = response.get("failureCause").and_then(Value::as_str);
                let rc = render_root_cause(criteria, &fm, context.as_ref(), failure_cause);
                record_per_series_hit(
                    verdict,
                    criteria,
                    &cid,
                    WHOLE_MONITOR_FINGERPRINT.to_string(),
                    Map::new(),
                    None,
                    rc,
                );
            }
        }
    }
    summary.series_judged = Some(series_rows.len());
    summary.series = Some(MonitorEvaluationSeries {
        count: series_rows.len(),
        rows: series_rows,
    });
    Ok(true)
}

async fn judge_step_network_device_wildcards(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<bool, NotJudged> {
    let PerSeriesStepInput {
        ctx,
        step,
        step_id,
        step_scope,
        instances,
        response,
    } = *input;
    let PerSeriesStepOut {
        verdict,
        summary,
        match_history_checks,
        seen_history_keys,
    } = out;
    if ctx.monitor.monitor_type != monitor_type::NETWORK_DEVICE
        || !response.get("snmpTrapResponse").is_none_or(Value::is_null)
        || response.get("isStalePoll") == Some(&Value::Bool(true))
        || !instances.iter().any(|c| {
            c.get("isEnabled") != Some(&Value::Bool(false))
                && is_criteria_active(c, ctx.monitor.now)
                && criteria_network_device_wildcard_kind(c).is_some()
        })
    {
        return Ok(false);
    }

    let entities = collect_network_device_fanout_entities(instances, response);
    if entities.is_empty() {
        return Ok(false);
    }

    verdict.per_series_mode = true;
    let mut series_rows: Vec<MonitorEvaluationSeriesRow> = entities
        .iter()
        .map(|ent| MonitorEvaluationSeriesRow {
            fingerprint: compute_series_fingerprint(&ent.labels),
            labels: labels_to_btree(&ent.labels),
            value_kind: ent.value_kind.to_string(),
            value: None,
            unit: None,
            metric_name: Some(ent.display_label.clone()),
            met_criteria_ids: Vec::new(),
            is_keeping_status: None,
        })
        .collect();

    for criteria in instances {
        if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if !is_criteria_active(criteria, ctx.monitor.now) {
            summary
                .criteria_results
                .push(skipped_inactive_criteria_result(criteria));
            continue;
        }
        let cid = stored_id(criteria.get("id")).unwrap_or_default();
        if !cid.is_empty() {
            verdict.evaluated_criteria_ids.push(cid.clone());
        }

        if let Some(kind) = criteria_network_device_wildcard_kind(criteria) {
            let mut any_ent_met = false;
            let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
            for (idx, ent) in entities.iter().enumerate() {
                if !ent.matches_wildcard_kind(&kind) {
                    continue;
                }
                let narrowed = narrow_network_device_wildcard_criteria(criteria, ent);
                let fp = compute_series_fingerprint(&ent.labels);
                let (filters_met, crit_result) = judge_criteria_with_recovery(
                    ctx,
                    &CriteriaRecoveryInput {
                        step_id,
                        step_scope,
                        response,
                        eval_criteria: &narrowed,
                        original_criteria: criteria,
                        series_fingerprint: Some(&fp),
                    },
                    match_history_checks,
                    seen_history_keys,
                )
                .await?;
                if first_crit_result.is_none() || filters_met.is_some() {
                    first_crit_result = Some(crit_result);
                }
                if let Some(fm) = filters_met {
                    any_ent_met = true;
                    if let Some(row) = series_rows.get_mut(idx) {
                        row.met_criteria_ids.push(cid.clone());
                    }
                    let label_note = FeedMarkdown::template(
                        &["**", "**: `", "`\n"],
                        &[
                            MarkdownArg::Text(ent.heading),
                            MarkdownArg::Text(&ent.display_label),
                        ],
                    )
                    .into_string();
                    let combined_fm = format!("{label_note}{fm}");
                    let context = request_context(ctx.monitor, step, response);
                    let failure_cause = response.get("failureCause").and_then(Value::as_str);
                    let rc =
                        render_root_cause(criteria, &combined_fm, context.as_ref(), failure_cause);
                    record_per_series_hit(
                        verdict,
                        criteria,
                        &cid,
                        fp,
                        ent.labels.clone(),
                        ent.context.clone(),
                        rc,
                    );
                }
            }
            if let Some(mut cr) = first_crit_result {
                cr.met = any_ent_met;
                summary.criteria_results.push(cr);
            }
        } else {
            let (filters_met, crit_result) = judge_criteria_with_recovery(
                ctx,
                &CriteriaRecoveryInput {
                    step_id,
                    step_scope,
                    response,
                    eval_criteria: criteria,
                    original_criteria: criteria,
                    series_fingerprint: Some(WHOLE_MONITOR_FINGERPRINT),
                },
                match_history_checks,
                seen_history_keys,
            )
            .await?;
            summary.criteria_results.push(crit_result);
            if let Some(fm) = filters_met {
                let context = request_context(ctx.monitor, step, response);
                let failure_cause = response.get("failureCause").and_then(Value::as_str);
                let rc = render_root_cause(criteria, &fm, context.as_ref(), failure_cause);
                record_per_series_hit(
                    verdict,
                    criteria,
                    &cid,
                    WHOLE_MONITOR_FINGERPRINT.to_string(),
                    Map::new(),
                    None,
                    rc,
                );
            }
        }
    }
    summary.series_judged = Some(series_rows.len());
    summary.series = Some(MonitorEvaluationSeries {
        count: series_rows.len(),
        rows: series_rows,
    });
    Ok(true)
}

/// What the views of a metric response that its series are judged by share: all of it but the
/// data points of the others, of which only how often they report and how far they reach counts.
fn shared_metric_view(response: &Value) -> Map<String, Value> {
    let mut view: Map<String, Value> = response
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "metricResult" | "metricResultArrivals" | "seriesBreakdown"
            )
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    view.insert(
        EVERY_SERIES_TIMES.to_string(),
        json!(every_series_times(response)),
    );
    view
}

/// The response as one of its series sees it: its own data points, when they arrived and what is
/// normal for it.
fn metric_series_view(
    shared: &Map<String, Value>,
    series: &Value,
    labels: &Map<String, Value>,
) -> Value {
    let mut view = shared.clone();
    let mut own = |key: &str, value: Option<&Value>| {
        if let Some(value) = value {
            view.insert(key.to_string(), value.clone());
        }
    };
    let results = series
        .get("aggregatedResults")
        .or_else(|| series.get("metricResult"));
    own("metricResult", results);
    own("metricResultArrivals", series.get("arrivals"));
    own("metricBaseline", series.get("metricBaseline"));
    own(
        "metricBaselinesByAlias",
        series.get("metricBaselinesByAlias"),
    );
    view.insert("seriesLabels".to_string(), Value::Object(labels.clone()));
    Value::Object(view)
}

async fn judge_step_metric_series_breakdown(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<bool, NotJudged> {
    let PerSeriesStepInput {
        ctx,
        step,
        step_id,
        step_scope,
        instances,
        response,
    } = *input;
    let PerSeriesStepOut {
        verdict,
        summary,
        match_history_checks,
        seen_history_keys,
    } = out;
    if !is_metric_backed_monitor_type(ctx.monitor.monitor_type) {
        return Ok(false);
    }
    let Some(series_arr) = response
        .get("seriesBreakdown")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return Ok(false);
    };

    verdict.per_series_mode = true;
    let shared_view = shared_metric_view(response);
    let capped = &series_arr[..series_arr.len().min(MAX_PER_SERIES_EVALUATED)];
    let mut series_rows: Vec<MonitorEvaluationSeriesRow> = Vec::with_capacity(capped.len());
    type SeriesPayloadEntry = (
        String,
        Map<String, Value>,
        Option<Map<String, Value>>,
        Value,
    );
    let mut series_payloads: Vec<SeriesPayloadEntry> = Vec::with_capacity(capped.len());

    for item in capped {
        let labels = item
            .get("labels")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let fp = item
            .get("fingerprint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| compute_series_fingerprint(&labels));
        let context = item.get("context").and_then(Value::as_object).cloned();
        let view = metric_series_view(&shared_view, item, &labels);

        let first_val = item
            .get("aggregatedResults")
            .or_else(|| item.get("metricResult"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|r| r.get("data"))
            .and_then(Value::as_array)
            .and_then(|d| d.last())
            .and_then(|pt| pt.get("value"))
            .and_then(Value::as_f64);

        series_rows.push(MonitorEvaluationSeriesRow {
            fingerprint: fp.clone(),
            labels: labels_to_btree(&labels),
            value_kind: "metric".to_string(),
            value: first_val,
            unit: None,
            metric_name: None,
            met_criteria_ids: Vec::new(),
            is_keeping_status: None,
        });
        series_payloads.push((fp, labels, context, view));
    }

    for criteria in instances {
        if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if !is_criteria_active(criteria, ctx.monitor.now) {
            summary
                .criteria_results
                .push(skipped_inactive_criteria_result(criteria));
            continue;
        }
        let cid = stored_id(criteria.get("id")).unwrap_or_default();
        if !cid.is_empty() {
            verdict.evaluated_criteria_ids.push(cid.clone());
        }

        let mut any_series_met = false;
        let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
        for (idx, (fp, labels, context, view)) in series_payloads.iter().enumerate() {
            let (filters_met, crit_result) = judge_criteria_with_recovery(
                ctx,
                &CriteriaRecoveryInput {
                    step_id,
                    step_scope,
                    response: view,
                    eval_criteria: criteria,
                    original_criteria: criteria,
                    series_fingerprint: Some(fp),
                },
                match_history_checks,
                seen_history_keys,
            )
            .await?;
            if first_crit_result.is_none() || filters_met.is_some() {
                first_crit_result = Some(crit_result);
            }
            if let Some(fm) = filters_met {
                any_series_met = true;
                if let Some(row) = series_rows.get_mut(idx) {
                    row.met_criteria_ids.push(cid.clone());
                }
                let label_summary = format_series_label_summary(labels);
                let combined_fm = if label_summary.is_empty() {
                    fm
                } else {
                    let prefix = FeedMarkdown::template(
                        &["**Series**: `", "`\n"],
                        &[MarkdownArg::Text(&label_summary)],
                    )
                    .into_string();
                    format!("{prefix}{fm}")
                };
                let req_ctx = request_context(ctx.monitor, step, view);
                let failure_cause = view.get("failureCause").and_then(Value::as_str);
                let rc = render_root_cause(criteria, &combined_fm, req_ctx.as_ref(), failure_cause);
                record_per_series_hit(
                    verdict,
                    criteria,
                    &cid,
                    fp.clone(),
                    labels.clone(),
                    context.clone(),
                    rc,
                );
            }
        }
        if let Some(mut cr) = first_crit_result {
            cr.met = any_series_met;
            summary.criteria_results.push(cr);
        }
    }

    summary.series_judged = Some(series_rows.len());
    summary.series = Some(MonitorEvaluationSeries {
        count: series_rows.len(),
        rows: series_rows,
    });
    Ok(true)
}

async fn judge_step_logs_or_traces_group_breakdown(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<bool, NotJudged> {
    let PerSeriesStepInput {
        ctx,
        step,
        step_id,
        step_scope,
        instances,
        response,
    } = *input;
    let PerSeriesStepOut {
        verdict,
        summary,
        match_history_checks,
        seen_history_keys,
    } = out;
    let mtype = ctx.monitor.monitor_type;
    if !matches!(mtype, monitor_type::LOGS | monitor_type::TRACES)
        || (response.get("groupBreakdown").is_none()
            && response.get("hasResolvedByAttributes") != Some(&Value::Bool(true)))
    {
        return Ok(false);
    }

    verdict.per_series_mode = true;
    if response.get("hasResolvedByAttributes") == Some(&Value::Bool(true)) {
        let mut resolved_fps: Vec<String> = Vec::new();
        if let Some(arr) = response.get("resolvedGroups").and_then(Value::as_array) {
            for item in arr {
                let labels = item
                    .get("labels")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let fp = item
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| compute_series_fingerprint(&labels));
                if !resolved_fps.contains(&fp) {
                    resolved_fps.push(fp);
                }
            }
        }
        verdict.explicit_resolved_fingerprints = Some(resolved_fps);
    }

    let groups_slice = response
        .get("groupBreakdown")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let capped = &groups_slice[..groups_slice.len().min(MAX_PER_SERIES_EVALUATED)];
    let count_field = if mtype == monitor_type::LOGS {
        "logCount"
    } else {
        "spanCount"
    };

    let mut series_rows: Vec<MonitorEvaluationSeriesRow> = Vec::with_capacity(capped.len());
    type GroupPayloadEntry = (
        String,
        Map<String, Value>,
        Option<Map<String, Value>>,
        Value,
    );
    let mut group_payloads: Vec<GroupPayloadEntry> = Vec::with_capacity(capped.len());

    for item in capped {
        let labels = item
            .get("labels")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let fp = item
            .get("fingerprint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| compute_series_fingerprint(&labels));
        let context = item.get("context").and_then(Value::as_object).cloned();
        let count_val = item.get("count").and_then(Value::as_f64).unwrap_or(0.0);

        let mut view = response.clone();
        if let Some(obj) = view.as_object_mut() {
            obj.insert(count_field.to_string(), serde_json::json!(count_val));
            if let Some(b) = item.get("countBaseline") {
                obj.insert("countBaseline".to_string(), b.clone());
            }
            obj.insert("seriesLabels".to_string(), Value::Object(labels.clone()));
            if let Some(ref c) = context {
                obj.insert("groupContext".to_string(), Value::Object(c.clone()));
            }
        }

        series_rows.push(MonitorEvaluationSeriesRow {
            fingerprint: fp.clone(),
            labels: labels_to_btree(&labels),
            value_kind: if mtype == monitor_type::LOGS {
                "log_group".to_string()
            } else {
                "span_group".to_string()
            },
            value: Some(count_val),
            unit: None,
            metric_name: None,
            met_criteria_ids: Vec::new(),
            is_keeping_status: None,
        });
        group_payloads.push((fp, labels, context, view));
    }

    for criteria in instances {
        if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if !is_criteria_active(criteria, ctx.monitor.now) {
            summary
                .criteria_results
                .push(skipped_inactive_criteria_result(criteria));
            continue;
        }
        let cid = stored_id(criteria.get("id")).unwrap_or_default();
        if !cid.is_empty() {
            verdict.evaluated_criteria_ids.push(cid.clone());
        }

        let mut any_group_met = false;
        let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
        for (idx, (fp, labels, context, view)) in group_payloads.iter().enumerate() {
            let (filters_met, crit_result) = judge_criteria_with_recovery(
                ctx,
                &CriteriaRecoveryInput {
                    step_id,
                    step_scope,
                    response: view,
                    eval_criteria: criteria,
                    original_criteria: criteria,
                    series_fingerprint: Some(fp),
                },
                match_history_checks,
                seen_history_keys,
            )
            .await?;
            if first_crit_result.is_none() || filters_met.is_some() {
                first_crit_result = Some(crit_result);
            }
            if let Some(fm) = filters_met {
                any_group_met = true;
                if let Some(row) = series_rows.get_mut(idx) {
                    row.met_criteria_ids.push(cid.clone());
                }
                let label_summary = format_series_label_summary(labels);
                let combined_fm = if label_summary.is_empty() {
                    fm
                } else {
                    let prefix = FeedMarkdown::template(
                        &["**Group**: `", "`\n"],
                        &[MarkdownArg::Text(&label_summary)],
                    )
                    .into_string();
                    format!("{prefix}{fm}")
                };
                let req_ctx = request_context(ctx.monitor, step, view);
                let failure_cause = view.get("failureCause").and_then(Value::as_str);
                let rc = render_root_cause(criteria, &combined_fm, req_ctx.as_ref(), failure_cause);
                record_per_series_hit(
                    verdict,
                    criteria,
                    &cid,
                    fp.clone(),
                    labels.clone(),
                    context.clone(),
                    rc,
                );
            }
        }
        if let Some(mut cr) = first_crit_result {
            cr.met = any_group_met;
            summary.criteria_results.push(cr);
        }
    }

    summary.series_judged = Some(series_rows.len());
    summary.series = Some(MonitorEvaluationSeries {
        count: series_rows.len(),
        rows: series_rows,
    });
    Ok(true)
}
