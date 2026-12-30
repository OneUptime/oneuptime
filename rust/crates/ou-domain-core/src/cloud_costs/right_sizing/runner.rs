use super::*;

// ---------------------------------------------------------------------------------------------
// Candidate selection, grouping, ClickHouse reads, and Postgres writer
// ---------------------------------------------------------------------------------------------

/// A `CloudResource` row loaded for right-sizing.
#[derive(Debug, Clone)]
pub struct ResourceRow {
    /// Row ID.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Provider (`aws`, `azure`, `gcp`).
    pub provider: String,
    /// Catalog resource type.
    pub resource_type: String,
    /// `cloudProperties` JSON.
    pub cloud_properties: Option<Value>,
    /// `telemetryAttributes` JSON.
    pub telemetry_attributes: Option<Value>,
    /// Provider resource ID (ARN, ARM ID, GCP full name).
    pub provider_resource_id: String,
    /// Cloud account / subscription / project ID.
    pub cloud_account_id: String,
    /// Cloud region.
    pub cloud_region: String,
    /// Whether archived.
    pub is_archived: bool,
}

/// Candidate resource eligible for right-sizing (`CloudRightSizingCandidate`).
#[derive(Debug, Clone)]
pub struct Candidate {
    /// `CloudResource` row ID.
    pub id: Uuid,
    /// Trimmed name.
    pub name: String,
    /// Provider.
    pub provider: &'static str,
    /// Catalog resource type.
    pub resource_type: &'static str,
    /// Right-sizing profile.
    pub profile: RightSizingProfile,
    /// Current size string.
    pub size: String,
    /// Cloud account / subscription / project ID.
    pub account_id: String,
    /// Cloud region.
    pub region: String,
    /// Provider resource ID.
    pub provider_resource_id: String,
    /// Non-empty string telemetry attributes.
    pub telemetry_attributes: BTreeMap<String, String>,
    /// VM facts for linking to a `Host` row.
    pub vm: VmFacts,
}

/// Candidates sharing a type and attribute key schema (`CloudRightSizingReadGroup`).
#[derive(Debug, Clone)]
pub struct ReadGroup {
    /// Profile shared by all candidates in the group.
    pub profile: RightSizingProfile,
    /// Sorted attribute keys identifying each candidate.
    pub keys: Vec<String>,
    /// Attributes shared identically by every candidate in the group.
    pub filter: BTreeMap<String, String>,
    /// Candidates in this group.
    pub candidates: Vec<Candidate>,
}

/// One right-sizing recommendation row (`CloudRightSizingRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct RightSizingRecord {
    /// Resource row ID.
    pub cloud_resource_id: Uuid,
    /// Account ID in its cloud.
    pub account_id: String,
    /// `"oneuptime-rightsize:<cloudResourceId>"`.
    pub recommendation_id: String,
    /// Cloud region.
    pub region: String,
    /// Provider resource ID.
    pub resource_id: String,
    /// Human-readable resource type matching cloud recommenders.
    pub resource_type: &'static str,
    /// Resource display name.
    pub resource_name: String,
    /// Current size.
    pub current_configuration: String,
    /// Recommended smaller size.
    pub recommended_configuration: String,
    /// Estimated monthly savings.
    pub monthly_savings: f64,
    /// Estimated monthly cost (if known).
    pub monthly_cost: Option<f64>,
    /// Currency code.
    pub currency: String,
    /// Structured evidence JSON.
    pub evidence: Value,
}

/// Summary of one right-sizing pass (`CloudRightSizingWriteResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RightSizingWriteResult {
    /// Resources judged (had enough history).
    pub judged: usize,
    /// Of those judged, sized on linked host memory.
    pub sized_on_host_memory: usize,
    /// Over-provisioned recommendations created or updated.
    pub kept: usize,
    /// Stale or orphaned right-sizing rows deleted.
    pub removed: usize,
    /// Resources that something could not be read for: their rows stay as they were.
    pub unread: usize,
    /// The last resource sized by a run that stopped before the end: the next one goes on
    /// behind it.
    pub stopped_after: Option<Uuid>,
}

pub(super) fn read_attributes(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(map) = value.and_then(Value::as_object) else {
        return out;
    };
    for (key, entry) in map {
        if let Some(text) = entry.as_str() {
            if !key.is_empty() && !js::trim(text).is_empty() {
                out.insert(key.clone(), text.to_string());
            }
        }
    }
    out
}

/// `CloudRightSizingWriter.selectCandidates`: selects the active, known-size, non-burstable
/// resources not already covered by a cloud recommender.
pub fn select_candidates(
    resources: &[ResourceRow],
    covered_by_recommender: &HashSet<Uuid>,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for resource in resources {
        if resource.is_archived || covered_by_recommender.contains(&resource.id) {
            continue;
        }
        let Some(profile) = get_right_sizing_profile(&resource.provider, &resource.resource_type)
        else {
            continue;
        };
        let Some(size) = read_cloud_resource_size(&profile, resource.cloud_properties.as_ref())
        else {
            continue;
        };
        let steps = get_cloud_size_steps(profile.ladder, Some(&size));
        let telemetry_attributes = read_attributes(resource.telemetry_attributes.as_ref());
        if !steps.is_known || steps.is_burstable || telemetry_attributes.is_empty() {
            continue;
        }
        let vm = VmFacts {
            id: resource.id.to_string(),
            provider: resource.provider.clone(),
            resource_type: resource.resource_type.clone(),
            account_id: resource.cloud_account_id.clone(),
            region: resource.cloud_region.clone(),
            provider_resource_id: resource.provider_resource_id.clone(),
            telemetry_attributes: resource.telemetry_attributes.clone(),
            properties: resource.cloud_properties.clone(),
            is_archived: resource.is_archived,
        };
        candidates.push(Candidate {
            id: resource.id,
            name: js::trim(&resource.name).to_string(),
            provider: profile.provider,
            resource_type: profile.resource_type,
            profile,
            size,
            account_id: js::trim(&resource.cloud_account_id).to_string(),
            region: js::trim(&resource.cloud_region).to_string(),
            provider_resource_id: js::trim(&resource.provider_resource_id).to_string(),
            telemetry_attributes,
            vm,
        });
    }
    candidates
}

/// `CloudRightSizingWriter.groupForReads`: groups candidates by `(provider, type, sorted keys)`
/// and extracts attributes shared by every member of each group as its filter.
pub fn group_for_reads(candidates: Vec<Candidate>) -> Vec<ReadGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, ReadGroup> = HashMap::new();
    for candidate in candidates {
        let keys: Vec<String> = candidate.telemetry_attributes.keys().cloned().collect();
        let group_key = json!([candidate.provider, candidate.resource_type, &keys]).to_string();
        if !groups.contains_key(&group_key) {
            order.push(group_key.clone());
            groups.insert(
                group_key.clone(),
                ReadGroup {
                    profile: candidate.profile.clone(),
                    keys,
                    filter: BTreeMap::new(),
                    candidates: Vec::new(),
                },
            );
        }
        if let Some(group) = groups.get_mut(&group_key) {
            group.candidates.push(candidate);
        }
    }

    let mut result = Vec::with_capacity(order.len());
    for group_key in order {
        let Some(mut group) = groups.remove(&group_key) else {
            continue;
        };
        for key in &group.keys {
            let values: BTreeSet<&str> = group
                .candidates
                .iter()
                .map(|c| c.telemetry_attributes.get(key).map_or("", String::as_str))
                .collect();
            if values.len() == 1 {
                if let Some(only) = values.into_iter().next() {
                    group.filter.insert(key.clone(), only.to_string());
                }
            }
        }
        result.push(group);
    }
    result
}

/// The attribute that tells the group's members apart best, with their values of it. A read that
/// asks for these alone answers for every member, however many others report the same metrics.
/// `None` when no attribute tells them apart.
pub(super) fn members_filter(group: &ReadGroup) -> Option<(&str, Vec<String>)> {
    group
        .keys
        .iter()
        .filter(|key| !group.filter.contains_key(*key))
        .map(|key| {
            let values: BTreeSet<&String> = group
                .candidates
                .iter()
                .filter_map(|candidate| candidate.telemetry_attributes.get(key))
                .collect();
            (key.as_str(), values)
        })
        .max_by_key(|(_, values)| values.len())
        .map(|(key, values)| (key, values.into_iter().cloned().collect()))
}

/// One aggregated group row returned by [`query_window_by_attributes`].
#[derive(Debug, Clone)]
pub struct WindowGroupRow {
    /// Earliest reading timestamp in the window (Unix ms).
    pub first_time_ms: i64,
    /// Aggregated values in the exact order requested.
    pub values: Vec<Option<f64>>,
    /// Grouped attribute values in the exact order of `group_by_keys`.
    pub group_values: Vec<String>,
}

/// Inputs to [`build_window_statement`].
#[derive(Debug)]
pub struct WindowQuery<'a> {
    /// Owning project.
    pub project_id: Uuid,
    /// Metric names to scan.
    pub names: &'a [String],
    /// Aggregations to compute in one scan.
    pub aggregations: &'a [AggregationType],
    /// Exact `attributes[k] = v` filters.
    pub filter: &'a BTreeMap<String, String>,
    /// Optional `attributes[k] IN (...)` filter.
    pub in_filter: Option<(&'a str, &'a [String])>,
    /// Attribute keys to group by.
    pub group_by_keys: &'a [String],
    /// Window start (inclusive).
    pub start: DateTime<Utc>,
    /// Window end (inclusive).
    pub end: DateTime<Utc>,
}

/// Parameterized ClickHouse statement matching Node's `MetricService.aggregateWindowByAttributes`:
/// computes all requested aggregations over `[start, end]` in a single scan of `MetricItemV3`,
/// excluding expired rows and stale markers (`isNotNull(value) OR isNotNull(count)`).
pub fn build_window_statement(query: &WindowQuery<'_>) -> Statement {
    let needs_p95 = query.aggregations.contains(&AggregationType::P95);

    let mut statement = Statement::from_sql("SELECT ");
    for (index, agg) in query.aggregations.iter().enumerate() {
        let expr = match agg {
            AggregationType::P95 => {
                "quantileExactWeightedArray(0.95)(arrayMap(__pcl_pair -> __pcl_pair.1, __pcl_pairs_0), arrayMap(__pcl_pair -> toUInt64(greatest(0, round(__pcl_pair.2))), __pcl_pairs_0))".to_string()
            }
            other => distribution_aware_aggregation_expression(*other, "value"),
        };
        statement.push_sql(&format!("{expr} AS __window_value_{index}, "));
    }
    statement.push_sql("toUnixTimestamp64Milli(min(time)) AS firstTimeMs");
    for index in 0..query.group_by_keys.len() {
        statement.push_sql(&format!(", __attr_grp_{index}"));
    }
    statement.push_sql(" FROM (SELECT time, value, sum, count, min, max");
    if needs_p95 {
        statement.push_sql(&format!(
            ", {} AS __pcl_pairs_0",
            percentile_sample_fanout_expression(0.95)
        ));
    }
    for (index, key) in query.group_by_keys.iter().enumerate() {
        statement.push_sql(", attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql(&format!("] AS __attr_grp_{index}"));
    }
    statement.push_sql(&format!(" FROM {METRIC_TABLE} WHERE projectId = "));
    statement.push_text_param(&query.project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND name IN ");
    statement.push_text_in_list(query.names, false);
    statement.push_sql(" AND time >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(query.start),
    );
    statement.push_sql(" AND time <= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(query.end),
    );
    statement.push_sql(&format!(
        " AND retentionDate >= now() AND {METRIC_ROW_HAS_RECORDED_VALUE_SQL}"
    ));
    for (key, value) in query.filter {
        statement.push_sql(" AND attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("] = ");
        statement.push_text_param(value, ParamOptions::plain());
    }
    if let Some((key, values)) = query.in_filter {
        statement.push_sql(" AND attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("] IN ");
        statement.push_text_in_list(values, false);
    }
    statement.push_sql(") GROUP BY ");
    for index in 0..query.group_by_keys.len() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_sql(&format!("__attr_grp_{index}"));
    }
    statement.push_sql(&format!(" ORDER BY min(time) DESC LIMIT {LIMIT_MAX}"));
    statement
}

pub(super) fn read_ch_f64(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

pub(super) fn read_ch_i64(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|v| v.is_finite()).map(|v| v as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok().or_else(|| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(|v| v as i64)
        }),
        _ => None,
    }
}

pub(super) async fn query_window_by_attributes(
    clickhouse: &ClickHouseClient,
    statement: &Statement,
    agg_count: usize,
    group_key_count: usize,
) -> Result<Vec<WindowGroupRow>, ou_db_ch::ClickHouseError> {
    let settings = QuerySettings {
        max_execution_time_secs: Some(45),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(statement, &settings)
        .await?;
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(first_time_ms) = read_ch_i64(row.get("firstTimeMs")) else {
            continue;
        };
        let values = (0..agg_count)
            .map(|i| read_ch_f64(row.get(format!("__window_value_{i}"))))
            .collect();
        let group_values = (0..group_key_count)
            .map(|i| {
                row.get(format!("__attr_grp_{i}"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_default()
            })
            .collect();
        parsed.push(WindowGroupRow {
            first_time_ms,
            values,
            group_values,
        });
    }
    Ok(parsed)
}

pub(super) fn candidate_attr_key(keys: &[String], attrs: &BTreeMap<String, String>) -> Vec<String> {
    keys.iter()
        .map(|k| attrs.get(k).cloned().unwrap_or_default())
        .collect()
}

/// Converts grouped ClickHouse CPU and memory rows into per-candidate [`UsageObservation`]s.
pub fn to_observations(
    group: &ReadGroup,
    cpu_rows: &[WindowGroupRow],
    memory_rows: &[WindowGroupRow],
    end: DateTime<Utc>,
) -> HashMap<Uuid, UsageObservation> {
    let mut by_attrs: HashMap<Vec<String>, Uuid> = HashMap::with_capacity(group.candidates.len());
    for candidate in &group.candidates {
        by_attrs.insert(
            candidate_attr_key(&group.keys, &candidate.telemetry_attributes),
            candidate.id,
        );
    }

    let mut cpu_matched: HashMap<Uuid, &WindowGroupRow> = HashMap::new();
    for row in cpu_rows {
        if let Some(&id) = by_attrs.get(&row.group_values) {
            cpu_matched.entry(id).or_insert(row);
        }
    }
    let mut mem_matched: HashMap<Uuid, &WindowGroupRow> = HashMap::new();
    for row in memory_rows {
        if let Some(&id) = by_attrs.get(&row.group_values) {
            mem_matched.entry(id).or_insert(row);
        }
    }

    let cpu_scale = group.profile.cpu.to_percent;
    let memory_scale = group
        .profile
        .memory
        .as_ref()
        .map_or(1.0, |metric| metric.to_percent);
    let end_ms = end.timestamp_millis() as f64;
    let mut observations = HashMap::new();

    for candidate in &group.candidates {
        let Some(cpu_row) = cpu_matched.get(&candidate.id) else {
            continue;
        };
        let cpu_p95 = cpu_row.values.first().copied().flatten();
        let cpu_max = cpu_row.values.get(1).copied().flatten();
        let cpu_count = cpu_row.values.get(2).copied().flatten();
        let mem_row = mem_matched.get(&candidate.id);
        let mem_peak = mem_row.and_then(|r| r.values.first().copied().flatten());
        let mem_count = mem_row.and_then(|r| r.values.get(1).copied().flatten());

        let observed_hours = ((end_ms - (cpu_row.first_time_ms as f64)) / HOUR_MS).max(0.0);
        let samples = cpu_count.map_or(0, |c| js::round(c).max(0.0) as u64);

        let mut observation = UsageObservation {
            cpu_p95_percent: cpu_p95.map(|v| v * cpu_scale),
            cpu_max_percent: cpu_max.map(|v| v * cpu_scale),
            memory_peak_percent: mem_peak.map(|v| v * memory_scale),
            samples,
            observed_hours,
            memory_samples: None,
            memory_source: None,
            memory_host: None,
        };
        if mem_peak.is_some() {
            observation.memory_source = Some(MemorySource::Cloud);
            observation.memory_samples =
                Some(mem_count.map_or(0, |c| js::round(c).max(0.0) as u64));
        }
        observations.insert(candidate.id, observation);
    }

    observations
}

/// The CPU and memory readings of a page of resources.
#[derive(Debug, Default)]
pub(super) struct PageReadings {
    /// What was read, by resource. A resource without readings is not in it.
    pub(super) observations: HashMap<Uuid, UsageObservation>,
    /// The resources whose readings could not be read, which says nothing about them.
    pub(super) unread: HashSet<Uuid>,
}

pub(super) async fn read_observations(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    candidates: &[Candidate],
    now: DateTime<Utc>,
) -> PageReadings {
    let start = now - ChronoDuration::days(CLOUD_RIGHT_SIZING_WINDOW_DAYS);
    let mut readings = PageReadings::default();
    for group in group_for_reads(candidates.to_vec()) {
        if group.keys.len() > CLOUD_RIGHT_SIZING_MAX_GROUP_KEYS {
            continue;
        }
        let members = members_filter(&group);
        let in_filter = members
            .as_ref()
            .map(|(key, values)| (*key, values.as_slice()));
        let cpu_aggs = [
            AggregationType::P95,
            AggregationType::Max,
            AggregationType::Count,
        ];
        let cpu_stmt = build_window_statement(&WindowQuery {
            project_id,
            names: &group.profile.cpu.names,
            aggregations: &cpu_aggs,
            filter: &group.filter,
            in_filter,
            group_by_keys: &group.keys,
            start,
            end: now,
        });
        let cpu_rows = match query_window_by_attributes(
            clickhouse,
            &cpu_stmt,
            cpu_aggs.len(),
            group.keys.len(),
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::error!(
                    resource_type = group.profile.resource_type,
                    "Cloud right-sizing: the readings of {} could not be read: {error}",
                    group.profile.resource_type
                );
                readings
                    .unread
                    .extend(group.candidates.iter().map(|c| c.id));
                continue;
            }
        };
        if cpu_rows.is_empty() {
            continue;
        }

        let is_vm = is_host_vm_profile(&group.profile);
        let memory_rows = if let Some(memory) = &group.profile.memory {
            let mem_aggs: &[AggregationType] = if is_vm {
                &[AggregationType::Max, AggregationType::Count]
            } else {
                &[AggregationType::Max]
            };
            let mem_stmt = build_window_statement(&WindowQuery {
                project_id,
                names: &memory.names,
                aggregations: mem_aggs,
                filter: &group.filter,
                in_filter,
                group_by_keys: &group.keys,
                start,
                end: now,
            });
            match query_window_by_attributes(
                clickhouse,
                &mem_stmt,
                mem_aggs.len(),
                group.keys.len(),
            )
            .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::error!(
                        resource_type = group.profile.resource_type,
                        "Cloud right-sizing: the readings of {} could not be read: {error}",
                        group.profile.resource_type
                    );
                    readings
                        .unread
                        .extend(group.candidates.iter().map(|c| c.id));
                    continue;
                }
            }
        } else {
            Vec::new()
        };

        readings
            .observations
            .extend(to_observations(&group, &cpu_rows, &memory_rows, now));
    }
    readings
}

/// Converts grouped host-memory ClickHouse rows into per-host [`MemoryReading`]s.
pub fn to_host_memory_readings(
    hosts: &[LinkedHost],
    rows: &[WindowGroupRow],
    end: DateTime<Utc>,
) -> HashMap<String, MemoryReading> {
    let mut by_name: HashMap<String, &WindowGroupRow> = HashMap::new();
    for row in rows {
        if let Some(name) = row.group_values.first() {
            let key = js::trim(name).to_lowercase();
            if !key.is_empty() {
                by_name.entry(key).or_insert(row);
            }
        }
    }
    let end_ms = end.timestamp_millis() as f64;
    let mut readings = HashMap::new();
    for host in hosts {
        let key = js::trim(&host.host_identifier).to_lowercase();
        if key.is_empty() {
            continue;
        }
        let Some(row) = by_name.get(&key) else {
            continue;
        };
        let Some(peak) = row.values.first().copied().flatten() else {
            continue;
        };
        let samples = row
            .values
            .get(1)
            .copied()
            .flatten()
            .map_or(0, |c| js::round(c).max(0.0) as u64);
        let observed_hours = ((end_ms - (row.first_time_ms as f64)) / HOUR_MS).max(0.0);
        let name = if host.name.is_empty() {
            host.host_identifier.clone()
        } else {
            host.name.clone()
        };
        readings.insert(
            host.id.clone(),
            MemoryReading {
                source: MemorySource::Host,
                peak_percent: Some((peak * CLOUD_HOST_MEMORY_TO_PERCENT).max(0.0)),
                samples,
                observed_hours,
                host: Some(MemoryHost {
                    id: host.id.clone(),
                    name,
                }),
            },
        );
    }
    readings
}

/// The memory of the hosts that the virtual machines among `candidates` are, by machine. `None`
/// when it could not be read: a machine is not sized as if it had no host then.
pub(super) async fn read_host_memory(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    candidates: &[&Candidate],
    now: DateTime<Utc>,
) -> Option<HashMap<Uuid, MemoryReading>> {
    let vms: Vec<VmFacts> = candidates
        .iter()
        .filter(|c| is_host_vm_profile(&c.profile))
        .map(|c| c.vm.clone())
        .collect();
    if vms.is_empty() {
        return Some(HashMap::new());
    }
    let hosts_by_vm = match linked_hosts_of_vms(pool, project_id, &vms).await {
        Ok(map) => map,
        Err(error) => {
            tracing::error!(
                "Cloud right-sizing: the memory of the hosts the VMs are could not be read: {error}"
            );
            return None;
        }
    };
    if hosts_by_vm.is_empty() {
        return Some(HashMap::new());
    }

    let start = now - ChronoDuration::days(CLOUD_RIGHT_SIZING_WINDOW_DAYS);
    let linked: Vec<LinkedHost> = hosts_by_vm.values().cloned().collect();
    let mut readings_by_host_id: HashMap<String, MemoryReading> = HashMap::new();
    let names = vec![CLOUD_HOST_MEMORY_METRIC.to_string()];
    let mut filter = BTreeMap::new();
    filter.insert(
        CLOUD_HOST_MEMORY_STATE_ATTRIBUTE.to_string(),
        CLOUD_HOST_MEMORY_STATE_USED.to_string(),
    );
    let group_keys = vec![CLOUD_HOST_NAME_ATTRIBUTE.to_string()];
    let aggs = [AggregationType::Max, AggregationType::Count];

    for batch in linked.chunks(CLOUD_RIGHT_SIZING_HOSTS_PER_READ) {
        let host_names: Vec<String> = batch.iter().map(|h| h.host_identifier.clone()).collect();
        let stmt = build_window_statement(&WindowQuery {
            project_id,
            names: &names,
            aggregations: &aggs,
            filter: &filter,
            in_filter: Some((CLOUD_HOST_NAME_ATTRIBUTE, &host_names)),
            group_by_keys: &group_keys,
            start,
            end: now,
        });
        match query_window_by_attributes(clickhouse, &stmt, aggs.len(), group_keys.len()).await {
            Ok(rows) if !rows.is_empty() => {
                readings_by_host_id.extend(to_host_memory_readings(batch, &rows, now));
            }
            Ok(_) => {}
            Err(error) => {
                tracing::error!(
                    "Cloud right-sizing: the memory of the hosts the VMs are could not be read: {error}"
                );
                return None;
            }
        }
    }

    let mut result = HashMap::new();
    for (vm_id_str, host) in hosts_by_vm {
        if let (Ok(vm_id), Some(reading)) = (
            Uuid::parse_str(&vm_id_str),
            readings_by_host_id.get(&host.id),
        ) {
            result.insert(vm_id, reading.clone());
        }
    }
    Some(result)
}

/// `CloudRightSizingWriter.buildDailyCostsStatement`: parameterized ClickHouse query for each
/// candidate's total billed cost and billed day count over `[start, end)`.
pub fn build_daily_costs_statement(
    project_id: Uuid,
    resource_keys: &[String],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT resourceId AS resourceKey, currency AS currencyCode, sum(cost) AS total, uniqExact(toDate(day, 'UTC')) AS days FROM {COST_TABLE} WHERE projectId = "
    ));
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND resourceId IN ");
    statement.push_text_in_list(resource_keys, false);
    statement.push_sql(" AND day >= ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    statement.push_sql(" AND day < ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    statement.push_sql(" GROUP BY resourceKey, currencyCode");
    statement
}

/// `CloudRightSizingWriter.readDailyCostRows`: keeps the currency with the highest total spend
/// per resource key.
pub fn read_daily_cost_rows(rows: &[Value]) -> HashMap<String, ResourceDailyCost> {
    let mut costs: HashMap<String, (f64, ResourceDailyCost)> = HashMap::new();
    for row in rows {
        let key = row
            .get("resourceKey")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(total) = read_ch_f64(row.get("total")) else {
            continue;
        };
        let days = read_ch_f64(row.get("days"))
            .map(|d| js::round(d) as i64)
            .unwrap_or(0);
        if key.is_empty() || total <= 0.0 || days <= 0 {
            continue;
        }
        let currency = row
            .get("currencyCode")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .unwrap_or(CLOUD_COST_DEFAULT_CURRENCY)
            .to_string();
        let amount = total / (days as f64);
        let capped_days = days.min(CLOUD_RIGHT_SIZING_COST_DAYS);
        let replace = costs
            .get(&key)
            .is_none_or(|(prev_total, _)| *prev_total < total);
        if replace {
            costs.insert(
                key,
                (
                    total,
                    ResourceDailyCost {
                        amount,
                        currency,
                        days: capped_days,
                    },
                ),
            );
        }
    }
    costs.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

/// What the resources of `candidates` cost a day, by their key in the bill. `None` when it could
/// not be read, which is not the same as a resource without a cost of its own.
pub(super) async fn read_daily_costs(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    candidates: &[&Candidate],
    now: DateTime<Utc>,
) -> Option<HashMap<String, ResourceDailyCost>> {
    let mut keys: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for candidate in candidates {
        let key = resource_key(candidate.provider, &candidate.provider_resource_id);
        if !key.is_empty() && seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return Some(HashMap::new());
    }
    let end_day = add_days(now.date_naive(), 1);
    let start_day = add_days(end_day, -CLOUD_RIGHT_SIZING_COST_DAYS);
    let start = start_day.and_hms_opt(0, 0, 0)?.and_utc();
    let end = end_day.and_hms_opt(0, 0, 0)?.and_utc();
    let stmt = build_daily_costs_statement(project_id, &keys, start, end);
    let settings = QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    match clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => Some(read_daily_cost_rows(&rows)),
        Err(error) => {
            tracing::error!(
                "Cloud right-sizing: what the resources cost could not be read: {error}"
            );
            None
        }
    }
}

/// `CloudRightSizingWriter.toRecord`: turns an over-provisioned sizing with a target size into
/// the recommendation row to persist; `None` for any other verdict.
pub fn to_record(candidate: &Candidate, sizing: &RightSizing) -> Option<RightSizingRecord> {
    if sizing.verdict != RightSizingVerdict::Overprovisioned || !has_right_sizing_change(sizing) {
        return None;
    }
    Some(RightSizingRecord {
        cloud_resource_id: candidate.id,
        account_id: candidate.account_id.clone(),
        recommendation_id: right_sizing_recommendation_id(candidate.id),
        region: candidate.region.clone(),
        resource_id: candidate.provider_resource_id.clone(),
        resource_type: candidate.profile.saving_resource_type,
        resource_name: candidate.name.clone(),
        current_configuration: sizing.current_size.clone().unwrap_or_default(),
        recommended_configuration: sizing.recommended_size.clone().unwrap_or_default(),
        monthly_savings: sizing.monthly_savings,
        monthly_cost: sizing.monthly_cost,
        currency: sizing
            .currency
            .clone()
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| CLOUD_COST_DEFAULT_CURRENCY.to_string()),
        evidence: to_right_sizing_evidence(sizing),
    })
}

/// A right-sizing row that is kept already.
#[derive(Debug, Clone)]
pub(super) struct KeptRow {
    pub(super) id: Uuid,
    /// The size its resource had when it was written.
    pub(super) size: String,
}

/// The resources of the connection `$2` that have a type of `$3`, behind the one `$4`.
const SIZED_RESOURCES: &str = r#""projectId" = $1 AND "cloudConnectionId" = $2
                 AND "cloudResourceKind" = 'resource' AND "cloudResourceType" = ANY($3)
                 AND "deletedAt" IS NULL AND ($4::uuid IS NULL OR "_id" > $4)"#;

pub(super) async fn keep_records(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    account_rows: &HashMap<String, Uuid>,
    records: &[RightSizingRecord],
    existing: &HashMap<String, KeptRow>,
    now: DateTime<Utc>,
) -> usize {
    let mut kept = 0;
    for record in records {
        let Some(&cloud_account_id) =
            account_rows.get(&js::trim(&record.account_id).to_lowercase())
        else {
            continue;
        };
        let region = js::slice(&record.region, COLUMN_SHORT_TEXT);
        let resource_id = js::slice(&record.resource_id, COLUMN_LONG_TEXT);
        let resource_type = js::slice(record.resource_type, COLUMN_SHORT_TEXT);
        let resource_name = js::slice(&record.resource_name, COLUMN_SHORT_TEXT);
        let current_config = js::slice(&record.current_configuration, COLUMN_LONG_TEXT);
        let recommended_config = js::slice(&record.recommended_configuration, COLUMN_LONG_TEXT);
        let currency = js::slice(&record.currency, COLUMN_SHORT_TEXT);
        let rec_id = js::slice(&record.recommendation_id, COLUMN_LONG_TEXT);

        let written = match existing.get(&record.recommendation_id).map(|row| row.id) {
            Some(existing_id) => sqlx::query(
                r#"UPDATE "CloudCostRecommendation"
                   SET "cloudAccountId" = $2, "cloudResourceId" = $3, "region" = $4,
                       "resourceId" = $5, "resourceType" = $6, "resourceName" = $7,
                       "kind" = $8, "action" = $9, "currentConfiguration" = $10,
                       "recommendedConfiguration" = $11,
                       "monthlySavings" = $12::float8::numeric,
                       "monthlyCost" = COALESCE($13::float8::numeric, "monthlyCost"),
                       "currency" = $14, "effort" = $15, "source" = $16,
                       "evidence" = $17, "lastSeenAt" = $18,
                       "version" = "version" + 1, "updatedAt" = $18
                   WHERE "_id" = $1"#,
            )
            .bind(existing_id)
            .bind(cloud_account_id)
            .bind(record.cloud_resource_id)
            .bind(region)
            .bind(resource_id)
            .bind(resource_type)
            .bind(resource_name)
            .bind(SavingKind::Rightsize.as_str())
            .bind(CLOUD_RIGHT_SIZING_ACTION)
            .bind(current_config)
            .bind(recommended_config)
            .bind(record.monthly_savings)
            .bind(record.monthly_cost)
            .bind(currency)
            .bind(CLOUD_RIGHT_SIZING_EFFORT)
            .bind(SAVINGS_SOURCE_ONEUPTIME)
            .bind(&record.evidence)
            .bind(now)
            .execute(pool)
            .await
            .map(|_| ()),
            None => sqlx::query(
                r#"INSERT INTO "CloudCostRecommendation"
                     ("_id", "createdAt", "updatedAt", "version", "projectId", "provider",
                      "recommendationId", "cloudAccountId", "cloudResourceId", "region",
                      "resourceId", "resourceType", "resourceName", "kind", "action",
                      "currentConfiguration", "recommendedConfiguration", "monthlySavings",
                      "monthlyCost", "currency", "effort", "source", "evidence", "lastSeenAt",
                      "createdByActorType")
                   VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                           $15, $16::float8::numeric, $17::float8::numeric, $18, $19, $20, $21,
                           $2, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(project_id)
            .bind(provider)
            .bind(rec_id)
            .bind(cloud_account_id)
            .bind(record.cloud_resource_id)
            .bind(region)
            .bind(resource_id)
            .bind(resource_type)
            .bind(resource_name)
            .bind(SavingKind::Rightsize.as_str())
            .bind(CLOUD_RIGHT_SIZING_ACTION)
            .bind(current_config)
            .bind(recommended_config)
            .bind(record.monthly_savings)
            .bind(record.monthly_cost)
            .bind(currency)
            .bind(CLOUD_RIGHT_SIZING_EFFORT)
            .bind(SAVINGS_SOURCE_ONEUPTIME)
            .bind(&record.evidence)
            .execute(pool)
            .await
            .map(|_| ()),
        };
        match written {
            Ok(()) => kept += 1,
            Err(error) => {
                tracing::error!("Cloud right-sizing: a right-sizing could not be kept: {error}");
            }
        }
    }
    kept
}

/// OneUptime's own right-sizing of one connection's resources (`CloudRightSizingWriter.run`).
#[derive(Debug, Clone, Copy)]
pub struct RightSizingRun<'a> {
    /// Where the resources and the recommendations are.
    pub pool: &'a PgPool,
    /// Where the readings are: without it nothing is sized.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// The project of the connection.
    pub project_id: Uuid,
    /// The connection whose resources are sized.
    pub connection_id: Uuid,
    /// Its cloud: `aws`, `azure` or `gcp`.
    pub provider: &'a str,
    /// The rows of the project's accounts of this cloud, by id in it.
    pub account_rows: &'a HashMap<String, Uuid>,
    /// The time the readings are looked back from.
    pub now: DateTime<Utc>,
    /// How many resources are read, judged and kept at a time.
    pub resources_per_page: usize,
    /// The last resource sized by the run before, when that one stopped before the end.
    pub after: Option<Uuid>,
    /// No page but the first is begun after this.
    pub until: Instant,
}

impl RightSizingRun<'_> {
    /// Computes the recommendations and keeps `CloudCostRecommendation` (`source =
    /// "OneUptime"`) in step, page by page until no resource is left or the time is over. Never
    /// fails the surrounding savings read: what fails is logged.
    pub async fn run(&self) -> RightSizingWriteResult {
        let mut result = RightSizingWriteResult::default();
        let Some(clickhouse) = self.clickhouse else {
            return result;
        };
        let connection_id = self.connection_id;
        let per_page = self.resources_per_page.max(1);
        let mut after = self.after;
        loop {
            let resources = match self.load_resources(after, per_page).await {
                Ok(resources) => resources,
                Err(error) => {
                    tracing::error!(%connection_id, "Cloud connection {connection_id}: OneUptime's right-sizing could not read its resources; the next one goes on here: {error}");
                    result.stopped_after = after;
                    break;
                }
            };
            after = resources.last().map(|resource| resource.id).or(after);
            if let Err(error) = self.size(clickhouse, &resources, &mut result).await {
                tracing::error!(%connection_id, "Cloud connection {connection_id}: OneUptime's right-sizing of {} resources could not be kept: {error}", resources.len());
            }
            if resources.len() < per_page {
                break;
            }
            if Instant::now() >= self.until {
                let left = self.count_resources_after(after).await;
                if !matches!(left, Ok(0)) {
                    let left = left.map_or_else(|error| error.to_string(), |left| left.to_string());
                    tracing::warn!(%connection_id, left, "Cloud connection {connection_id}: the time of OneUptime's right-sizing is over; it did not come to the resources that are left, the next one goes on there");
                    result.stopped_after = after;
                }
                break;
            }
        }
        match self.remove_orphaned().await {
            Ok(removed) => result.removed += removed,
            Err(error) => {
                tracing::error!(%connection_id, "Cloud connection {connection_id}: OneUptime's right-sizing of resources that are gone could not be removed: {error}");
            }
        }
        result
    }

    /// The types of this cloud OneUptime sizes.
    fn resource_types(&self) -> Vec<String> {
        right_sizing_profiles()
            .into_iter()
            .filter(|profile| profile.provider == self.provider)
            .map(|profile| profile.resource_type.to_string())
            .collect()
    }

    /// How many resources of the connection are behind `after`.
    async fn count_resources_after(&self, after: Option<Uuid>) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "CloudResource" WHERE {SIZED_RESOURCES}"#
        )))
        .bind(self.project_id)
        .bind(self.connection_id)
        .bind(self.resource_types())
        .bind(after)
        .fetch_one(self.pool)
        .await
    }

    /// The first `limit` resources of the connection behind `after`.
    async fn load_resources(
        &self,
        after: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<ResourceRow>, sqlx::Error> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", COALESCE("name", '') AS "name", COALESCE("cloudProvider", '') AS "cloudProvider",
                      COALESCE("cloudResourceType", '') AS "cloudResourceType",
                      "cloudProperties", "telemetryAttributes",
                      COALESCE("providerResourceId", '') AS "providerResourceId",
                      COALESCE("cloudAccountId", '') AS "cloudAccountId",
                      COALESCE("cloudRegion", '') AS "cloudRegion",
                      COALESCE("isArchived", FALSE) AS "isArchived"
               FROM "CloudResource"
               WHERE {SIZED_RESOURCES}
               ORDER BY "_id" ASC
               LIMIT $5"#
        )))
        .bind(self.project_id)
        .bind(self.connection_id)
        .bind(self.resource_types())
        .bind(after)
        .bind(limit as i64)
        .fetch_all(self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(ResourceRow {
                    id: row.try_get("_id")?,
                    name: row.try_get("name")?,
                    provider: row.try_get("cloudProvider")?,
                    resource_type: row.try_get("cloudResourceType")?,
                    cloud_properties: row.try_get("cloudProperties")?,
                    telemetry_attributes: row.try_get("telemetryAttributes")?,
                    provider_resource_id: row.try_get("providerResourceId")?,
                    cloud_account_id: row.try_get("cloudAccountId")?,
                    cloud_region: row.try_get("cloudRegion")?,
                    is_archived: row.try_get("isArchived")?,
                })
            })
            .collect()
    }

    /// Judges a page of resources and keeps their rows in step.
    async fn size(
        &self,
        ch: &ClickHouseClient,
        resources: &[ResourceRow],
        result: &mut RightSizingWriteResult,
    ) -> Result<(), sqlx::Error> {
        let (pool, project_id, now) = (self.pool, self.project_id, self.now);
        let resource_ids: Vec<Uuid> = resources.iter().map(|r| r.id).collect();

        let mut covered: HashSet<Uuid> = HashSet::new();
        let mut kept_rows: HashMap<String, KeptRow> = HashMap::new();
        if !resource_ids.is_empty() {
            let existing = sqlx::query(
                r#"SELECT "_id", "recommendationId", "cloudResourceId", "kind",
                          COALESCE("currentConfiguration", '') AS "currentConfiguration"
                   FROM "CloudCostRecommendation"
                   WHERE "projectId" = $1
                     AND "cloudResourceId" = ANY($2)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(&resource_ids)
            .fetch_all(pool)
            .await?;
            for row in existing {
                let id: Uuid = row.try_get("_id")?;
                let rec_id: String = row.try_get("recommendationId")?;
                let Some(resource_id) = row.try_get::<Option<Uuid>, _>("cloudResourceId")? else {
                    continue;
                };
                let kind: String = row.try_get("kind")?;
                if is_right_sizing_recommendation_id(&rec_id) {
                    let size = row.try_get("currentConfiguration")?;
                    kept_rows.insert(rec_id, KeptRow { id, size });
                } else if is_recommender_size_recommendation(&kind, &rec_id) {
                    covered.insert(resource_id);
                }
            }
        }

        let candidates = select_candidates(resources, &covered);
        let mut records: Vec<RightSizingRecord> = Vec::new();
        let mut unread: HashSet<Uuid> = HashSet::new();
        if !candidates.is_empty() {
            let readings = read_observations(ch, project_id, &candidates, now).await;
            let observations = readings.observations;
            unread = readings.unread;
            let read_candidates: Vec<&Candidate> = candidates
                .iter()
                .filter(|c| observations.contains_key(&c.id))
                .collect();
            // Without what they cost, resources would be said to save nothing, and without the
            // memory of its host a machine would be sized by its CPU alone.
            let costs = read_daily_costs(ch, project_id, &read_candidates, now).await;
            if costs.is_none() {
                unread.extend(read_candidates.iter().map(|c| c.id));
            }
            let host_memory = read_host_memory(pool, ch, project_id, &read_candidates, now).await;
            if host_memory.is_none() {
                let machines = read_candidates
                    .iter()
                    .filter(|c| is_host_vm_profile(&c.profile));
                unread.extend(machines.map(|c| c.id));
            }
            let (costs, host_memory) = (costs.unwrap_or_default(), host_memory.unwrap_or_default());

            for candidate in candidates.iter().filter(|c| !unread.contains(&c.id)) {
                let Some(cloud_obs) = observations.get(&candidate.id) else {
                    continue;
                };
                let observation = match host_memory.get(&candidate.id) {
                    Some(host_reading) => with_memory_reading(cloud_obs, Some(host_reading)),
                    None => cloud_obs.clone(),
                };
                let cost_key = resource_key(candidate.provider, &candidate.provider_resource_id);
                let sizing = build_cloud_right_sizing(
                    &candidate.profile,
                    Some(&candidate.size),
                    &observation,
                    costs.get(&cost_key),
                );
                if sizing.verdict == RightSizingVerdict::NotEnoughHistory {
                    continue;
                }
                result.judged += 1;
                if sizing.memory_source == Some(MemorySource::Host) {
                    result.sized_on_host_memory += 1;
                }
                if let Some(record) = to_record(candidate, &sizing) {
                    records.push(record);
                }
            }
        }

        result.kept += keep_records(
            pool,
            project_id,
            self.provider,
            self.account_rows,
            &records,
            &kept_rows,
            now,
        )
        .await;

        // Remove stale OneUptime right-sizing rows: no longer over-provisioned, covered by a cloud
        // recommender, archived, or too few readings. What could not be read says nothing: the row
        // stays until its resource can be judged again, or no longer has the size the row is about.
        let written: HashSet<&str> = records
            .iter()
            .map(|r| r.recommendation_id.as_str())
            .collect();
        let sizes_unread: HashMap<String, &str> = candidates
            .iter()
            .filter(|c| unread.contains(&c.id))
            .map(|c| (right_sizing_recommendation_id(c.id), c.size.as_str()))
            .collect();
        result.unread += sizes_unread.len();
        let stale: Vec<Uuid> = kept_rows
            .iter()
            .filter(|(rec_id, row)| {
                !written.contains(rec_id.as_str())
                    && sizes_unread
                        .get(rec_id.as_str())
                        .is_none_or(|size| js::slice(size, COLUMN_LONG_TEXT) != row.size)
            })
            .map(|(_, row)| row.id)
            .collect();
        if !stale.is_empty() {
            let deleted = sqlx::query(
                r#"DELETE FROM "CloudCostRecommendation"
                   WHERE "projectId" = $1 AND "_id" = ANY($2)"#,
            )
            .bind(project_id)
            .bind(&stale)
            .execute(pool)
            .await?
            .rows_affected();
            result.removed += deleted as usize;
        }
        Ok(())
    }

    /// Removes the right-sizing rows whose resource was deleted.
    async fn remove_orphaned(&self) -> Result<usize, sqlx::Error> {
        let deleted = sqlx::query(
            r#"DELETE FROM "CloudCostRecommendation"
               WHERE "projectId" = $1
                 AND "provider" = $2
                 AND "source" = $3
                 AND "cloudResourceId" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(self.provider)
        .bind(SAVINGS_SOURCE_ONEUPTIME)
        .execute(self.pool)
        .await?
        .rows_affected();
        Ok(deleted as usize)
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A run with time for every resource of an AWS connection.
    fn sizing<'a>(
        pool: &'a PgPool,
        clickhouse: Option<&'a ClickHouseClient>,
        (project_id, connection_id): (Uuid, Uuid),
        account_rows: &'a HashMap<String, Uuid>,
        now: DateTime<Utc>,
    ) -> RightSizingRun<'a> {
        RightSizingRun {
            pool,
            clickhouse,
            project_id,
            connection_id,
            provider: "aws",
            account_rows,
            now,
            resources_per_page: CLOUD_RIGHT_SIZING_RESOURCES_PER_PAGE,
            after: None,
            until: Instant::now() + std::time::Duration::from_secs(120),
        }
    }

    #[test]
    fn coverage_push_runner_pure_helpers() -> TestResult {
        assert!(read_attributes(None).is_empty());
        assert!(read_attributes(Some(&json!("not-object"))).is_empty());
        let attrs = read_attributes(Some(&json!({"": "skip", "a": "  ", "k": "v", "n": 42})));
        assert_eq!(attrs.get("k").map(String::as_str), Some("v"));
        assert_eq!(attrs.len(), 1);

        assert_eq!(read_ch_f64(Some(&json!("12.5"))), Some(12.5));
        assert_eq!(read_ch_f64(Some(&json!("bad"))), None);
        assert_eq!(read_ch_f64(None), None);
        assert_eq!(read_ch_i64(Some(&json!(42.0))), Some(42));
        assert_eq!(read_ch_i64(Some(&json!("100.5"))), Some(100));
        assert_eq!(read_ch_i64(Some(&json!("bad"))), None);
        assert_eq!(read_ch_i64(None), None);

        // select_candidates filters out archived, covered, unknown profile, unknown size, burstable, empty telemetry
        let covered_id = Uuid::new_v4();
        let good_id = Uuid::new_v4();
        let rows = vec![
            ResourceRow {
                id: Uuid::new_v4(),
                name: "arch".into(),
                provider: "aws".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_properties: Some(json!({"InstanceType": "m5.xlarge"})),
                telemetry_attributes: Some(json!({"InstanceId": "i-arch"})),
                provider_resource_id: "arn:1".into(),
                cloud_account_id: "111".into(),
                cloud_region: "us-east-1".into(),
                is_archived: true,
            },
            ResourceRow {
                id: covered_id,
                name: "cov".into(),
                provider: "aws".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_properties: Some(json!({"InstanceType": "m5.xlarge"})),
                telemetry_attributes: Some(json!({"InstanceId": "i-cov"})),
                provider_resource_id: "arn:2".into(),
                cloud_account_id: "111".into(),
                cloud_region: "us-east-1".into(),
                is_archived: false,
            },
            ResourceRow {
                id: Uuid::new_v4(),
                name: "unk-prof".into(),
                provider: "aws".into(),
                resource_type: "AWS::Unknown::Thing".into(),
                cloud_properties: None,
                telemetry_attributes: Some(json!({"k": "v"})),
                provider_resource_id: "arn:3".into(),
                cloud_account_id: "111".into(),
                cloud_region: "us-east-1".into(),
                is_archived: false,
            },
            ResourceRow {
                id: Uuid::new_v4(),
                name: "no-size".into(),
                provider: "aws".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_properties: Some(json!({})),
                telemetry_attributes: Some(json!({"InstanceId": "i-nosize"})),
                provider_resource_id: "arn:4".into(),
                cloud_account_id: "111".into(),
                cloud_region: "us-east-1".into(),
                is_archived: false,
            },
            ResourceRow {
                id: Uuid::new_v4(),
                name: "burstable".into(),
                provider: "aws".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_properties: Some(json!({"InstanceType": "t3.medium"})),
                telemetry_attributes: Some(json!({"InstanceId": "i-burst"})),
                provider_resource_id: "arn:5".into(),
                cloud_account_id: "111".into(),
                cloud_region: "us-east-1".into(),
                is_archived: false,
            },
            ResourceRow {
                id: good_id,
                name: "good".into(),
                provider: "aws".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_properties: Some(json!({"InstanceType": "m5.xlarge"})),
                telemetry_attributes: Some(json!({"InstanceId": "i-good"})),
                provider_resource_id: "arn:aws:ec2:us-east-1:111:instance/i-good".into(),
                cloud_account_id: "111".into(),
                cloud_region: "us-east-1".into(),
                is_archived: false,
            },
        ];
        let covered = HashSet::from([covered_id]);
        let selected = select_candidates(&rows, &covered);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, good_id);

        // to_record returns None for non-overprovisioned verdict
        let ok_sizing = RightSizing {
            verdict: RightSizingVerdict::RightSized,
            current_size: Some("m5.xlarge".into()),
            recommended_size: None,
            factor: 1,
            cpu_p95_percent: Some(40.0),
            cpu_max_percent: Some(60.0),
            memory_peak_percent: None,
            memory_source: None,
            memory_host: None,
            observed_days: 14,
            samples: 200,
            monthly_cost: None,
            currency: None,
            monthly_savings: 0.0,
            is_saving_upper_bound: false,
        };
        assert!(to_record(&selected[0], &ok_sizing).is_none());

        // to_host_memory_readings edge cases
        let now = Utc::now();
        let hosts = vec![
            LinkedHost {
                id: "h-empty".into(),
                host_identifier: "   ".into(),
                name: "".into(),
            },
            LinkedHost {
                id: "h-miss".into(),
                host_identifier: "host-missing".into(),
                name: "Missing".into(),
            },
            LinkedHost {
                id: "h-nopeak".into(),
                host_identifier: "host-nopeak".into(),
                name: "".into(),
            },
            LinkedHost {
                id: "h-ok".into(),
                host_identifier: "host-ok".into(),
                name: "".into(),
            },
        ];
        let wrows = vec![
            WindowGroupRow {
                first_time_ms: (now - ChronoDuration::hours(12)).timestamp_millis(),
                values: vec![None, Some(5.0)],
                group_values: vec!["host-nopeak".into()],
            },
            WindowGroupRow {
                first_time_ms: (now - ChronoDuration::hours(12)).timestamp_millis(),
                values: vec![Some(0.45), Some(10.0)],
                group_values: vec!["host-ok".into()],
            },
        ];
        let mem = to_host_memory_readings(&hosts, &wrows, now);
        assert_eq!(mem.len(), 1);
        assert_eq!(
            mem.get("h-ok")
                .and_then(|r| r.host.as_ref())
                .map(|h| h.name.as_str()),
            Some("host-ok")
        );

        // read_daily_cost_rows picks highest currency & skips invalid rows
        let cost_rows = vec![
            json!({"resourceKey": "", "total": 100.0, "days": 5, "currencyCode": "USD"}),
            json!({"resourceKey": "k1", "total": "bad", "days": 5}),
            json!({"resourceKey": "k1", "total": 0.0, "days": 5}),
            json!({"resourceKey": "k1", "total": 50.0, "days": 5, "currencyCode": "EUR"}),
            json!({"resourceKey": "k1", "total": 200.0, "days": 10, "currencyCode": ""}),
        ];
        let daily = read_daily_cost_rows(&cost_rows);
        assert_eq!(daily.get("k1").map(|c| c.currency.as_str()), Some("USD"));
        assert_eq!(daily.get("k1").map(|c| c.amount), Some(20.0));
        Ok(())
    }

    #[tokio::test]
    async fn coverage_push_runner_pg_and_ch_end_to_end() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let Some((_ch_db, ch)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&[METRIC_TABLE, COST_TABLE]).await?
        else {
            return Ok(());
        };
        let now = Utc::now();
        let project_id = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let account_row_id = Uuid::new_v4();
        let res_id = Uuid::new_v4();
        let stale_res_id = Uuid::new_v4();
        let covered_res_id = Uuid::new_v4();
        let host_id = Uuid::new_v4();

        // None ClickHouse returns default immediately
        let ids = (project_id, conn_id);
        let no_accounts = HashMap::new();
        let none_res = sizing(&pool, None, ids, &no_accounts, now).run().await;
        assert_eq!(none_res, RightSizingWriteResult::default());
        let unknown_cloud = RightSizingRun {
            provider: "unknown-cloud",
            ..sizing(&pool, None, ids, &no_accounts, now)
        };
        assert!(unknown_cloud.load_resources(None, 10).await?.is_empty());

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'RsProj', $2, 1)"#)
            .bind(project_id)
            .bind(format!("rs-proj-{project_id}"))
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "version")
               VALUES ($1, $2, 'AwsConn', 'aws', '{}', TRUE, 1)"#,
        )
        .bind(conn_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "version")
               VALUES ($1, $2, 'Prod', 'aws', '123456789012', 1)"#,
        )
        .bind(account_row_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let provider_res_id = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000001";
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "projectId", "cloudConnectionId", "name", "slug", "resourceIdentifier", "cloudResourceKind", "cloudProvider", "cloudResourceType", "cloudProperties", "telemetryAttributes", "providerResourceId", "cloudAccountId", "cloudRegion", "isArchived", "version")
               VALUES ($1, $2, $3, 'web-1', $4, $5, 'resource', 'aws', 'AWS::EC2::Instance', '{"InstanceType":"m5.xlarge"}'::jsonb, '{"InstanceId":"i-0000000000000001"}'::jsonb, $6, '123456789012', 'us-east-1', FALSE, 1),
                      ($7, $2, $3, 'stale-1', $8, $9, 'resource', 'aws', 'AWS::EC2::Instance', '{"InstanceType":"m5.xlarge"}'::jsonb, '{"InstanceId":"i-stale"}'::jsonb, 'arn:aws:ec2:us-east-1:123456789012:instance/i-stale', '123456789012', 'us-east-1', FALSE, 1),
                      ($10, $2, $3, 'cov-1', $11, $12, 'resource', 'aws', 'AWS::EC2::Instance', '{"InstanceType":"m5.xlarge"}'::jsonb, '{"InstanceId":"i-cov"}'::jsonb, 'arn:aws:ec2:us-east-1:123456789012:instance/i-cov', '123456789012', 'us-east-1', FALSE, 1)"#,
        )
        .bind(res_id)
        .bind(project_id)
        .bind(conn_id)
        .bind(format!("web-1-{res_id}"))
        .bind(format!("id-{res_id}"))
        .bind(provider_res_id)
        .bind(stale_res_id)
        .bind(format!("stale-1-{stale_res_id}"))
        .bind(format!("id-{stale_res_id}"))
        .bind(covered_res_id)
        .bind(format!("cov-1-{covered_res_id}"))
        .bind(format!("id-{covered_res_id}"))
        .execute(&pool)
        .await?;

        // Link a Host row to i-0000000000000001 so read_host_memory runs against ClickHouse
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "hostId", "cloudProvider", "cloudAccountId", "cloudRegion", "version")
               VALUES ($1, $2, 'web-1-host', $3, 'web-1.internal', 'i-0000000000000001', 'aws', '123456789012', 'us-east-1', 1)"#,
        )
        .bind(host_id)
        .bind(project_id)
        .bind(format!("web-1-host-{host_id}"))
        .execute(&pool)
        .await?;

        // Insert a stale OneUptime recommendation, a cloud-recommender recommendation, and an orphaned recommendation
        sqlx::query(
            r#"INSERT INTO "CloudCostRecommendation" ("_id", "projectId", "provider", "recommendationId", "cloudAccountId", "cloudResourceId", "kind", "action", "monthlySavings", "currency", "source", "version")
               VALUES ($1, $2, 'aws', $3, $4, $5, 'rightsize', 'Resize', 10, 'USD', 'OneUptime', 1),
                      ($6, $2, 'aws', 'aws-co-1', $4, $7, 'rightsize', 'Resize', 15, 'USD', 'AWS Compute Optimizer', 1),
                      ($8, $2, 'aws', 'oneuptime-rightsize:orphan', $4, NULL, 'rightsize', 'Resize', 5, 'USD', 'OneUptime', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(right_sizing_recommendation_id(stale_res_id))
        .bind(account_row_id)
        .bind(stale_res_id)
        .bind(Uuid::new_v4())
        .bind(covered_res_id)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;

        // Seed ClickHouse MetricItemV3 (CPU + host memory) & CloudCostV1 via JSONEachRow
        let retention = (now + ChronoDuration::days(30))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let cpu_name = right_sizing_profiles()
            .into_iter()
            .find(|p| p.provider == "aws" && p.resource_type == "AWS::EC2::Instance")
            .and_then(|p| p.cpu.names.into_iter().next())
            .ok_or("ec2 profile")?;
        let mut metric_lines = Vec::with_capacity(600);
        for h in 0..300_i64 {
            let at = now - ChronoDuration::hours(h) - ChronoDuration::minutes(10);
            let ts = at.format("%Y-%m-%d %H:%M:%S").to_string();
            let ns = (i128::from(at.timestamp_millis()) * 1_000_000).to_string();
            metric_lines.push(
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": project_id.to_string(),
                    "primaryEntityId": project_id.to_string(),
                    "primaryEntityType": "Unknown",
                    "name": cpu_name,
                    "metricPointType": "Gauge",
                    "time": ts,
                    "timeUnixNano": ns,
                    "attributes": {"InstanceId": "i-0000000000000001"},
                    "attributeKeys": ["InstanceId"],
                    "value": 3.5,
                    "retentionDate": retention,
                })
                .to_string(),
            );
            metric_lines.push(
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": project_id.to_string(),
                    "primaryEntityId": project_id.to_string(),
                    "primaryEntityType": "Unknown",
                    "name": CLOUD_HOST_MEMORY_METRIC,
                    "metricPointType": "Gauge",
                    "time": ts,
                    "timeUnixNano": ns,
                    "attributes": {
                        CLOUD_HOST_MEMORY_STATE_ATTRIBUTE: CLOUD_HOST_MEMORY_STATE_USED,
                        CLOUD_HOST_NAME_ATTRIBUTE: "web-1.internal"
                    },
                    "attributeKeys": [CLOUD_HOST_MEMORY_STATE_ATTRIBUTE, CLOUD_HOST_NAME_ATTRIBUTE],
                    "value": 0.2,
                    "retentionDate": retention,
                })
                .to_string(),
            );
        }
        ch.insert_json_each_row_bytes(METRIC_TABLE, metric_lines.join("\n").as_bytes())
            .await?;

        let cost_day = (now - ChronoDuration::days(2))
            .format("%Y-%m-%d 00:00:00")
            .to_string();
        let cost_key = resource_key("aws", provider_res_id);
        let cost_line = json!({
            "projectId": project_id.to_string(),
            "cloudAccountId": account_row_id.to_string(),
            "cloudConnectionId": conn_id.to_string(),
            "provider": "aws",
            "accountId": "123456789012",
            "day": cost_day,
            "resourceId": cost_key,
            "service": "Amazon EC2",
            "region": "us-east-1",
            "currency": "USD",
            "cost": 25.0,
            "readAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        })
        .to_string();
        ch.insert_json_each_row_bytes(COST_TABLE, cost_line.as_bytes())
            .await?;

        let account_rows = HashMap::from([("123456789012".to_string(), account_row_id)]);
        // First run: INSERTs recommendation, removes stale + orphan
        let r1 = sizing(&pool, Some(&ch), ids, &account_rows, now)
            .run()
            .await;
        assert_eq!(r1.judged, 1);
        assert_eq!(r1.sized_on_host_memory, 1);
        assert_eq!(r1.kept, 1);
        assert!(r1.removed >= 2);

        // Second run: UPDATEs existing recommendation
        let r2 = sizing(&pool, Some(&ch), ids, &account_rows, now)
            .run()
            .await;
        assert_eq!(r2.kept, 1);

        // Broken ClickHouse exercises error branches in read_observations, read_host_memory, read_daily_costs
        let mut bad_ch_cfg = ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1");
        bad_ch_cfg.request_timeout = std::time::Duration::from_millis(200);
        let bad_ch = ClickHouseClient::new(bad_ch_cfg)?;
        let res_list = sizing(&pool, Some(&ch), ids, &account_rows, now)
            .load_resources(None, 10)
            .await?;
        let cands = select_candidates(&res_list, &HashSet::new());
        let cand_refs: Vec<&Candidate> = cands.iter().collect();
        let unread = read_observations(&bad_ch, project_id, &cands, now).await;
        assert!(unread.observations.is_empty());
        let asked: HashSet<Uuid> = cands.iter().map(|c| c.id).collect();
        assert_eq!(unread.unread, asked);
        assert!(
            read_host_memory(&pool, &bad_ch, project_id, &cand_refs, now)
                .await
                .is_none()
        );
        assert!(read_daily_costs(&bad_ch, project_id, &cand_refs, now)
            .await
            .is_none());
        let no_costs = read_daily_costs(&ch, project_id, &[], now).await;
        assert!(no_costs.is_some_and(|costs| costs.is_empty()));
        let no_hosts = read_host_memory(&pool, &ch, project_id, &[], now).await;
        assert!(no_hosts.is_some_and(|memory| memory.is_empty()));

        // Partial ClickHouse failure: CPU query succeeds with a row, memory query fails -> marks candidate unread
        let cache_id = Uuid::new_v4();
        let cache_profile = get_right_sizing_profile("aws", "AWS::ElastiCache::CacheCluster")
            .ok_or("elasticache profile")?;
        let cache_cands = vec![Candidate {
            id: cache_id,
            name: "redis-1".to_string(),
            provider: "aws",
            resource_type: "AWS::ElastiCache::CacheCluster",
            profile: cache_profile,
            size: "cache.m5.large".to_string(),
            account_id: "123456789012".to_string(),
            region: "us-east-1".to_string(),
            provider_resource_id: "arn:aws:elasticache:us-east-1:123456789012:cluster:redis-1"
                .to_string(),
            telemetry_attributes: BTreeMap::from([(
                "CacheClusterId".to_string(),
                "redis-1".to_string(),
            )]),
            vm: VmFacts {
                id: cache_id.to_string(),
                provider: "aws".to_string(),
                resource_type: "AWS::ElastiCache::CacheCluster".to_string(),
                account_id: "123456789012".to_string(),
                region: "us-east-1".to_string(),
                provider_resource_id: "arn:aws:elasticache:us-east-1:123456789012:cluster:redis-1"
                    .to_string(),
                telemetry_attributes: None,
                properties: None,
                is_archived: false,
            },
        }];
        let call_num = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let call_num_srv = std::sync::Arc::clone(&call_num);
        let first_ts_ms = (now - ChronoDuration::days(10)).timestamp_millis();
        let cpu_body = json!({
            "firstTimeMs": first_ts_ms,
            "__window_value_0": 5.0,
            "__window_value_1": 8.0,
            "__window_value_2": 20,
            "__attr_grp_0": "redis-1",
        })
        .to_string();
        let partial_app = axum::Router::new().fallback(axum::routing::any(move || {
            let n = call_num_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = cpu_body.clone();
            async move {
                if n == 0 {
                    (axum::http::StatusCode::OK, format!("{body}\n"))
                } else {
                    (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        "memory query failed".to_string(),
                    )
                }
            }
        }));
        let partial_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let partial_addr = partial_listener.local_addr()?;
        let partial_srv = tokio::spawn(async move {
            let _ = axum::serve(partial_listener, partial_app).await;
        });
        let partial_ch = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(format!(
            "http://{partial_addr}"
        )))?;
        let mem_fail = read_observations(&partial_ch, project_id, &cache_cands, now).await;
        assert!(mem_fail.observations.is_empty());
        assert_eq!(mem_fail.unread, HashSet::from([cache_id]));
        assert!(call_num.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        partial_srv.abort();
        Ok(())
    }
}
