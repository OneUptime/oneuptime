use chrono::{Duration, TimeZone, Utc};
use ou_db_ch::{
    append_attribute_filters, append_attribute_operator_filter, attribute_values_present,
    build_bucket_timestamp_select_statement, column_type_to_param_type,
    granules_with_any_attribute_key, holds_postgres_query_operator, is_array_text_column,
    is_json_column, is_map_column, is_text_column, rows_with_attribute, to_attribute_operator,
    unwrap_wire_scalar, validate_and_canonicalize_timezone, wire_value_to_f64,
    wire_value_to_string, AggregateRequest, AggregationInterval, AggregationType, ChParamType,
    ClickHouseError, CountRequest, FindRequest, LogProjectionRouter, LogProjectionTarget,
    MetricRollupRouter, MetricRouteTarget, MetricRoutingHints, SortOrder, SpanProjectionRouter,
    SpanProjectionTarget, Statement, StatementGenerator, TopKConfig, TopKRankBy,
    BOUND_WATCHLIST_OP_TYPE, MAX_GROUP_BY_ATTRIBUTE_KEYS, MAX_WILDCARD_PATTERNS,
    QUERY_OR_GROUPS_KEY,
};
use ou_schema_ir::{ch_tables, find_ch_table};
use serde_json::{json, Map, Value};

fn as_map(v: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    v.as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

#[test]
fn all_35_schema_ir_tables_compile_find_count_exists_update_delete(
) -> Result<(), Box<dyn std::error::Error>> {
    let tables = ch_tables();
    assert_eq!(tables.len(), 35);

    for table in tables {
        let gen = StatementGenerator::new(table, "oneuptime");
        assert_eq!(gen.database(), "oneuptime");
        assert_eq!(gen.table().table_name, table.table_name);

        // Find with empty select & sort (defaults to _id and default_sort_column DESC)
        let find_res = gen.to_find_statement(&FindRequest {
            query: Map::new(),
            select: vec![],
            sort: vec![],
            group_by: vec![],
            limit: 10,
            skip: 0,
        })?;
        assert!(
            find_res
                .statement
                .params
                .values()
                .any(|v| v == table.table_name),
            "table {} should be bound as Identifier param",
            table.table_name
        );
        if table.columns().iter().any(|c| c.key == "retentionDate") {
            assert!(
                find_res.statement.sql.contains("retentionDate >= now()"),
                "table {} should enforce retentionDate",
                table.table_name
            );
        }
        if table.table_name == "MetricItemV3" {
            assert!(find_res
                .statement
                .sql
                .contains("(isNotNull(value) OR isNotNull(count))"));
        }

        // Count (non-exact and exact): both use throw on timeout (#21752)
        let c1 = gen.to_count_statement(&CountRequest {
            query: Map::new(),
            group_by: vec![],
            exact: false,
        })?;
        assert!(c1.statement.sql.contains("SELECT count() AS __count FROM"));
        assert!(c1.statement.sql.contains("timeout_overflow_mode = 'throw'"));

        let c2 = gen.to_count_statement(&CountRequest {
            query: Map::new(),
            group_by: vec![table.columns()[0].key.to_string()],
            exact: true,
        })?;
        assert!(c2.statement.sql.contains("count(DISTINCT"));
        assert!(c2.statement.sql.contains("timeout_overflow_mode = 'throw'"));

        // Exists
        let ex = gen.to_exists_statement(&Map::new())?;
        assert!(ex.statement.sql.contains("SELECT 1 as existsFlag FROM"));
        assert!(ex.statement.sql.contains("LIMIT 1"));

        // Delete statements
        let del = gen.to_delete_statements(&Map::new(), "oneuptime")?;
        assert!(del.lightweight.sql.starts_with("DELETE FROM "));
        assert!(del.mutation.sql.starts_with("ALTER TABLE "));
        assert!(del.table.ends_with("Local"));
    }

    Ok(())
}

#[test]
fn wire_operators_all_variants_and_typeorm_rejection() -> Result<(), Box<dyn std::error::Error>> {
    let logs = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    let gen = StatementGenerator::new(logs, "oneuptime");

    // Every single supported wire operator on LogItemV3
    let q = as_map(json!({
        "projectId": {"_type": "ObjectID", "value": "11111111-1111-1111-1111-111111111111"},
        "primaryEntityId": {"_type": "EqualTo", "value": "22222222-2222-2222-2222-222222222222"},
        "traceId": {"_type": "EqualToOrNull", "value": "trace-abc"},
        "spanId": {"_type": "NotEqual", "value": "span-0"},
        "severityText": [
            {"_type": "NotEqualOrNull", "value": "DEBUG"},
            {"_type": "Includes", "value": ["ERROR", "FATAL"]},
            {"_type": "IncludesNone", "value": ["TRACE"]},
            {"_type": "IncludesNoneOrNull", "value": ["INFO"]}
        ],
        "severityNumber": [
            {"_type": "GreaterThan", "value": 10},
            {"_type": "GreaterThanOrEqual", "value": 12},
            {"_type": "GreaterThanOrNull", "value": 5},
            {"_type": "LessThan", "value": 24},
            {"_type": "LessThanOrEqual", "value": 23},
            {"_type": "LessThanOrNull", "value": 25}
        ],
        "time": {
            "_type": "InBetween",
            "startValue": "2026-05-01T00:00:00Z",
            "endValue": "2026-05-01T01:00:00Z",
            "includesEnd": false
        },
        "timeUnixNano": {
            "_type": "InBetween",
            "startValue": 100,
            "endValue": 200,
            "includesEnd": true
        },
        "body": [
            {"_type": "Search", "value": "timeout"},
            {"_type": "StartsWith", "value": "ERR"},
            {"_type": "EndsWith", "value": "failed"},
            {"_type": "NotContains", "value": "ok"},
            {"_type": "Wildcard", "value": "err*50?"},
            {"_type": "NotWildcard", "value": "health*"},
            {"_type": "NotNull"}
        ],
        "observedTimeUnixNano": {"_type": "IsNull"},
        "attributeKeys": {
            "_type": "IncludesAll",
            "value": ["http.method", "http.status_code"]
        }
    }))?;

    let compiled = gen.to_find_statement(&FindRequest {
        query: q,
        select: vec!["body".into(), "severityText".into(), "time".into()],
        sort: vec![("time".into(), SortOrder::Desc)],
        group_by: vec![],
        limit: 50,
        skip: 0,
    })?;

    let sql = &compiled.statement.sql;
    assert!(sql.contains("IS NULL"));
    assert!(sql.contains("IS NOT NULL"));
    assert!(sql.contains("ILIKE"));
    assert!(sql.contains("NOT ("));
    assert!(sql.contains("hasAll("));
    assert!(sql.contains(" >= "));
    assert!(sql.contains(" < ")); // includesEnd: false!
    assert!(sql.contains(" <= ")); // includesEnd: true!
    assert!(compiled.columns.contains(&"_id".to_string())); // auto-selected _id

    // EqualTo / NotEqual with null value -> IS NULL / IS NOT NULL
    let null_ops = as_map(json!({
        "traceId": {"_type": "EqualTo", "value": null},
        "spanId": {"_type": "NotEqual", "value": null},
        "body": {"_type": "EqualToOrNull", "value": null},
        "severityText": {"_type": "NotEqualOrNull", "value": null},
        "primaryEntityId": null,
        "attributeKeys": [
            {"_type": "Includes", "value": []},
            {"_type": "IncludesAll", "value": []},
            {"_type": "IncludesNone", "value": ["bad"]},
            {"_type": "IncludesNoneOrNull", "value": []}
        ]
    }))?;
    let null_res = gen.to_find_statement(&FindRequest {
        query: null_ops,
        select: vec!["body".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(null_res.statement.sql.contains("IS NULL"));
    assert!(null_res.statement.sql.contains("IS NOT NULL"));
    assert!(null_res.statement.sql.contains("NOT hasAny("));

    // ArrayText Includes with values & IncludesNone/IncludesNoneOrNull
    let arr_ops = as_map(json!({
        "attributeKeys": [
            {"_type": "Includes", "value": ["env", "region"]},
            {"_type": "IncludesNone", "value": ["secret"]},
            {"_type": "IncludesNoneOrNull", "value": ["internal"]},
            {"_type": "EqualTo", "value": "env"},
            {"_type": "NotEqual", "value": "bad"},
            {"_type": "Search", "value": "http"}
        ]
    }))?;
    let arr_res = gen.to_find_statement(&FindRequest {
        query: arr_ops,
        select: vec!["_id".into()],
        sort: vec![],
        group_by: vec![],
        limit: 5,
        skip: 0,
    })?;
    assert!(arr_res.statement.sql.contains("hasAny("));
    assert!(arr_res.statement.sql.contains("NOT hasAny("));
    assert!(arr_res.statement.sql.contains("arrayExists("));

    // MultiSearch operator (cross-column OR ILIKE)
    let ms_q = as_map(json!({
        "_multiSearch": {
            "_type": "MultiSearch",
            "value": "timeout",
            "fields": ["body", "severityText"]
        },
        "_multiSearchHidden": {
            "_type": "MultiSearch",
            "value": "[HASHED:0123456789abcdef]",
            "fields": ["body", "traceId"]
        }
    }))?;
    let ms_res = gen.to_find_statement(&FindRequest {
        query: ms_q,
        select: vec!["body".into()],
        sort: vec![],
        group_by: vec![],
        limit: 5,
        skip: 0,
    })?;
    assert!(ms_res.statement.sql.contains("ILIKE"));
    assert!(ms_res.statement.sql.contains(" OR "));
    assert!(ms_res.statement.sql.contains("unhex(identity("));

    // Wildcard > MAX_WILDCARD_PATTERNS rejected with BadQuery
    let too_many_patterns: Vec<String> = (0..=MAX_WILDCARD_PATTERNS)
        .map(|i| format!("pat*{i}"))
        .collect();
    let bad_wc = as_map(json!({
        "body": {"_type": "Wildcard", "value": too_many_patterns}
    }))?;
    assert!(matches!(
        gen.to_find_statement(&FindRequest {
            query: bad_wc,
            ..FindRequest::default()
        }),
        Err(ClickHouseError::BadQuery(_))
    ));

    // TypeORM / Postgres operator rejection (including nested!)
    assert!(holds_postgres_query_operator(
        &json!({"_type": "raw", "_value": "1=1"}),
        0
    ));
    assert!(holds_postgres_query_operator(
        &json!({"@instanceof": "FindOperator", "_type": "equal", "_value": "x"}),
        0
    ));
    assert!(holds_postgres_query_operator(
        &json!({"nested": [{"_type": "ilike", "_value": "x"}]}),
        0
    ));
    assert!(!holds_postgres_query_operator(
        &json!({"_type": "EqualTo", "value": "ok"}),
        0
    ));
    let typeorm_q = as_map(json!({
        "body": {"_type": "ilike", "_value": "%x%"}
    }))?;
    assert!(matches!(
        gen.to_find_statement(&FindRequest {
            query: typeorm_q,
            ..FindRequest::default()
        }),
        Err(ClickHouseError::BadQuery(_))
    ));

    // OnWatchlist rejected with BadQuery
    let wl_q = as_map(json!({
        "body": {"_type": "OnWatchlist", "value": "wl-1"}
    }))?;
    assert!(matches!(
        gen.to_find_statement(&FindRequest {
            query: wl_q,
            ..FindRequest::default()
        }),
        Err(ClickHouseError::BadQuery(_))
    ));

    // Unknown column rejected
    let unk_q = as_map(json!({ "nonExistentCol": "foo" }))?;
    assert!(matches!(
        gen.to_find_statement(&FindRequest {
            query: unk_q,
            ..FindRequest::default()
        }),
        Err(ClickHouseError::BadQuery(_))
    ));

    // Bare scalar values on Text, Bool, Number, Date, and plan-hidden scrub hash
    let spans = find_ch_table("SpanItemV3").ok_or("SpanItemV3 missing")?;
    let span_gen = StatementGenerator::new(spans, "oneuptime");
    let span_q = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "isRootSpan": true,
        "durationUnixNano": 1500,
        "name": "[HASHED:0123456789abcdef]",
        "startTime": "2026-05-01T00:00:00Z"
    }))?;
    let span_res = span_gen.to_find_statement(&FindRequest {
        query: span_q,
        select: vec!["name".into(), "isRootSpan".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(span_res.statement.sql.contains("unhex("));
    assert!(!span_res.statement.sql.contains("[HASHED:0123456789abcdef]"));

    Ok(())
}

#[test]
fn map_attributes_json_columns_and_attribute_prefilters() -> Result<(), Box<dyn std::error::Error>>
{
    let logs = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    let gen = StatementGenerator::new(logs, "oneuptime");

    // Map(String, String) direct subscript + attributeKeys bloom prefilter + case-insensitive arrayExists
    let attr_q = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "attributes": {
            "http.method": "GET",
            "http.status_code": {"_type": "GreaterThanOrEqual", "value": 500},
            "http.latency": {"_type": "LessThan", "value": 250.5},
            "http.retries": {"_type": "InBetween", "startValue": 1, "endValue": 5, "includesEnd": false},
            "env": {"_type": "Includes", "value": ["prod", "staging"]},
            "region": {"_type": "IncludesNone", "value": ["dev"]},
            "tag": {"_type": "IncludesNoneOrNull", "value": ["ignore"]},
            "tenant": {"_type": "EqualToOrNull", "value": "acme"},
            "owner": {"_type": "NotEqual", "value": "bot"},
            "team": {"_type": "NotEqualOrNull", "value": "none"},
            "present_key": {"_type": "NotNull"},
            "absent_key": {"_type": "IsNull"},
            "msg": {"_type": "Search", "value": "timeout"},
            "path": {"_type": "StartsWith", "value": "/api"},
            "host": {"_type": "EndsWith", "value": ".internal"},
            "note": {"_type": "NotContains", "value": "debug"},
            "route": {"_type": "Wildcard", "value": "/v1/*/users"},
            "badroute": {"_type": "NotWildcard", "value": "/health*"},
            "multi": [
                {"_type": "StartsWith", "value": "a"},
                {"_type": "EndsWith", "value": "z"}
            ]
        }
    }))?;

    let res = gen.to_find_statement(&FindRequest {
        query: attr_q,
        select: vec!["attributes".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    let sql = &res.statement.sql;
    assert!(sql.contains("empty("));
    assert!(sql.contains("hasAny("));
    assert!(sql.contains("arrayExists((k, v) -> (lowerUTF8(k) = lowerUTF8("));
    assert!(sql.contains("mapKeys("));
    assert!(sql.contains("mapValues("));
    assert!(sql.contains("toFloat64OrNull("));
    assert!(sql.contains("NOT mapContains("));

    // A value is looked up in the index of the values also where it may be the row's own or its
    // resource's. A key of the resource is one key, compared as it is.
    let exact = |key: &str, value: Value| {
        let query = as_map(json!({ "attributes": { key: value } }))?;
        let sql = gen.to_where_statement(&query, None)?.sql;
        Ok::<_, Box<dyn std::error::Error>>(sql)
    };
    let either = exact("service.name", json!("checkout"))?;
    assert!(either.contains(" AND indexHint(has(mapValues("), "{either}");
    assert!(either.contains(" AND if(mapContains("), "{either}");
    let several = json!({"_type": "Includes", "value": ["checkout", "payments"]});
    let either = exact("service.name", several.clone())?;
    assert!(
        either.contains(" AND indexHint(hasAny(mapValues("),
        "{either}"
    );
    // One without the attribute reads as '', which no index holds.
    let or_none = json!({"_type": "Includes", "value": ["checkout", ""]});
    for (key, value) in [
        ("resource.service.name", json!("checkout")),
        ("resource.service.name", several),
        ("service.name", or_none),
        ("service.name", json!("")),
    ] {
        let sql = exact(key, value)?;
        assert!(!sql.contains("indexHint("), "{sql}");
    }

    // Standalone AttributeFilterStatement & AttributeKeyPrefilter helpers
    let mut s = Statement::from_sql("SELECT _id FROM LogItemV3 WHERE 1=1");
    let present = attribute_values_present(&["200".to_string(), "404".to_string()])?;
    s.push_sql(" AND ");
    s.append(&present);
    assert!(s.sql.contains("hasAny(mapValues(attributes),"));

    let present_exact = attribute_values_present(&["only".to_string()])?;
    assert!(present_exact.sql.contains("has(mapValues(attributes),"));
    assert!(attribute_values_present(&[]).is_err());

    let mut op_stmt = Statement::from_sql("1=1");
    append_attribute_operator_filter(
        &mut op_stmt,
        "service.name",
        &json!({"_type": "Search", "value": "checkout"}),
    )?;
    assert!(op_stmt.sql.contains("lowerUTF8(k)"));

    let mut map_stmt = Statement::from_sql("1=1");
    let filter_map = as_map(json!({
        "k1": "v1",
        "k2": {"_type": "NotNull"}
    }))?;
    append_attribute_filters(&mut map_stmt, &filter_map, |_| Ok(()))?;
    assert!(map_stmt.sql.contains("lowerUTF8(k)"));

    // A range on one attribute is the filter of each half, one after the other.
    let halves = [
        json!({"_type": "GreaterThanOrEqual", "value": 500}),
        json!({"_type": "LessThanOrEqual", "value": 599}),
    ];
    let mut range_stmt = Statement::from_sql("1=1");
    let range = as_map(json!({ "http.status_code": halves }))?;
    append_attribute_filters(&mut range_stmt, &range, |_| Ok(()))?;
    let mut both_stmt = Statement::from_sql("1=1");
    for half in &halves {
        append_attribute_operator_filter(&mut both_stmt, "http.status_code", half)?;
    }
    assert_eq!(range_stmt, both_stmt);

    let g =
        granules_with_any_attribute_key(&["http.method".to_string(), "service.name".to_string()]);
    assert!(g.sql.contains("indexHint(hasAny(attributeKeys,"));

    let r = rows_with_attribute("http.method");
    assert!(r.sql.contains("mapContains(attributes,"));

    // JSON column flattening (MonitorLogV4 has JSON column `logBody`)
    let mlog = find_ch_table("MonitorLogV4").ok_or("MonitorLogV4 missing")?;
    let mgen = StatementGenerator::new(mlog, "oneuptime");
    let json_col = mlog
        .columns()
        .iter()
        .find(|c| is_json_column(c))
        .ok_or("MonitorLogV4 expected a JSON column")?;
    let mut jq = Map::new();
    jq.insert(
        json_col.key.to_string(),
        json!({
            "response": {
                "status": 200,
                "ok": true,
                "message": "healthy"
            }
        }),
    );
    let jres = mgen.to_find_statement(&FindRequest {
        query: jq,
        select: vec!["_id".into()],
        sort: vec![],
        group_by: vec![],
        limit: 5,
        skip: 0,
    })?;
    assert!(jres.statement.sql.contains("JSONExtract"));

    // Column classifier & value coercion helpers
    let attr_col = logs
        .columns()
        .iter()
        .find(|c| c.key == "attributes")
        .ok_or("attributes")?;
    let keys_col = logs
        .columns()
        .iter()
        .find(|c| c.key == "attributeKeys")
        .ok_or("attributeKeys")?;
    let body_col = logs
        .columns()
        .iter()
        .find(|c| c.key == "body")
        .ok_or("body")?;
    assert!(is_map_column(attr_col));
    assert!(is_array_text_column(keys_col));
    assert!(is_text_column(body_col));
    assert_eq!(
        column_type_to_param_type(keys_col),
        ChParamType::ArrayString
    );
    assert_eq!(
        unwrap_wire_scalar(&json!({"_type": "ObjectID", "value": "abc"})),
        &json!("abc")
    );
    assert_eq!(wire_value_to_string(&json!(42))?, "42");
    assert_eq!(wire_value_to_string(&json!(true))?, "true");
    assert_eq!(wire_value_to_f64(&json!("3.5"), "test")?, 3.5);
    assert!(wire_value_to_f64(&json!("nan"), "test").is_err());
    assert_eq!(to_attribute_operator(&json!("x"))["_type"], "EqualTo");
    assert_eq!(to_attribute_operator(&json!(""))["_type"], "IsNull");
    assert_eq!(
        to_attribute_operator(&json!(["a", "b"]))["_type"],
        "Includes"
    );
    assert_eq!(
        to_attribute_operator(&json!({"_type": "NotNull"}))["_type"],
        "NotNull"
    );

    Ok(())
}

#[test]
fn synthetic_scopes_entity_resource_exception_and_security(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. entityScope & resourceEntityScopes on LogItemV3
    let logs = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    let lgen = StatementGenerator::new(logs, "oneuptime");
    let eq = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "entityScope": {
            "entityKeys": ["svc-key-1"],
            "attributeKey": "service.name",
            "attributeValue": "checkout"
        },
        "resourceEntityScopes": [
            {
                "entityIds": ["host-1"],
                "entityKeys": ["host-key-1"],
                "attributeKey": "host.name",
                "attributeValues": ["web-01"],
                "isExcluded": false
            },
            {
                "entityIds": ["ctr-bad"],
                "isExcluded": true
            }
        ]
    }))?;
    let lres = lgen.to_find_statement(&FindRequest {
        query: eq,
        select: vec!["_id".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(lres
        .statement
        .params
        .values()
        .any(|v| v == "primaryEntityId"));
    assert!(lres.statement.sql.contains("hasAny("));
    assert!(lres.statement.sql.contains("AND NOT ("));

    // 2. exceptionScope with & without outer time bounds + malformed fallback
    let ex_with_time = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "time": {
            "_type": "InBetween",
            "startValue": "2026-05-01T10:00:00Z",
            "endValue": "2026-05-01T11:00:00Z"
        },
        "exceptionScope": {
            "fingerprint": "fp-123",
            "serviceId": "svc-1"
        }
    }))?;
    let ex_res = lgen.to_find_statement(&FindRequest {
        query: ex_with_time,
        select: vec!["_id".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(ex_res.statement.sql.contains("ExceptionItemV3"));
    assert!(ex_res.statement.sql.contains("IN (SELECT"));

    let ex_no_time = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "exceptionScope": { "fingerprint": "fp-456" }
    }))?;
    let ex_res2 = lgen.to_find_statement(&FindRequest {
        query: ex_no_time,
        select: vec!["_id".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(ex_res2.statement.sql.contains("ExceptionItemV3"));

    let ex_malformed = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "exceptionScope": { "fingerprint": "" }
    }))?;
    let ex_res3 = lgen.to_find_statement(&FindRequest {
        query: ex_malformed,
        select: vec!["_id".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(ex_res3.statement.sql.contains("AND 0"));

    // 3. securityEventScope & securityEventArrival on SecurityEventItemV1
    let sec = find_ch_table("SecurityEventItemV1").ok_or("SecurityEventItemV1 missing")?;
    let sgen = StatementGenerator::new(sec, "oneuptime");
    let sq = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "securityEventScope": {
            "categories": ["auth", "network"],
            "severities": ["high", "critical"],
            "ruleIds": ["rule-1"],
            "serviceIds": ["svc-1"],
            "sourceIp": "10.0.0.1",
            "indicatorValue": "evil.example.com"
        },
        "securityEventArrival": {
            "startTime": "2026-05-01T00:00:00Z",
            "endTime": "2026-05-01T02:00:00Z"
        }
    }))?;
    let sres = sgen.to_find_statement(&FindRequest {
        query: sq,
        select: vec!["_id".into()],
        sort: vec![],
        group_by: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(sres.statement.sql.contains("WHERE TRUE"));

    Ok(())
}

#[test]
fn two_phase_sort_key_page_bound_cte_and_update_statements(
) -> Result<(), Box<dyn std::error::Error>> {
    let logs = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    let gen = StatementGenerator::new(logs, "oneuptime");

    // 2-phase CTE activates when sorting by leading sort_key (`time`) with skip > 0 & no groupBy
    let res = gen.to_find_statement(&FindRequest {
        query: as_map(json!({"projectId": "11111111-1111-1111-1111-111111111111"}))?,
        select: vec!["time".into(), "body".into()],
        sort: vec![("time".into(), SortOrder::Desc)],
        group_by: vec![],
        limit: 25,
        skip: 100,
    })?;
    assert!(res.statement.sql.contains("__sort_key_page_bound"));
    assert!(res.statement.sql.contains("__sort_key_page_values"));
    assert!(res.statement.params.values().any(|v| v == "_id"));
    assert!(res.statement.sql.contains("DESC"));

    // Ascending 2-phase CTE
    let res_asc = gen.to_find_statement(&FindRequest {
        query: as_map(json!({"projectId": "11111111-1111-1111-1111-111111111111"}))?,
        select: vec!["time".into(), "body".into()],
        sort: vec![("time".into(), SortOrder::Asc)],
        group_by: vec![],
        limit: 25,
        skip: 50,
    })?;
    assert!(res_asc.statement.sql.contains("__sort_key_page_bound"));
    assert!(res_asc.statement.sql.contains("ASC"));

    // GroupBy find statement
    let res_gb = gen.to_find_statement(&FindRequest {
        query: as_map(json!({"projectId": "11111111-1111-1111-1111-111111111111"}))?,
        select: vec!["severityText".into()],
        sort: vec![],
        group_by: vec!["severityText".into()],
        limit: 20,
        skip: 0,
    })?;
    assert!(res_gb.statement.sql.contains("GROUP BY "));
    assert!(res_gb
        .statement
        .params
        .values()
        .any(|v| v == "severityText"));

    // Update statement
    let upd = gen.to_update_statement(
        &as_map(json!({"_id": "aaa", "projectId": "11111111-1111-1111-1111-111111111111"}))?,
        &as_map(json!({"severityText": "WARN", "severityNumber": 13}))?,
        "oneuptime",
    )?;
    assert!(upd.sql.starts_with("ALTER TABLE "));
    assert!(upd.params.values().any(|v| v == "LogItemV3Local"));
    assert!(upd.sql.contains(" ON CLUSTER 'oneuptime' UPDATE "));
    assert!(upd.sql.contains("WHERE "));

    // Empty update rejected
    assert!(matches!(
        gen.to_update_statement(&Map::new(), &Map::new(), "oneuptime"),
        Err(ClickHouseError::BadQuery(_))
    ));

    Ok(())
}

#[test]
fn aggregation_intervals_timezones_percentiles_group_by_attrs_and_top_k(
) -> Result<(), Box<dyn std::error::Error>> {
    let base = Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .ok_or("base")?;

    // All 9 auto interval tiers + Total
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::hours(2), None),
        AggregationInterval::Minute
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::hours(6), None),
        AggregationInterval::FiveMinutes
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::hours(18), None),
        AggregationInterval::FifteenMinutes
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::days(2), None),
        AggregationInterval::ThirtyMinutes
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::days(5), None),
        AggregationInterval::Hour
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::days(20), None),
        AggregationInterval::Day
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::days(90), None),
        AggregationInterval::Week
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::days(400), None),
        AggregationInterval::Month
    );
    assert_eq!(
        AggregationInterval::for_window(base, base + Duration::days(3000), None),
        AggregationInterval::Year
    );
    assert_eq!(
        AggregationInterval::for_window(
            base,
            base + Duration::hours(2),
            Some(AggregationInterval::Total)
        ),
        AggregationInterval::Total
    );

    // Timezone validation & alias canonicalization
    assert_eq!(validate_and_canonicalize_timezone("UTC")?, "UTC");
    assert_eq!(validate_and_canonicalize_timezone("GMT")?, "GMT");
    assert_eq!(
        validate_and_canonicalize_timezone("US/Eastern")?,
        "America/New_York"
    );
    assert_eq!(
        validate_and_canonicalize_timezone("Asia/Calcutta")?,
        "Asia/Kolkata"
    );
    assert_eq!(
        validate_and_canonicalize_timezone("Europe/Kiev")?,
        "Europe/Kyiv"
    );
    assert_eq!(
        validate_and_canonicalize_timezone("America/Argentina/Buenos_Aires")?,
        "America/Argentina/Buenos_Aires"
    );
    assert!(validate_and_canonicalize_timezone("").is_err());
    assert!(validate_and_canonicalize_timezone("Mars/Olympus").is_err());
    assert!(validate_and_canonicalize_timezone("America/New;York").is_err());
    assert!(validate_and_canonicalize_timezone("America/A/B/C").is_err());

    // Bucket select statements: UTC, IANA calendar, and Total
    let tz_stmt = build_bucket_timestamp_select_statement(
        AggregationInterval::Day,
        "time",
        "time",
        Some("America/New_York"),
    )?;
    assert!(tz_stmt
        .sql
        .contains("toTimeZone(toDateTime(toStartOfInterval(time, INTERVAL 1 DAY,"));
    let total_stmt =
        build_bucket_timestamp_select_statement(AggregationInterval::Total, "time", "time", None)?;
    assert_eq!(total_stmt.sql, "min(time) as time");

    // All 10 AggregationTypes
    for agg_type in [
        AggregationType::Max,
        AggregationType::Min,
        AggregationType::Sum,
        AggregationType::Avg,
        AggregationType::Count,
        AggregationType::P50,
        AggregationType::P75,
        AggregationType::P90,
        AggregationType::P95,
        AggregationType::P99,
    ] {
        let expr = agg_type.to_sql_expression("value");
        assert!(expr.contains("value"));
    }

    // Aggregate on MetricItemV3 with groupByAttributeKeys + includeSampleAttributes + TopK (bucketed & Total)
    let metrics = find_ch_table("MetricItemV3").ok_or("MetricItemV3 missing")?;
    let mgen = StatementGenerator::new(metrics, "oneuptime");

    let bucketed_topk = mgen.to_aggregate_statement(&AggregateRequest {
        query: as_map(json!({
            "projectId": "11111111-1111-1111-1111-111111111111",
            "name": "http.server.duration"
        }))?,
        start_timestamp: base,
        end_timestamp: base + Duration::hours(2),
        aggregation_type: AggregationType::P95,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: None,
        timezone: Some("America/New_York".into()),
        group_by: vec!["name".into()],
        group_by_attribute_keys: vec!["http.route".into(), "http.status_code".into()],
        include_sample_attributes: true,
        top_k: Some(TopKConfig {
            count: 10,
            rank_by: TopKRankBy::Max,
        }),
        sort: vec![],
        limit: 500,
        skip: 0,
    })?;
    assert!(bucketed_topk
        .statement
        .sql
        .contains("quantile(0.95)(value)"));
    assert!(bucketed_topk
        .statement
        .sql
        .contains("mapUpdate(argMax(__sample_attrs, __sample_time), map("));
    assert!(bucketed_topk.statement.sql.contains("__total_groups"));
    assert!(bucketed_topk.statement.sql.contains("dense_rank() OVER"));
    assert!(bucketed_topk.columns.contains(&"attributes".to_string()));

    // Total interval with TopK (single-pass LIMIT / rank_by Avg)
    let total_topk = mgen.to_aggregate_statement(&AggregateRequest {
        query: as_map(json!({"projectId": "11111111-1111-1111-1111-111111111111"}))?,
        start_timestamp: base,
        end_timestamp: base + Duration::days(3),
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: Some("UTC".into()),
        group_by: vec!["name".into()],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: Some(TopKConfig {
            count: 5,
            rank_by: TopKRankBy::Avg,
        }),
        sort: vec![("value".into(), SortOrder::Desc)],
        limit: 50,
        skip: 0,
    })?;
    assert!(total_topk.statement.sql.contains("__total_groups"));
    assert!(total_topk.statement.sql.contains("min(time) AS __agg_time"));

    // Plain aggregate without topK (all interval variants)
    for iv in [
        AggregationInterval::Minute,
        AggregationInterval::FiveMinutes,
        AggregationInterval::FifteenMinutes,
        AggregationInterval::ThirtyMinutes,
        AggregationInterval::Hour,
        AggregationInterval::Day,
        AggregationInterval::Week,
        AggregationInterval::Month,
        AggregationInterval::Year,
        AggregationInterval::Total,
    ] {
        let plain = mgen.to_aggregate_statement(&AggregateRequest {
            query: Map::new(),
            start_timestamp: base,
            end_timestamp: base + Duration::hours(1),
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: Some(iv),
            timezone: Some("Europe/London".into()),
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        })?;
        assert!(plain.statement.sql.contains("sum(value)"));
    }

    // Node's MetricService grouped by up to ten attribute keys; OpenStack's capacity history
    // reads five (its region and four labels).
    let keys = |count: usize| -> Vec<String> { (0..count).map(|i| format!("k{i}")).collect() };
    let grouped_by = |group_by_attribute_keys: Vec<String>| AggregateRequest {
        query: Map::new(),
        start_timestamp: base,
        end_timestamp: base + Duration::hours(1),
        aggregation_type: AggregationType::Max,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys,
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 10,
        skip: 0,
    };
    let five = mgen.to_aggregate_statement(&grouped_by(keys(5)))?;
    assert!(
        five.statement.sql.contains("__attr_grp_4"),
        "{}",
        five.statement.sql
    );
    assert!(mgen
        .to_aggregate_statement(&grouped_by(keys(MAX_GROUP_BY_ATTRIBUTE_KEYS)))
        .is_ok());

    // Error cases: > MAX_GROUP_BY_ATTRIBUTE_KEYS groupByAttributeKeys, topK count == 0 / >
    // MAX_TOP_K_GROUPS, invalid agg column
    assert!(mgen
        .to_aggregate_statement(&AggregateRequest {
            query: Map::new(),
            start_timestamp: base,
            end_timestamp: base + Duration::hours(1),
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: keys(MAX_GROUP_BY_ATTRIBUTE_KEYS + 1),
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 10,
            skip: 0,
        })
        .is_err());

    assert!(mgen
        .to_aggregate_statement(&AggregateRequest {
            query: Map::new(),
            start_timestamp: base,
            end_timestamp: base + Duration::hours(1),
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "doesNotExist".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 10,
            skip: 0,
        })
        .is_err());

    Ok(())
}

#[test]
fn deep_operator_scope_attribute_filter_and_edge_case_coverage(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. All operators through standalone `append_attribute_operator_filter`
    for op in [
        json!({"_type": "EqualTo", "value": "GET"}),
        json!({"_type": "EqualTo", "value": "[HASHED:0123456789abcdef]"}),
        json!({"_type": "EqualTo", "value": ""}),
        json!({"_type": "NotEqual", "value": "POST"}),
        json!({"_type": "NotEqual", "value": "[HASHED:0123456789abcdef]"}),
        json!({"_type": "GreaterThan", "value": 10}),
        json!({"_type": "GreaterThanOrEqual", "value": 10.5}),
        json!({"_type": "LessThan", "value": 50}),
        json!({"_type": "LessThanOrEqual", "value": 50.5}),
        json!({"_type": "Includes", "value": ["a", "b"]}),
        json!({"_type": "Includes", "value": ["[HASHED:0123456789abcdef]"]}),
        json!({"_type": "Includes", "value": []}),
        json!({"_type": "IncludesNone", "value": ["x", "y"]}),
        json!({"_type": "IncludesNone", "value": []}),
        json!({"_type": "IsNull"}),
        json!({"_type": "NotNull"}),
        json!({"_type": "Search", "value": "timeout"}),
        json!({"_type": "Search", "value": "[HASHED:0123456789abcdef]"}),
        json!({"_type": "StartsWith", "value": "/api"}),
        json!({"_type": "EndsWith", "value": ".json"}),
        json!({"_type": "NotContains", "value": "health"}),
        json!({"_type": "Wildcard", "value": "/v1/*/items"}),
        json!({"_type": "Wildcard", "value": ["/a*", "/b*"]}),
        json!({"_type": "NotWildcard", "value": "/debug*"}),
    ] {
        let mut s = Statement::from_sql("1=1");
        append_attribute_operator_filter(&mut s, "http.route", &op)?;
        assert!(!s.sql.is_empty());
    }
    // Invalid / unsupported operators on append_attribute_operator_filter
    let mut s_err = Statement::from_sql("1=1");
    assert!(append_attribute_operator_filter(&mut s_err, "k", &json!("not-an-obj")).is_err());
    assert!(append_attribute_operator_filter(
        &mut s_err,
        "k",
        &json!({"_type": "OnWatchlist", "value": "w"})
    )
    .is_err());
    assert!(append_attribute_operator_filter(
        &mut s_err,
        "k",
        &json!({"_type": "BogusOp", "value": "x"})
    )
    .is_err());
    // Scrub hash inside attribute_values_present
    let avp = attribute_values_present(&["[HASHED:0123456789abcdef]".to_string()])?;
    assert!(avp.sql.contains("(SELECT "));

    // 2. SecurityEventScope (observables + single & multi attr + empty fallback) & SecurityEventArrival (valid, reversed, invalid)
    let sec = find_ch_table("SecurityEventItemV1").ok_or("SecurityEventItemV1 missing")?;
    let sgen = StatementGenerator::new(sec, "oneuptime");

    let sec_full = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "securityEventScope": {
            "observables": ["10.0.0.1", "evil.example.com"],
            "attributeKey": "user.name",
            "attributeValues": ["root", "admin"]
        },
        "securityEventArrival": {
            "arrivedAfter": "2026-05-01T00:00:00Z",
            "arrivedUntil": "2026-05-01T02:00:00Z"
        }
    }))?;
    let sec_where = sgen.to_where_statement(&sec_full, Some("se"))?;
    assert!(sec_where.sql.contains("hasAny("));
    assert!(sec_where.sql.contains("toIntervalSecond(86400)"));
    // ClickHouse's own log of its queries holds none of a resource's names and addresses.
    for value in ["10.0.0.1", "evil.example.com", "root", "admin"] {
        let mut sent = sec_where.params.values().chain([&sec_where.sql]);
        assert!(!sent.any(|sent| sent.contains(value)), "{value}");
    }

    // What arrived is Node's three terms (`isDetectionArrivalCandidate`), with no bound on when
    // it happened: a source's clock may run ahead of its arrival. Both ends whole seconds.
    let arrival_only = sgen.to_where_statement(
        &as_map(json!({
            "securityEventArrival": {
                "arrivedAfter": "2026-05-01T00:00:00.700Z",
                "arrivedUntil": "2026-05-01T02:00:00.200Z"
            }
        }))?,
        None,
    )?;
    // `createdAt > after AND createdAt <= until AND time >= createdAt - 1 day`: two moments and
    // the columns, each bound.
    let mut bound: Vec<&String> = arrival_only.params.values().collect();
    bound.sort();
    assert_eq!(
        bound,
        vec![
            "2026-05-01 00:00:00",
            "2026-05-01 02:00:00",
            "createdAt",
            "createdAt",
            "createdAt",
            "time"
        ]
    );
    assert_eq!(
        arrival_only.sql.matches(" AND ").count(),
        3,
        "{}",
        arrival_only.sql
    );
    assert!(arrival_only.sql.ends_with(" - toIntervalSecond(86400))"));
    // Within the same second once whole: no range, so nothing.
    let same_second = sgen.to_where_statement(
        &as_map(json!({
            "securityEventArrival": {
                "arrivedAfter": "2026-05-01T00:00:00.200Z",
                "arrivedUntil": "2026-05-01T00:00:00.900Z"
            }
        }))?,
        None,
    )?;
    assert_eq!(same_second.sql, " AND 0");

    // Single attributeValue branch & empty scope branch & reversed/malformed arrival
    let sec_single = as_map(json!({
        "securityEventScope": {
            "attributeKey": "user.name",
            "attributeValues": ["root"]
        },
        "securityEventArrival": {
            "arrivedAfter": "2026-05-01T02:00:00Z",
            "arrivedUntil": "2026-05-01T01:00:00Z"
        }
    }))?;
    let sec_w2 = sgen.to_where_statement(&sec_single, None)?;
    assert!(sec_w2.sql.contains("AND 0"));

    let sec_bad_arr = as_map(json!({
        "securityEventScope": {},
        "securityEventArrival": {"arrivedAfter": "bad", "arrivedUntil": "bad"}
    }))?;
    assert!(sgen
        .to_where_statement(&sec_bad_arr, None)?
        .sql
        .contains("AND 0"));

    let sec_non_obj = as_map(json!({
        "securityEventScope": "invalid",
        "securityEventArrival": "invalid"
    }))?;
    assert!(sgen
        .to_where_statement(&sec_non_obj, None)?
        .sql
        .contains("AND 0"));

    // 3. ExceptionScope with mergedFingerprints + primaryEntityId + non-object + table without traceId
    let logs = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    let lgen = StatementGenerator::new(logs, "oneuptime");
    let ex_merged = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "exceptionScope": {
            "fingerprint": "fp-1",
            "mergedFingerprints": ["fp-2", "fp-3", "fp-1"],
            "primaryEntityId": "svc-1"
        }
    }))?;
    let ex_w = lgen.to_where_statement(&ex_merged, Some("l"))?;
    assert!(ex_w.sql.contains("fingerprint IN ("));
    assert!(ex_w.sql.contains("primaryEntityId = "));

    let ex_non_obj = as_map(json!({
        "projectId": "11111111-1111-1111-1111-111111111111",
        "exceptionScope": 123
    }))?;
    assert!(lgen
        .to_where_statement(&ex_non_obj, None)?
        .sql
        .contains("AND 0"));

    // Table without observables/traceId: CloudCostV1
    let cc = find_ch_table("CloudCostV1").ok_or("CloudCostV1 missing")?;
    let cc_gen = StatementGenerator::new(cc, "oneuptime");
    let cc_scopes = as_map(json!({
        "securityEventScope": {"observables": ["x"]},
        "securityEventArrival": {"arrivedAfter": "2026-05-01T00:00:00Z", "arrivedUntil": "2026-05-01T01:00:00Z"},
        "exceptionScope": {"fingerprint": "fp"},
        "entityScope": {"entityKeys": ["k"]}
    }))?;
    let _ = cc_gen.to_where_statement(&cc_scopes, None)?;

    // 4. Array-text Wildcard / NotWildcard / NotContains / StartsWith / EndsWith & hidden values
    let arr_wild = as_map(json!({
        "attributeKeys": [
            {"_type": "Wildcard", "value": ["http.*", "rpc.*"]},
            {"_type": "NotWildcard", "value": "internal.*"},
            {"_type": "StartsWith", "value": "http"},
            {"_type": "EndsWith", "value": "code"},
            {"_type": "NotContains", "value": "secret"},
            {"_type": "Includes", "value": ["[HASHED:0123456789abcdef]"]},
            {"_type": "IncludesNone", "value": ["[HASHED:0123456789abcdef]"]},
            {"_type": "IncludesNoneOrNull", "value": ["[HASHED:0123456789abcdef]"]},
            {"_type": "EqualTo", "value": "[HASHED:0123456789abcdef]"},
            {"_type": "NotEqual", "value": "[HASHED:0123456789abcdef]"},
            {"_type": "NotEqualOrNull", "value": "bad"}
        ],
        "severityNumber": [
            {"_type": "EqualToOrNull", "value": 17},
            {"_type": "NotEqualOrNull", "value": 9}
        ]
    }))?;
    let aw_w = lgen.to_where_statement(&arr_wild, None)?;
    assert!(aw_w.sql.contains("arrayExists(x ->"));
    assert!(aw_w.sql.contains("NOT arrayExists(x ->"));

    // EqualToOrNull / IncludesAll error on wrong column types + OnWatchlist on Map key + unsupported op
    assert!(lgen
        .to_where_statement(
            &as_map(json!({"attributeKeys": {"_type": "EqualToOrNull", "value": "a"}}))?,
            None
        )
        .is_err());
    assert!(lgen
        .to_where_statement(
            &as_map(json!({"body": {"_type": "IncludesAll", "value": ["a"]}}))?,
            None
        )
        .is_err());
    assert!(lgen
        .to_where_statement(
            &as_map(json!({"body": {"_type": "UnknownOp", "value": "a"}}))?,
            None
        )
        .is_err());
    assert!(lgen
        .to_where_statement(
            &as_map(json!({"attributes": {"k": {"_type": "OnWatchlist", "value": "w"}}}))?,
            None
        )
        .is_err());
    assert!(lgen
        .to_where_statement(
            &as_map(json!({"attributes": {"k": {"_type": "UnknownOp", "value": "v"}}}))?,
            None
        )
        .is_err());

    // EntityScope attribute-only & keys-only branches + resourceEntityScopes empty/non-array
    let es_only_attr = as_map(json!({
        "entityScope": {"attributeKey": "service.name", "attributeValue": "api"},
        "resourceEntityScopes": [{}, {"entityKeys": ["k1"]}]
    }))?;
    let _ = lgen.to_where_statement(&es_only_attr, None)?;
    let es_only_keys = as_map(json!({
        "entityScope": {"entityKeys": ["k1"]}
    }))?;
    let _ = lgen.to_where_statement(&es_only_keys, None)?;

    // 5. All remaining timezone aliases & column_type_to_param_type across all 35 tables
    for tz in [
        "US/Central",
        "US/Mountain",
        "US/Pacific",
        "US/Alaska",
        "US/Hawaii",
        "Asia/Saigon",
        "Singapore",
        "Japan",
        "GB",
    ] {
        assert!(!validate_and_canonicalize_timezone(tz)?.is_empty());
    }
    // Any other name of the database, however it is written.
    for (named, zone) in [
        ("Canada/Newfoundland", "Canada/Newfoundland"),
        ("NZ", "NZ"),
        ("EST5EDT", "EST5EDT"),
        ("Etc/GMT+5", "Etc/GMT+5"),
        ("US/Pacific-New", "America/Los_Angeles"),
        (" asia/kolkata ", "Asia/Kolkata"),
        ("us/eastern", "America/New_York"),
    ] {
        assert_eq!(validate_and_canonicalize_timezone(named)?, zone, "{named}");
    }
    for t in ch_tables() {
        for c in t.columns() {
            let _ = column_type_to_param_type(c);
        }
    }

    // 6. Aggregate with groupByAttributeKeys WITHOUT includeSampleAttributes (`map(...)`), custom sort, and topK validation errors
    let base = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("b")?;
    let metrics = find_ch_table("MetricItemV3").ok_or("MetricItemV3")?;
    let mgen = StatementGenerator::new(metrics, "oneuptime");

    let map_agg = mgen.to_aggregate_statement(&AggregateRequest {
        query: Map::new(),
        start_timestamp: base,
        end_timestamp: base + Duration::hours(1),
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::FiveMinutes),
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec!["http.method".into()],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![("value".into(), SortOrder::Desc)],
        limit: 100,
        skip: 5,
    })?;
    assert!(map_agg.statement.sql.contains("map("));

    // topK count == 0 and count > MAX_TOP_K_GROUPS
    for bad_count in [0u32, 10_001u32] {
        assert!(mgen
            .to_aggregate_statement(&AggregateRequest {
                query: Map::new(),
                start_timestamp: base,
                end_timestamp: base + Duration::hours(1),
                aggregation_type: AggregationType::Avg,
                aggregate_column_name: "value".into(),
                aggregation_timestamp_column_name: "time".into(),
                aggregation_interval: None,
                timezone: None,
                group_by: vec!["name".into()],
                group_by_attribute_keys: vec![],
                include_sample_attributes: false,
                top_k: Some(TopKConfig {
                    count: bad_count,
                    rank_by: TopKRankBy::Max,
                }),
                sort: vec![],
                limit: 100,
                skip: 0,
            })
            .is_err());
    }
    // Invalid timestamp column & invalid groupBy column & invalid select/sort
    assert!(mgen
        .to_aggregate_statement(&AggregateRequest {
            query: Map::new(),
            start_timestamp: base,
            end_timestamp: base + Duration::hours(1),
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "badTs".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        })
        .is_err());
    assert!(lgen
        .to_find_statement(&FindRequest {
            query: Map::new(),
            select: vec!["nope".into()],
            ..FindRequest::default()
        })
        .is_err());
    assert!(lgen
        .to_find_statement(&FindRequest {
            query: Map::new(),
            select: vec!["_id".into()],
            sort: vec![("nope".into(), SortOrder::Desc)],
            ..FindRequest::default()
        })
        .is_err());

    // 7. Map/JSON errors, Bool coercions, Int32 Includes, ArrayText IsNull/NotNull, DateTime col, Total+groupByAttributeKeys+topK
    assert!(lgen
        .to_where_statement(
            &as_map(json!({"attributes": {"_type": "EqualTo", "value": "x"}}))?,
            None
        )
        .is_err());
    assert!(lgen
        .to_where_statement(&as_map(json!({"attributes": "not-an-object"}))?, None)
        .is_err());

    let mlog = find_ch_table("MonitorLogV4").ok_or("MonitorLogV4")?;
    let ml_gen = StatementGenerator::new(mlog, "oneuptime");
    let json_col = mlog
        .columns()
        .iter()
        .find(|c| is_json_column(c))
        .ok_or("json col")?;
    let mut bad_json_op = Map::new();
    bad_json_op.insert(
        json_col.key.to_string(),
        json!({"_type": "EqualTo", "value": "x"}),
    );
    assert!(ml_gen.to_where_statement(&bad_json_op, None).is_err());

    // Bool string/number/invalid coercions on SpanItemV3.isRootSpan + Int32 Includes on LogItemV3.severityNumber
    let spans = find_ch_table("SpanItemV3").ok_or("SpanItemV3")?;
    let sp_gen = StatementGenerator::new(spans, "oneuptime");
    for v in [json!("true"), json!("false"), json!(1), json!(0)] {
        let _ = sp_gen.to_where_statement(&as_map(json!({"isRootSpan": v}))?, None)?;
    }
    assert!(sp_gen
        .to_where_statement(&as_map(json!({"isRootSpan": "maybe"}))?, None)
        .is_err());

    let int_inc = lgen.to_where_statement(
        &as_map(json!({
            "severityNumber": {"_type": "Includes", "value": [17, 21]},
            "attributeKeys": [{"_type": "IsNull"}, {"_type": "NotNull"}],
            "body": {"_type": "NotEqual", "value": "[HASHED:0123456789abcdef]"},
            "createdAt": "2026-05-01T00:00:00Z"
        }))?,
        None,
    )?;
    assert!(int_inc.sql.contains("Array(Int32)"));
    assert!(int_inc.sql.contains("empty("));
    assert!(int_inc.sql.contains("notEmpty("));

    // Decimal (Double) typed value on MetricItemV3.value
    let dec_w = mgen.to_where_statement(&as_map(json!({"value": 3.25}))?, None)?;
    assert!(dec_w.sql.contains(":Double}"));

    // Total + groupByAttributeKeys + topK (covers lines 2948-2957) + topK without any groupBy
    let total_attr_topk = mgen.to_aggregate_statement(&AggregateRequest {
        query: Map::new(),
        start_timestamp: base,
        end_timestamp: base + Duration::hours(1),
        aggregation_type: AggregationType::Max,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec!["http.method".into(), "http.route".into()],
        include_sample_attributes: false,
        top_k: Some(TopKConfig {
            count: 5,
            rank_by: TopKRankBy::Max,
        }),
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert!(total_attr_topk.statement.sql.contains("__attr_grp_0"));
    assert!(total_attr_topk.statement.sql.contains("map("));

    let no_grp_topk = mgen.to_aggregate_statement(&AggregateRequest {
        query: Map::new(),
        start_timestamp: base,
        end_timestamp: base + Duration::hours(1),
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: Some(TopKConfig {
            count: 5,
            rank_by: TopKRankBy::Avg,
        }),
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert!(no_grp_topk.statement.sql.contains("avg(value)"));

    // Invalid groupBy on count & update unknown column
    assert!(lgen
        .to_count_statement(&CountRequest {
            query: Map::new(),
            group_by: vec!["noSuchCol".into()],
            exact: false,
        })
        .is_err());
    assert!(lgen
        .to_update_statement(
            &Map::new(),
            &as_map(json!({"noSuchCol": "x"}))?,
            "oneuptime"
        )
        .is_err());

    // Plain aggregate (no topK) with BOTH group_by AND group_by_attribute_keys AND multi-sort, plus Total + group_by
    let agg_both = mgen.to_aggregate_statement(&AggregateRequest {
        query: Map::new(),
        start_timestamp: base,
        end_timestamp: base + Duration::hours(1),
        aggregation_type: AggregationType::Sum,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::Minute),
        timezone: None,
        group_by: vec!["name".into(), "primaryEntityId".into()],
        group_by_attribute_keys: vec!["http.method".into(), "http.route".into()],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![
            ("time".into(), SortOrder::Asc),
            ("value".into(), SortOrder::Desc),
        ],
        limit: 0,
        skip: 0,
    })?;
    assert!(agg_both.statement.sql.contains("GROUP BY"));

    let agg_total_gb = mgen.to_aggregate_statement(&AggregateRequest {
        query: Map::new(),
        start_timestamp: base,
        end_timestamp: base + Duration::hours(1),
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: None,
        group_by: vec!["name".into()],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 10,
        skip: 0,
    })?;
    assert!(agg_total_gb.statement.sql.contains("GROUP BY"));

    // Map key with scrub-hash on EqualTo/NotEqual/Includes/Search/Wildcard & NotEqualOrNull/IncludesNoneOrNull empty
    let map_hidden = lgen.to_where_statement(
        &as_map(json!({
            "attributes": {
                "a": {"_type": "EqualTo", "value": "[HASHED:0123456789abcdef]"},
                "b": {"_type": "NotEqual", "value": "[HASHED:0123456789abcdef]"},
                "c": {"_type": "Includes", "value": ["[HASHED:0123456789abcdef]"]},
                "d": {"_type": "Includes", "value": []},
                "e": {"_type": "IncludesNone", "value": []},
                "f": {"_type": "Search", "value": "[HASHED:0123456789abcdef]"},
                "g": {"_type": "Wildcard", "value": ["[HASHED:0123456789abcdef]*"]},
                "h": {"_type": "NotWildcard", "value": ["[HASHED:0123456789abcdef]*"]},
                "i": "[HASHED:0123456789abcdef]",
                "j": null
            },
            "severityNumber": [
                {"_type": "GreaterThanOrNull", "value": 10},
                {"_type": "LessThanOrNull", "value": 20}
            ],
            "body": [
                {"_type": "Search", "value": "[HASHED:0123456789abcdef]"},
                {"_type": "NotContains", "value": "[HASHED:0123456789abcdef]"},
                {"_type": "Wildcard", "value": ["[HASHED:0123456789abcdef]*"]},
                {"_type": "NotWildcard", "value": ["[HASHED:0123456789abcdef]*"]},
                {"_type": "Includes", "value": ["[HASHED:0123456789abcdef]"]},
                {"_type": "IncludesNone", "value": ["[HASHED:0123456789abcdef]"]},
                {"_type": "IncludesNoneOrNull", "value": ["[HASHED:0123456789abcdef]"]}
            ]
        }))?,
        None,
    )?;
    assert!(map_hidden.sql.contains("unhex("));

    // Additional Date & JSON edge cases: Float number in JSON, empty object MultiSearch
    let mlog = find_ch_table("MonitorLogV4").ok_or("MonitorLogV4")?;
    let ml_gen = StatementGenerator::new(mlog, "oneuptime");
    let json_col = mlog
        .columns()
        .iter()
        .find(|c| is_json_column(c))
        .ok_or("json col")?;
    let mut jfloat = Map::new();
    jfloat.insert(
        json_col.key.to_string(),
        json!({"latency": 12.5, "empty": "", "nul": null}),
    );
    let _ = ml_gen.to_where_statement(&jfloat, None)?;

    // MultiSearch with empty value / empty fields / unknown fields -> no-op
    let ms_noop = lgen.to_where_statement(
        &as_map(json!({
            "ms1": {"_type": "MultiSearch", "value": "", "fields": ["body"]},
            "ms2": {"_type": "MultiSearch", "value": "x", "fields": ["noSuchField"]},
            "ms3": {"_type": "MultiSearch", "value": "x"}
        }))?,
        None,
    )?;
    assert!(ms_noop.is_empty());

    // Update with Map/Array/DateTime columns & to_where_statement on table without retentionDate
    let _ = lgen.to_update_statement(
        &as_map(json!({"_id": "1"}))?,
        &as_map(json!({"time": "2026-05-01T00:00:00Z", "body": "updated"}))?,
        "oneuptime",
    )?;

    Ok(())
}

/// Whether `result` is the refusal `words`, a `BadQuery` as Node's are
/// `BadDataException`s.
fn refused_with<T: std::fmt::Debug>(
    result: Result<T, ClickHouseError>,
    words: &str,
) -> Result<(), String> {
    match result {
        Err(ClickHouseError::BadQuery(said)) if said == words => Ok(()),
        other => Err(format!("expected the refusal {words:?}, got {other:?}")),
    }
}

fn logs(database: &str) -> Result<StatementGenerator<'static>, String> {
    Ok(StatementGenerator::new(
        find_ch_table("LogItemV3").ok_or("no logs")?,
        database,
    ))
}

/// `value` inside `depth` lists.
fn nested_in_lists(value: Value, depth: usize) -> Value {
    (0..depth).fold(value, |inner, _| json!([inner]))
}

/// `value` inside `depth` maps, each holding the next under "a".
fn nested_in_maps(value: Value, depth: usize) -> Value {
    (0..depth).fold(value, |inner, _| json!({ "a": inner }))
}

#[test]
fn a_typeorm_operator_is_found_as_deep_as_node_looks() {
    // Node's holdsPostgresQueryOperator, run on real TypeORM operators, finds
    // one inside 8 lists or maps, and none inside 9: it looks at a value
    // before it gives up on its depth.
    let operator = json!({"@instanceof": "FindOperator", "_type": "moreThan", "_value": 1});
    assert!(holds_postgres_query_operator(
        &nested_in_lists(operator.clone(), 8),
        0
    ));
    assert!(!holds_postgres_query_operator(
        &nested_in_lists(operator.clone(), 9),
        0
    ));
    assert!(holds_postgres_query_operator(
        &nested_in_maps(operator.clone(), 8),
        0
    ));
    assert!(!holds_postgres_query_operator(
        &nested_in_maps(operator, 9),
        0
    ));
}

#[test]
fn a_typeorm_operator_is_refused_in_node_s_words() -> Result<(), Box<dyn std::error::Error>> {
    let query = json!({"severityText": {"_type": "in", "_value": ["ERROR"]}});
    let query: Map<String, Value> = query.as_object().cloned().ok_or("no map")?;
    refused_with(
        logs("db")?.to_where_statement(&query, None),
        "The filter on severityText uses a Postgres (TypeORM) query operator, which ClickHouse cannot read. Use ClickHouse's: Includes, InBetween and the others in Types/BaseDatabase, or Server/Types/AnalyticsDatabase/QueryHelper.",
    )?;
    Ok(())
}

#[test]
fn a_sort_by_a_column_the_table_has_not_is_refused_in_node_s_words(
) -> Result<(), Box<dyn std::error::Error>> {
    let logs = logs("db")?;
    let find = |column: &str| {
        logs.to_find_statement(&FindRequest {
            query: Map::new(),
            select: vec!["_id".to_string()],
            sort: vec![(column.to_string(), SortOrder::Desc)],
            group_by: Vec::new(),
            limit: 10,
            skip: 0,
        })
    };
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
        .single()
        .ok_or("start")?;
    let aggregate = |column: &str| {
        logs.to_aggregate_statement(&AggregateRequest {
            query: Map::new(),
            start_timestamp: start,
            end_timestamp: start + Duration::days(1),
            aggregation_type: AggregationType::Count,
            aggregate_column_name: "severityNumber".to_string(),
            aggregation_timestamp_column_name: "time".to_string(),
            aggregation_interval: Some(AggregationInterval::Hour),
            timezone: None,
            group_by: Vec::new(),
            group_by_attribute_keys: Vec::new(),
            include_sample_attributes: false,
            top_k: None,
            sort: vec![(column.to_string(), SortOrder::Asc)],
            limit: 100,
            skip: 0,
        })
    };
    let nope = r#"Logs have no column "nope" to sort by. Sort by one of their columns, as in { "time": "DESC" }."#;
    refused_with(find("nope"), nope)?;
    refused_with(aggregate("nope"), nope)?;
    // A long name is cut after 60 characters, as SortValidator.quote cuts it,
    // and a quote in it is escaped as JSON escapes it.
    let long = format!(
        r#"Logs have no column "{}..." to sort by. Sort by one of their columns, as in {{ "time": "DESC" }}."#,
        "x".repeat(60)
    );
    refused_with(find(&"x".repeat(70)), &long)?;
    refused_with(aggregate(&"x".repeat(70)), &long)?;
    refused_with(
        find(&"y".repeat(60)),
        &format!(
            r#"Logs have no column "{}" to sort by. Sort by one of their columns, as in {{ "time": "DESC" }}."#,
            "y".repeat(60)
        ),
    )?;
    refused_with(
        find("a\"b"),
        r#"Logs have no column "a\"b" to sort by. Sort by one of their columns, as in { "time": "DESC" }."#,
    )?;
    Ok(())
}

#[test]
fn a_time_zone_that_names_none_is_refused_in_node_s_words() -> Result<(), Box<dyn std::error::Error>>
{
    // Node refuses each of these with INVALID_TIMEZONE_MESSAGE (AggregateBy.ts):
    // a blank, a name too long to be one, one with no area, an area and a place
    // there are none of, and locations of the wrong shape.
    let too_long = "America/".repeat(9);
    for zone in [
        "",
        "  ",
        too_long.as_str(),
        "Mars",
        "Mars/Olympus",
        "America/Nowhere",
        "America/New;York",
        "America//Chicago",
        "America/Indiana/Knox/Starke",
    ] {
        refused_with(
            validate_and_canonicalize_timezone(zone),
            "timezone must be a time zone name from the list OneUptime supports, such as America/New_York.",
        )?;
    }
    Ok(())
}

#[test]
fn intervals_wire_values_ranges_and_clusters_at_their_edges(
) -> Result<(), Box<dyn std::error::Error>> {
    // A day, a week, a month or a year follows the reader's zone; an hour
    // does not, and the whole window is its first moment.
    assert!(AggregationInterval::Week.is_calendar());
    assert!(!AggregationInterval::Hour.is_calendar());
    assert_eq!(
        AggregationInterval::Total.build_utc_bucket_expr("time"),
        "min(time)"
    );
    // A tag with no value, or one no scalar travels under, is the value itself.
    let bare = json!({"_type": "ObjectID"});
    assert_eq!(unwrap_wire_scalar(&bare), &bare);
    let other = json!({"_type": "Other", "value": 1});
    assert_eq!(unwrap_wire_scalar(&other), &other);
    // White space or a flag is no number.
    assert!(wire_value_to_f64(&json!("  "), "x").is_err());
    assert!(wire_value_to_f64(&json!(true), "x").is_err());

    let logs = logs("db")?;
    // A range without one of its ends is refused.
    for (range, missing) in [
        (json!({"_type": "InBetween", "endValue": 10}), "startValue"),
        (json!({"_type": "InBetween", "startValue": 10}), "endValue"),
    ] {
        refused_with(
            logs.to_where_statement(&as_map(json!({ "severityNumber": range }))?, None),
            &format!("InBetween on severityNumber missing {missing}"),
        )?;
    }
    // A deletion names the cluster it runs on, as one text whatever is in the name.
    for (cluster, named) in [("oneuptime", "'oneuptime'"), ("it's", r"'it\'s'")] {
        let deletion = logs.to_delete_statements(&Map::new(), cluster)?;
        for statement in [&deletion.lightweight.sql, &deletion.mutation.sql] {
            assert!(
                statement.contains(&format!(" ON CLUSTER {named} ")),
                "{statement}"
            );
        }
    }
    Ok(())
}

/// A column of JSON holds it as text, and a search looks through that text: an entry of the audit
/// log is found by a value that somebody changed.
#[test]
fn a_search_looks_through_the_text_of_a_column_of_json() -> Result<(), Box<dyn std::error::Error>> {
    let audit_log = find_ch_table("AuditLogV2").ok_or("AuditLogV2 missing")?;
    let audit_log = StatementGenerator::new(audit_log, "db");
    for (operator, pattern) in [
        ("Search", "%Till%"),
        ("StartsWith", "Till%"),
        ("EndsWith", "%Till"),
        ("NotContains", "%Till%"),
    ] {
        let query = as_map(json!({"changes": {"_type": operator, "value": "Till"}}))?;
        let found = audit_log.to_where_statement(&query, None)?;
        assert!(found.sql.contains(" ILIKE "), "{operator}: {}", found.sql);
        assert!(found.params.values().any(|it| it == pattern), "{operator}");
    }
    // What compares the whole of it has no meaning for a text that OneUptime writes.
    let query = as_map(json!({"changes": {"_type": "GreaterThan", "value": "Till"}}))?;
    refused_with(
        audit_log.to_where_statement(&query, None),
        "Unsupported query operator GreaterThan on column: changes",
    )?;
    Ok(())
}

#[test]
fn groups_and_map_operators_at_their_edges() -> Result<(), Box<dyn std::error::Error>> {
    let logs = logs("db")?;
    let filter = |query: Value| -> Result<String, Box<dyn std::error::Error>> {
        Ok(logs.to_where_statement(&as_map(query)?, None)?.sql)
    };
    // Includes of no list, and IncludesNoneOrNull of no value on a map key,
    // are no filter.
    assert_eq!(
        filter(json!({"severityText": {"_type": "Includes", "value": "ERROR"}}))?,
        ""
    );
    assert_eq!(
        filter(json!({"attributes": {"k8s.pod": {"_type": "IncludesNoneOrNull", "value": []}}}))?,
        ""
    );
    // An operator Node has no branch for on a map key is refused.
    refused_with(
        logs.to_where_statement(
            &as_map(
                json!({"attributes": {"k8s.pod": {"_type": "IncludesAll", "value": ["api-1"]}}}),
            )?,
            None,
        ),
        "Unsupported query operator IncludesAll on map key: k8s.pod",
    )?;
    // Rows found by two columns are grouped by both.
    let found = logs.to_find_statement(&FindRequest {
        query: Map::new(),
        select: vec!["severityText".to_string(), "primaryEntityId".to_string()],
        sort: vec![],
        group_by: vec!["severityText".to_string(), "primaryEntityId".to_string()],
        limit: 10,
        skip: 0,
    })?;
    assert!(
        found.statement.sql.contains(" GROUP BY "),
        "{}",
        found.statement.sql
    );
    // An aggregate grouped by a column the table has not, or by attribute
    // keys on a table without attributes, is refused in Node's words.
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
        .single()
        .ok_or("start")?;
    let aggregate = |table: &str, group_by: Vec<String>, keys: Vec<String>| {
        let generator = StatementGenerator::new(find_ch_table(table).ok_or("no table")?, "db");
        generator
            .to_aggregate_statement(&AggregateRequest {
                query: Map::new(),
                start_timestamp: start,
                end_timestamp: start + Duration::days(1),
                aggregation_type: AggregationType::Count,
                aggregate_column_name: "_id".to_string(),
                aggregation_timestamp_column_name: "time".to_string(),
                aggregation_interval: Some(AggregationInterval::Day),
                timezone: None,
                group_by,
                group_by_attribute_keys: keys,
                include_sample_attributes: false,
                top_k: None,
                sort: vec![],
                limit: 100,
                skip: 0,
            })
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    assert_eq!(
        aggregate("LogItemV3", vec!["nope".to_string()], vec![]),
        Err("ClickHouse bad query: Unknown column: nope".to_string())
    );
    assert_eq!(
        aggregate("MonitorLogV4", vec![], vec!["k".to_string()]),
        Err(
            "ClickHouse bad query: groupByAttributeKeys is not supported for MonitorLogV4."
                .to_string()
        )
    );
    Ok(())
}

#[test]
fn the_cloud_costs_are_grouped_by_their_tags() -> Result<(), Box<dyn std::error::Error>> {
    let start = Utc
        .with_ymd_and_hms(2026, 11, 1, 0, 0, 0)
        .single()
        .ok_or("start")?;
    let costs = StatementGenerator::new(find_ch_table("CloudCostV1").ok_or("no costs")?, "db");
    let by_team = costs.to_aggregate_statement(&AggregateRequest {
        query: Map::new(),
        start_timestamp: start,
        end_timestamp: start + Duration::days(30),
        aggregation_type: AggregationType::Sum,
        aggregate_column_name: "cost".to_string(),
        aggregation_timestamp_column_name: "day".to_string(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: None,
        group_by: vec!["region".to_string()],
        group_by_attribute_keys: vec!["team".to_string()],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![("cost".to_string(), SortOrder::Desc)],
        limit: 100,
        skip: 0,
    })?;
    let sql = &by_team.statement.sql;
    assert!(sql.contains(", tags[{"), "{sql}");
    assert!(sql.contains("}] AS __attr_grp_0 FROM "), "{sql}");
    assert!(sql.contains(", __attr_grp_0) AS attributes FROM "), "{sql}");
    assert_eq!(by_team.columns, ["cost", "day", "region", "attributes"]);
    Ok(())
}

#[test]
fn tags_watchlists_json_scopes_and_top_series_at_their_edges(
) -> Result<(), Box<dyn std::error::Error>> {
    // A map with no tag, or a tag that is no text, is no tagged value.
    let untagged = json!({"value": 1});
    assert_eq!(unwrap_wire_scalar(&untagged), &untagged);
    let numbered = json!({"_type": 5, "value": 1});
    assert_eq!(unwrap_wire_scalar(&numbered), &numbered);

    let logs = logs("db")?;
    let filter =
        |query: Value| -> Result<Result<String, ClickHouseError>, Box<dyn std::error::Error>> {
            Ok(logs
                .to_where_statement(&as_map(query)?, None)
                .map(|s| s.sql))
        };
    // A watchlist is matched only where security events are searched, as in
    // Node (WATCHLIST_NOT_READ_MESSAGE).
    refused_with(
        filter(json!({"severityText": {"_type": "NotOnWatchlist", "value": "w1"}}))?,
        "A watchlist is matched only in a search of security events.",
    )?;
    // A list that must not hold a word kept out of the plan.
    let sql =
        filter(json!({"attributeKeys": {"_type": "NotEqualOrNull", "value": "failed password"}}))??;
    assert!(sql.starts_with(" AND NOT has("), "{sql}");
    // A list or a map where an attribute's one value belongs is refused (see
    // wire_value_to_string).
    refused_with(
        filter(json!({"attributes": {"k8s.pod": ["api-1"]}}))?,
        "expected primitive value, got [\"api-1\"]",
    )?;
    refused_with(
        filter(json!({"attributes": {"k8s.pod": {"name": "api-1"}}}))?,
        "expected primitive value, got {\"name\":\"api-1\"}",
    )?;
    // An attribute's wildcard of more patterns than Node reads, in Node's words.
    let globs: Vec<String> = (0..=MAX_WILDCARD_PATTERNS)
        .map(|i| format!("api-{i}*"))
        .collect();
    refused_with(
        filter(json!({"attributes": {"k8s.pod": {"_type": "Wildcard", "value": globs}}}))?,
        &format!("A wildcard filter cannot carry more than {MAX_WILDCARD_PATTERNS} patterns"),
    )?;
    // A JSON column given text is equal to it, bound as JSON as Node binds it.
    let monitor_logs = StatementGenerator::new(
        find_ch_table("MonitorLogV4").ok_or("no monitor logs")?,
        "db",
    );
    let body = monitor_logs.to_where_statement(&as_map(json!({"logBody": "up"}))?, None)?;
    assert_eq!(body.sql, " AND {p0:Identifier} = {p1:JSON}");
    assert_eq!(
        (body.params.get("p0"), body.params.get("p1")),
        (Some(&"logBody".to_string()), Some(&"up".to_string()))
    );
    // An exception scope whose time names no instant reads its last 7 days.
    for time in [
        json!({"_type": "EqualTo", "value": "2026-05-01 10:00:00"}),
        Value::Null,
    ] {
        let found = logs.to_find_statement(&FindRequest {
            query: as_map(json!({
                "projectId": "p1",
                "time": time,
                "exceptionScope": {"fingerprint": "fp-1"}
            }))?,
            select: vec!["_id".to_string()],
            sort: vec![],
            group_by: vec![],
            limit: 10,
            skip: 0,
        })?;
        assert!(
            found.statement.sql.contains("ExceptionItemV3"),
            "{}",
            found.statement.sql
        );
    }

    // The top series of a group in hourly buckets, sorted by two columns, and
    // a read grouped by an attribute alone over the whole window.
    let metrics = StatementGenerator::new(find_ch_table("MetricItemV3").ok_or("no metrics")?, "db");
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
        .single()
        .ok_or("start")?;
    let request = |interval: AggregationInterval,
                   group_by: &[&str],
                   keys: &[&str],
                   top_k: Option<TopKConfig>,
                   sort: Vec<(String, SortOrder)>| AggregateRequest {
        query: Map::new(),
        start_timestamp: start,
        end_timestamp: start + Duration::days(1),
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".to_string(),
        aggregation_timestamp_column_name: "time".to_string(),
        aggregation_interval: Some(interval),
        timezone: None,
        group_by: group_by.iter().map(ToString::to_string).collect(),
        group_by_attribute_keys: keys.iter().map(ToString::to_string).collect(),
        include_sample_attributes: false,
        top_k,
        sort,
        limit: 100,
        skip: 0,
    };
    let top = metrics
        .to_aggregate_statement(&request(
            AggregationInterval::Hour,
            &["name"],
            &[],
            Some(TopKConfig {
                count: 3,
                rank_by: TopKRankBy::Max,
            }),
            vec![
                ("time".to_string(), SortOrder::Desc),
                ("name".to_string(), SortOrder::Asc),
            ],
        ))?
        .statement
        .sql;
    let order = top.rsplit(" ORDER BY ").next().unwrap_or_default();
    assert!(top.contains("dense_rank()"), "{top}");
    assert!(order.contains(" DESC, {p"), "{top}");
    let by_key = metrics
        .to_aggregate_statement(&request(
            AggregationInterval::Total,
            &[],
            &["http.method"],
            None,
            vec![],
        ))?
        .statement
        .sql;
    assert!(by_key.contains(" GROUP BY __attr_grp_0 "), "{by_key}");
    Ok(())
}

#[test]
fn or_groups_compile_parameterized_sql_and_reject_invalid_shapes(
) -> Result<(), Box<dyn std::error::Error>> {
    let logs = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    let gen = StatementGenerator::new(logs, "oneuptime");

    // Mixed whole-project branch + narrowed-project branch.
    let mixed_q = as_map(json!({
        "projectId": { "_type": "Includes", "value": ["p1", "p2"] },
        QUERY_OR_GROUPS_KEY: [
            { "projectId": "p1" },
            {
                "projectId": "p2",
                "primaryEntityId": { "_type": "Includes", "value": ["svc-1", "svc-2"] }
            }
        ]
    }))?;
    let where_stmt = gen.to_where_statement(&mixed_q, None)?;
    assert!(where_stmt.sql.contains("AND (("), "{}", where_stmt.sql);
    assert!(where_stmt.sql.contains(") OR ("), "{}", where_stmt.sql);
    assert!(
        where_stmt.params.values().any(|p| p == "p1"),
        "{:?}",
        where_stmt.params
    );
    assert!(
        where_stmt.params.values().any(|p| p.contains("svc-1")),
        "{:?}",
        where_stmt.params
    );

    // Table-qualified `$or` emits qualified parameterized column identifiers inside each branch.
    let qualified = gen.to_where_statement(&mixed_q, Some("t"))?;
    assert!(
        qualified.sql.contains("_t:Identifier}.{p"),
        "{}",
        qualified.sql
    );
    assert!(
        qualified.params.values().any(|p| p == "t"),
        "{:?}",
        qualified.params
    );
    assert!(
        qualified.params.values().any(|p| p == "primaryEntityId"),
        "{:?}",
        qualified.params
    );

    // Direct `to_where_or_branches` helper mirrors `to_where_statement`.
    let b1 = as_map(json!({ "projectId": "p1" }))?;
    let b2 = as_map(json!({ "projectId": "p2", "severityText": "ERROR" }))?;
    let direct = gen.to_where_or_branches(&[b1, b2], None)?;
    assert!(direct.sql.starts_with(" AND (("), "{}", direct.sql);
    assert!(direct.sql.contains(") OR ("), "{}", direct.sql);

    // Empty `$or` matches nothing (`AND 0`).
    let empty_q = as_map(json!({ QUERY_OR_GROUPS_KEY: [] }))?;
    let empty_where = gen.to_where_statement(&empty_q, None)?;
    assert_eq!(empty_where.sql, " AND 0");
    let empty_direct = gen.to_where_or_branches(&[], None)?;
    assert_eq!(empty_direct.sql, " AND 0");

    // Nested `$or` within depth limit compiles cleanly.
    let nested_q = as_map(json!({
        QUERY_OR_GROUPS_KEY: [
            { "projectId": "p1" },
            {
                "projectId": "p2",
                QUERY_OR_GROUPS_KEY: [
                    { "severityText": "ERROR" },
                    { "severityText": "FATAL" }
                ]
            }
        ]
    }))?;
    let nested_where = gen.to_where_statement(&nested_q, None)?;
    assert!(nested_where.sql.contains(") OR ("), "{}", nested_where.sql);

    // Non-array `$or`, non-object branch, and over-nested `$or` are rejected.
    for bad in [
        json!({ QUERY_OR_GROUPS_KEY: "not-a-list" }),
        json!({ QUERY_OR_GROUPS_KEY: ["not-an-object"] }),
        json!({
            QUERY_OR_GROUPS_KEY: [{
                QUERY_OR_GROUPS_KEY: [{
                    QUERY_OR_GROUPS_KEY: [{
                        QUERY_OR_GROUPS_KEY: [{
                            QUERY_OR_GROUPS_KEY: [{ "projectId": "p1" }]
                        }]
                    }]
                }]
            }]
        }),
    ] {
        let map = as_map(bad)?;
        assert!(
            matches!(
                gen.to_where_statement(&map, None),
                Err(ClickHouseError::BadQuery(_))
            ),
            "expected BadQuery for {map:?}"
        );
    }

    // Projection and rollup routers fall back to the raw table whenever `$or` is present.
    let log_route = LogProjectionRouter::new("oneuptime").route_count(&CountRequest {
        query: mixed_q.clone(),
        group_by: vec![],
        exact: true,
    })?;
    assert_eq!(log_route.target, LogProjectionTarget::Raw);
    assert!(log_route
        .compiled
        .statement
        .params
        .values()
        .any(|v| v == "LogItemV3"));

    let span_route = SpanProjectionRouter::new("oneuptime").route_count(&CountRequest {
        query: mixed_q.clone(),
        group_by: vec![],
        exact: true,
    })?;
    assert_eq!(span_route.target, SpanProjectionTarget::Raw);
    assert!(span_route
        .compiled
        .statement
        .params
        .values()
        .any(|v| v == "SpanItemV3"));

    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
        .single()
        .ok_or("start")?;
    let metric_req = AggregateRequest {
        query: as_map(json!({
            "projectId": { "_type": "Includes", "value": ["p1", "p2"] },
            QUERY_OR_GROUPS_KEY: [
                { "projectId": "p1" },
                { "projectId": "p2", "primaryEntityId": "svc-1" }
            ]
        }))?,
        start_timestamp: start,
        end_timestamp: start + Duration::days(3),
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".to_string(),
        aggregation_timestamp_column_name: "time".to_string(),
        aggregation_interval: Some(AggregationInterval::Hour),
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 100,
        skip: 0,
    };
    let metric_route = MetricRollupRouter::new("oneuptime")
        .route_aggregate(&metric_req, &MetricRoutingHints::default())?;
    assert!(
        matches!(metric_route.target, MetricRouteTarget::Raw { .. }),
        "{:?}",
        metric_route.target
    );
    assert!(metric_route.compiled.statement.sql.contains(" OR "));

    Ok(())
}

#[test]
fn bound_watchlist_compiles_exact_patterns_ranges_feeds_arrays_maps_and_negation(
) -> Result<(), Box<dyn std::error::Error>> {
    let sec = find_ch_table("SecurityEventItemV1").ok_or("SecurityEventItemV1 missing")?;
    let gen = StatementGenerator::new(sec, "oneuptime");

    // 1. Exact values (plan-hidden hex set) + wildcard patterns + CIDR ranges + threat intel feed
    let q = as_map(json!({
        "projectId": "p1",
        "principalIp": {
            "_type": BOUND_WATCHLIST_OP_TYPE,
            "negated": false,
            "exactValues": ["203.0.113.10", "203.0.113.11"],
            "patterns": ["203.0.113.*"],
            "ranges": ["198.51.100.0/24"],
            "threatIntelFeed": {
                "projectId": "p1",
                "feedId": "feed-1",
                "indicatorTypes": ["ipv4-addr", "ipv6-addr"]
            }
        }
    }))?;
    let where_stmt = gen.to_where_statement(&q, None)?;
    assert!(
        where_stmt
            .sql
            .contains("IN (SELECT arrayJoin(CAST(unhex(identity("),
        "exact values must be kept out of plan: {}",
        where_stmt.sql
    );
    assert!(
        where_stmt.sql.contains("LIKE unhex(identity("),
        "patterns must compile to plan-hidden LIKE: {}",
        where_stmt.sql
    );
    assert!(
        where_stmt.sql.contains("isIPAddressInRange("),
        "CIDR ranges must compile to isIPAddressInRange: {}",
        where_stmt.sql
    );
    assert!(
        where_stmt
            .sql
            .contains("GLOBAL IN (SELECT lowerUTF8(indicatorValue)"),
        "threat intel feed must compile to GLOBAL IN subquery: {}",
        where_stmt.sql
    );
    assert!(
        where_stmt.params.values().any(|v| v == "principalIp"),
        "column must be bound as Identifier param"
    );

    // 2. Negated bound watchlist wraps predicate in NOT (...)
    let neg_q = as_map(json!({
        "principalIp": {
            "_type": BOUND_WATCHLIST_OP_TYPE,
            "negated": true,
            "exactValues": ["203.0.113.10"],
            "patterns": [],
            "ranges": []
        }
    }))?;
    let neg_where = gen.to_where_statement(&neg_q, None)?;
    assert!(neg_where.sql.contains("NOT ("), "{}", neg_where.sql);

    // 3. Empty bound watchlist compiles to 0 (false) / NOT (0) (true when negated)
    let empty_q = as_map(json!({
        "principalIp": {
            "_type": BOUND_WATCHLIST_OP_TYPE,
            "negated": false,
            "exactValues": [],
            "patterns": [],
            "ranges": []
        }
    }))?;
    let empty_where = gen.to_where_statement(&empty_q, None)?;
    assert!(empty_where.sql.contains("(0)"), "{}", empty_where.sql);

    let empty_neg_q = as_map(json!({
        "principalIp": {
            "_type": BOUND_WATCHLIST_OP_TYPE,
            "negated": true,
            "exactValues": [],
            "patterns": [],
            "ranges": []
        }
    }))?;
    let empty_neg_where = gen.to_where_statement(&empty_neg_q, None)?;
    assert!(
        empty_neg_where.sql.contains("NOT (0)"),
        "{}",
        empty_neg_where.sql
    );

    // 4. Array column (`observables`) wraps in `arrayExists(__watchlist_element -> ...)`
    let arr_q = as_map(json!({
        "observables": {
            "_type": BOUND_WATCHLIST_OP_TYPE,
            "negated": false,
            "exactValues": ["ioc-1"],
            "patterns": [],
            "ranges": []
        }
    }))?;
    let arr_where = gen.to_where_statement(&arr_q, None)?;
    assert!(
        arr_where
            .sql
            .contains("arrayExists(__watchlist_element -> "),
        "{}",
        arr_where.sql
    );

    // 5. Map column (`attributes`) matches `attributes[key]` against watchlist
    let map_q = as_map(json!({
        "attributes": {
            "client.ip": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": ["203.0.113.10"],
                "patterns": [],
                "ranges": ["198.51.100.0/24"]
            }
        }
    }))?;
    let map_where = gen.to_where_statement(&map_q, None)?;
    assert!(
        map_where.sql.contains("lowerUTF8(") && map_where.sql.contains("["),
        "{}",
        map_where.sql
    );
    assert!(
        map_where.sql.contains("isIPAddressInRange("),
        "{}",
        map_where.sql
    );
    assert!(
        map_where.params.values().any(|v| v == "attributes"),
        "map column must be bound as Identifier param"
    );

    // 6. Unbound OnWatchlist / NotOnWatchlist remain refused with Node's exact words
    for op in ["OnWatchlist", "NotOnWatchlist"] {
        let unbound = as_map(json!({
            "principalIp": { "_type": op, "value": "Blocked IPs" }
        }))?;
        let err = gen
            .to_where_statement(&unbound, None)
            .err()
            .ok_or("expected unbound watchlist refusal")?;
        assert_eq!(
            err.to_string(),
            "ClickHouse bad query: A watchlist is matched only in a search of security events."
        );
    }

    // 7. BoundWatchlist is rejected on non-SecurityEventItemV1 tables (top-level & map)
    let exc = find_ch_table("ExceptionItemV3").ok_or("ExceptionItemV3 missing")?;
    let exc_gen = StatementGenerator::new(exc, "oneuptime");
    for bad in [
        as_map(json!({
            "projectId": "p1",
            "fingerprint": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": ["fp-1"],
                "patterns": [],
                "ranges": []
            }
        }))?,
        as_map(json!({
            "projectId": "p1",
            "attributes": {
                "client.ip": {
                    "_type": BOUND_WATCHLIST_OP_TYPE,
                    "negated": false,
                    "exactValues": ["203.0.113.10"],
                    "patterns": [],
                    "ranges": []
                }
            }
        }))?,
    ] {
        let err = exc_gen
            .to_where_statement(&bad, None)
            .err()
            .ok_or("expected non-security BoundWatchlist refusal")?;
        assert_eq!(
            err.to_string(),
            "ClickHouse bad query: A watchlist is matched only in a search of security events."
        );
    }

    // 8. Cross-project threatIntelFeed.projectId is rejected even on SecurityEventItemV1
    for cross in [
        as_map(json!({
            "projectId": "p1",
            "principalIp": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": [],
                "patterns": [],
                "ranges": [],
                "threatIntelFeed": {
                    "projectId": "victim-project",
                    "feedId": "victim-feed",
                    "indicatorTypes": ["ipv4-addr"]
                }
            }
        }))?,
        as_map(json!({
            "principalIp": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": [],
                "patterns": [],
                "ranges": [],
                "threatIntelFeed": {
                    "projectId": "victim-project",
                    "feedId": "victim-feed",
                    "indicatorTypes": ["ipv4-addr"]
                }
            }
        }))?,
    ] {
        let err = gen
            .to_where_statement(&cross, None)
            .err()
            .ok_or("expected cross-project threatIntelFeed refusal")?;
        assert!(
            err.to_string().contains("belong to the queried project"),
            "{err}"
        );
    }

    Ok(())
}
