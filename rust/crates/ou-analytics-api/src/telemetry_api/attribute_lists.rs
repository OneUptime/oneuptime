//! What the explorers' filters, the editors of charts and monitors, and a dashboard's variables
//! offer: the attributes a signal has, and the values of one of them (Node's
//! `TelemetryAttributeService.ts`).

use super::*;
use crate::kept_lists::{
    list_budget, whole_list, FoundList, Keep, KeptLists, ReadWindow, SortedBy, LOOKUP, PROJECT_LIST,
};
use crate::scope::SnappedWindowCache;
use futures::future::join_all;
use ou_db_ch::ClickHouseClient;

/// The most attributes a list names (`ATTRIBUTE_KEYS_LIMIT`). The pages take a shorter list for
/// all there are.
const MAX_ATTRIBUTES: usize = 5_000;

/// The most values that are offered of one attribute (`ATTRIBUTE_VALUES_LIMIT`).
const MAX_VALUES: usize = 100;

/// The most rows with the attribute that they are taken from (`ROWS_WITH_KEY_LIMIT`), of any
/// telemetry but metric points.
const MAX_ROWS_WITH_ATTRIBUTE: usize = 10_000;

/// The most values that are listed of one attribute of metric points.
const MAX_LISTED_VALUES: usize = 10_000;

/// The column that the values are answered in.
const VALUE: &str = "attributeValue";

/// Without a time range, the values of the last day are offered.
const VALUES_LOOKBACK_HOURS: i64 = 24;

/// Of a longer range, the values of its newest week are offered.
const MAX_VALUES_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

// ============================================================================
// Dashboard Resource Scope (`DashboardResourceScope.ts` & `HostResource.ts`)
// ============================================================================

/// Maximum UTF-8 length of a suggested attribute value (`AttributeSuggestionLimits.ts`).
const MAX_SUGGESTED_ATTRIBUTE_VALUE_LENGTH: usize = 1000;

/// Exact BadData error message when an unknown `resourceScope` is sent (`TelemetryAPI.ts:857`).
const UNKNOWN_RESOURCE_SCOPE_ERROR: &str = "This variable's Resource Type is not one OneUptime knows. Choose its Resource Type again in the dashboard's Variables.";

/// Resource attributes whose presence rules a row out of `DashboardResourceScope::Host`
/// (`HostResource.ts:NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS`, stored under `resource.<key>`).
const NOT_A_HOST_STORED_ATTRIBUTES: &[&str] = &[
    "resource.k8s.cluster.name",
    "resource.k8s.namespace.name",
    "resource.k8s.node.name",
    "resource.k8s.node.uid",
    "resource.k8s.pod.name",
    "resource.k8s.pod.uid",
    "resource.k8s.deployment.name",
    "resource.container.runtime",
    "resource.container.id",
    "resource.telemetry.sdk.name",
    "resource.telemetry.sdk.language",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DashboardResourceScopeSpec {
    identity_attribute_key: &'static str,
    excluded_attribute_keys: &'static [&'static str],
}

fn parse_dashboard_resource_scope(
    raw: Option<&Value>,
) -> Result<Option<DashboardResourceScopeSpec>, AnalyticsApiError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(name) = val.as_str() else {
        return Err(AnalyticsApiError::BadData(
            UNKNOWN_RESOURCE_SCOPE_ERROR.into(),
        ));
    };
    let spec = match name {
        "KubernetesCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.k8s.cluster.name",
            excluded_attribute_keys: &[],
        },
        "Host" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.host.name",
            excluded_attribute_keys: NOT_A_HOST_STORED_ATTRIBUTES,
        },
        "DockerSwarmCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.docker.swarm.cluster.name",
            excluded_attribute_keys: &[],
        },
        "ProxmoxCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.proxmox.cluster.name",
            excluded_attribute_keys: &[],
        },
        "OpenStackCloud" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.openstack.cloud.name",
            excluded_attribute_keys: &[],
        },
        "VMwareVCenter" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.vmware.vcenter.name",
            excluded_attribute_keys: &[],
        },
        "XcpNgPool" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.xcp_ng.pool.id",
            excluded_attribute_keys: &[],
        },
        "CephCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.ceph.cluster.name",
            excluded_attribute_keys: &[],
        },
        "StorageArray" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.storage.array.name",
            excluded_attribute_keys: &[],
        },
        _ => {
            return Err(AnalyticsApiError::BadData(
                UNKNOWN_RESOURCE_SCOPE_ERROR.into(),
            ));
        }
    };
    Ok(Some(spec))
}

fn append_dashboard_resource_scope_filter(
    stmt: &mut Statement,
    scope: Option<DashboardResourceScopeSpec>,
) {
    let Some(spec) = scope else {
        return;
    };
    stmt.push_sql(" AND attributes[");
    stmt.push_text_param(spec.identity_attribute_key, ParamOptions::plain());
    stmt.push_sql("] != ''");
    for excluded in spec.excluded_attribute_keys {
        stmt.push_sql(" AND attributes[");
        stmt.push_text_param(excluded, ParamOptions::plain());
        stmt.push_sql("] = ''");
    }
}

// ============================================================================
// Attributes & Attribute Values (`searchText`, `metricName`, `resourceScope`, `MutableMetricItem`)
// ============================================================================

/// The rows of a signal that a list is made from.
struct ListedRows<'a> {
    client: &'a ClickHouseClient,
    lists: &'a KeptLists,
    sig: SignalSpec,
    project_id: &'a str,
    /// The services whose rows may be read.
    services: &'a TelemetryServiceFilter,
    /// The metric whose points they are, where one is named, by the name it is stored under.
    metric: Option<String>,
}

/// The values that are asked for of an attribute.
struct AskedValues<'a> {
    attribute: &'a str,
    /// The kind of resource whose telemetry they are taken from, where only one's is.
    resource_scope: Option<DashboardResourceScopeSpec>,
    /// What each of them holds; empty for all.
    search: &'a str,
    /// Whether that may be looked for in the telemetry itself, where the list that is kept has not
    /// all values. What a visitor of a public dashboard types is not.
    may_search_telemetry: bool,
    hashed: Option<&'a HashedAddressContext>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

impl AskedValues<'_> {
    /// The rows they are taken from, in whole steps of the time that they are kept.
    fn window(&self) -> ReadWindow {
        let window = ReadWindow {
            start_ms: self.start.timestamp_millis(),
            end_ms: self.end.timestamp_millis(),
        }
        .widened(Keep::Values);
        ReadWindow {
            start_ms: window.start_ms.max(window.end_ms - MAX_VALUES_WINDOW_MS),
            ..window
        }
    }

    /// Adds to a `WHERE` that a row has a value to offer, one that holds `search`.
    fn append_wanted(&self, stmt: &mut Statement, search: &str) {
        let value = attribute_value(self.attribute);
        append_dashboard_resource_scope_filter(stmt, self.resource_scope);
        stmt.push_sql(" AND ");
        stmt.append(&value);
        stmt.push_sql(" != '' AND lengthUTF8(");
        stmt.append(&value);
        stmt.push_sql(&format!(") <= {MAX_SUGGESTED_ATTRIBUTE_VALUE_LENGTH}"));
        if !search.is_empty() {
            stmt.push_sql(" AND ");
            append_attr_ilike_with_hashed(stmt, self.attribute, search, self.hashed);
        }
    }

    /// What the values depend on, as a question to the lists that are kept.
    fn question(&self, list: &str, window: ReadWindow, search: &str) -> Value {
        json!({
            "list": list,
            "window": [window.start_ms, window.end_ms],
            "attribute": self.attribute,
            "search": search,
            "resourceScope": self.resource_scope.map(|scope| scope.identity_attribute_key),
            "isHashed": self.hashed.is_some(),
        })
    }

    /// Those of `values` that hold what is looked for, in any case, as `ILIKE` finds them.
    fn found_in(&self, values: Vec<String>) -> Vec<String> {
        let hashed = self
            .hashed
            .map(|hashed| hashed.hashed_forms_of(self.search));
        let wanted: Vec<String> = std::iter::once(self.search.to_string())
            .chain(hashed.unwrap_or_default())
            .map(|text| text.to_lowercase())
            .collect();
        let holds = |value: &String| {
            let value = value.to_lowercase();
            wanted.iter().any(|text| value.contains(text))
        };
        values.into_iter().filter(holds).take(MAX_VALUES).collect()
    }
}

impl<'a> ListedRows<'a> {
    fn of(state: &'a AnalyticsApiState, sig: SignalSpec, req: &'a ScopedSignalRequest) -> Self {
        let metric = req.body.get("metricName").and_then(Value::as_str);
        let is_of_metrics = sig.table == SIG_METRIC.table;
        Self {
            client: &state.client,
            lists: &state.lists,
            sig,
            project_id: &req.project_id,
            services: &req.service_filter,
            metric: metric
                .map(stored_metric_name)
                .filter(|name| is_of_metrics && !name.is_empty()),
        }
    }

    /// The metric, where it is a measurement of incidents, alerts or scheduled maintenance: these
    /// are kept in a table of their own, and each is written again while it changes.
    fn measurement(&self) -> Option<&str> {
        let metric = self.metric.as_deref();
        metric.filter(|name| is_mutable_metric_name(name))
    }

    fn sorted_by(&self) -> SortedBy {
        if self.sig.table == SIG_METRIC.table {
            SortedBy::MetricName
        } else {
            SortedBy::Time
        }
    }

    /// Adds the table and its `WHERE`: the rows of `window` the caller may read.
    fn append_to(&self, stmt: &mut Statement, window: ReadWindow) {
        let sig = self.sig;
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        stmt.push_sql(" WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.project_id);
        append_window(stmt, sig.ts_col, window);
        stmt.push_sql(" AND retentionDate >= now()");
        if let Some(metric) = &self.metric {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(metric, ParamOptions::plain());
        }
        self.services.append_to_statement(stmt, sig.resource_col);
    }

    /// [`Self::append_to`] for the measurements of `name`, each as it was last written, with
    /// their column `column` alone.
    fn append_measurements_to(
        &self,
        stmt: &mut Statement,
        name: &str,
        column: &str,
        window: ReadWindow,
    ) {
        stmt.push_sql(&format!(
            "(SELECT argMax({column}, version) AS {column}, argMax(time, version) AS time, \
             argMax(retentionDate, version) AS retentionDate, \
             argMax(isDeleted, version) AS isDeleted FROM "
        ));
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.project_id);
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(name, ParamOptions::plain());
        self.services.append_to_statement(stmt, "primaryEntityId");
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId) \
             WHERE isDeleted = false AND retentionDate >= now()",
        );
        append_window(stmt, "time", window);
    }

    /// `question` with which rows it is about.
    fn of_these_rows(&self, mut question: Value) -> Value {
        question["table"] = json!(self.sig.table);
        question["metric"] = json!(self.metric);
        question["scope"] = self.services.cache_key();
        question
    }

    /// The texts that `statement` answers in its column `column`, but for blank ones.
    async fn texts(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
        column: &str,
    ) -> Result<Vec<String>, AnalyticsApiError> {
        let rows = self
            .client
            .query_statement_json_values(statement, settings)
            .await?;
        let texts = rows.iter().filter_map(|row| row.get(column)?.as_str());
        Ok(texts
            .filter(|text| !text.trim().is_empty())
            .map(ToString::to_string)
            .collect())
    }

    /// The list that `statement` answers in its column `column`, or the one kept of it, sorted.
    /// `question` is what else than the rows it depends on.
    async fn kept(
        &self,
        keep: Keep,
        question: Value,
        settings: QuerySettings,
        column: &str,
        statement: impl FnOnce() -> Statement,
    ) -> Result<Vec<String>, AnalyticsApiError> {
        let read = || async {
            let mut entries = self.texts(&statement(), &settings, column).await?;
            entries.sort_unstable();
            entries.dedup();
            Ok(FoundList {
                entries,
                // The pages take it for a sample.
                is_complete: false,
            })
        };
        let question = self.of_these_rows(question);
        let list = self.lists.list(keep, self.project_id, &question, read);
        Ok(list.await?.entries)
    }

    /// Up to 100 values of an attribute, by name.
    ///
    /// Those of logs, spans, exceptions and security events are taken from a sample of the rows of
    /// the time asked for. A value seldom used may be missing from it: the list is a shortcut, and
    /// any value can be typed.
    async fn values(&self, asked: &AskedValues<'_>) -> Result<Vec<String>, AnalyticsApiError> {
        if self.sig.table == SIG_METRIC.table && self.measurement().is_none() {
            return self.values_of_points(asked).await;
        }
        let window = asked.window();
        let value = attribute_value(asked.attribute);
        let statement = || {
            let mut stmt = Statement::from_sql("SELECT DISTINCT ");
            if let Some(name) = self.measurement() {
                stmt.append(&value);
                stmt.push_sql(&format!(" AS {VALUE} FROM "));
                self.append_measurements_to(&mut stmt, name, "attributes", window);
                asked.append_wanted(&mut stmt, asked.search);
                stmt.push_sql(&format!(" ORDER BY {VALUE}"));
            } else {
                stmt.push_sql(&format!("{VALUE} FROM "));
                // Not sorted: ClickHouse stops as soon as it has as many rows, or values, as it
                // may.
                window.append_newest_first(&mut stmt, self.sorted_by(), |stmt, part, parts| {
                    stmt.push_sql("SELECT ");
                    stmt.append(&value);
                    stmt.push_sql(&format!(" AS {VALUE} FROM "));
                    self.append_to(stmt, part);
                    stmt.push_sql(" AND ");
                    stmt.append(&rows_with_attribute(asked.attribute));
                    asked.append_wanted(stmt, asked.search);
                    stmt.push_sql(&format!(" LIMIT {}", MAX_ROWS_WITH_ATTRIBUTE / parts));
                });
            }
            stmt.push_sql(&format!(" LIMIT {MAX_VALUES}"));
            stmt
        };
        let settings = match self.measurement() {
            Some(_) => whole_list(),
            None => list_budget(LOOKUP),
        };
        let question = asked.question("attribute values", window, asked.search);
        self.kept(Keep::Values, question, settings, VALUE, statement)
            .await
    }

    /// Up to 100 values of an attribute of metric points, by name. Nothing else than what is
    /// offered can be picked for a dashboard's variable, and points are sorted by metric and then
    /// by who sent them, so thousands of them in a row are of one host. All values are listed,
    /// therefore, not those of a sample, and what is typed is looked up in the list that is kept.
    async fn values_of_points(
        &self,
        asked: &AskedValues<'_>,
    ) -> Result<Vec<String>, AnalyticsApiError> {
        let mut listed = self.listed_of_points(asked, "").await?;
        if !listed.is_complete && !asked.search.is_empty() && asked.may_search_telemetry {
            listed = self.listed_of_points(asked, asked.search).await?;
        }
        Ok(asked.found_in(listed.entries))
    }

    /// The values that metric points have of an attribute and that hold `search`, as far as the
    /// budget reaches. Uses `throw` on timeout (via `list_budget`) so a timed-out lookup is
    /// remembered briefly as stopped instead of caching an empty list for five minutes (#21752).
    /// When the window is split into two reads and only one times out, returns the partial values
    /// found with `is_complete = false`.
    async fn listed_of_points(
        &self,
        asked: &AskedValues<'_>,
        search: &str,
    ) -> Result<FoundList<String>, AnalyticsApiError> {
        let window = asked.window();
        let settings = list_budget(PROJECT_LIST);
        let values_in = |part: ReadWindow| {
            let mut stmt = Statement::from_sql("SELECT DISTINCT ");
            stmt.append(&attribute_value(asked.attribute));
            stmt.push_sql(&format!(" AS {VALUE} FROM "));
            self.append_to(&mut stmt, part);
            stmt.push_sql(" AND ");
            stmt.append(&rows_with_attribute(asked.attribute));
            asked.append_wanted(&mut stmt, search);
            let limit = MAX_LISTED_VALUES + 1;
            stmt.push_sql(&format!(" ORDER BY {VALUE} LIMIT {limit}"));
            stmt
        };
        let read = || async {
            let parts = window.newest_minutes_first(Utc::now().timestamp_millis());
            let statements: Vec<Statement> = parts.into_iter().map(values_in).collect();
            let reads = statements
                .iter()
                .map(|statement| self.texts(statement, &settings, VALUE));
            let results = join_all(reads).await;
            let mut found = Vec::new();
            let mut succeeded = 0usize;
            let mut timed_out = false;
            let mut first_timeout: Option<AnalyticsApiError> = None;
            for result in results {
                match result {
                    Ok(values) => {
                        succeeded += 1;
                        found.extend(values);
                    }
                    Err(err @ AnalyticsApiError::Timeout(_)) => {
                        timed_out = true;
                        if first_timeout.is_none() {
                            first_timeout = Some(err);
                        }
                    }
                    Err(err) => return Err(err),
                }
            }
            if succeeded == 0 {
                if let Some(err) = first_timeout {
                    return Err(err);
                }
            }
            let mut list = FoundList::first_of(found, MAX_LISTED_VALUES);
            if timed_out {
                list.is_complete = false;
            }
            Ok(list)
        };
        let question = asked.question("values of metric points", window, search);
        let question = self.of_these_rows(question);
        self.lists
            .list(Keep::Values, self.project_id, &question, read)
            .await
    }
}

/// What the pickers of a public dashboard's Telemetry Attribute variables offer: the values that
/// they offer somebody signed in who may read all of the project's metrics. They are read once for
/// those who ask at the same time, and kept for five minutes.
#[derive(Debug, Clone)]
pub struct VariableValues {
    lists: KeptLists,
}

impl VariableValues {
    /// Keeps them in `cache`.
    pub fn new(cache: SnappedWindowCache) -> Self {
        Self {
            lists: KeptLists::new(cache),
        }
    }

    /// Up to 100 values that `attribute` has in the metrics of `project_id` in the day before
    /// `now`, by name; of a variable with a Resource Type (`resource_scope`), on that type's
    /// telemetry. Those that hold `search` are looked up in the list that is kept: what a visitor
    /// types reads no telemetry.
    ///
    /// # Errors
    ///
    /// When there is no such attribute or type, and when ClickHouse does not answer in time.
    pub async fn of_attribute(
        &self,
        client: &ClickHouseClient,
        project_id: &str,
        attribute: &str,
        resource_scope: Option<&str>,
        search: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, AnalyticsApiError> {
        validate_attribute_key(attribute)?;
        let rows = ListedRows {
            client,
            lists: &self.lists,
            sig: SIG_METRIC,
            project_id,
            services: &TelemetryServiceFilter::default(),
            metric: None,
        };
        rows.values(&AskedValues {
            attribute,
            resource_scope: parse_dashboard_resource_scope(Some(&json!(resource_scope)))?,
            search,
            may_search_telemetry: false,
            hashed: None,
            start: now - ChronoDuration::hours(VALUES_LOOKBACK_HOURS),
            end: now,
        })
        .await
    }
}

/// Adds a window to a `WHERE`, by whole seconds.
fn append_window(stmt: &mut Statement, column: &str, window: ReadWindow) {
    for (comparison, ms) in [(">=", window.start_ms), ("<=", window.end_ms)] {
        let at = DateTime::from_timestamp_millis(ms).unwrap_or_default();
        stmt.push_sql(&format!(" AND {column} {comparison} "));
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(at));
    }
}

/// `/telemetry/<signal>/get-attributes`: the attributes the signal had in the last day.
async fn run_signal_attributes(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&state, &headers, raw_body, sig).await?;
    let rows = ListedRows::of(&state, sig, &req);
    let now = Utc::now();
    let window = ReadWindow {
        start_ms: (now - ChronoDuration::hours(24)).timestamp_millis(),
        end_ms: now.timestamp_millis(),
    };
    let statement = || {
        let mut stmt = Statement::from_sql(
            "SELECT arrayJoin(groupUniqArrayArray(attributeKeys)) AS attributeKey FROM ",
        );
        if let Some(name) = rows.measurement() {
            rows.append_measurements_to(&mut stmt, name, "attributeKeys", window);
        } else {
            window.append_newest_first(&mut stmt, rows.sorted_by(), |stmt, part, _| {
                stmt.push_sql("SELECT attributeKeys FROM ");
                rows.append_to(stmt, part);
                stmt.push_sql(" AND notEmpty(attributeKeys)");
            });
        }
        stmt.push_sql(&format!(" ORDER BY attributeKey LIMIT {MAX_ATTRIBUTES}"));
        stmt
    };
    let budget = match (rows.measurement(), &rows.metric) {
        (Some(_), _) => whole_list(),
        // Of all metrics, a small budget reaches only those that come first by name.
        (None, None) if sig.table == SIG_METRIC.table => list_budget(PROJECT_LIST),
        _ => list_budget(LOOKUP),
    };
    let settings = QuerySettings {
        // Read once an hour, so it may take the time of an explorer's own reads.
        max_execution_time_secs: QuerySettings::interactive().max_execution_time_secs,
        ..budget
    };
    let question = json!({ "list": "attributes" });
    let attributes = rows
        .kept(Keep::Names, question, settings, "attributeKey", statement)
        .await?;
    Ok(Json(json!({ "attributes": attributes })).into_response())
}

/// `/telemetry/<signal>/get-attribute-values`: values of one attribute, in the time range on
/// screen or in the last day.
async fn run_signal_attribute_values(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(
        &state,
        &headers,
        raw_body,
        sig,
        VALUES_LOOKBACK_HOURS,
    )
    .await?;
    let text = |name: &str| req.body.get(name).and_then(Value::as_str);
    let attribute = text("attributeKey")
        .filter(|key| !key.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("attributeKey is required".into()))?;
    validate_attribute_key(attribute)?;
    let resource_scope = parse_dashboard_resource_scope(req.body.get("resourceScope"))?;
    if req.start > req.end {
        return Err(AnalyticsApiError::BadData(
            "startTime must not be after endTime".into(),
        ));
    }
    let values = ListedRows::of(&state, sig, &req)
        .values(&AskedValues {
            attribute,
            resource_scope,
            search: text("searchText").map(str::trim).unwrap_or_default(),
            may_search_telemetry: true,
            hashed: req.hashed_addresses.as_ref(),
            start: req.start,
            end: req.end,
        })
        .await?;
    Ok(Json(json!({ "values": values })).into_response())
}

// ============================================================================
// Attributes Handlers
// ============================================================================

pub(super) async fn logs_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_LOG).await
}
pub(super) async fn logs_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_LOG).await
}
pub(super) async fn metrics_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_METRIC).await
}
pub(super) async fn metrics_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_METRIC).await
}
pub(super) async fn traces_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_TRACE).await
}
pub(super) async fn traces_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_TRACE).await
}
pub(super) async fn exceptions_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_EXCEPTION).await
}
pub(super) async fn exceptions_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_EXCEPTION).await
}
pub(super) async fn security_events_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_SECURITY).await
}
pub(super) async fn security_events_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_SECURITY).await
}
pub(super) async fn profiles_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_PROFILE).await
}
