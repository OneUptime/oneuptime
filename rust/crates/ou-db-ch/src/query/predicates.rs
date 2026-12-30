use super::statements::append_bound_watchlist;
use super::*;

impl<'a> StatementGenerator<'a> {
    /// Creates a `StatementGenerator` targeting `table` in `database`.
    pub fn new(table: &'a ChTableDescriptor, database: impl Into<String>) -> Self {
        Self {
            table,
            database: database.into(),
        }
    }

    /// Returns the underlying Schema-IR table descriptor.
    pub const fn table(&self) -> &'a ChTableDescriptor {
        self.table
    }

    /// Returns the database name.
    pub fn database(&self) -> &str {
        &self.database
    }

    /// Returns the local storage table name (`<tableName>Local`).
    pub fn local_table_name(&self) -> String {
        format!("{}Local", self.table.table_name)
    }

    /// Automatic read filter applied to every read:
    /// - `AND retentionDate >= now()` for tables with a `retentionDate` column.
    /// - `AND (isNotNull(value) OR isNotNull(count))` for `MetricItemV3`.
    pub fn read_filter_sql(&self, table_alias: Option<&str>) -> String {
        let mut sql = String::new();
        if self.table.find_column("retentionDate").is_some() {
            match table_alias {
                Some(alias) => sql.push_str(&format!(" AND {alias}.retentionDate >= now()")),
                None => sql.push_str(" AND retentionDate >= now()"),
            }
        }
        if self.table.table_name == "MetricItemV3" {
            match table_alias {
                Some(alias) => sql.push_str(&format!(
                    " AND (isNotNull({alias}.value) OR isNotNull({alias}.count))"
                )),
                None => sql.push_str(" AND (isNotNull(value) OR isNotNull(count))"),
            }
        }
        sql
    }

    /// Compiles a wire query map into an `AND ...` SQL fragment to append after `WHERE TRUE`.
    pub fn to_where_statement(
        &self,
        query: &Map<String, Value>,
        table_alias: Option<&str>,
    ) -> Result<Statement, ClickHouseError> {
        let project_scope = query.get("projectId");
        self.to_where_statement_inner(query, table_alias, 0, project_scope)
    }

    /// Compiles a list of query maps joined with `OR` (`AND ((branch_0) OR (branch_1) ...)`),
    /// or `AND 0` when `branches` is empty.
    #[cfg(any(test, feature = "testing"))]
    pub fn to_where_or_branches(
        &self,
        branches: &[Map<String, Value>],
        table_alias: Option<&str>,
    ) -> Result<Statement, ClickHouseError> {
        let mut stmt = Statement::new();
        let values: Vec<Value> = branches.iter().cloned().map(Value::Object).collect();
        self.append_or_groups(&mut stmt, &Value::Array(values), table_alias, 0, None)?;
        Ok(stmt)
    }

    fn to_where_statement_inner(
        &self,
        query: &Map<String, Value>,
        table_alias: Option<&str>,
        depth: usize,
        inherited_project: Option<&Value>,
    ) -> Result<Statement, ClickHouseError> {
        let project_scope = query.get("projectId").or(inherited_project);
        let mut stmt = Statement::new();
        for (key, value) in query {
            // A null filter is no filter. Node binds null as `\N`, which
            // ClickHouse reads as '' for a text column (so it matches the blank
            // rows) and refuses for a number or a date column.
            if value.is_null() {
                continue;
            }
            if holds_postgres_query_operator(value, 0) {
                return Err(ClickHouseError::BadQuery(format!(
                    "The filter on {key} uses a Postgres (TypeORM) query operator, which ClickHouse cannot read. Use ClickHouse's: Includes, InBetween and the others in Types/BaseDatabase, or Server/Types/AnalyticsDatabase/QueryHelper."
                )));
            }

            // 1. MultiSearch synthetic operator
            if let Some(search) = multi_search(value) {
                self.append_multi_search(&mut stmt, search, table_alias)?;
                continue;
            }

            // 2. Synthetic scope & OR group keys
            match key.as_str() {
                QUERY_OR_GROUPS_KEY => {
                    self.append_or_groups(&mut stmt, value, table_alias, depth, project_scope)?;
                    continue;
                }
                "entityScope" => {
                    self.append_entity_scope(&mut stmt, value, table_alias)?;
                    continue;
                }
                "resourceEntityScopes" => {
                    self.append_resource_entity_scopes(&mut stmt, value, table_alias)?;
                    continue;
                }
                "exceptionScope" => {
                    self.append_exception_scope(&mut stmt, query, value, table_alias)?;
                    continue;
                }
                "securityEventScope" => {
                    self.append_security_event_scope(&mut stmt, value, table_alias)?;
                    continue;
                }
                "securityEventArrival" => {
                    self.append_security_event_arrival(&mut stmt, value, table_alias)?;
                    continue;
                }
                _ => {}
            }

            // 3. Real table column lookup
            let Some(col) = self.table.find_column(key) else {
                return Err(ClickHouseError::BadQuery(format!("Unknown column: {key}")));
            };

            self.append_column_predicate(&mut stmt, col, value, table_alias, project_scope)?;
        }
        Ok(stmt)
    }

    fn append_or_groups(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
        depth: usize,
        project_scope: Option<&Value>,
    ) -> Result<(), ClickHouseError> {
        if depth >= MAX_OR_GROUP_DEPTH {
            return Err(ClickHouseError::BadQuery(
                "OR filter nesting exceeds maximum depth".to_string(),
            ));
        }
        let Some(branches) = value.as_array() else {
            return Err(ClickHouseError::BadQuery(format!(
                "{QUERY_OR_GROUPS_KEY} filter must be an array of query objects"
            )));
        };
        if branches.is_empty() {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        stmt.push_sql(" AND (");
        for (idx, branch_val) in branches.iter().enumerate() {
            let Some(branch_map) = branch_val.as_object() else {
                return Err(ClickHouseError::BadQuery(format!(
                    "{QUERY_OR_GROUPS_KEY} filter branch must be a query object"
                )));
            };
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            let mut branch_stmt =
                self.to_where_statement_inner(branch_map, table_alias, depth + 1, project_scope)?;
            if let Some(stripped) = branch_stmt.sql.strip_prefix(" AND ") {
                branch_stmt.sql = stripped.to_string();
            }
            if branch_stmt.is_empty() {
                stmt.push_sql("(TRUE)");
            } else {
                stmt.push_sql("(");
                stmt.append(&branch_stmt);
                stmt.push_sql(")");
            }
        }
        stmt.push_sql(")");
        Ok(())
    }

    fn append_column_predicate(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        value: &Value,
        table_alias: Option<&str>,
        project_scope: Option<&Value>,
    ) -> Result<(), ClickHouseError> {
        // Array of query operators AND-ed onto one column
        if let Some(arr) = value.as_array() {
            if !arr.is_empty() && arr.iter().all(is_query_operator) {
                for op in arr {
                    // A MultiSearch searches the fields it names, whichever
                    // column holds it: Node compiles each element as a filter
                    // of its own (`toWhereStatement({ [key]: operator })`).
                    match multi_search(op) {
                        Some(search) => self.append_multi_search(stmt, search, table_alias)?,
                        None => {
                            self.append_column_predicate(stmt, col, op, table_alias, project_scope)?
                        }
                    }
                }
                return Ok(());
            }
        }

        // Map(String, String) filtering
        if is_map_column(col) {
            if is_query_operator(value) {
                let op_name = value
                    .as_object()
                    .and_then(|o| o.get("_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown");
                return Err(ClickHouseError::BadQuery(format!(
                    "Unsupported query operator {op_name} on column: {}",
                    col.key
                )));
            }
            if let Some(map_obj) = value.as_object() {
                return self.append_map_column_filter(
                    stmt,
                    col,
                    map_obj,
                    table_alias,
                    project_scope,
                );
            }
            return Err(ClickHouseError::BadQuery(format!(
                "Map column {} requires an object filter",
                col.key
            )));
        }

        // JSON / JSON Array flattening. The column holds its JSON as text, so whether it holds
        // anything and what stands in it are asked of that text.
        let asks_the_text = matches!(
            query_operator_kind(value),
            Some(
                QueryOperatorKind::IsNull
                    | QueryOperatorKind::NotNull
                    | QueryOperatorKind::Search
                    | QueryOperatorKind::StartsWith
                    | QueryOperatorKind::EndsWith
                    | QueryOperatorKind::NotContains
                    | QueryOperatorKind::Wildcard
                    | QueryOperatorKind::NotWildcard
            )
        );
        if is_json_column(col) && !asks_the_text {
            if is_query_operator(value) {
                let op_name = value
                    .as_object()
                    .and_then(|o| o.get("_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown");
                return Err(ClickHouseError::BadQuery(format!(
                    "Unsupported query operator {op_name} on column: {}",
                    col.key
                )));
            }
            if let Some(json_obj) = value.as_object() {
                let flat = flatten_object(json_obj);
                for (flat_key, flat_val) in flat {
                    match flat_val {
                        Value::String(s) if !s.is_empty() => {
                            stmt.push_sql(" AND JSONExtractString(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(&flat_key, ParamOptions::plain());
                            stmt.push_sql(") = ");
                            stmt.push_text_param(&s, ParamOptions::plain());
                        }
                        Value::Number(n) => {
                            if let Some(i) = n.as_i64() {
                                if i != 0 {
                                    stmt.push_sql(" AND JSONExtractInt(");
                                    stmt.push_column_ref(col.key, table_alias);
                                    stmt.push_sql(", ");
                                    stmt.push_text_param(&flat_key, ParamOptions::plain());
                                    stmt.push_sql(") = ");
                                    stmt.push_param(ChParamType::Int32, i.to_string());
                                }
                            }
                        }
                        Value::Bool(b) if b => {
                            stmt.push_sql(" AND JSONExtractBool(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(&flat_key, ParamOptions::plain());
                            stmt.push_sql(") = ");
                            stmt.push_param(ChParamType::Bool, "true");
                        }
                        _ => {}
                    }
                }
                return Ok(());
            }
        }

        // Tagged QueryOperator dispatch
        if let (Some(kind), Some(obj)) = (query_operator_kind(value), value.as_object()) {
            return self.append_operator_on_column(
                stmt,
                col,
                kind,
                obj,
                table_alias,
                project_scope,
            );
        }

        // Bare scalar / ObjectID / DateTime equality
        stmt.push_sql(" AND ");
        self.append_equals_value(stmt, col, value, table_alias)
    }

    fn append_operator_on_column(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        kind: QueryOperatorKind,
        obj: &Map<String, Value>,
        table_alias: Option<&str>,
        project_scope: Option<&Value>,
    ) -> Result<(), ClickHouseError> {
        use QueryOperatorKind as K;
        let op_type = obj.get("_type").and_then(Value::as_str).unwrap_or_default();
        let raw_val = obj.get("value").unwrap_or(&Value::Null);
        let is_arr = is_array_text_column(col);
        let is_txt = is_text_column(col);

        match kind {
            K::OnWatchlist | K::NotOnWatchlist => Err(ClickHouseError::BadQuery(
                "A watchlist is matched only in a search of security events.".to_string(),
            )),
            K::BoundWatchlist => {
                validate_bound_watchlist(self.table.table_name, project_scope, obj)?;
                let mut expr = Statement::new();
                expr.push_column_ref(col.key, table_alias);
                stmt.push_sql(" AND ");
                append_bound_watchlist(stmt, &expr, obj, is_arr);
                Ok(())
            }
            K::EqualTo | K::EqualToOrNull | K::NotEqual | K::NotEqualOrNull => self
                .append_equality_operator(
                    stmt,
                    ColumnEqualityOp {
                        col,
                        kind,
                        raw_val,
                        is_arr,
                        is_txt,
                        table_alias,
                    },
                ),
            K::GreaterThan
            | K::GreaterThanOrEqual
            | K::LessThan
            | K::LessThanOrEqual
            | K::GreaterThanOrNull
            | K::LessThanOrNull
            | K::InBetween => self.append_range_operator(
                stmt,
                ColumnRangeOp {
                    col,
                    kind,
                    op_type,
                    raw_val,
                    obj,
                    table_alias,
                },
            ),
            K::Includes | K::IncludesAll | K::IncludesNone | K::IncludesNoneOrNull => {
                self.append_membership_operator(stmt, col, kind, raw_val, is_arr, table_alias)
            }
            K::IsNull | K::NotNull => {
                self.append_null_check_operator(
                    stmt,
                    col,
                    kind == K::NotNull,
                    holds_a_list(col),
                    is_txt,
                    table_alias,
                );
                Ok(())
            }
            K::Search | K::StartsWith | K::EndsWith | K::NotContains => {
                self.append_text_search_operator(stmt, col, op_type, raw_val, is_arr, table_alias)
            }
            K::Wildcard | K::NotWildcard => self.append_wildcard_operator(
                stmt,
                col,
                op_type == "NotWildcard",
                raw_val,
                is_arr,
                table_alias,
            ),
        }
    }

    fn append_equality_operator(
        &self,
        stmt: &mut Statement,
        op: ColumnEqualityOp<'_>,
    ) -> Result<(), ClickHouseError> {
        let ColumnEqualityOp {
            col,
            kind,
            raw_val,
            is_arr,
            is_txt,
            table_alias,
        } = op;
        use QueryOperatorKind as K;
        match kind {
            K::EqualTo => {
                if !is_arr && raw_val.is_null() {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL");
                } else if is_arr {
                    let s = wire_value_to_string(raw_val)?;
                    stmt.push_sql(" AND has(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_param(
                        &s,
                        if is_kept_out_of_plan(&s) {
                            ParamOptions::read_by_index()
                        } else {
                            ParamOptions::plain()
                        },
                    );
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND ");
                    self.append_equals_value(stmt, col, raw_val, table_alias)?;
                }
            }
            K::EqualToOrNull => {
                if is_arr {
                    return Err(ClickHouseError::BadQuery(format!(
                        "Unsupported query operator EqualToOrNull on column: {}",
                        col.key
                    )));
                }
                stmt.push_sql(" AND (");
                self.append_equals_value(stmt, col, raw_val, table_alias)?;
                stmt.push_sql(" OR ");
                stmt.push_column_ref(col.key, table_alias);
                if is_txt {
                    stmt.push_sql(" IS NULL OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" = '')");
                } else {
                    stmt.push_sql(" IS NULL)");
                }
            }
            K::NotEqual => {
                if !is_arr && raw_val.is_null() {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NOT NULL");
                } else if is_arr {
                    let s = wire_value_to_string(raw_val)?;
                    stmt.push_sql(" AND NOT has(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_param(
                        &s,
                        if is_kept_out_of_plan(&s) {
                            ParamOptions::keep_out_of_plan()
                        } else {
                            ParamOptions::plain()
                        },
                    );
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" != ");
                    self.push_typed_value(stmt, col, raw_val, true)?;
                }
            }
            K::NotEqualOrNull => {
                if is_arr {
                    let s = wire_value_to_string(raw_val)?;
                    stmt.push_sql(" AND NOT has(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_param(
                        &s,
                        if is_kept_out_of_plan(&s) {
                            ParamOptions::keep_out_of_plan()
                        } else {
                            ParamOptions::plain()
                        },
                    );
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND (");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" != ");
                    self.push_typed_value(stmt, col, raw_val, true)?;
                    stmt.push_sql(" OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL)");
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn append_range_operator(
        &self,
        stmt: &mut Statement,
        op: ColumnRangeOp<'_>,
    ) -> Result<(), ClickHouseError> {
        let ColumnRangeOp {
            col,
            kind,
            op_type,
            raw_val,
            obj,
            table_alias,
        } = op;
        use QueryOperatorKind as K;
        match kind {
            K::GreaterThan | K::GreaterThanOrEqual | K::LessThan | K::LessThanOrEqual => {
                let sym = match op_type {
                    "GreaterThan" => ">",
                    "GreaterThanOrEqual" => ">=",
                    "LessThan" => "<",
                    _ => "<=",
                };
                stmt.push_sql(" AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(&format!(" {sym} "));
                self.push_typed_value(stmt, col, raw_val, false)
            }
            K::GreaterThanOrNull | K::LessThanOrNull => {
                let sym = if op_type == "GreaterThanOrNull" {
                    ">="
                } else {
                    "<="
                };
                stmt.push_sql(" AND (");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(&format!(" {sym} "));
                self.push_typed_value(stmt, col, raw_val, false)?;
                stmt.push_sql(" OR ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" IS NULL)");
                Ok(())
            }
            // A range missing an end is refused here; Node sends it with
            // the end's parameter unset, which ClickHouse refuses
            // (UNKNOWN_QUERY_PARAMETER).
            K::InBetween => {
                let start_v = obj.get("startValue").ok_or_else(|| {
                    ClickHouseError::BadQuery(format!(
                        "InBetween on {} missing startValue",
                        col.key
                    ))
                })?;
                let end_v = obj.get("endValue").ok_or_else(|| {
                    ClickHouseError::BadQuery(format!("InBetween on {} missing endValue", col.key))
                })?;
                let includes_end = obj
                    .get("includesEnd")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let end_op = if includes_end { "<=" } else { "<" };

                stmt.push_sql(" AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" >= ");
                self.push_typed_value(stmt, col, start_v, false)?;
                stmt.push_sql(" AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(&format!(" {end_op} "));
                self.push_typed_value(stmt, col, end_v, false)
            }
            _ => Ok(()),
        }
    }

    fn append_membership_operator(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        kind: QueryOperatorKind,
        raw_val: &Value,
        is_arr: bool,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        use QueryOperatorKind as K;
        // A value that is not a list is no list, so no filter, here and
        // in the IncludesNone forms below (as AttributeFilterStatement's
        // membershipValues reads one). Node's `Includes.fromJSON` iterates
        // it instead: a text becomes the list of its characters, and a
        // number fails to deserialize.
        match kind {
            K::Includes => {
                let Some(arr) = raw_val.as_array() else {
                    return Ok(());
                };
                if arr.is_empty() {
                    if !is_arr {
                        stmt.push_sql(" AND 0");
                    }
                    return Ok(());
                }
                if is_arr {
                    let strs = extract_string_list(raw_val)?;
                    let opts = if any_kept_out_of_plan(&strs) {
                        ParamOptions::read_by_index()
                    } else {
                        ParamOptions::plain()
                    };
                    stmt.push_sql(" AND hasAny(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_array_param(&strs, opts);
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IN ");
                    self.push_includes_list(stmt, col, arr)?;
                }
            }
            K::IncludesAll => {
                if !is_arr {
                    return Err(ClickHouseError::BadQuery(format!(
                        "Unsupported query operator IncludesAll on column: {}",
                        col.key
                    )));
                }
                let strs = extract_string_list(raw_val)?;
                if !strs.is_empty() {
                    stmt.push_sql(" AND hasAll(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_array_param(&strs, ParamOptions::plain());
                    stmt.push_sql(")");
                }
            }
            K::IncludesNone | K::IncludesNoneOrNull => {
                let Some(arr) = raw_val.as_array() else {
                    return Ok(());
                };
                if arr.is_empty() {
                    return Ok(());
                }
                if is_arr {
                    let strs = extract_string_list(raw_val)?;
                    let opts = if any_kept_out_of_plan(&strs) {
                        ParamOptions::keep_out_of_plan()
                    } else {
                        ParamOptions::plain()
                    };
                    stmt.push_sql(" AND NOT hasAny(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_array_param(&strs, opts);
                    stmt.push_sql(")");
                } else if kind == K::IncludesNone {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" NOT IN ");
                    self.push_includes_list(stmt, col, arr)?;
                } else {
                    stmt.push_sql(" AND (");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" NOT IN ");
                    self.push_includes_list(stmt, col, arr)?;
                    stmt.push_sql(" OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL)");
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn append_null_check_operator(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        not_null: bool,
        is_arr: bool,
        is_txt: bool,
        table_alias: Option<&str>,
    ) {
        if is_json_column(col) {
            // Stored as text that is never NULL: one with nothing in it holds nothing.
            stmt.push_sql(" AND ");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(if not_null { " NOT IN " } else { " IN " });
            stmt.push_sql("('', 'null', '{}', '[]')");
        } else if not_null {
            if is_arr {
                stmt.push_sql(" AND notEmpty(");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(")");
            } else if is_txt {
                stmt.push_sql(" AND (");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" IS NOT NULL AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" != '')");
            } else {
                stmt.push_sql(" AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" IS NOT NULL");
            }
        } else if is_arr {
            stmt.push_sql(" AND empty(");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(")");
        } else if is_txt {
            stmt.push_sql(" AND (");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" IS NULL OR ");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" = '')");
        } else {
            stmt.push_sql(" AND ");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" IS NULL");
        }
    }

    fn append_text_search_operator(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        op_type: &str,
        raw_val: &Value,
        is_arr: bool,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let raw_text = wire_value_to_string(raw_val)?;
        let escaped = escape_ilike_pattern(&raw_text);
        let pattern = match op_type {
            "StartsWith" => format!("{escaped}%"),
            "EndsWith" => format!("%{escaped}"),
            _ => format!("%{escaped}%"),
        };
        let opts = if is_kept_out_of_plan(&raw_text) {
            ParamOptions::keep_out_of_plan()
        } else {
            ParamOptions::plain()
        };
        if is_arr {
            if op_type == "NotContains" {
                stmt.push_sql(" AND NOT arrayExists(x -> x ILIKE ");
            } else {
                stmt.push_sql(" AND arrayExists(x -> x ILIKE ");
            }
            stmt.push_text_param(&pattern, opts);
            stmt.push_sql(", ");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(")");
        } else if op_type == "NotContains" {
            stmt.push_sql(" AND (NOT (");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" ILIKE ");
            stmt.push_text_param(&pattern, opts);
            stmt.push_sql(") OR ");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" IS NULL)");
        } else {
            stmt.push_sql(" AND ");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" ILIKE ");
            stmt.push_text_param(&pattern, opts);
        }
        Ok(())
    }

    fn append_wildcard_operator(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        negated: bool,
        raw_val: &Value,
        is_arr: bool,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let globs = extract_glob_texts(raw_val)?;
        if globs.is_empty() {
            return Ok(());
        }
        if globs.len() > MAX_WILDCARD_PATTERNS {
            return Err(ClickHouseError::BadQuery(format!(
                "A wildcard filter cannot carry more than {MAX_WILDCARD_PATTERNS} patterns"
            )));
        }
        let keep = any_kept_out_of_plan(&globs);
        let patterns: Vec<String> = globs.iter().map(|g| glob_to_like_pattern(g)).collect();

        if is_arr {
            stmt.push_sql(if negated {
                " AND NOT arrayExists(x -> ("
            } else {
                " AND arrayExists(x -> ("
            });
            for (idx, pat) in patterns.iter().enumerate() {
                if idx > 0 {
                    stmt.push_sql(" OR ");
                }
                stmt.push_sql("x ILIKE ");
                let opts = if keep || is_kept_out_of_plan(pat) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                };
                stmt.push_text_param(pat, opts);
            }
            stmt.push_sql("), ");
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(")");
        } else {
            stmt.push_sql(if negated { " AND (NOT (" } else { " AND (" });
            for (idx, pat) in patterns.iter().enumerate() {
                if idx > 0 {
                    stmt.push_sql(" OR ");
                }
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" ILIKE ");
                let opts = if keep || is_kept_out_of_plan(pat) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                };
                stmt.push_text_param(pat, opts);
            }
            if negated {
                stmt.push_sql(") OR ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" IS NULL)");
            } else {
                stmt.push_sql(")");
            }
        }
        Ok(())
    }

    fn append_map_column_filter(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        map_obj: &Map<String, Value>,
        table_alias: Option<&str>,
        project_scope: Option<&Value>,
    ) -> Result<(), ClickHouseError> {
        for (map_key, map_entry) in map_obj {
            if map_entry.is_null() {
                continue;
            }
            let key = MapKey::of_column(self.table, col, map_key, table_alias);
            append_single_map_entry(stmt, self.table.table_name, &key, map_entry, project_scope)?;
        }
        Ok(())
    }
}

/// Ensures `__BoundWatchlist` is only compiled on `SecurityEventItemV1` and any
/// `threatIntelFeed.projectId` belongs to the query's scoped project(s).
fn validate_bound_watchlist(
    table_name: &str,
    project_scope: Option<&Value>,
    bound: &Map<String, Value>,
) -> Result<(), ClickHouseError> {
    if table_name != "SecurityEventItemV1" {
        return Err(ClickHouseError::BadQuery(
            "A watchlist is matched only in a search of security events.".to_string(),
        ));
    }
    let Some(feed_project) = bound
        .get("threatIntelFeed")
        .and_then(Value::as_object)
        .and_then(|feed| feed.get("projectId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let matches_scope = match project_scope {
        Some(Value::String(project_id)) => project_id.trim().eq_ignore_ascii_case(feed_project),
        Some(Value::Object(obj)) => {
            if let Some(val) = obj.get("value").and_then(Value::as_str) {
                val.trim().eq_ignore_ascii_case(feed_project)
            } else if obj.get("_type").and_then(Value::as_str) == Some("Includes") {
                obj.get("value")
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        items.iter().any(|item| {
                            item.as_str()
                                .is_some_and(|id| id.trim().eq_ignore_ascii_case(feed_project))
                        })
                    })
            } else {
                false
            }
        }
        _ => false,
    };
    if !matches_scope {
        return Err(ClickHouseError::BadQuery(
            "A watchlist feed must belong to the queried project.".to_string(),
        ));
    }
    Ok(())
}

fn append_single_map_entry(
    stmt: &mut Statement,
    table_name: &str,
    key: &MapKey<'_>,
    map_entry: &Value,
    project_scope: Option<&Value>,
) -> Result<(), ClickHouseError> {
    // Array of operators AND-ed onto one attribute key
    if let Some(arr) = map_entry.as_array() {
        if !arr.is_empty() && arr.iter().all(is_query_operator) {
            for op in arr {
                append_single_map_entry(stmt, table_name, key, op, project_scope)?;
            }
            return Ok(());
        }
    }

    if let Some(obj) = map_entry.as_object() {
        if let Some(op_type) = obj.get("_type").and_then(Value::as_str) {
            if is_query_operator(map_entry) {
                return append_map_operator_entry(
                    stmt,
                    table_name,
                    key,
                    op_type,
                    obj,
                    project_scope,
                );
            }
        }
    }

    append_map_is(stmt, key, wire_value_to_string(map_entry)?);
    Ok(())
}

/// Appends that the key's value is `value`.
fn append_map_is(stmt: &mut Statement, key: &MapKey<'_>, value: String) {
    key.push_may_be_one_of(stmt, std::slice::from_ref(&value));
    stmt.push_sql(" AND ");
    stmt.append(&key.value());
    if is_kept_out_of_plan(&value) {
        stmt.push_sql(" IN ");
        stmt.push_hex_set_param(&[value]);
    } else {
        stmt.push_sql(" = ");
        stmt.push_text_param(&value, ParamOptions::plain());
    }
}

fn append_map_operator_entry(
    stmt: &mut Statement,
    table_name: &str,
    key: &MapKey<'_>,
    op_type: &str,
    obj: &Map<String, Value>,
    project_scope: Option<&Value>,
) -> Result<(), ClickHouseError> {
    let raw_val = obj.get("value").unwrap_or(&Value::Null);
    match op_type {
        "OnWatchlist" | "NotOnWatchlist" => Err(ClickHouseError::BadQuery(
            "A watchlist is matched only in a search of security events.".to_string(),
        )),
        BOUND_WATCHLIST_OP_TYPE => {
            validate_bound_watchlist(table_name, project_scope, obj)?;
            let negated = obj.get("negated").and_then(Value::as_bool).unwrap_or(false);
            if !negated {
                key.push_is_listed(stmt);
            }
            stmt.push_sql(" AND ");
            append_bound_watchlist(stmt, &key.value(), obj, false);
            Ok(())
        }
        "IsNull" => {
            stmt.push_sql(" AND ((NOT ");
            stmt.append(&key.is_present());
            stmt.push_sql(") OR ");
            stmt.append(&key.value());
            stmt.push_sql(" = '')");
            Ok(())
        }
        "NotNull" => {
            key.push_is_listed(stmt);
            stmt.push_sql(" AND ");
            stmt.append(&key.is_present());
            stmt.push_sql(" AND ");
            stmt.append(&key.value());
            stmt.push_sql(" != ''");
            Ok(())
        }
        "Search" | "StartsWith" | "EndsWith" | "NotContains" => {
            append_map_text_search(stmt, key, op_type, raw_val)
        }
        "Wildcard" | "NotWildcard" => {
            append_map_wildcard(stmt, key, op_type == "NotWildcard", raw_val)
        }
        "EqualTo" | "NotEqual" | "EqualToOrNull" | "NotEqualOrNull" => {
            append_map_equality(stmt, key, op_type, raw_val)
        }
        "GreaterThan" | "GreaterThanOrEqual" | "LessThan" | "LessThanOrEqual" | "InBetween" => {
            append_map_numeric_operator(stmt, key, op_type, obj)
        }
        "Includes" | "IncludesNone" | "IncludesNoneOrNull" => {
            append_map_membership(stmt, key, op_type, raw_val)
        }
        // Any other operator is refused. Node compares the
        // key's value with its text, '[object Object]' for a
        // list, so it quietly matches nothing.
        other => Err(ClickHouseError::BadQuery(format!(
            "Unsupported query operator {other} on map key: {}",
            key.key
        ))),
    }
}

fn append_map_text_search(
    stmt: &mut Statement,
    key: &MapKey<'_>,
    op_type: &str,
    raw_val: &Value,
) -> Result<(), ClickHouseError> {
    let raw_text = wire_value_to_string(raw_val)?;
    let escaped = escape_ilike_pattern(&raw_text);
    let pattern = match op_type {
        "StartsWith" => format!("{escaped}%"),
        "EndsWith" => format!("%{escaped}"),
        _ => format!("%{escaped}%"),
    };
    let opts = if is_kept_out_of_plan(&raw_text) {
        ParamOptions::keep_out_of_plan()
    } else {
        ParamOptions::plain()
    };
    let mut matches = Statement::from_sql("v ILIKE ");
    matches.push_text_param(&pattern, opts);
    stmt.push_sql(if op_type == "NotContains" {
        " AND NOT "
    } else {
        " AND "
    });
    stmt.append(&key.holds(&matches));
    Ok(())
}

fn append_map_wildcard(
    stmt: &mut Statement,
    key: &MapKey<'_>,
    negated: bool,
    raw_val: &Value,
) -> Result<(), ClickHouseError> {
    let globs = extract_glob_texts(raw_val)?;
    if globs.is_empty() {
        return Ok(());
    }
    if globs.len() > MAX_WILDCARD_PATTERNS {
        return Err(ClickHouseError::BadQuery(format!(
            "A wildcard filter cannot carry more than {MAX_WILDCARD_PATTERNS} patterns"
        )));
    }
    let keep = any_kept_out_of_plan(&globs);
    let patterns: Vec<String> = globs.iter().map(|g| glob_to_like_pattern(g)).collect();
    let mut matches = Statement::from_sql("(");
    for (idx, pat) in patterns.iter().enumerate() {
        if idx > 0 {
            matches.push_sql(" OR ");
        }
        matches.push_sql("v ILIKE ");
        let opts = if keep || is_kept_out_of_plan(pat) {
            ParamOptions::keep_out_of_plan()
        } else {
            ParamOptions::plain()
        };
        matches.push_text_param(pat, opts);
    }
    matches.push_sql(")");
    stmt.push_sql(if negated { " AND NOT " } else { " AND " });
    stmt.append(&key.holds(&matches));
    Ok(())
}

fn append_map_equality(
    stmt: &mut Statement,
    key: &MapKey<'_>,
    op_type: &str,
    raw_val: &Value,
) -> Result<(), ClickHouseError> {
    let val = wire_value_to_string(raw_val)?;
    match op_type {
        "EqualTo" => append_map_is(stmt, key, val),
        "NotEqual" => {
            stmt.push_sql(" AND ");
            stmt.append(&key.value());
            stmt.push_sql(" != ");
            stmt.push_text_param(
                &val,
                if is_kept_out_of_plan(&val) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                },
            );
        }
        "EqualToOrNull" | "NotEqualOrNull" => {
            let sym = if op_type == "EqualToOrNull" {
                "="
            } else {
                "!="
            };
            stmt.push_sql(" AND (NOT ");
            stmt.append(&key.is_present());
            stmt.push_sql(" OR ");
            stmt.append(&key.value());
            stmt.push_sql(&format!(" {sym} "));
            stmt.push_text_param(&val, ParamOptions::plain());
            stmt.push_sql(")");
        }
        _ => {}
    }
    Ok(())
}

struct ColumnEqualityOp<'a> {
    col: &'a ChColumnDescriptor,
    kind: QueryOperatorKind,
    raw_val: &'a Value,
    is_arr: bool,
    is_txt: bool,
    table_alias: Option<&'a str>,
}

struct ColumnRangeOp<'a> {
    col: &'a ChColumnDescriptor,
    kind: QueryOperatorKind,
    op_type: &'a str,
    raw_val: &'a Value,
    obj: &'a Map<String, Value>,
    table_alias: Option<&'a str>,
}

fn append_map_numeric_operator(
    stmt: &mut Statement,
    key: &MapKey<'_>,
    op_type: &str,
    obj: &Map<String, Value>,
) -> Result<(), ClickHouseError> {
    let push_compared = |stmt: &mut Statement, sym: &str, threshold: f64| {
        stmt.push_sql(" AND toFloat64OrNull(");
        stmt.append(&key.value());
        stmt.push_sql(&format!(") {sym} "));
        stmt.push_param(ChParamType::Double, threshold.to_string());
    };
    // InBetween and the OrNull forms are read as their
    // names say. Node has no branch for them on a map key:
    // it compares the key's value with the operator's text
    // (QueryOperator.toString), so NotEqualOrNull "x"
    // matches the rows that equal "x", and a range matches
    // none.
    if op_type == "InBetween" {
        let start_v = obj.get("startValue").unwrap_or(&Value::Null);
        let end_v = obj.get("endValue").unwrap_or(&Value::Null);
        let includes_end = obj
            .get("includesEnd")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let start_num = wire_value_to_f64(start_v, key.key)?;
        let end_num = wire_value_to_f64(end_v, key.key)?;
        key.push_is_listed(stmt);
        push_compared(stmt, ">=", start_num);
        push_compared(stmt, if includes_end { "<=" } else { "<" }, end_num);
        return Ok(());
    }
    // A threshold that is no number is refused, as
    // AttributeFilterStatement's `numeric` refuses one.
    // Node's map branch reads it with Number(): a blank is
    // 0, and other text NaN, which matches no row.
    let sym = match op_type {
        "GreaterThan" => ">",
        "GreaterThanOrEqual" => ">=",
        "LessThan" => "<",
        _ => "<=",
    };
    let num = wire_value_to_f64(obj.get("value").unwrap_or(&Value::Null), key.key)?;
    key.push_is_listed(stmt);
    push_compared(stmt, sym, num);
    Ok(())
}

fn append_map_membership(
    stmt: &mut Statement,
    key: &MapKey<'_>,
    op_type: &str,
    raw_val: &Value,
) -> Result<(), ClickHouseError> {
    let vals = extract_string_list(raw_val)?;
    if vals.is_empty() {
        return Ok(());
    }
    match op_type {
        "IncludesNone" => {
            // "is none of": a row without the attribute reads
            // '' and passes, as in Node.
            stmt.push_sql(" AND ");
            stmt.append(&key.value());
            stmt.push_sql(" NOT IN ");
            stmt.push_text_in_list(&vals, false);
        }
        "IncludesNoneOrNull" => {
            stmt.push_sql(" AND (NOT ");
            stmt.append(&key.is_present());
            stmt.push_sql(" OR ");
            stmt.append(&key.value());
            stmt.push_sql(" NOT IN ");
            stmt.push_text_in_list(&vals, false);
            stmt.push_sql(")");
        }
        "Includes" => {
            key.push_may_be_one_of(stmt, &vals);
            stmt.push_sql(" AND ");
            stmt.append(&key.value());
            stmt.push_sql(" IN ");
            stmt.push_text_in_list(&vals, any_kept_out_of_plan(&vals));
        }
        _ => {}
    }
    Ok(())
}
