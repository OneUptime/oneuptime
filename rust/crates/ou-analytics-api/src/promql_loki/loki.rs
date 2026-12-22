//! LogQL parser, ClickHouse translator, and Loki HTTP API v1 handlers.

use super::*;

// ============================================================================
// 4. LogQL Parser, ClickHouse Translator & Loki HTTP API v1 Handlers
// ============================================================================

/// LogQL line filter operator (`|=`, `!=`, `|~`, `!~`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineFilterOp {
    /// `|=` (contains substring)
    Contains,
    /// `!=` (does not contain substring)
    NotContains,
    /// `|~` (matches regex)
    Regex,
    /// `!~` (does not match regex)
    NotRegex,
}

/// One LogQL line filter stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineFilter {
    /// Filter operator.
    pub op: LineFilterOp,
    /// Pattern text.
    pub pattern: String,
}

/// A post-selector LogQL pipeline stage (`| json`, `| logfmt`, `| label="v"`, `| line_format`, `| unwrap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogPipelineStage {
    /// `| json`
    Json,
    /// `| logfmt`
    Logfmt,
    /// `| <label> <op> "<val>"` (post-parser label filter)
    LabelFilter(LabelMatcher),
    /// `| line_format "<template>"`
    LineFormat(String),
    /// `| unwrap <label>` (numeric metric extraction)
    Unwrap(String),
}

/// A parsed LogQL log-stream pipeline (`{k="v"} |= "err" != "health" | json | status="500"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPipeline {
    /// Stream label matchers.
    pub matchers: Vec<LabelMatcher>,
    /// Ordered line filters.
    pub line_filters: Vec<LineFilter>,
    /// Ordered parser, label-filter, format, and unwrap stages.
    pub stages: Vec<LogPipelineStage>,
}

/// Supported LogQL metric range functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogMetricFn {
    /// `rate(log_pipeline[5m])`
    Rate,
    /// `count_over_time(log_pipeline[5m])`
    CountOverTime,
    /// `bytes_rate(log_pipeline[5m])`
    BytesRate,
    /// `bytes_over_time(log_pipeline[5m])`
    BytesOverTime,
    /// `sum_over_time(log_pipeline | unwrap x [5m])`
    SumOverTime,
    /// `avg_over_time(log_pipeline | unwrap x [5m])`
    AvgOverTime,
    /// `min_over_time(log_pipeline | unwrap x [5m])`
    MinOverTime,
    /// `max_over_time(log_pipeline | unwrap x [5m])`
    MaxOverTime,
}

/// Top-level parsed LogQL query (either raw log stream lines or a metric query).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogQLExpr {
    /// Log lines query (`{service="api"} |= "error"`).
    Logs(LogPipeline),
    /// Metric query (`rate({service="api"} |= "error" [5m])` or `sum by (level) (count_over_time(...))`).
    Metric {
        /// Optional outer aggregation (`sum`/`avg`/`min`/`max`/`count`/`topk`/`bottomk`).
        outer_agg: Option<(PromAggOp, Option<Grouping>, Option<usize>)>,
        /// Range function (`rate`, `count_over_time`, `bytes_rate`, `sum_over_time`, ...).
        func: LogMetricFn,
        /// Underlying log stream pipeline.
        pipeline: LogPipeline,
        /// Range duration in milliseconds.
        range_ms: i64,
    },
}

/// Parses a LogQL query string into a `LogQLExpr`.
pub fn parse_logql(input: &str) -> Result<LogQLExpr, String> {
    let mut p = PromParser::new(input);
    p.skip_ws();
    if p.peek_char() == Some('{') {
        let pipeline = parse_log_pipeline(&mut p)?;
        p.skip_ws();
        if !p.is_eof() {
            return Err(format!("unexpected trailing LogQL input: {:?}", p.rest()));
        }
        return Ok(LogQLExpr::Logs(pipeline));
    }

    let first_ident = p.parse_ident()?;
    if let Some(agg_op) = parse_agg_op(&first_ident) {
        let mut grouping = p.try_parse_grouping()?;
        if !p.consume_str("(") {
            return Err("expected '(' after LogQL aggregation".to_string());
        }
        let param_k = if matches!(agg_op, PromAggOp::Topk | PromAggOp::Bottomk) {
            let PromExpr::Number(n) = p.parse_number()? else {
                return Err("expected k in topk/bottomk".to_string());
            };
            if !p.consume_str(",") {
                return Err("expected ',' after k in topk/bottomk".to_string());
            }
            Some((n.max(1.0) as usize).min(1000))
        } else {
            None
        };
        let inner_fn = p.parse_ident()?;
        let (func, pipeline, range_ms) = parse_log_metric_call(&mut p, &inner_fn)?;
        if !p.consume_str(")") {
            return Err("expected ')' closing LogQL aggregation".to_string());
        }
        if grouping.is_none() {
            grouping = p.try_parse_grouping()?;
        }
        p.skip_ws();
        if !p.is_eof() {
            return Err(format!("unexpected trailing LogQL input: {:?}", p.rest()));
        }
        return Ok(LogQLExpr::Metric {
            outer_agg: Some((agg_op, grouping, param_k)),
            func,
            pipeline,
            range_ms,
        });
    }

    let (func, pipeline, range_ms) = parse_log_metric_call(&mut p, &first_ident)?;
    p.skip_ws();
    if !p.is_eof() {
        return Err(format!("unexpected trailing LogQL input: {:?}", p.rest()));
    }
    Ok(LogQLExpr::Metric {
        outer_agg: None,
        func,
        pipeline,
        range_ms,
    })
}

pub(super) fn parse_log_metric_call(
    p: &mut PromParser<'_>,
    func_name: &str,
) -> Result<(LogMetricFn, LogPipeline, i64), String> {
    let func = match func_name.to_ascii_lowercase().as_str() {
        "rate" => LogMetricFn::Rate,
        "count_over_time" => LogMetricFn::CountOverTime,
        "bytes_rate" => LogMetricFn::BytesRate,
        "bytes_over_time" => LogMetricFn::BytesOverTime,
        "sum_over_time" => LogMetricFn::SumOverTime,
        "avg_over_time" => LogMetricFn::AvgOverTime,
        "min_over_time" => LogMetricFn::MinOverTime,
        "max_over_time" => LogMetricFn::MaxOverTime,
        other => return Err(format!("unsupported LogQL function: {other}")),
    };
    if !p.consume_str("(") {
        return Err(format!("expected '(' after {func_name}"));
    }
    let pipeline = parse_log_pipeline(p)?;
    if !p.consume_str("[") {
        return Err(format!("expected '[<range>]' inside {func_name}(...)"));
    }
    let dur_start = p.pos;
    while let Some(ch) = p.rest().chars().next() {
        if ch == ']' {
            break;
        }
        p.pos += ch.len_utf8();
    }
    let dur_str = &p.src[dur_start..p.pos];
    if !p.consume_str("]") {
        return Err("unclosed '[' in LogQL range".to_string());
    }
    let range_ms = parse_duration_ms(dur_str)?;
    if !p.consume_str(")") {
        return Err(format!("expected ')' closing {func_name}"));
    }
    Ok((func, pipeline, range_ms))
}

pub(super) fn parse_log_pipeline(p: &mut PromParser<'_>) -> Result<LogPipeline, String> {
    let matchers = p.parse_label_matchers()?;
    let mut line_filters = Vec::new();
    let mut stages = Vec::new();
    loop {
        p.skip_ws();
        if p.consume_str("|=") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::Contains,
                pattern,
            });
            continue;
        }
        if p.consume_str("!=") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::NotContains,
                pattern,
            });
            continue;
        }
        if p.consume_str("|~") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::Regex,
                pattern,
            });
            continue;
        }
        if p.consume_str("!~") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::NotRegex,
                pattern,
            });
            continue;
        }
        if p.consume_str("|") {
            let kw = p.parse_ident()?;
            match kw.to_ascii_lowercase().as_str() {
                "json" => stages.push(LogPipelineStage::Json),
                "logfmt" => stages.push(LogPipelineStage::Logfmt),
                "line_format" => {
                    let tmpl = p.parse_quoted_string()?;
                    stages.push(LogPipelineStage::LineFormat(tmpl));
                }
                "unwrap" => {
                    let label = p.parse_ident()?;
                    stages.push(LogPipelineStage::Unwrap(label));
                }
                _ => {
                    // Label filter stage: `| label = "val"` / `!=` / `=~` / `!~`
                    p.skip_ws();
                    let op = if p.consume_str("=~") {
                        MatchOp::RegexEq
                    } else if p.consume_str("!~") {
                        MatchOp::RegexNeq
                    } else if p.consume_str("!=") {
                        MatchOp::Neq
                    } else if p.consume_str("=") {
                        MatchOp::Eq
                    } else {
                        return Err(format!(
                            "unexpected LogQL pipeline stage or missing operator after {kw:?}"
                        ));
                    };
                    let value = p.parse_quoted_string()?;
                    stages.push(LogPipelineStage::LabelFilter(LabelMatcher {
                        name: kw,
                        op,
                        value,
                    }));
                }
            }
            continue;
        }
        break;
    }
    Ok(LogPipeline {
        matchers,
        line_filters,
        stages,
    })
}

pub(super) fn parse_logfmt_line(line: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut chars = line.char_indices().peekable();
    while let Some(&(idx, ch)) = chars.peek() {
        if ch.is_ascii_whitespace() {
            chars.next();
            continue;
        }
        let k_start = idx;
        let mut eq_idx = None;
        while let Some(&(i, c)) = chars.peek() {
            if c == '=' {
                eq_idx = Some(i);
                chars.next();
                break;
            }
            if c.is_ascii_whitespace() {
                break;
            }
            chars.next();
        }
        let Some(eq_pos) = eq_idx else {
            continue;
        };
        let key = line[k_start..eq_pos].trim();
        let val = match chars.peek().copied() {
            Some((_, '"')) => {
                chars.next(); // consume opening '"'
                let mut buf = String::new();
                while let Some((_, c)) = chars.next() {
                    if c == '\\' {
                        if let Some((_, esc)) = chars.next() {
                            match esc {
                                'n' => buf.push('\n'),
                                'r' => buf.push('\r'),
                                't' => buf.push('\t'),
                                '"' => buf.push('"'),
                                '\\' => buf.push('\\'),
                                other => buf.push(other),
                            }
                        }
                    } else if c == '"' {
                        break;
                    } else {
                        buf.push(c);
                    }
                }
                buf
            }
            Some((v_start, _)) => {
                let mut v_end = line.len();
                while let Some(&(i, c)) = chars.peek() {
                    if c.is_ascii_whitespace() {
                        v_end = i;
                        break;
                    }
                    chars.next();
                }
                line[v_start..v_end].to_string()
            }
            None => String::new(),
        };
        if !key.is_empty() {
            out.insert(key.to_string(), val);
        }
    }
    out
}

/// Applies post-selector LogQL pipeline stages (`json`, `logfmt`, label filters, `line_format`)
/// to a single log entry, returning `None` if filtered out, or `Some((body, labels, unwrapped))`.
pub(super) fn apply_log_pipeline_stages(
    stages: &[LogPipelineStage],
    mut body: String,
    mut labels: LabelMap,
) -> Option<(String, LabelMap, Option<f64>)> {
    let mut unwrapped: Option<f64> = None;
    for stage in stages {
        match stage {
            LogPipelineStage::Json => {
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&body) {
                    for (k, v) in map {
                        let s = match v {
                            Value::String(s) => s,
                            Value::Number(n) => n.to_string(),
                            Value::Bool(b) => b.to_string(),
                            _ => continue,
                        };
                        labels.insert(k, s);
                    }
                }
            }
            LogPipelineStage::Logfmt => {
                for (k, v) in parse_logfmt_line(&body) {
                    labels.insert(k, v);
                }
            }
            LogPipelineStage::LabelFilter(m) => {
                let actual = labels.get(&m.name).map(String::as_str).unwrap_or("");
                let matched = match m.op {
                    MatchOp::Eq => actual == m.value,
                    MatchOp::Neq => actual != m.value,
                    MatchOp::RegexEq => simple_regex_full_match(&m.value, actual),
                    MatchOp::RegexNeq => !simple_regex_full_match(&m.value, actual),
                };
                if !matched {
                    return None;
                }
            }
            LogPipelineStage::LineFormat(tmpl) => {
                let mut formatted = tmpl.clone();
                for (k, v) in &labels {
                    formatted = formatted
                        .replace(&format!("{{{{ .{k} }}}}"), v)
                        .replace(&format!("{{{{.{k}}}}}"), v);
                }
                body = formatted;
            }
            LogPipelineStage::Unwrap(label) => {
                unwrapped = labels
                    .remove(label)
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite());
            }
        }
    }
    Some((body, labels, unwrapped))
}

/// Builds a parameterized ClickHouse `WHERE` filter over `LogItemV3` for a LogQL pipeline.
/// Uses case-sensitive `position()` for `|=` / `!=` and full-string anchored `^(?:...)$`
/// regexes for label matchers (`#14437`).
pub fn build_logql_where_sql(
    stmt: &mut Statement,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    pipeline: &LogPipeline,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(stmt, "primaryEntityId");

    for matcher in &pipeline.matchers {
        let is_level = matches!(
            matcher.name.as_str(),
            "detected_level" | "level" | "severity"
        );
        if is_level {
            match matcher.op {
                MatchOp::Eq => {
                    stmt.push_sql(" AND lowerUTF8(coalesce(severityText, '')) = lowerUTF8(");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                MatchOp::Neq => {
                    stmt.push_sql(" AND lowerUTF8(coalesce(severityText, '')) != lowerUTF8(");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                MatchOp::RegexEq => {
                    stmt.push_sql(" AND match(coalesce(severityText, ''), ");
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
                MatchOp::RegexNeq => {
                    stmt.push_sql(" AND NOT match(coalesce(severityText, ''), ");
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
            }
            continue;
        }
        match matcher.op {
            MatchOp::Eq => {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("] = ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
            }
            MatchOp::Neq => {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("] != ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
            }
            MatchOp::RegexEq => {
                stmt.push_sql(" AND match(attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("], ");
                stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
                stmt.push_sql(")");
            }
            MatchOp::RegexNeq => {
                stmt.push_sql(" AND NOT match(attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("], ");
                stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
    }

    for lf in &pipeline.line_filters {
        match lf.op {
            LineFilterOp::Contains => {
                // LogQL `|=` is case-sensitive substring match.
                stmt.push_sql(" AND position(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(") > 0");
            }
            LineFilterOp::NotContains => {
                // LogQL `!=` is case-sensitive non-contains match.
                stmt.push_sql(" AND position(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(") = 0");
            }
            LineFilterOp::Regex => {
                stmt.push_sql(" AND match(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(")");
            }
            LineFilterOp::NotRegex => {
                stmt.push_sql(" AND NOT match(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
    }
}

pub(super) fn loki_text_error(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("{msg}\n"),
    )
        .into_response()
}

pub(super) async fn authorize_loki_caller(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
) -> Result<(String, TelemetryServiceFilter), Response> {
    authorize_counted_read(state, headers, CompatibleQueryApi::Loki).await
}

pub(super) fn parse_loki_time_ns(raw: Option<&String>, default_ns: i128) -> Result<i128, String> {
    let Some(s) = raw.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return Ok(default_ns);
    };
    if let Ok(int_val) = s.parse::<i128>() {
        if int_val < 0 {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        let ns = if s.len() <= 10 {
            int_val
                .checked_mul(1_000_000_000)
                .ok_or_else(|| format!("could not parse Loki timestamp {s:?}"))?
        } else {
            int_val
        };
        if !(MIN_VALID_TIMESTAMP_NS..=MAX_VALID_TIMESTAMP_NS).contains(&ns) {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        return Ok(ns);
    }
    if let Ok(secs) = s.parse::<f64>() {
        let ns_f = secs * 1_000_000_000.0;
        if !ns_f.is_finite()
            || ns_f < MIN_VALID_TIMESTAMP_NS as f64
            || ns_f > MAX_VALID_TIMESTAMP_NS as f64
        {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        let ns = ns_f.round() as i128;
        if !(MIN_VALID_TIMESTAMP_NS..=MAX_VALID_TIMESTAMP_NS).contains(&ns) {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        return Ok(ns);
    }
    let dt = parse_datetime_str(s).map_err(|_| format!("could not parse Loki timestamp {s:?}"))?;
    let ns = i128::from(dt.timestamp()) * 1_000_000_000 + i128::from(dt.timestamp_subsec_nanos());
    if !(MIN_VALID_TIMESTAMP_NS..=MAX_VALID_TIMESTAMP_NS).contains(&ns) {
        return Err(format!("could not parse Loki timestamp {s:?}"));
    }
    Ok(ns)
}

pub(super) fn ns_to_utc(ns: i128) -> DateTime<Utc> {
    let secs = (ns / 1_000_000_000) as i64;
    let nanos = (ns % 1_000_000_000).unsigned_abs() as u32;
    Utc.timestamp_opt(secs, nanos)
        .single()
        .unwrap_or_else(Utc::now)
}

pub(super) async fn loki_query(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return loki_text_error(StatusCode::BAD_REQUEST, "query parameter is required");
    };
    let parsed = match parse_logql(query_str) {
        Ok(q) => q,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let eval_ns = match parse_loki_time_ns(params.get("time"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };

    match parsed {
        LogQLExpr::Logs(_) => loki_text_error(
            StatusCode::BAD_REQUEST,
            "log queries are only supported on /query_range; use rate() or count_over_time() for /query",
        ),
        LogQLExpr::Metric {
            outer_agg,
            func,
            pipeline,
            range_ms,
        } => {
            let start = ns_to_utc(eval_ns.saturating_sub(i128::from(range_ms) * 1_000_000).max(0));
            let end = ns_to_utc(eval_ns);
            run_loki_metric_query(&LokiMetricQuery {
                state: &state,
                project_id: &project_id,
                filter: &filter,
                pipeline: &pipeline,
                func,
                outer_agg: outer_agg.as_ref(),
                start,
                end,
                range_ms,
                step_ms: None,
                as_matrix: false,
            })
            .await
        }
    }
}

pub(super) async fn loki_query_range(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return loki_text_error(StatusCode::BAD_REQUEST, "query parameter is required");
    };
    let parsed = match parse_logql(query_str) {
        Ok(q) => q,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };

    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end_ns = match parse_loki_time_ns(params.get("end"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let start_ns = match parse_loki_time_ns(
        params.get("start"),
        end_ns.saturating_sub(3_600_000_000_000).max(0),
    ) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    if end_ns < start_ns {
        return loki_text_error(
            StatusCode::BAD_REQUEST,
            "end timestamp must not be before start timestamp",
        );
    }
    let start = ns_to_utc(start_ns);
    let end = ns_to_utc(end_ns);

    match parsed {
        LogQLExpr::Logs(pipeline) => {
            let limit = params
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(LOKI_DEFAULT_LIMIT)
                .clamp(1, LOKI_MAX_LIMIT);
            let forward = params
                .get("direction")
                .is_some_and(|d| d.eq_ignore_ascii_case("forward"));
            let order = if forward { "ASC" } else { "DESC" };

            let mut stmt = Statement::from_sql(
                "SELECT time, timeUnixNano, severityText, body, attributes FROM ",
            );
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".LogItemV3");
            build_logql_where_sql(&mut stmt, &project_id, &filter, &pipeline, start, end);
            stmt.push_sql(&format!(" ORDER BY time {order} LIMIT {limit}"));

            let rows = match state
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await
            {
                Ok(r) => r,
                Err(e) if e.is_timeout() => {
                    return loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out");
                }
                Err(e) => {
                    return unexplained_failure(&e, None);
                }
            };

            let mut streams: LogStreamMap = BTreeMap::new();
            for row in &rows {
                let mut stream_labels = BTreeMap::new();
                if let Some(sev) = row.get("severityText").and_then(Value::as_str) {
                    if !sev.is_empty() {
                        stream_labels.insert("detected_level".to_string(), sev.to_lowercase());
                    }
                }
                if let Some(attrs) = row.get("attributes").and_then(Value::as_object) {
                    for (k, v) in attrs {
                        if let Some(s) = v.as_str() {
                            stream_labels.insert(k.clone(), s.to_string());
                        }
                    }
                }
                let ts_ns = row
                    .get("timeUnixNano")
                    .and_then(|v| {
                        v.as_str()
                            .map(ToString::to_string)
                            .or_else(|| v.as_u64().map(|n| n.to_string()))
                    })
                    .unwrap_or_else(|| end_ns.to_string());
                let body = row
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let Some((body, stream_labels, _)) =
                    apply_log_pipeline_stages(&pipeline.stages, body, stream_labels)
                else {
                    continue;
                };
                let sig = labels_signature(&stream_labels);
                streams
                    .entry(sig)
                    .or_insert_with(|| (stream_labels, Vec::new()))
                    .1
                    .push([ts_ns, body]);
            }

            let result: Vec<Value> = streams
                .into_values()
                .map(|(labels, values)| json!({ "stream": labels, "values": values }))
                .collect();
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": { "resultType": "streams", "result": result } })),
            )
                .into_response()
        }
        LogQLExpr::Metric {
            outer_agg,
            func,
            pipeline,
            range_ms,
        } => {
            let step_ms = match params.get("step").map(|s| parse_duration_ms(s)).transpose() {
                Ok(Some(ms)) if ms > 0 => Some(ms),
                Ok(None) => None,
                _ => return loki_text_error(StatusCode::BAD_REQUEST, "invalid step parameter"),
            };
            run_loki_metric_query(&LokiMetricQuery {
                state: &state,
                project_id: &project_id,
                filter: &filter,
                pipeline: &pipeline,
                func,
                outer_agg: outer_agg.as_ref(),
                start,
                end,
                range_ms,
                step_ms,
                as_matrix: true,
            })
            .await
        }
    }
}

pub(super) struct LokiMetricQuery<'a> {
    pub(super) state: &'a AnalyticsApiState,
    pub(super) project_id: &'a str,
    pub(super) filter: &'a TelemetryServiceFilter,
    pub(super) pipeline: &'a LogPipeline,
    pub(super) func: LogMetricFn,
    pub(super) outer_agg: Option<&'a (PromAggOp, Option<Grouping>, Option<usize>)>,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    pub(super) range_ms: i64,
    pub(super) step_ms: Option<i64>,
    pub(super) as_matrix: bool,
}

pub(super) async fn run_loki_metric_query(query: &LokiMetricQuery<'_>) -> Response {
    let LokiMetricQuery {
        state,
        project_id,
        filter,
        pipeline,
        func,
        outer_agg,
        start,
        end,
        range_ms,
        step_ms,
        as_matrix,
    } = *query;
    let range_secs = (range_ms as f64 / 1000.0).max(1.0);
    let needs_post_stages = !pipeline.stages.is_empty()
        || matches!(
            func,
            LogMetricFn::SumOverTime
                | LogMetricFn::AvgOverTime
                | LogMetricFn::MinOverTime
                | LogMetricFn::MaxOverTime
        );

    let grouping_opt = outer_agg.and_then(|(_, g, _)| g.as_ref());
    let extra_group_labels: Vec<String> = match grouping_opt {
        Some(Grouping::By(cols)) => cols
            .iter()
            .filter(|c| !matches!(c.as_str(), "detected_level" | "level" | "severity"))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };

    let mut series: Vec<EvalSeries> = if needs_post_stages {
        // Fetch matching rows over [start - range_ms, end] to run pipeline stages (`| json`, `| logfmt`, `| unwrap`).
        let fetch_start = if as_matrix {
            start
                .timestamp_millis()
                .checked_sub(range_ms)
                .and_then(DateTime::from_timestamp_millis)
                .unwrap_or(start)
        } else {
            start
        };
        let mut stmt = Statement::from_sql("SELECT time, severityText, body, attributes FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".LogItemV3");
        build_logql_where_sql(&mut stmt, project_id, filter, pipeline, fetch_start, end);
        stmt.push_sql(" ORDER BY time ASC LIMIT 200000");

        let rows = match state
            .client
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
        {
            Ok(r) => r,
            Err(e) if e.is_timeout() => {
                return loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out");
            }
            Err(e) => return unexplained_failure(&e, None),
        };

        let eff_step = step_ms.unwrap_or_else(|| range_ms.max(1000)).max(1000);
        let eval_timestamps: Vec<i64> = if as_matrix {
            let mut ts = Vec::new();
            let mut cur = start.timestamp_millis();
            let end_ms = end.timestamp_millis();
            while cur <= end_ms && ts.len() < PROMQL_MAX_RANGE_STEPS {
                ts.push(cur);
                let Some(next) = cur.checked_add(eff_step) else {
                    break;
                };
                cur = next;
            }
            ts
        } else {
            vec![end.timestamp_millis()]
        };

        type StreamEvents = (LabelMap, Vec<(i64, usize, Option<f64>)>);
        let mut per_stream: BTreeMap<String, StreamEvents> = BTreeMap::new();
        for row in &rows {
            let mut stream_labels = BTreeMap::new();
            if let Some(sev) = row.get("severityText").and_then(Value::as_str) {
                if !sev.is_empty() {
                    stream_labels.insert("detected_level".to_string(), sev.to_lowercase());
                }
            }
            if let Some(attrs) = row.get("attributes").and_then(Value::as_object) {
                for (k, v) in attrs {
                    if let Some(s) = v.as_str() {
                        stream_labels.insert(k.clone(), s.to_string());
                    }
                }
            }
            let body = row
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let Some((final_body, final_labels, unwrapped)) =
                apply_log_pipeline_stages(&pipeline.stages, body, stream_labels)
            else {
                continue;
            };
            let ts_ms = row
                .get("time")
                .and_then(Value::as_str)
                .and_then(|s| parse_datetime_str(s).ok())
                .map(|d| d.timestamp_millis())
                .unwrap_or_else(|| end.timestamp_millis());
            let sig = labels_signature(&final_labels);
            per_stream
                .entry(sig)
                .or_insert_with(|| (final_labels, Vec::new()))
                .1
                .push((ts_ms, final_body.len(), unwrapped));
        }

        let mut out = Vec::new();
        for (_, (labels, events)) in per_stream {
            let mut samples = Vec::new();
            for &ts in &eval_timestamps {
                let win: Vec<&(i64, usize, Option<f64>)> = events
                    .iter()
                    .filter(|(t, _, _)| *t > ts - range_ms && *t <= ts)
                    .collect();
                if win.is_empty() {
                    continue;
                }
                let val_opt = match func {
                    LogMetricFn::CountOverTime => Some(win.len() as f64),
                    LogMetricFn::Rate => Some(win.len() as f64 / range_secs),
                    LogMetricFn::BytesOverTime => Some(win.iter().map(|(_, b, _)| *b as f64).sum()),
                    LogMetricFn::BytesRate => {
                        Some(win.iter().map(|(_, b, _)| *b as f64).sum::<f64>() / range_secs)
                    }
                    LogMetricFn::SumOverTime => {
                        let nums: Vec<f64> = win.iter().filter_map(|(_, _, u)| *u).collect();
                        (!nums.is_empty()).then(|| nums.iter().sum())
                    }
                    LogMetricFn::AvgOverTime => {
                        let nums: Vec<f64> = win.iter().filter_map(|(_, _, u)| *u).collect();
                        (!nums.is_empty()).then(|| nums.iter().sum::<f64>() / nums.len() as f64)
                    }
                    LogMetricFn::MinOverTime => {
                        win.iter().filter_map(|(_, _, u)| *u).reduce(f64::min)
                    }
                    LogMetricFn::MaxOverTime => {
                        win.iter().filter_map(|(_, _, u)| *u).reduce(f64::max)
                    }
                };
                if let Some(value) = val_opt {
                    samples.push(SamplePoint { ts_ms: ts, value });
                }
            }
            if !samples.is_empty() {
                out.push(EvalSeries { labels, samples });
            }
        }
        out
    } else {
        match eval_loki_metric_fast_sql(query, &extra_group_labels).await {
            Ok(series) => series,
            Err(resp) => return resp,
        }
    };

    if let Some((agg_op, grouping, param_k)) = outer_agg {
        let param_expr = param_k.map(|k| PromExpr::Number(k as f64));
        series = eval_aggregation(*agg_op, grouping.as_ref(), param_expr.as_ref(), series);
    }

    if as_matrix {
        let result: Vec<Value> = series
            .into_iter()
            .map(|s| {
                let values: Vec<Value> = s
                    .samples
                    .into_iter()
                    .map(|p| json!([p.ts_ms as f64 / 1000.0, format_prom_value(p.value)]))
                    .collect();
                json!({ "metric": s.labels, "values": values })
            })
            .collect();
        (
            StatusCode::OK,
            Json(json!({ "status": "success", "data": { "resultType": "matrix", "result": result } })),
        )
            .into_response()
    } else {
        let result: Vec<Value> = series
            .into_iter()
            .filter_map(|s| {
                let pt = s.samples.last()?;
                Some(json!({
                    "metric": s.labels,
                    "value": [pt.ts_ms as f64 / 1000.0, format_prom_value(pt.value)],
                }))
            })
            .collect();
        (
            StatusCode::OK,
            Json(json!({ "status": "success", "data": { "resultType": "vector", "result": result } })),
        )
            .into_response()
    }
}

pub(super) async fn loki_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end_ns = match parse_loki_time_ns(params.get("end"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let start_ns = match parse_loki_time_ns(
        params.get("start"),
        end_ns.saturating_sub(3_600_000_000_000).max(0),
    ) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    if end_ns < start_ns {
        return loki_text_error(
            StatusCode::BAD_REQUEST,
            "end timestamp must not be before start timestamp",
        );
    }
    let end = ns_to_utc(end_ns);
    let start = ns_to_utc(start_ns);

    let mut stmt = Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY label ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut names: BTreeSet<String> = BTreeSet::new();
            names.insert("detected_level".to_string());
            for r in rows {
                if let Some(s) = r.get("label").and_then(Value::as_str) {
                    names.insert(s.to_string());
                }
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": names.into_iter().collect::<Vec<_>>() })),
            )
                .into_response()
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(super) async fn loki_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
    AxumQuery(params): AxumQuery<BTreeMap<String, String>>,
) -> Response {
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end_ns = match parse_loki_time_ns(params.get("end"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let start_ns = match parse_loki_time_ns(
        params.get("start"),
        end_ns.saturating_sub(3_600_000_000_000).max(0),
    ) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    if end_ns < start_ns {
        return loki_text_error(
            StatusCode::BAD_REQUEST,
            "end timestamp must not be before start timestamp",
        );
    }
    let end = ns_to_utc(end_ns);
    let start = ns_to_utc(start_ns);

    let mut stmt = Statement::new();
    if matches!(label_name.as_str(), "detected_level" | "level") {
        stmt.push_sql("SELECT DISTINCT lowerUTF8(coalesce(severityText, '')) AS val FROM ");
    } else {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&label_name, ParamOptions::plain());
        stmt.push_sql("] AS val FROM ");
    }
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY val ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let vals: Vec<String> = rows
                .into_iter()
                .filter_map(|r| {
                    r.get("val")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": vals })),
            )
                .into_response()
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(super) async fn loki_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end_ns = match parse_loki_time_ns(params.get("end"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let start_ns = match parse_loki_time_ns(
        params.get("start"),
        end_ns.saturating_sub(3_600_000_000_000).max(0),
    ) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    if end_ns < start_ns {
        return loki_text_error(
            StatusCode::BAD_REQUEST,
            "end timestamp must not be before start timestamp",
        );
    }
    let end = ns_to_utc(end_ns);
    let start = ns_to_utc(start_ns);
    let pipeline = match params.get("match[]").or_else(|| params.get("match")) {
        Some(m) if !m.trim().is_empty() => match parse_logql(m) {
            Ok(LogQLExpr::Logs(pl)) => pl,
            _ => {
                return loki_text_error(
                    StatusCode::BAD_REQUEST,
                    "match[] must be a valid LogQL stream selector",
                );
            }
        },
        _ => LogPipeline {
            matchers: Vec::new(),
            line_filters: Vec::new(),
            stages: Vec::new(),
        },
    };
    let mut stmt = Statement::from_sql("SELECT DISTINCT severityText, attributes FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    build_logql_where_sql(&mut stmt, &project_id, &filter, &pipeline, start, end);
    stmt.push_sql(" LIMIT 1000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut sets = Vec::new();
            for row in rows {
                let mut map = BTreeMap::new();
                if let Some(sev) = row.get("severityText").and_then(Value::as_str) {
                    if !sev.is_empty() {
                        map.insert("detected_level".to_string(), sev.to_lowercase());
                    }
                }
                if let Some(attrs) = row.get("attributes").and_then(Value::as_object) {
                    for (k, v) in attrs {
                        if let Some(s) = v.as_str() {
                            map.insert(k.clone(), s.to_string());
                        }
                    }
                }
                sets.push(map);
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": sets })),
            )
                .into_response()
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(super) async fn loki_buildinfo(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_loki_caller(&state, &headers).await {
        return resp;
    }
    (
        StatusCode::OK,
        Json(json!({
            "version": "3.0.0",
            "revision": "oneuptime",
            "branch": "",
            "buildUser": "",
            "buildDate": "",
            "goVersion": "",
        })),
    )
        .into_response()
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Picks the sub-bucket interval (in seconds) for ClickHouse pre-aggregation so
/// sliding `[t - range_ms, t]` windows at `step_ms` remain exact without
/// exceeding 50,000 sub-buckets across `total_span_ms`.
pub(super) fn compute_loki_sub_bucket_secs(range_ms: i64, step_ms: i64, total_span_ms: i64) -> u64 {
    let range_s = u64::try_from((range_ms / 1_000).max(1)).unwrap_or(1);
    let step_s = u64::try_from((step_ms / 1_000).max(1)).unwrap_or(1);
    let ideal = gcd_u64(range_s, step_s).max(1);
    let span_s = u64::try_from((total_span_ms / 1_000).max(1)).unwrap_or(1);
    let min_for_cap = (span_s / 50_000).saturating_add(1);
    ideal.max(min_for_cap)
}

fn extract_loki_metric_row_labels(row: &Value, extra_group_labels: &[String]) -> LabelMap {
    let mut labels = BTreeMap::new();
    let level = row
        .get("detected_level")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !level.is_empty() {
        labels.insert("detected_level".to_string(), level.to_string());
    }
    for (idx, lbl) in extra_group_labels.iter().enumerate() {
        if let Some(gv) = row
            .get(format!("g{idx}"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            labels.insert(lbl.clone(), gv.to_string());
        }
    }
    labels
}

/// Evaluates sliding `[ts - range_ms, ts)` window sums (or per-second rates)
/// over sorted `(bucket_start_ms, count)` sub-buckets in `O(buckets + steps)`.
pub(super) fn evaluate_sliding_window_buckets(
    buckets: &[(i64, f64)],
    eval_timestamps: &[i64],
    range_ms: i64,
    sub_bucket_ms: i64,
    is_rate: bool,
) -> Vec<SamplePoint> {
    let range_secs = (range_ms as f64 / 1_000.0).max(1.0);
    let mut out = Vec::new();
    let mut left = 0usize;
    let mut right = 0usize;
    let mut running_sum = 0.0_f64;
    let mut active_count = 0usize;

    for &ts in eval_timestamps {
        let win_start = ts.saturating_sub(range_ms);
        let win_end = if range_ms < sub_bucket_ms {
            ts.saturating_add(1)
        } else {
            ts
        };
        while right < buckets.len() && buckets[right].0 < win_end {
            running_sum += buckets[right].1;
            active_count += 1;
            right += 1;
        }
        while left < right && buckets[left].0 < win_start {
            running_sum -= buckets[left].1;
            active_count -= 1;
            left += 1;
        }
        if active_count > 0 && running_sum > 0.0 {
            let value = if is_rate {
                running_sum / range_secs
            } else {
                running_sum
            };
            out.push(SamplePoint { ts_ms: ts, value });
        }
    }
    out
}

async fn eval_loki_metric_fast_sql(
    query: &LokiMetricQuery<'_>,
    extra_group_labels: &[String],
) -> Result<Vec<EvalSeries>, Response> {
    let LokiMetricQuery {
        state,
        project_id,
        filter,
        pipeline,
        func,
        start,
        end,
        range_ms,
        step_ms,
        as_matrix,
        ..
    } = *query;
    let range_secs = (range_ms as f64 / 1_000.0).max(1.0);
    let agg_expr = match func {
        LogMetricFn::BytesRate | LogMetricFn::BytesOverTime => {
            "toFloat64(sum(length(coalesce(body, ''))))"
        }
        _ => "toFloat64(count())",
    };
    let is_rate = matches!(func, LogMetricFn::Rate | LogMetricFn::BytesRate);
    let eff_step_ms = step_ms.unwrap_or(range_ms).max(1_000);
    let fetch_start = if as_matrix {
        start
            .timestamp_millis()
            .checked_sub(range_ms)
            .and_then(DateTime::from_timestamp_millis)
            .unwrap_or(start)
    } else {
        start
    };
    let sub_bucket_secs = if as_matrix {
        compute_loki_sub_bucket_secs(
            range_ms,
            eff_step_ms,
            end.timestamp_millis()
                .saturating_sub(fetch_start.timestamp_millis()),
        )
    } else {
        (range_ms / 1_000).max(1) as u64
    };

    let mut stmt = if as_matrix {
        Statement::from_sql(format!(
            "SELECT toStartOfInterval(time, INTERVAL {sub_bucket_secs} SECOND) AS bucket, \
             lowerUTF8(coalesce(severityText, '')) AS detected_level, {agg_expr} AS cnt"
        ))
    } else {
        Statement::from_sql(format!(
            "SELECT lowerUTF8(coalesce(severityText, '')) AS detected_level, {agg_expr} AS cnt"
        ))
    };
    for (idx, lbl) in extra_group_labels.iter().enumerate() {
        stmt.push_sql(", attributes[");
        stmt.push_text_param(lbl, ParamOptions::plain());
        stmt.push_sql(&format!("] AS g{idx}"));
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    build_logql_where_sql(&mut stmt, project_id, filter, pipeline, fetch_start, end);
    let mut grp = if as_matrix {
        String::from(" GROUP BY bucket, detected_level")
    } else {
        String::from(" GROUP BY detected_level")
    };
    for idx in 0..extra_group_labels.len() {
        grp.push_str(&format!(", g{idx}"));
    }
    if as_matrix {
        stmt.push_sql(&format!("{grp} ORDER BY bucket ASC LIMIT 50000"));
    } else {
        stmt.push_sql(&format!("{grp} LIMIT 10000"));
    }

    let rows = match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
    {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return Err(loki_text_error(
                StatusCode::GATEWAY_TIMEOUT,
                "Request timed out",
            ));
        }
        Err(e) => return Err(unexplained_failure(&e, None)),
    };

    if !as_matrix {
        let mut series_map: BTreeMap<String, EvalSeries> = BTreeMap::new();
        for row in &rows {
            let labels = extract_loki_metric_row_labels(row, extra_group_labels);
            let cnt = row
                .get("cnt")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0.0);
            let value = if is_rate { cnt / range_secs } else { cnt };
            let sig = labels_signature(&labels);
            series_map
                .entry(sig)
                .or_insert_with(|| EvalSeries {
                    labels,
                    samples: Vec::new(),
                })
                .samples
                .push(SamplePoint {
                    ts_ms: end.timestamp_millis(),
                    value,
                });
        }
        return Ok(series_map.into_values().collect());
    }

    let mut eval_timestamps = Vec::new();
    let mut cur = start.timestamp_millis();
    let end_ms = end.timestamp_millis();
    while cur <= end_ms && eval_timestamps.len() < PROMQL_MAX_RANGE_STEPS {
        eval_timestamps.push(cur);
        let Some(next) = cur.checked_add(eff_step_ms) else {
            break;
        };
        cur = next;
    }
    let sub_bucket_ms = i64::try_from(sub_bucket_secs)
        .unwrap_or(1)
        .saturating_mul(1_000);
    let mut buckets_by_series: BTreeMap<String, (LabelMap, Vec<(i64, f64)>)> = BTreeMap::new();
    for row in &rows {
        let labels = extract_loki_metric_row_labels(row, extra_group_labels);
        let ts_ms = row
            .get("bucket")
            .and_then(Value::as_str)
            .and_then(|s| parse_datetime_str(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or_else(|| end.timestamp_millis());
        let cnt = row
            .get("cnt")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0.0);
        let sig = labels_signature(&labels);
        buckets_by_series
            .entry(sig)
            .or_insert_with(|| (labels, Vec::new()))
            .1
            .push((ts_ms, cnt));
    }
    let mut out = Vec::with_capacity(buckets_by_series.len());
    for (_, (labels, mut buckets)) in buckets_by_series {
        buckets.sort_by_key(|(b, _)| *b);
        let samples = evaluate_sliding_window_buckets(
            &buckets,
            &eval_timestamps,
            range_ms,
            sub_bucket_ms,
            is_rate,
        );
        if !samples.is_empty() {
            out.push(EvalSeries { labels, samples });
        }
    }
    Ok(out)
}
