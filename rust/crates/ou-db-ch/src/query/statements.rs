use super::*;

impl<'a> StatementGenerator<'a> {
    /// Compiles a server-bound watchlist operator (`__BoundWatchlist`) into
    /// parameterized ClickHouse SQL matching Node's `SecurityWatchlistMatch.ts`:
    /// exact values (hex-kept-out-of-plan set chunks), wildcard patterns (`LIKE`),
    /// IP CIDR ranges (`isIPAddressInRange`), threat intel feeds (`GLOBAL IN`),
    /// array column wrapping (`arrayExists`), and negation (`NOT (...)`).
    pub(super) fn append_bound_watchlist(
        &self,
        stmt: &mut Statement,
        expr: &Statement,
        obj: &Map<String, Value>,
        is_array: bool,
    ) -> Result<(), ClickHouseError> {
        let negated = obj.get("negated").and_then(Value::as_bool).unwrap_or(false);
        let exact_values: Vec<String> = obj
            .get("exactValues")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let patterns: Vec<String> = obj
            .get("patterns")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let ranges: Vec<String> = obj
            .get("ranges")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let threat_feed = obj.get("threatIntelFeed").and_then(Value::as_object);

        let build_text_match = |target: &Statement| -> Statement {
            let mut parts: Vec<Statement> = Vec::new();

            // Exact values chunked so no hex parameter exceeds 100 KiB.
            if !exact_values.is_empty() {
                let mut current: Vec<String> = Vec::new();
                let mut current_bytes = 0usize;
                let flush = |chunk: &mut Vec<String>, parts: &mut Vec<Statement>| {
                    if chunk.is_empty() {
                        return;
                    }
                    let mut p = Statement::from_sql("lowerUTF8(");
                    p.append(target);
                    p.push_sql(") IN ");
                    p.push_hex_set_param(chunk);
                    parts.push(p);
                    chunk.clear();
                };
                for val in &exact_values {
                    let est = val.len() * 2 + 12;
                    if !current.is_empty() && current_bytes + est > MAX_WATCHLIST_CHUNK_BYTES {
                        flush(&mut current, &mut parts);
                        current_bytes = 0;
                    }
                    current.push(val.clone());
                    current_bytes += est;
                }
                flush(&mut current, &mut parts);
            }

            // Wildcard patterns: `lowerUTF8(expr) LIKE <hex-wrapped LIKE pattern>`.
            for pat in &patterns {
                let like_pat = glob_to_like_pattern(pat);
                let mut p = Statement::from_sql("lowerUTF8(");
                p.append(target);
                p.push_sql(") LIKE ");
                p.push_text_param(&like_pat, ParamOptions::keep_out_of_plan());
                parts.push(p);
            }

            // IP CIDR ranges: `(isIPv4String(e) OR isIPv6String(e)) AND (isIPAddressInRange(e, cidr) OR ...)`.
            if !ranges.is_empty() {
                let mut p = Statement::from_sql("((isIPv4String(");
                p.append(target);
                p.push_sql(") OR isIPv6String(");
                p.append(target);
                p.push_sql(")) AND (");
                for (idx, cidr) in ranges.iter().enumerate() {
                    if idx > 0 {
                        p.push_sql(" OR ");
                    }
                    p.push_sql("isIPAddressInRange(");
                    p.append(target);
                    p.push_sql(", ");
                    p.push_text_param(cidr, ParamOptions::keep_out_of_plan());
                    p.push_sql(")");
                }
                p.push_sql("))");
                parts.push(p);
            }

            // Threat intel feed: `lowerUTF8(expr) GLOBAL IN (SELECT lowerUTF8(indicatorValue) ...)`.
            if let Some(feed) = threat_feed {
                if let (Some(pid), Some(fid)) = (
                    feed.get("projectId").and_then(Value::as_str),
                    feed.get("feedId").and_then(Value::as_str),
                ) {
                    let mut p = Statement::from_sql("lowerUTF8(");
                    p.append(target);
                    p.push_sql(") GLOBAL IN (SELECT lowerUTF8(indicatorValue) FROM ");
                    p.push_identifier(&self.database);
                    p.push_sql(".ThreatIntelIndicatorItemV1 FINAL WHERE projectId = ");
                    p.push_param(ChParamType::String, pid.to_string());
                    p.push_sql(" AND feedId = ");
                    p.push_param(ChParamType::String, fid.to_string());
                    p.push_sql(" AND revoked = 0 AND validUntil >= now()");
                    if let Some(types) = feed.get("indicatorTypes").and_then(Value::as_array) {
                        let type_strs: Vec<String> = types
                            .iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect();
                        if !type_strs.is_empty() {
                            p.push_sql(" AND indicatorType IN ");
                            p.push_text_array_param(&type_strs, ParamOptions::plain());
                        }
                    }
                    p.push_sql(")");
                    parts.push(p);
                }
            }

            if parts.is_empty() {
                Statement::from_sql("0")
            } else if parts.len() == 1 {
                parts.remove(0)
            } else {
                let mut combined = Statement::from_sql("(");
                for (idx, part) in parts.iter().enumerate() {
                    if idx > 0 {
                        combined.push_sql(" OR ");
                    }
                    combined.append(part);
                }
                combined.push_sql(")");
                combined
            }
        };

        let inner = if is_array {
            let elem = Statement::from_sql(WATCHLIST_ELEMENT_VAR);
            let mut arr_stmt =
                Statement::from_sql(format!("arrayExists({WATCHLIST_ELEMENT_VAR} -> "));
            arr_stmt.append(&build_text_match(&elem));
            arr_stmt.push_sql(", ");
            arr_stmt.append(expr);
            arr_stmt.push_sql(")");
            arr_stmt
        } else {
            build_text_match(expr)
        };

        if negated {
            stmt.push_sql("NOT (");
            stmt.append(&inner);
            stmt.push_sql(")");
        } else {
            stmt.push_sql("(");
            stmt.append(&inner);
            stmt.push_sql(")");
        }
        Ok(())
    }

    pub(super) fn append_multi_search(
        &self,
        stmt: &mut Statement,
        obj: &Map<String, Value>,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let term = obj.get("value").and_then(Value::as_str).unwrap_or("");
        let Some(fields) = obj.get("fields").and_then(Value::as_array) else {
            return Ok(());
        };
        if term.is_empty() || fields.is_empty() {
            return Ok(());
        }
        let resolved: Vec<&ChColumnDescriptor> = fields
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|f| self.table.find_column(f))
            .collect();
        if resolved.is_empty() {
            return Ok(());
        }
        let pattern = format!("%{}%", escape_ilike_pattern(term));
        let opts = if is_kept_out_of_plan(term) {
            ParamOptions::keep_out_of_plan()
        } else {
            ParamOptions::plain()
        };
        stmt.push_sql(" AND (");
        for (idx, col) in resolved.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" ILIKE ");
            stmt.push_text_param(&pattern, opts);
        }
        stmt.push_sql(")");
        Ok(())
    }

    pub(super) fn append_entity_scope(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if !self
            .table
            .find_column("entityKeys")
            .is_some_and(is_array_text_column)
        {
            return Ok(());
        }
        let Some(obj) = value.as_object() else {
            return Ok(());
        };
        let keys: Vec<String> = obj
            .get("entityKeys")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let attr_key = obj
            .get("attributeKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        let attr_val = obj
            .get("attributeValue")
            .map(wire_value_to_string)
            .transpose()?
            .unwrap_or_default();
        let attrs_col = self
            .table
            .find_column("attributes")
            .filter(|c| is_map_column(c));
        let has_attr = !attr_key.is_empty() && attrs_col.is_some();

        if keys.is_empty() && !has_attr {
            return Ok(());
        }
        if !keys.is_empty() && has_attr {
            stmt.push_sql(" AND (hasAny(");
            stmt.push_column_ref("entityKeys", table_alias);
            stmt.push_sql(", ");
            stmt.push_text_array_param(&keys, ParamOptions::plain());
            stmt.push_sql(") OR ");
            stmt.push_column_ref("attributes", table_alias);
            stmt.push_sql("[");
            stmt.push_text_param(attr_key, ParamOptions::plain());
            stmt.push_sql("] = ");
            stmt.push_text_param(&attr_val, ParamOptions::plain());
            stmt.push_sql(")");
        } else if !keys.is_empty() {
            stmt.push_sql(" AND hasAny(");
            stmt.push_column_ref("entityKeys", table_alias);
            stmt.push_sql(", ");
            stmt.push_text_array_param(&keys, ParamOptions::plain());
            stmt.push_sql(")");
        } else {
            stmt.push_sql(" AND ");
            stmt.push_column_ref("attributes", table_alias);
            stmt.push_sql("[");
            stmt.push_text_param(attr_key, ParamOptions::plain());
            stmt.push_sql("] = ");
            stmt.push_text_param(&attr_val, ParamOptions::plain());
        }
        Ok(())
    }

    pub(super) fn append_resource_entity_scopes(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let Some(scopes) = value.as_array() else {
            return Ok(());
        };
        let has_primary = self.table.find_column("primaryEntityId").is_some();
        let has_entity_keys = self
            .table
            .find_column("entityKeys")
            .is_some_and(is_array_text_column);
        let has_attrs = self
            .table
            .find_column("attributes")
            .is_some_and(is_map_column);

        for scope_val in scopes {
            let Some(scope) = scope_val.as_object() else {
                continue;
            };
            let entity_ids: Vec<String> = scope
                .get("entityIds")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let entity_keys: Vec<String> = scope
                .get("entityKeys")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let attr_key = scope
                .get("attributeKey")
                .and_then(Value::as_str)
                .unwrap_or("");
            let attr_values: Vec<String> = scope
                .get("attributeValues")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let is_excluded = scope
                .get("isExcluded")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let mut branches: Vec<Statement> = Vec::new();
            if !entity_ids.is_empty() && has_primary {
                let mut b = Statement::new();
                b.push_column_ref("primaryEntityId", table_alias);
                b.push_sql(" IN ");
                b.push_text_array_param(&entity_ids, ParamOptions::plain());
                branches.push(b);
            }
            if !entity_keys.is_empty() && has_entity_keys {
                let mut b = Statement::from_sql("hasAny(");
                b.push_column_ref("entityKeys", table_alias);
                b.push_sql(", ");
                b.push_text_array_param(&entity_keys, ParamOptions::plain());
                b.push_sql(")");
                branches.push(b);
            }
            if !attr_values.is_empty() && !attr_key.is_empty() && has_attrs {
                let mut b = Statement::new();
                b.push_column_ref("attributes", table_alias);
                b.push_sql("[");
                b.push_text_param(attr_key, ParamOptions::plain());
                b.push_sql("] IN ");
                b.push_text_array_param(&attr_values, ParamOptions::plain());
                branches.push(b);
            }
            if branches.is_empty() {
                continue;
            }
            stmt.push_sql(if is_excluded { " AND NOT (" } else { " AND (" });
            for (idx, b) in branches.iter().enumerate() {
                if idx > 0 {
                    stmt.push_sql(" OR ");
                }
                stmt.append(b);
            }
            stmt.push_sql(")");
        }
        Ok(())
    }

    pub(super) fn append_exception_scope(
        &self,
        stmt: &mut Statement,
        outer_query: &Map<String, Value>,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if self.table.find_column("traceId").is_none() || self.table.find_column("spanId").is_none()
        {
            return Ok(());
        }
        let project_id = outer_query
            .get("projectId")
            .and_then(|v| wire_value_to_string(v).ok())
            .unwrap_or_default();

        let Some(scope) = value.as_object() else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        let fingerprint = scope
            .get("fingerprint")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if fingerprint.is_empty() || project_id.is_empty() {
            stmt.push_sql(" AND 0");
            return Ok(());
        }

        let mut fingerprints = vec![fingerprint.to_string()];
        if let Some(merged) = scope.get("mergedFingerprints").and_then(Value::as_array) {
            for fp in merged.iter().filter_map(Value::as_str) {
                if !fp.is_empty() && !fingerprints.iter().any(|x| x == fp) {
                    fingerprints.push(fp.to_string());
                }
            }
        }
        let primary_entity_id = scope
            .get("primaryEntityId")
            .and_then(|v| wire_value_to_string(v).ok())
            .filter(|s| !s.is_empty());

        let (lower, upper) = resolve_exception_scope_time_bounds(outer_query);

        stmt.push_sql(" AND (");
        stmt.push_column_ref("traceId", table_alias);
        stmt.push_sql(", ");
        stmt.push_column_ref("spanId", table_alias);
        stmt.push_sql(
            ") GLOBAL IN (SELECT traceId, spanId FROM ExceptionItemV3 WHERE projectId = ",
        );
        stmt.push_param(ChParamType::String, project_id);

        if fingerprints.len() > 1 {
            stmt.push_sql(" AND fingerprint IN (");
            stmt.push_text_array_param(&fingerprints, ParamOptions::plain());
            stmt.push_sql(")");
        } else {
            stmt.push_sql(" AND fingerprint = ");
            stmt.push_text_param(fingerprint, ParamOptions::plain());
        }

        if let Some(peid) = primary_entity_id {
            stmt.push_sql(" AND primaryEntityId = ");
            stmt.push_param(ChParamType::String, peid);
        }

        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(lower));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(upper));
        stmt.push_sql(&format!(
            " AND retentionDate >= now() ORDER BY time DESC LIMIT {EXCEPTION_SCOPE_MAX_OCCURRENCES})"
        ));
        Ok(())
    }

    pub(super) fn append_security_event_scope(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if !self
            .table
            .find_column("observables")
            .is_some_and(is_array_text_column)
        {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        let Some(scope) = value.as_object() else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };

        let mut branches: Vec<Statement> = Vec::new();
        let observables: Vec<String> = scope
            .get("observables")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !observables.is_empty() {
            let mut b = Statement::from_sql("hasAny(");
            b.push_column_ref("observables", table_alias);
            b.push_sql(", ");
            b.push_text_array_param(&observables, ParamOptions::plain());
            b.push_sql(")");
            branches.push(b);
        }

        let attr_key = scope
            .get("attributeKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        let attr_values: Vec<String> = scope
            .get("attributeValues")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !attr_key.is_empty()
            && !attr_values.is_empty()
            && self
                .table
                .find_column("attributes")
                .is_some_and(is_map_column)
        {
            // Only SecurityEventItemV1 holds observables, and it keeps its
            // attribute keys too: the key is looked for there first.
            let key_present = self.table.find_column("attributeKeys").map(|_| {
                let mut p = Statement::from_sql("has(");
                p.push_column_ref("attributeKeys", table_alias);
                p.push_sql(", ");
                p.push_text_param(attr_key, ParamOptions::plain());
                p.push_sql(") AND ");
                p
            });
            let mut b = Statement::from_sql("(");
            b.append(&key_present.unwrap_or_default());
            b.push_column_ref("attributes", table_alias);
            b.push_sql("[");
            b.push_text_param(attr_key, ParamOptions::plain());
            if attr_values.len() == 1 {
                b.push_sql("] = ");
                b.push_text_param(&attr_values[0], ParamOptions::plain());
            } else {
                b.push_sql("] IN ");
                b.push_text_array_param(&attr_values, ParamOptions::plain());
            }
            b.push_sql(")");
            branches.push(b);
        }

        if branches.is_empty() {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        stmt.push_sql(" AND (");
        for (idx, b) in branches.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.append(b);
        }
        stmt.push_sql(")");
        Ok(())
    }

    pub(super) fn append_security_event_arrival(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if self.table.find_column("createdAt").is_none() || self.table.find_column("time").is_none()
        {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        let Some(obj) = value.as_object() else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        let (Some(after_v), Some(until_v)) = (obj.get("arrivedAfter"), obj.get("arrivedUntil"))
        else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        let (Ok(after), Ok(until)) = (parse_datetime_value(after_v), parse_datetime_value(until_v))
        else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        // Whole seconds, as `createdAt` keeps an arrival (`readSecurityEventArrivalRange`).
        let (after, until) = (floor_to_second(after), floor_to_second(until));
        if until <= after {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        // What arrived in the range, within a day of when it happened - the condition a
        // scheduled detection rule judges what arrived with (`isDetectionArrivalCandidate`),
        // and no bound on when it happened besides: a source's clock may run ahead of its
        // arrival, and the read's own `time` range holds it to the parts of the table it is in.
        stmt.push_sql(" AND (");
        stmt.push_column_ref("createdAt", table_alias);
        stmt.push_sql(" > ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(after));
        stmt.push_sql(" AND ");
        stmt.push_column_ref("createdAt", table_alias);
        stmt.push_sql(" <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(until));
        stmt.push_sql(" AND ");
        stmt.push_column_ref("time", table_alias);
        stmt.push_sql(" >= ");
        stmt.push_column_ref("createdAt", table_alias);
        stmt.push_sql(" - toIntervalSecond(86400))");
        Ok(())
    }

    pub(super) fn append_equals_value(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let param_ty = column_type_to_param_type(col);
        if is_text_column(col) {
            let text = wire_value_to_string(value)?;
            if is_kept_out_of_plan(&text) {
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" IN ");
                stmt.push_hex_set_param(&[text]);
                return Ok(());
            }
        }
        stmt.push_column_ref(col.key, table_alias);
        stmt.push_sql(" = ");
        if param_ty == ChParamType::String {
            let text = wire_value_to_string(value)?;
            stmt.push_text_param(&text, ParamOptions::plain());
            Ok(())
        } else {
            self.push_typed_value(stmt, col, value, false)
        }
    }

    pub(super) fn push_typed_value(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        value: &Value,
        keep_if_sensitive: bool,
    ) -> Result<(), ClickHouseError> {
        let param_ty = column_type_to_param_type(col);
        match param_ty {
            ChParamType::DateTime => {
                let dt = parse_datetime_value(value)?;
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(dt));
            }
            ChParamType::DateTime64 => {
                let dt = parse_datetime_value(value)?;
                stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(dt));
            }
            ChParamType::String => {
                let s = wire_value_to_string(value)?;
                let opts = if keep_if_sensitive && is_kept_out_of_plan(&s) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                };
                stmt.push_text_param(&s, opts);
            }
            ChParamType::Bool => {
                let b = match unwrap_wire_scalar(value) {
                    Value::Bool(b) => *b,
                    Value::String(s) if s.eq_ignore_ascii_case("true") || s == "1" => true,
                    Value::String(s) if s.eq_ignore_ascii_case("false") || s == "0" => false,
                    Value::Number(n) if n.as_i64() == Some(1) => true,
                    Value::Number(n) if n.as_i64() == Some(0) => false,
                    other => {
                        return Err(ClickHouseError::BadQuery(format!(
                            "expected boolean for column {}, got {other}",
                            col.key
                        )));
                    }
                };
                stmt.push_param(ChParamType::Bool, if b { "true" } else { "false" });
            }
            ChParamType::Int32
            | ChParamType::Int64
            | ChParamType::Int128
            | ChParamType::UInt8
            | ChParamType::UInt64
            | ChParamType::Double => {
                let num = wire_value_to_f64(value, col.key)?;
                let formatted = if param_ty == ChParamType::Double {
                    num.to_string()
                } else {
                    (num as i128).to_string()
                };
                stmt.push_param(param_ty, formatted);
            }
            // A bare list on an array of text: the array equal to it, as in Node.
            ChParamType::ArrayString if value.is_array() => {
                let texts = extract_string_list(value)?;
                stmt.push_text_array_param(&texts, ParamOptions::plain());
            }
            other => {
                let s = wire_value_to_string(value)?;
                stmt.push_param(other, s);
            }
        }
        Ok(())
    }

    pub(super) fn push_includes_list(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        arr: &[Value],
    ) -> Result<(), ClickHouseError> {
        let all_ints = arr.iter().all(|v| unwrap_wire_scalar(v).is_i64());
        if all_ints && matches!(column_type_to_param_type(col), ChParamType::Int32) {
            let nums: Vec<i32> = arr
                .iter()
                .filter_map(|v| unwrap_wire_scalar(v).as_i64())
                .filter_map(|n| i32::try_from(n).ok())
                .collect();
            stmt.push_param(ChParamType::ArrayInt32, to_int32_array_text(&nums));
            return Ok(());
        }
        let mut strs = Vec::with_capacity(arr.len());
        for elem in arr {
            strs.push(wire_value_to_string(elem)?);
        }
        stmt.push_text_in_list(&strs, any_kept_out_of_plan(&strs));
        Ok(())
    }

    // ========================================================================
    // High-Level Statement Builders (Find, Count, Aggregate, Exists, Update, Delete)
    // ========================================================================

    /// Builds a `SELECT ...` statement with auto-`_id`, default sort, pagination-stable
    /// `_id` tiebreaker, and 2-phase `to_sort_key_page_bound` CTE when applicable.
    pub fn to_find_statement(&self, req: &FindRequest) -> Result<CompiledQuery, ClickHouseError> {
        let has_group_by = !req.group_by.is_empty();
        let has_id_column = self.table.find_column("_id").is_some();

        // Columns to select
        let mut selected_cols: Vec<String> = if has_group_by {
            req.group_by.clone()
        } else if req.select.is_empty() {
            self.table
                .columns()
                .iter()
                .map(|c| c.key.to_string())
                .collect()
        } else {
            req.select.clone()
        };

        if !has_group_by && has_id_column && !selected_cols.iter().any(|c| c == "_id") {
            selected_cols.push("_id".to_string());
        }

        for col_name in &selected_cols {
            if self.table.find_column(col_name).is_none() {
                return Err(ClickHouseError::BadQuery(format!(
                    "Unknown column: {col_name}"
                )));
            }
        }

        // Default sort + pagination-stable `_id` tiebreaker
        let base_sort: Vec<(String, SortOrder)> = if req.sort.is_empty() {
            vec![(self.table.default_sort_column.to_string(), SortOrder::Desc)]
        } else {
            req.sort.clone()
        };
        for (col_name, _) in &base_sort {
            if self.table.find_column(col_name).is_none() {
                return Err(self.no_column_to_sort_by(col_name));
            }
        }
        let mut stable_sort = base_sort.clone();
        if !has_group_by && has_id_column && !stable_sort.iter().any(|(c, _)| c == "_id") {
            let tie_dir = stable_sort
                .last()
                .map(|(_, d)| *d)
                .unwrap_or(SortOrder::Desc);
            stable_sort.push(("_id".to_string(), tie_dir));
        }

        let where_stmt = self.to_where_statement(&req.query, None)?;
        let read_filter = self.read_filter_sql(None);
        let page_bound = self.to_sort_key_page_bound(req, &base_sort, has_group_by)?;

        let mut stmt = Statement::new();
        if let Some((ref with_clause, _, _)) = page_bound {
            stmt.append(with_clause);
        }

        stmt.push_sql("SELECT ");
        for (idx, col_name) in selected_cols.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_identifier(col_name);
        }
        stmt.push_sql(" FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.table.table_name);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        stmt.push_sql(&read_filter);

        if let Some((_, ref bound_where, _)) = page_bound {
            stmt.append(bound_where);
        }

        if has_group_by {
            stmt.push_sql(" GROUP BY ");
            for (idx, col_name) in req.group_by.iter().enumerate() {
                if idx > 0 {
                    stmt.push_sql(", ");
                }
                stmt.push_identifier(col_name);
            }
        }

        stmt.push_sql(" ORDER BY ");
        for (idx, (col_name, dir)) in stable_sort.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_identifier(col_name);
            stmt.push_sql(" ");
            stmt.push_sql(dir.as_sql());
        }

        let effective_limit = if req.limit == 0 { 10 } else { req.limit };
        stmt.push_sql(" LIMIT ");
        stmt.push_param(ChParamType::Int32, effective_limit.to_string());
        stmt.push_sql(" OFFSET ");
        if let Some((_, _, ref offset_expr)) = page_bound {
            stmt.append(offset_expr);
        } else {
            stmt.push_param(ChParamType::Int64, req.skip.to_string());
        }

        let settings = QuerySettings::for_find();
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns: selected_cols,
            settings,
        })
    }

    /// 2-phase `to_sort_key_page_bound` CTE (`AnalyticsDatabaseService.ts` #4710):
    /// active when no GROUP BY, table has `_id`, leading sort key is non-nullable
    /// and in `table.sort_keys()`, query has no `_id`, and `limit >= 1`.
    fn to_sort_key_page_bound(
        &self,
        req: &FindRequest,
        base_sort: &[(String, SortOrder)],
        has_group_by: bool,
    ) -> Result<Option<(Statement, Statement, Statement)>, ClickHouseError> {
        if has_group_by || req.limit == 0 || req.query.contains_key("_id") {
            return Ok(None);
        }
        if self.table.find_column("_id").is_none() {
            return Ok(None);
        }
        // The base sort always has a leading key: the request's, or the
        // table's default sort column.
        let Some((leading_key, leading_dir)) = base_sort.first().filter(|(key, _)| {
            self.table.sort_keys().contains(&key.as_str())
                && self.table.find_column(key).is_some_and(|c| c.required)
        }) else {
            return Ok(None);
        };

        let is_desc = *leading_dir != SortOrder::Asc;
        let narrow_where = self.to_where_statement(&req.query, None)?;
        let read_filter = self.read_filter_sql(None);
        let skip_plus_one = req.skip.saturating_add(1);
        let skip_plus_limit = req.skip.saturating_add(u64::from(req.limit));

        let mut with_clause = Statement::from_sql(format!(
            "WITH (SELECT (arraySlice({SORT_KEY_PAGE_VALUES_ALIAS}, "
        ));
        with_clause.push_param(ChParamType::Int64, skip_plus_one.to_string());
        with_clause.push_sql(&format!(
            "), countEqual(arraySlice({SORT_KEY_PAGE_VALUES_ALIAS}, 1, "
        ));
        with_clause.push_param(ChParamType::Int64, req.skip.to_string());
        with_clause.push_sql(&format!("), {SORT_KEY_PAGE_VALUES_ALIAS}["));
        with_clause.push_param(ChParamType::Int64, skip_plus_one.to_string());
        with_clause.push_sql("])) FROM (SELECT ");
        with_clause.push_sql(if is_desc {
            "arrayReverseSort"
        } else {
            "arraySort"
        });
        with_clause.push_sql("(groupArray(");
        with_clause.push_identifier(leading_key);
        with_clause.push_sql(&format!(")) AS {SORT_KEY_PAGE_VALUES_ALIAS} FROM (SELECT "));
        with_clause.push_identifier(leading_key);
        with_clause.push_sql(" FROM ");
        with_clause.push_identifier(&self.database);
        with_clause.push_sql(".");
        with_clause.push_identifier(self.table.table_name);
        with_clause.push_sql(" WHERE TRUE");
        with_clause.append(&narrow_where);
        with_clause.push_sql(&read_filter);
        with_clause.push_sql(" ORDER BY ");
        with_clause.push_identifier(leading_key);
        with_clause.push_sql(if is_desc {
            " DESC LIMIT "
        } else {
            " ASC LIMIT "
        });
        with_clause.push_param(ChParamType::Int64, skip_plus_limit.to_string());
        with_clause.push_sql(&format!("))) AS {SORT_KEY_PAGE_BOUND_ALIAS} "));

        let mut bound_where = Statement::from_sql(" AND ");
        bound_where.push_identifier(leading_key);
        bound_where.push_sql(&format!(
            " GLOBAL IN (SELECT arrayJoin(tupleElement({SORT_KEY_PAGE_BOUND_ALIAS}, 1)))"
        ));

        let offset_expr = Statement::from_sql(format!(
            "ifNull(tupleElement({SORT_KEY_PAGE_BOUND_ALIAS}, 2), 0)"
        ));

        Ok(Some((with_clause, bound_where, offset_expr)))
    }

    /// Builds a `SELECT count()` statement (`exact: true` -> `throw` + no projection; default ->
    /// `break` + projections allowed). [`count_in_answer`] reads its answer.
    pub fn to_count_statement(&self, req: &CountRequest) -> Result<CompiledQuery, ClickHouseError> {
        let where_stmt = self.to_where_statement(&req.query, None)?;
        let read_filter = self.read_filter_sql(None);

        let mut stmt = Statement::new();
        if let Some(first_group) = req.group_by.first() {
            if self.table.find_column(first_group).is_none() {
                return Err(ClickHouseError::BadQuery(format!(
                    "Unknown column: {first_group}"
                )));
            }
            stmt.push_sql("SELECT count(DISTINCT ");
            stmt.push_identifier(first_group);
            stmt.push_sql(")");
        } else {
            stmt.push_sql("SELECT count()");
        }
        stmt.push_sql(&format!(" AS {COUNT_RESULT}"));

        stmt.push_sql(" FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.table.table_name);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        stmt.push_sql(&read_filter);

        let settings = QuerySettings::for_count(req.exact);
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns: vec![COUNT_RESULT.to_string()],
            settings,
        })
    }

    /// Validates every column name, attribute-group limit, sort column, and `topK` bound on an
    /// `AggregateRequest` against `self.table` and [`bare_identifier`] before any SQL is emitted.
    pub fn validate_aggregate_request(
        &self,
        req: &AggregateRequest,
    ) -> Result<(), ClickHouseError> {
        let agg_col = bare_identifier(&req.aggregate_column_name)?;
        let ts_col = bare_identifier(&req.aggregation_timestamp_column_name)?;
        if self.table.find_column(agg_col).is_none() {
            return Err(ClickHouseError::BadQuery(format!(
                "Unknown aggregate column: {agg_col}"
            )));
        }
        if self.table.find_column(ts_col).is_none() {
            return Err(ClickHouseError::BadQuery(format!(
                "Unknown timestamp column: {ts_col}"
            )));
        }

        for g in &req.group_by {
            let col = bare_identifier(g)?;
            if self.table.find_column(col).is_none() {
                return Err(ClickHouseError::BadQuery(format!("Unknown column: {col}")));
            }
        }

        for (column, _) in &req.sort {
            if self.table.find_column(column).is_none() {
                return Err(self.no_column_to_sort_by(column));
            }
            bare_identifier(column)?;
        }

        if !req.group_by_attribute_keys.is_empty() {
            if self
                .table
                .find_column("attributes")
                .is_none_or(|c| !is_map_column(c))
            {
                return Err(ClickHouseError::BadQuery(format!(
                    "groupByAttributeKeys is not supported for {}.",
                    self.table.table_name
                )));
            }
            if req.group_by_attribute_keys.len() > MAX_GROUP_BY_ATTRIBUTE_KEYS {
                return Err(ClickHouseError::BadQuery(format!(
                    "groupByAttributeKeys supports at most {MAX_GROUP_BY_ATTRIBUTE_KEYS} keys."
                )));
            }
        }

        if let Some(tk) = req.top_k {
            if tk.count == 0 || tk.count > MAX_TOP_K_GROUPS {
                return Err(ClickHouseError::BadQuery(format!(
                    "A top series read keeps 1 to {MAX_TOP_K_GROUPS} series."
                )));
            }
        }

        Ok(())
    }

    /// Builds a time-bucketed or `Total` aggregate statement with UTC/IANA timezone
    /// support, `groupByAttributeKeys` + `includeSampleAttributes`, and single-pass
    /// `topK` window ranking with `__total_groups`.
    pub fn to_aggregate_statement(
        &self,
        req: &AggregateRequest,
    ) -> Result<CompiledQuery, ClickHouseError> {
        self.validate_aggregate_request(req)?;
        let agg_col = req.aggregate_column_name.as_str();

        let interval = AggregationInterval::for_window(
            req.start_timestamp,
            req.end_timestamp,
            req.aggregation_interval,
        );
        let where_stmt = self.to_where_statement(&req.query, Some(self.table.table_name))?;
        let read_filter = self.read_filter_sql(Some(self.table.table_name));
        let source = self.aggregate_source(req, &[agg_col], &where_stmt, &read_filter);
        self.to_grouped_statement(AggregateShape {
            req,
            interval,
            value: &req.aggregation_type.to_sql_expression(agg_col),
            source: &source,
            ranks_by_column: true,
        })
    }

    /// ` FROM` the rows an aggregate is over, `columns` being what its value reads. Grouped by
    /// attribute keys, they are read one level down with each key's value beside them
    /// ([`push_attribute_group_values`]): the map of those values is answered as `attributes`,
    /// which would otherwise stand for the column everywhere the statement reads it, and
    /// ClickHouse refuses it as neither grouped nor aggregated.
    pub(crate) fn aggregate_source(
        &self,
        req: &AggregateRequest,
        columns: &[&str],
        where_stmt: &Statement,
        read_filter: &str,
    ) -> Statement {
        let is_nested = !req.group_by_attribute_keys.is_empty();
        let mut source = Statement::from_sql(" FROM ");
        if is_nested {
            let mut read = vec![req.aggregation_timestamp_column_name.as_str()];
            for column in columns
                .iter()
                .copied()
                .chain(req.group_by.iter().map(String::as_str))
            {
                if !read.contains(&column) {
                    read.push(column);
                }
            }
            source.push_sql("(SELECT ");
            for (idx, column) in read.iter().enumerate() {
                if idx > 0 {
                    source.push_sql(", ");
                }
                source.push_identifier(column);
            }
            push_attribute_group_values(&mut source, req, "attributes");
            source.push_sql(" FROM ");
        }
        source.push_identifier(&self.database);
        source.push_sql(".");
        source.push_identifier(self.table.table_name);
        source.push_sql(" WHERE TRUE");
        source.append(where_stmt);
        source.push_sql(read_filter);
        if is_nested {
            source.push_sql(")");
        }
        source
    }

    /// The statement of an aggregate, whatever its value and its rows: one row for each time
    /// bucket and group, of the top groups alone when the request asks for them.
    pub(crate) fn to_grouped_statement(
        &self,
        shape: AggregateShape<'_>,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let AggregateShape {
            req,
            interval,
            value,
            source,
            ..
        } = shape;
        self.validate_aggregate_request(req)?;
        let agg_col = req.aggregate_column_name.as_str();
        let ts_col = req.aggregation_timestamp_column_name.as_str();
        let has_attr_keys = !req.group_by_attribute_keys.is_empty();

        let mut sort_terms: Vec<(&str, SortOrder)> = Vec::with_capacity(req.sort.len());
        for (column, direction) in &req.sort {
            sort_terms.push((column.as_str(), *direction));
        }
        if sort_terms.is_empty() {
            sort_terms.push((ts_col, SortOrder::Asc));
        }
        let mut columns = vec![agg_col.to_string(), ts_col.to_string()];
        columns.extend(req.group_by.iter().cloned());
        if has_attr_keys && !columns.iter().any(|c| c == "attributes") {
            columns.push("attributes".to_string());
        }

        // Node's MetricService alone reads topK (the generic AnalyticsDatabaseService ignores
        // it); only metric charts send one, and this applies it on any table. A top series read
        // is of groups: without any, it reads as one that asked for none.
        let top_k = req
            .top_k
            .filter(|_| !req.group_by.is_empty() || has_attr_keys);
        let mut stmt = match top_k {
            Some(top_k) => top_groups_statement(shape, top_k)?,
            None => {
                let mut stmt = Statement::from_sql(format!("SELECT {value} as "));
                stmt.push_bare_identifier(agg_col)?;
                stmt.push_sql(", ");
                stmt.append(&build_bucket_timestamp_select_statement(
                    interval,
                    ts_col,
                    ts_col,
                    req.timezone.as_deref(),
                )?);
                for column in &req.group_by {
                    stmt.push_sql(", ");
                    stmt.push_identifier(column);
                }
                push_attribute_group_map(&mut stmt, req);
                stmt.append(source);

                let has_time_group = !interval.is_total();
                let has_groups = has_time_group || !req.group_by.is_empty() || has_attr_keys;
                if !has_groups {
                    stmt.push_sql(" HAVING count() > 0");
                } else {
                    stmt.push_sql(" GROUP BY ");
                    let mut first = true;
                    if has_time_group {
                        stmt.push_bare_identifier(ts_col)?;
                        first = false;
                    }
                    for column in &req.group_by {
                        if !first {
                            stmt.push_sql(", ");
                        }
                        stmt.push_identifier(column);
                        first = false;
                    }
                    for idx in 0..req.group_by_attribute_keys.len() {
                        if !first {
                            stmt.push_sql(", ");
                        }
                        stmt.push_sql(&format!("__attr_grp_{idx}"));
                        first = false;
                    }
                }
                stmt
            }
        };

        stmt.push_sql(" ORDER BY ");
        for (idx, (column, direction)) in sort_terms.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_identifier(column);
            stmt.push_sql(" ");
            stmt.push_sql(direction.as_sql());
        }
        let limit = if req.limit == 0 { 1000 } else { req.limit };
        stmt.push_sql(" LIMIT ");
        stmt.push_param(ChParamType::Int32, limit.to_string());
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, req.skip.to_string());
        let settings = QuerySettings::for_aggregate();
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns,
            settings,
        })
    }

    /// The refusal of a sort by a column the table has not, in the words of
    /// Node's `toSortStatement`: the name quoted as `SortValidator.quote`
    /// quotes it (JSON, cut at 60 characters) and the table's default sort
    /// column as the example.
    fn no_column_to_sort_by(&self, column: &str) -> ClickHouseError {
        let shown = match column.char_indices().nth(MAX_QUOTED_SORT_COLUMN_CHARS) {
            Some((cut, _)) => format!("{}...", &column[..cut]),
            None => column.to_string(),
        };
        ClickHouseError::BadQuery(format!(
            "{} have no column {} to sort by. Sort by one of their columns, as in {{ {}: \"DESC\" }}.",
            self.table.plural_name,
            serde_json::Value::from(shown),
            serde_json::Value::from(self.table.default_sort_column),
        ))
    }

    /// Builds a `SELECT 1 as existsFlag ... LIMIT 1` statement.
    pub fn to_exists_statement(
        &self,
        query: &Map<String, Value>,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let where_stmt = self.to_where_statement(query, None)?;
        let read_filter = self.read_filter_sql(None);

        let mut stmt = Statement::from_sql("SELECT 1 as existsFlag FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.table.table_name);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        stmt.push_sql(&read_filter);
        stmt.push_sql(" LIMIT 1");

        let settings = QuerySettings::for_exists();
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns: vec!["existsFlag".to_string()],
            settings,
        })
    }

    /// Builds an `ALTER TABLE <db>.<localTable> [ON CLUSTER ...] UPDATE ... WHERE TRUE ...`
    /// statement (`StatementGenerator.toUpdateStatement`).
    pub fn to_update_statement(
        &self,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
    ) -> Result<Statement, ClickHouseError> {
        if data.is_empty() {
            return Err(ClickHouseError::BadQuery(
                "Update payload must specify at least one column.".to_string(),
            ));
        }

        let mut set_stmt = Statement::new();
        let mut first = true;
        for (key, value) in data {
            let Some(col) = self.table.find_column(key) else {
                return Err(ClickHouseError::BadQuery(format!("Unknown column: {key}")));
            };
            let valid_col = bare_identifier(col.key)?;
            if !first {
                set_stmt.push_sql(", ");
            }
            first = false;
            set_stmt.push_sql(valid_col);
            set_stmt.push_sql(" = ");
            self.push_typed_value(&mut set_stmt, col, value, false)?;
        }

        let where_stmt = self.to_where_statement(query, None)?;
        let local_table = self.local_table_name();
        let on_cluster = self.on_cluster_clause();

        let mut stmt = Statement::from_sql("ALTER TABLE ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(&local_table);
        stmt.push_sql(&on_cluster);
        stmt.push_sql(" UPDATE ");
        stmt.append(&set_stmt);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        Ok(stmt)
    }

    /// Builds paired lightweight (`DELETE FROM <db>.<localTable>`) and mutation
    /// (`ALTER TABLE <db>.<localTable> DELETE`) statements (`RowDeletion.toStatements`).
    pub fn to_delete_statements(
        &self,
        query: &Map<String, Value>,
    ) -> Result<RowDeletionStatements, ClickHouseError> {
        let where_stmt = self.to_where_statement(query, None)?;
        let local_table = self.local_table_name();
        let on_cluster = self.on_cluster_clause();
        let qualified_table = format!("{}.{local_table}", self.database);

        let mut lightweight = Statement::from_sql("DELETE FROM ");
        lightweight.push_identifier(&self.database);
        lightweight.push_sql(".");
        lightweight.push_identifier(&local_table);
        lightweight.push_sql(&on_cluster);
        lightweight.push_sql(" WHERE TRUE");
        lightweight.append(&where_stmt);

        let mut mutation = Statement::from_sql("ALTER TABLE ");
        mutation.push_identifier(&self.database);
        mutation.push_sql(".");
        mutation.push_identifier(&local_table);
        mutation.push_sql(&on_cluster);
        mutation.push_sql(" DELETE WHERE TRUE");
        mutation.append(&where_stmt);

        Ok(RowDeletionStatements {
            table: qualified_table,
            lightweight,
            mutation,
        })
    }
}

/// A bound given as a tagged date (`{"_type": "DateTime", ...}`) is read
/// here. Node's comparison operators keep their value as the JSON it came
/// in (`GreaterThan.fromJSON`), which `toValidDate` does not read, so Node
/// falls back to the 7 days before now for such a bound: a scope looked at
/// with an older time filter finds none of its occurrences there.
fn resolve_exception_scope_time_bounds(
    query: &Map<String, Value>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let raw_time = query.get("startTime").or_else(|| query.get("time"));
    let mut lower: Option<DateTime<Utc>> = None;
    let mut upper: Option<DateTime<Utc>> = None;

    if let Some(val) = raw_time {
        if let Some(obj) = val.as_object() {
            match obj.get("_type").and_then(Value::as_str) {
                Some("InBetween") => {
                    lower = obj
                        .get("startValue")
                        .and_then(|v| parse_datetime_value(v).ok());
                    upper = obj
                        .get("endValue")
                        .and_then(|v| parse_datetime_value(v).ok());
                }
                Some("GreaterThan" | "GreaterThanOrEqual") => {
                    lower = obj.get("value").and_then(|v| parse_datetime_value(v).ok());
                }
                Some("LessThan" | "LessThanOrEqual") => {
                    upper = obj.get("value").and_then(|v| parse_datetime_value(v).ok());
                }
                _ => {
                    if let Ok(pt) = parse_datetime_value(val) {
                        lower = Some(pt);
                        upper = Some(pt);
                    }
                }
            }
        } else if let Ok(pt) = parse_datetime_value(val) {
            lower = Some(pt);
            upper = Some(pt);
        }
    }

    let now = Utc::now();
    let slack = ChronoDuration::minutes(EXCEPTION_SCOPE_TIME_SLACK_MINUTES);
    let upper_bound = upper.unwrap_or(now) + slack;
    let lower_bound = match lower {
        Some(l) => l - slack,
        None => upper.unwrap_or(now) - ChronoDuration::days(EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS),
    };
    (lower_bound, upper_bound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::attributes::{top_groups_statement, AggregateShape};
    use crate::query::{AggregationInterval, AggregationType, TopKConfig, TopKRankBy};
    use ou_schema_ir::find_ch_table;
    use serde_json::json;

    #[test]
    fn watchlist_chunking_multi_cidr_threat_feed_types_and_top_groups_bounds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let log_table = find_ch_table("LogItemV3").ok_or("LogItemV3 table")?;
        let gen = StatementGenerator::new(log_table, "oneuptime");

        // Multi-chunk exact values (> 90 KiB hex), multi-CIDR ranges, and threat-intel indicatorTypes.
        let large_values: Vec<Value> = (0..2200)
            .map(|idx| json!(format!("ioc-value-{idx:06}-padding-text")))
            .collect();
        let mut query = Map::new();
        query.insert(
            "body".to_string(),
            json!({
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "exactValues": large_values,
                "ranges": ["10.0.0.0/8", "192.168.0.0/16"],
                "threatIntelFeed": {
                    "projectId": "p1",
                    "feedId": "f1",
                    "indicatorTypes": ["ip", "domain"]
                }
            }),
        );
        let compiled = gen.to_where_statement(&query, None)?;
        assert!(compiled.sql.contains("isIPAddressInRange("));
        assert!(compiled.sql.contains(" OR isIPAddressInRange("));
        assert!(compiled.sql.contains("AND indicatorType IN"));
        assert!(compiled.sql.matches("lowerUTF8(").count() >= 3);

        // top_groups_statement rejects out-of-range count and handles Total + ranks_by_column=false + multi group_by.
        let now = Utc::now();
        let req = AggregateRequest {
            query: Map::new(),
            start_timestamp: now - ChronoDuration::hours(1),
            end_timestamp: now,
            aggregation_type: AggregationType::Count,
            aggregate_column_name: "severityText".to_string(),
            aggregation_timestamp_column_name: "time".to_string(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: vec!["serviceId".to_string(), "severityText".to_string()],
            group_by_attribute_keys: vec!["env".to_string()],
            include_sample_attributes: false,
            top_k: None,
            sort: Vec::new(),
            limit: 100,
            skip: 0,
        };
        let source = Statement::from_sql(" FROM oneuptime.LogItemV3");

        let zero_err = top_groups_statement(
            AggregateShape {
                req: &req,
                interval: AggregationInterval::Total,
                value: "count()",
                source: &source,
                ranks_by_column: false,
            },
            TopKConfig {
                count: 0,
                rank_by: TopKRankBy::Max,
            },
        );
        assert!(matches!(zero_err, Err(ClickHouseError::BadQuery(_))));

        let total_stmt = top_groups_statement(
            AggregateShape {
                req: &req,
                interval: AggregationInterval::Total,
                value: "count()",
                source: &source,
                ranks_by_column: false,
            },
            TopKConfig {
                count: 5,
                rank_by: TopKRankBy::Max,
            },
        )?;
        assert!(total_stmt
            .sql
            .contains("ORDER BY __agg_value DESC NULLS LAST"));
        assert!(total_stmt.sql.contains("ASC NULLS LAST, "));
        Ok(())
    }
}
