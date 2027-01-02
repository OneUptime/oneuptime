//! The counts beside a list of logs, spans, exceptions or metrics: how many rows each value of a
//! facet has.
//!
//! One read counts all facets that the sums per minute know, the services among them: the
//! resource a row is filed under is one column, whatever its kind. Another counts the hosts, the
//! clusters and the other resources that rows name beside it (`resources_in_rows`). The kinds,
//! names and attributes of spans are in no sum. They are counted in the newest spans, and the
//! answer says which facets were when the range has more. A read that fails leaves the counts of
//! the others, and the answer names what was not counted.

use super::*;
use ou_db_ch::{not_by_index, ClickHouseClient};
use std::collections::BTreeSet;

/// Maximum facet keys accepted in one `/telemetry/*/facets` request.
const MAX_FACET_KEYS_PER_REQUEST: usize = 64;

/// How many of the newest spans the facets are counted in that no sum knows.
const NEWEST_SPANS: u64 = 10_000;

/// The column of the service, the host or the other resource that a row is filed under.
const RESOURCE: &str = "primaryEntityId";

/// The span types, which the pages offer as one choice: root spans, entry spans or all. Each has
/// the filter that chooses it.
const SPAN_TYPES: [(&str, &str); 2] = [("isRootSpan", "rootOnly"), ("isEntrySpan", "entryOnly")];

fn is_span_type(column: &str) -> bool {
    SPAN_TYPES.iter().any(|(name, _)| *name == column)
}

/// Whether `key` is a facet of the spans with something and those without it.
fn is_span_flag(sig: SignalSpec, key: &str) -> bool {
    sig.table == SIG_TRACE.table && (key == "hasException" || is_span_type(key))
}

/// What a request asks of its sidebar.
struct AskedFacets {
    keys: Vec<String>,
    /// The most values of one facet.
    limit: u64,
    searches: Map<String, Value>,
}

impl AskedFacets {
    fn of(body: &Map<String, Value>, default_keys: &[String]) -> Self {
        let mut seen = HashSet::new();
        Self {
            keys: extract_opt_string_vec(body, "facetKeys")
                .filter(|keys| !keys.is_empty())
                .unwrap_or_else(|| default_keys.to_vec())
                .into_iter()
                .filter(|key| seen.insert(key.clone()))
                .take(MAX_FACET_KEYS_PER_REQUEST)
                .collect(),
            limit: body
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(500)
                .clamp(1, 500),
            searches: body
                .get("facetSearchText")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// What is searched among the values of `key`.
    fn search(&self, key: &str) -> Option<&str> {
        self.searches
            .get(key)
            .or_else(|| self.searches.get(normalize_facet_key(key)))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|search| !search.is_empty())
    }
}

/// One read for the sidebar.
struct FacetRead {
    /// The facets that it counts, each with the number its rows have under `facet`.
    facets: Vec<(String, u64)>,
    /// The number of the row that says how many spans were counted, of a read of the newest.
    newest: Option<u64>,
    stmt: Statement,
    settings: QuerySettings,
}

/// What the reads found.
#[derive(Default)]
struct Counts {
    values: HashMap<String, Vec<Value>>,
    timed_out: BTreeSet<String>,
    /// Why the others were not counted, in words for the page.
    failed: BTreeMap<String, String>,
    /// How many spans a facet was counted in, when the range has more.
    sampled: BTreeMap<String, u64>,
}

pub(super) async fn run_signal_facets(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_facet_keys: &[String],
    default_hours: i64,
) -> Result<Response, AnalyticsApiError> {
    let req =
        prepare_signal_request_with_default_hours(&state, &headers, raw_body, sig, default_hours)
            .await?;
    let asked = AskedFacets::of(&req.body, default_facet_keys);

    // The resources come from Postgres, before any row is counted: one that sent nothing is
    // listed too, and a kind the project has none of costs no read of ClickHouse.
    let pool = state.pg_pool().or_else(|| headers.pg_pool());
    let listed = match pool {
        Some(pool) => {
            let facets: Vec<AskedFacet<'_>> = asked
                .keys
                .iter()
                .map(|key| AskedFacet {
                    key,
                    search: asked.search(key),
                })
                .collect();
            list_resources(pool, &req.project_id, &req.scope, &facets, asked.limit).await?
        }
        None => HashMap::new(),
    };
    let in_rows = match pool.filter(|_| is_filtered_by_resources(sig)) {
        Some(pool) => ResourcesInRows::of(pool, &req.project_id, &listed).await?,
        None => ResourcesInRows::default(),
    };

    let reads = Sidebar {
        database: state.client.database(),
        sig,
        req: &req,
        asked: &asked,
        listed: &listed,
        in_rows: &in_rows,
    }
    .reads()?;
    let has_lists = listed.values().any(|resources| !resources.is_empty());
    let counts = run_reads(&state.client, reads, has_lists).await?;
    Ok((StatusCode::OK, Json(answer(sig, &asked, listed, counts))).into_response())
}

/// The sidebar of one request.
struct Sidebar<'a> {
    database: &'a str,
    sig: SignalSpec,
    req: &'a ScopedSignalRequest,
    asked: &'a AskedFacets,
    /// The resources of each facet that is one of resources.
    listed: &'a HashMap<String, Vec<ListedResource>>,
    /// Those of them that rows name.
    in_rows: &'a ResourcesInRows,
}

impl Sidebar<'_> {
    /// As few reads as count what is asked.
    fn reads(&self) -> Result<Vec<FacetRead>, AnalyticsApiError> {
        let metrics = metric_names_of(&self.req.body);
        let are_mutable = self.sig.table == SIG_METRIC.table && all_mutable_metric_names(&metrics);

        let mut reads = Vec::new();
        let mut together = Vec::new();
        let mut named_in_rows = Vec::new();
        let mut of_the_newest = Vec::new();
        for key in &self.asked.keys {
            let resources = self.listed.get(key).map(Vec::as_slice);
            if resources.is_some_and(<[ListedResource]>::is_empty) {
                continue;
            }
            if are_mutable {
                reads.push(self.read_mutable_metrics(key, &metrics, resources)?);
            } else if self.in_rows.are_of(key) {
                named_in_rows.push(key.clone());
            } else if let Some(column) = self.shared_column(key) {
                together.push((key.clone(), column));
            } else if !self.is_in_the_newest(key) {
                reads.push(self.read_one(key)?);
            } else if self.is_column(key) && self.asked.search(key).is_none() {
                of_the_newest.push(key.clone());
            } else {
                // The newest spans that have the attribute, or a value that is searched, need
                // not be the newest of all.
                reads.push(self.read_newest(std::slice::from_ref(key))?);
            }
        }
        if !together.is_empty() {
            reads.push(self.read_together(together)?);
        }
        if !named_in_rows.is_empty() {
            reads.push(self.read_in_rows(named_in_rows)?);
        }
        if !of_the_newest.is_empty() {
            reads.push(self.read_newest(&of_the_newest)?);
        }
        Ok(reads)
    }

    /// Whether the facet is a column of the table, not an attribute.
    fn is_column(&self, key: &str) -> bool {
        self.sig.dimensions.contains(&normalize_facet_key(key))
    }

    /// The column by which the facet is counted together with others.
    fn shared_column(&self, key: &str) -> Option<&'static str> {
        if self.listed.contains_key(key) {
            return Some(RESOURCE);
        }
        // Without a list of them, only its row says of which kind a resource is.
        MinuteSums::of(self.sig)?
            .columns
            .iter()
            .copied()
            .find(|column| *column != RESOURCE && *column == key)
    }

    /// Whether the facet is counted in the newest spans alone. Every span has a service or
    /// another resource, so there the newest would tell little of the range.
    fn is_in_the_newest(&self, key: &str) -> bool {
        let key = normalize_facet_key(key);
        self.sig.table == SIG_TRACE.table
            && key != RESOURCE
            && resource_facet_service_type(key).is_none()
    }

    /// What a read may cost: the time alone for logs and exceptions, and the rows and bytes of
    /// an interactive read too for spans and metrics.
    fn settings(&self) -> QuerySettings {
        let settings = QuerySettings::interactive().with_bound_scan_memory(true);
        if [SIG_TRACE.table, SIG_METRIC.table].contains(&self.sig.table) {
            settings.with_tier(QueryGuardrailTier::Interactive)
        } else {
            settings
        }
    }

    fn push_table(&self, stmt: &mut Statement) {
        stmt.push_identifier(self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.sig.table);
    }

    /// Counts the facets that are a column of the sums, and the resources of every kind.
    fn read_together(
        &self,
        facets: Vec<(String, &'static str)>,
    ) -> Result<FacetRead, AnalyticsApiError> {
        let mut columns: Vec<&'static str> = Vec::new();
        for &(_, column) in &facets {
            if !columns.contains(&column) {
                columns.push(column);
            }
        }
        let place = |column: &str| columns.iter().position(|asked| *asked == column);

        // How many spans each type has does not depend on the type that is chosen: the page shows
        // the three numbers side by side. The other facets count the chosen type alone.
        let types: Vec<String> = SPAN_TYPES
            .iter()
            .filter_map(|(column, _)| place(column).map(|place| place.to_string()))
            .collect();
        let mut filters = self.req.body.clone();
        let mut chosen = Vec::new();
        if !types.is_empty() {
            for (column, filter) in SPAN_TYPES {
                if filters.remove(filter) == Some(Value::Bool(true)) {
                    chosen.push(column);
                }
            }
        }
        let mut counted_by = columns.clone();
        counted_by.extend(chosen.iter().filter(|column| !columns.contains(*column)));

        let mut stmt = Statement::from_sql(format!(
            "SELECT facet, value, sum({COUNTED}) AS count FROM "
        ));
        CountedRows {
            database: self.database,
            sig: self.sig,
            req: self.req,
            filters: &filters,
            columns: &counted_by,
            by_minute: false,
        }
        .push_to(&mut stmt)?;
        let values: Vec<String> = columns
            .iter()
            .map(|column| format!("ifNull(toString({column}), '')"))
            .collect();
        push_facets(&mut stmt, &values);
        if !chosen.is_empty() {
            stmt.push_sql(&format!(
                " AND (facet IN ({}) OR ({}))",
                types.join(", "),
                chosen.join(" AND ")
            ));
        }
        let mut numbered = Vec::with_capacity(facets.len());
        for (key, column) in facets {
            let place = place(column).unwrap_or_default();
            // The names of resources were searched in their list already, and a flag has two
            // values to choose from.
            let search = self
                .asked
                .search(&key)
                .filter(|_| column != RESOURCE && !is_span_flag(self.sig, column));
            if let Some(search) = search {
                stmt.push_sql(&format!(" AND (facet != {place} OR "));
                append_ilike_with_hashed(&mut stmt, "value", search, None);
                stmt.push_sql(")");
            }
            numbered.push((key, place as u64));
        }
        stmt.push_sql(" GROUP BY facet, value ORDER BY facet, count DESC, value");
        Ok(FacetRead {
            facets: numbered,
            newest: None,
            stmt,
            settings: self.settings().with_projections(true),
        })
    }

    /// Counts the resources that rows name: of each as many rows as the filter by it keeps.
    fn read_in_rows(&self, facets: Vec<String>) -> Result<FacetRead, AnalyticsApiError> {
        let mut stmt = Statement::new();
        self.in_rows.push_counts(&mut stmt, |stmt| {
            self.push_table(stmt);
            self.push_filters(stmt, &[])
        })?;
        Ok(FacetRead {
            facets: facets.into_iter().map(|key| (key, 0)).collect(),
            newest: None,
            stmt,
            settings: ResourcesInRows::limited(self.settings()),
        })
    }

    /// Counts facets that the sums do not know in the newest spans that have them. ClickHouse
    /// stops at the last of those, however many more the range has.
    fn read_newest(&self, keys: &[String]) -> Result<FacetRead, AnalyticsApiError> {
        let mut stmt = Statement::from_sql("SELECT facet, value, count() AS count FROM (SELECT ");
        for (place, key) in keys.iter().enumerate() {
            stmt.push_sql(if place == 0 { "ifNull(" } else { ", ifNull(" });
            push_dimension(&mut stmt, self.sig, key)?;
            stmt.push_sql(&format!(", '') AS value{place}"));
        }
        stmt.push_sql(" FROM ");
        self.push_table(&mut stmt);
        self.push_filters(&mut stmt, keys)?;
        stmt.push_sql(&format!(
            " ORDER BY {} DESC LIMIT {NEWEST_SPANS})",
            self.sig.ts_col
        ));
        let mut values: Vec<String> = (0..keys.len())
            .map(|place| format!("value{place}"))
            .collect();
        values.push("'all'".to_string());
        push_facets(&mut stmt, &values);
        stmt.push_sql(&format!(
            " GROUP BY facet, value ORDER BY facet, count DESC, value LIMIT {} BY facet",
            self.asked.limit
        ));
        Ok(FacetRead {
            facets: keys.iter().cloned().zip(0..).collect(),
            newest: Some(keys.len() as u64),
            stmt,
            settings: QuerySettings {
                stops_at_limit: true,
                ..self.settings()
            },
        })
    }

    /// Counts every row of the range that has the facet.
    fn read_one(&self, key: &str) -> Result<FacetRead, AnalyticsApiError> {
        let mut stmt = Statement::from_sql("SELECT ");
        push_dimension(&mut stmt, self.sig, key)?;
        stmt.push_sql(" AS value, count() AS count FROM ");
        self.push_table(&mut stmt);
        self.push_filters(&mut stmt, &[key.to_string()])?;
        self.push_values(&mut stmt);
        Ok(self.read_of(key, stmt))
    }

    fn read_of(&self, key: &str, stmt: Statement) -> FacetRead {
        FacetRead {
            facets: vec![(key.to_string(), 0)],
            newest: None,
            stmt,
            settings: self.settings(),
        }
    }

    /// Ends the statement of one facet: its values with the most rows first.
    fn push_values(&self, stmt: &mut Statement) {
        stmt.push_sql(&format!(
            " GROUP BY value HAVING value != '' ORDER BY count DESC LIMIT {}",
            self.asked.limit
        ));
    }

    /// Keeps the rows of the request that have a value of each of `keys`, one that is searched.
    fn push_filters(&self, stmt: &mut Statement, keys: &[String]) -> Result<(), AnalyticsApiError> {
        let hashed = self.req.hashed_addresses.as_ref();
        append_common_where(stmt, self.sig, self.req, |filters| {
            append_resource_dimension_filters(&mut filters.values, keys);
            append_originals_only(&mut filters.values, self.sig);
            append_signal_filters(filters, self.sig, &self.req.body, hashed)?;
            append_attribute_dimension_filters(&mut filters.attributes, self.sig, keys);
            for key in keys {
                self.push_search(filters, key);
            }
            Ok(())
        })
    }

    fn push_search(&self, filters: &mut Filters, key: &str) {
        let Some(search) = self.asked.search(key) else {
            return;
        };
        let hashed = self.req.hashed_addresses.as_ref();
        let key = normalize_facet_key(key);
        if resource_facet_service_type(key).is_some() {
            let stmt = filters.searches_for(search);
            stmt.push_sql(" AND ");
            append_ilike_with_hashed(stmt, "toString(primaryEntityId)", search, None);
        } else if self.is_column(key) {
            // A span's name may hold an address.
            let hashed = hashed.filter(|_| key == "name");
            // Cast, as `text_of_row` does it: `toString` leaves a column of few values its list.
            let text = format!("CAST({key}, 'Nullable(String)')");
            let mut searched = Statement::new();
            append_ilike_with_hashed(&mut searched, &text, search, hashed);
            let stmt = filters.searches_for(search);
            stmt.push_sql(" AND ");
            stmt.append(&not_by_index(&searched, None));
        } else {
            filters.searches.push_sql(" AND ");
            append_attr_ilike_with_hashed(&mut filters.searches, key, search, hashed);
        }
    }

    /// Counts a facet of the metrics whose points may change after they were written: of each
    /// point its newest version.
    fn read_mutable_metrics(
        &self,
        key: &str,
        metrics: &[String],
        resources: Option<&[ListedResource]>,
    ) -> Result<FacetRead, AnalyticsApiError> {
        let name = normalize_facet_key(key);
        let kind = resource_facet_service_type(name);
        let is_attribute = kind.is_none() && !self.is_column(key);

        let mut stmt = Statement::from_sql("SELECT ");
        push_dimension(&mut stmt, self.sig, key)?;
        stmt.push_sql(
            " AS value, count() AS count FROM (\
             SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
             argMax(time, version) AS time, \
             argMax(attributes, version) AS attributes, \
             argMax(attributeKeys, version) AS attributeKeys, \
             argMax(retentionDate, version) AS retentionDate, \
             argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(self.database);
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.req.project_id.clone());
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(metrics, ParamOptions::plain());
        self.req
            .service_filter
            .append_to_statement(&mut stmt, RESOURCE);
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
        );
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(self.req.start),
        );
        stmt.push_sql(" AND time <= ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(self.req.end),
        );
        if let Some(kind) = kind {
            append_primary_entity_type_is(&mut stmt, kind, true);
        } else if name == RESOURCE {
            append_primary_entity_type_is_service(&mut stmt, true);
        }
        let mut filters = Filters::default();
        filters.push_attributes(&self.req.body)?;
        if is_attribute {
            filters.attributes.push_sql(" AND ");
            filters.attributes.append(&has_attribute(name));
        }
        if let Some(resources) = resources {
            // Searched already, by what people call them.
            let stmt = &mut filters.values;
            stmt.push_sql(" AND primaryEntityId IN ");
            stmt.push_text_array_param(&ids_of(resources), ParamOptions::plain());
        } else {
            self.push_search(&mut filters, key);
        }
        filters.append_to(&mut stmt);
        self.push_values(&mut stmt);
        Ok(self.read_of(key, stmt))
    }
}

/// Makes a row of each of `values`, with its number under `facet`, and leaves out the empty ones.
fn push_facets(stmt: &mut Statement, values: &[String]) {
    let numbers: Vec<String> = (0..values.len()).map(|number| number.to_string()).collect();
    stmt.push_sql(&format!(
        " ARRAY JOIN [{}] AS facet, [{}] AS value WHERE value != ''",
        numbers.join(", "),
        values.join(", ")
    ));
}

/// Runs the reads side by side, so that a slow one holds up no other. One that fails leaves the
/// counts of the others. When every one of them does, the request fails with what one says,
/// unless the range is too large for them and there are resources to list without a count.
async fn run_reads(
    client: &ClickHouseClient,
    reads: Vec<FacetRead>,
    has_lists: bool,
) -> Result<Counts, AnalyticsApiError> {
    let asked = reads.len();
    let mut running = JoinSet::new();
    for read in reads {
        let client = client.clone();
        ou_runtime::requests::spawn_in(&mut running, async move {
            let rows = client
                .query_statement_json_values(&read.stmt, &read.settings)
                .await;
            (read, rows)
        });
    }

    let mut counts = Counts::default();
    let mut refused = Vec::new();
    while let Some(joined) = running.join_next().await {
        let (read, rows) = joined.map_err(|error| {
            AnalyticsApiError::Internal(format!("Facet query task failed: {error}"))
        })?;
        match rows {
            Ok(rows) => counts.take(read, &rows),
            Err(error) if error.is_timeout() => {
                counts
                    .timed_out
                    .extend(read.facets.into_iter().map(|(key, _)| key));
            }
            Err(error) => refused.push((read, AnalyticsApiError::from(error))),
        }
    }
    let is_too_large = |error: &AnalyticsApiError| matches!(error, AnalyticsApiError::TooLarge(_));
    let is_answered = has_lists && refused.iter().all(|(_, error)| is_too_large(error));
    if asked > 0 && refused.len() == asked && !is_answered {
        return Err(refused.swap_remove(0).1);
    }
    for (read, error) in refused {
        let facets: Vec<String> = read.facets.into_iter().map(|(key, _)| key).collect();
        let reason = match error {
            // The page has words of its own for what the server cannot explain.
            AnalyticsApiError::Internal(detail) => {
                tracing::error!(error = %detail, ?facets, "a count of a sidebar failed");
                String::new()
            }
            error => error.to_string(),
        };
        counts
            .failed
            .extend(facets.into_iter().map(|key| (key, reason.clone())));
    }
    Ok(counts)
}

impl Counts {
    fn take(&mut self, read: FacetRead, rows: &[Value]) {
        let mut by_facet: HashMap<u64, Vec<Value>> = HashMap::new();
        for row in rows {
            by_facet
                .entry(json_to_u64(row.get("facet")))
                .or_default()
                .push(json!({
                    "value": row["value"].as_str().unwrap_or(""),
                    "count": json_to_u64(row.get("count")),
                }));
        }
        let spans = read
            .newest
            .and_then(|number| by_facet.remove(&number)?.into_iter().next())
            .map(|row| json_to_u64(row.get("count")))
            .filter(|spans| *spans >= NEWEST_SPANS);
        for (key, number) in read.facets {
            if let Some(spans) = spans {
                self.sampled.insert(key.clone(), spans);
            }
            let values = by_facet.get(&number).cloned().unwrap_or_default();
            self.values.insert(key, values);
        }
    }
}

/// The spans with a flag and those without it, each counted also when there is none.
fn flag_values(counted: &[Value]) -> Vec<Value> {
    ["true", "false"]
        .into_iter()
        .map(|flag| {
            let found = counted.iter().find(|value| value["value"] == flag);
            found
                .cloned()
                .unwrap_or_else(|| json!({ "value": flag, "count": 0 }))
        })
        .collect()
}

fn answer(
    sig: SignalSpec,
    asked: &AskedFacets,
    mut listed: HashMap<String, Vec<ListedResource>>,
    mut counts: Counts,
) -> Value {
    let most = usize::try_from(asked.limit).unwrap_or(usize::MAX);
    let mut facets = Map::new();
    for key in &asked.keys {
        let counted = counts.values.remove(key);
        let values = match (listed.remove(key), counted) {
            (Some(resources), counted) => with_counts(resources, &counted.unwrap_or_default()),
            (None, Some(counted)) if is_span_flag(sig, key) => flag_values(&counted),
            (None, counted) => {
                let mut values = counted.unwrap_or_default();
                values.truncate(most);
                values
            }
        };
        facets.insert(key.clone(), Value::Array(values));
    }
    json!({
        "facets": facets,
        "timedOutFacets": counts.timed_out,
        "failedFacets": counts.failed,
        "sampledFacets": counts.sampled,
    })
}
