use super::filters::pg_query_filter;
use super::http::{openapi_error_response, CachedSpecEntry};
use super::*;
use axum::body::Body;
use axum::http::Request;
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Router;
use http_body_util::BodyExt;
use ou_schema_ir::{
    api_resource_category, QueryOperatorFamily, CH_TABLES, OPENAPI_SPEC_GROUPS, PG_TABLES,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

/// Maps a model's table name to its deterministic API resource category (`?group=`),
/// delegating to the single source of truth in `ou_schema_ir::api_resource_category`.
fn category_for_table(table_name: &str, _is_telemetry: bool) -> &'static str {
    ou_schema_ir::api_resource_category(table_name)
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Columns the database gives a first value that is no default of the API's: OneUptime works it
/// out from other records, or the model says nothing of it. The provider generators write a
/// default into every request they send, so one here puts every rule of a list at one place, or
/// mails a status page's subscribers about an incident declared without telling them.
const COLUMNS_WITH_NO_DEFAULT: [(&str, &str); 22] = [
    ("AIPostmortemRule", "order"),
    ("AlertGroupingRule", "priority"),
    ("AlertIncidentRule", "order"),
    ("AlertMeasurement", "order"),
    ("AlertReminderRule", "order"),
    ("IncidentGroupingRule", "priority"),
    ("IncidentMeasurement", "order"),
    ("IncidentReminderRule", "order"),
    ("IncidentSlaRule", "order"),
    ("NetworkDeviceNamingRule", "priority"),
    ("NetworkSiteAssignmentRule", "priority"),
    ("ScheduledMaintenanceMeasurement", "order"),
    ("ScheduledMaintenanceReminderRule", "order"),
    (
        "IncidentEpisodePublicNote",
        "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
    ),
    (
        "IncidentPublicNote",
        "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
    ),
    (
        "ScheduledMaintenancePublicNote",
        "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
    ),
    (
        "ScheduledMaintenanceStateTimeline",
        "shouldStatusPageSubscribersBeNotified",
    ),
    ("IncidentRole", "canAssignMultipleUsers"),
    ("NetworkSite", "healthRollupPolicy"),
    ("NetworkSite", "offlineThresholdPercent"),
    ("NetworkSite", "shouldAlertWhenUnhealthy"),
    ("Probe", "shouldAutoEnableProbeOnNewMonitors"),
];

#[test]
fn only_a_default_the_model_tells_is_described() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = &spec.document["components"]["schemas"];
    for (table, column) in COLUMNS_WITH_NO_DEFAULT {
        let sent = &schemas[format!("{table}CreateSchema")]["properties"][column];
        assert!(sent.is_object(), "{table}.{column} is not in a create");
        for suffix in ["CreateSchema", "UpdateSchema", "ReadSchema"] {
            let described = &schemas[format!("{table}{suffix}")]["properties"][column];
            assert_eq!(described.get("default"), None, "{table}{suffix}.{column}");
        }
    }
    // The other defaults, as each model gives them.
    for (table, column, default) in [
        ("Monitor", "disableActiveMonitoring", json!(false)),
        ("ProjectCallSMSConfig", "isProjectDefault", json!(false)),
        ("NetworkAlertPolicy", "scope", json!({})),
    ] {
        assert_eq!(
            schemas[format!("{table}CreateSchema")]["properties"][column]["default"],
            default,
            "{table}.{column}"
        );
    }
    for table in PG_TABLES {
        let Some(create) =
            schemas[format!("{}CreateSchema", table.table_name)]["properties"].as_object()
        else {
            continue;
        };
        for (column, described) in create {
            let told = table
                .find_column(column)
                .and_then(|col| col.documented_default)
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            assert_eq!(
                described.get("default"),
                told.as_ref(),
                "{}.{column}",
                table.table_name
            );
        }
    }
    Ok(())
}

#[test]
fn a_field_is_described_as_it_is_sent_and_as_it_is_answered() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = &spec.document["components"]["schemas"];
    let envelope = |type_name: &str, value: Value| {
        json!({
            "type": "object",
            "x-oneuptime-type": type_name,
            "required": ["_type", "value"],
            "properties": {
                "_type": { "type": "string", "enum": [type_name] },
                "value": value
            }
        })
    };
    let text = || json!({ "type": "string" });
    let moment = || json!({ "type": "string", "format": "date-time" });
    let id = || json!({ "type": "string", "format": "uuid" });
    for (table, column, sent, answered) in [
        ("Monitor", "name", text(), text()),
        (
            "Alert",
            "impactStartedAt",
            envelope("DateTime", moment()),
            envelope("DateTime", moment()),
        ),
        ("Alert", "alertSeverityId", id(), envelope("ObjectID", id())),
        (
            "AlertSeverity",
            "color",
            envelope("Color", text()),
            envelope("Color", text()),
        ),
        (
            "StatusPageSubscriber",
            "subscriberPhone",
            envelope("Phone", text()),
            envelope("Phone", text()),
        ),
        (
            "Probe",
            "probeVersion",
            envelope("Version", text()),
            envelope("Version", text()),
        ),
        (
            "StatusPageFooterLink",
            "link",
            text(),
            envelope("URL", text()),
        ),
        (
            "ProjectSMTPConfig",
            "port",
            json!({ "type": "number" }),
            envelope("Port", json!({ "type": "number" })),
        ),
        ("LlmProvider", "baseUrl", text(), text()),
        (
            "Alert",
            "customFields",
            json!({ "x-oneuptime-type": "JSON" }),
            json!({ "x-oneuptime-type": "JSON" }),
        ),
        (
            "AlertSeverity",
            "order",
            json!({ "type": "integer" }),
            json!({ "type": "integer" }),
        ),
    ] {
        for (suffix, expected) in [
            ("CreateSchema", sent),
            ("ReadSchema", answered.clone()),
            ("", answered),
        ] {
            let described = &schemas[format!("{table}{suffix}")]["properties"][column];
            let shape: serde_json::Map<String, Value> = described
                .as_object()
                .ok_or_else(|| format!("{table}{suffix} has no {column}"))?
                .iter()
                .filter(|(key, _)| expected.get(key.as_str()).is_some())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            assert_eq!(json!(shape), expected, "{table}{suffix}.{column}");
            assert!(described["description"].is_string(), "{table}.{column}");
            assert!(!described["example"].is_null(), "{table}.{column}");
        }
    }
    // Any JSON, a list as well as an object, so no type is said.
    assert_eq!(
        schemas["RunbookCreateSchema"]["properties"]["steps"].get("type"),
        None
    );
    // A key is answered once, by the create that makes it.
    let key = &schemas["ApiKeyCreatedSchema"]["properties"]["apiKey"];
    assert_eq!(key["x-oneuptime-type"], "HashedString");
    assert_eq!(key["properties"]["value"], id());
    Ok(())
}

#[test]
fn the_columns_every_record_has_are_described_once() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = &spec.document["components"]["schemas"];
    let user = json!({ "tag": "User", "tableName": "User" });
    for (column, name) in [
        ("_id", "RecordId"),
        ("createdAt", "RecordCreatedAt"),
        ("updatedAt", "RecordUpdatedAt"),
        ("deletedAt", "RecordDeletedAt"),
        ("version", "RecordVersion"),
        ("createdByActorId", "RecordCreatedByActorId"),
        ("createdByActorType", "RecordCreatedByActorType"),
        ("lastModifiedAt", "RecordLastModifiedAt"),
        ("lastModifiedByUserId", "RecordLastModifiedByUserId"),
        ("lastModifiedByActorId", "RecordLastModifiedByActorId"),
        ("lastModifiedByActorType", "RecordLastModifiedByActorType"),
    ] {
        assert_eq!(
            schemas["Monitor"]["properties"][column],
            json!({ "$ref": format!("#/components/schemas/{name}") })
        );
        let described = &schemas[name];
        assert!(
            described["description"]
                .as_str()
                .is_some_and(|words| !words.is_empty()),
            "{name} has no description"
        );
        assert_eq!(described["readOnly"], true, "{name}");
        // Every model declares it alike, so one description is true of each.
        for table in PG_TABLES {
            let col = table
                .find_column(column)
                .ok_or_else(|| format!("{} has no {column}", table.table_name))?;
            assert_eq!(
                &columns::describe_pg_column(
                    table,
                    col,
                    OpenApiVersion::V3_0,
                    columns::Way::Answered
                ),
                described,
                "{}.{column}",
                table.table_name
            );
        }
        for schema in ["MonitorCreateSchema", "MonitorUpdateSchema"] {
            assert_eq!(schemas[schema]["properties"].get(column), None);
        }
    }
    assert_eq!(schemas["RecordUpdatedAt"]["x-oneuptime-volatile"], true);
    assert_eq!(
        schemas["RecordLastModifiedByUserId"]["x-oneuptime-relation"],
        user
    );
    assert_eq!(
        schemas["Monitor"]["properties"]["createdByUserId"]["x-oneuptime-relation"],
        user
    );
    assert_eq!(
        schemas["RecordCreatedByActorType"]["enum"],
        json!([
            "User",
            "ApiKey",
            "Workflow",
            "McpClient",
            "MasterAdmin",
            "System"
        ])
    );
    Ok(())
}

#[test]
fn what_a_model_keeps_out_of_the_documentation_is_no_field_of_a_request() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = &spec.document["components"]["schemas"];
    let has = |schema: &str, column: &str| schemas[schema]["properties"].get(column).is_some();
    // Somebody may read these two, so an answer may hold them, and no request writes them.
    for column in ["letCustomerSupportAccessProject", "planName"] {
        assert!(has("Project", column), "{column}");
        assert!(!has("ProjectCreateSchema", column), "{column}");
        assert!(!has("ProjectUpdateSchema", column), "{column}");
    }
    for column in [
        "createdOwnerEmail",
        "createdOwnerPhone",
        "utmCampaign",
        "clickIds",
        "welcomeChecklistState",
    ] {
        for schema in ["Project", "ProjectCreateSchema", "ProjectUpdateSchema"] {
            assert!(!has(schema, column), "{schema}.{column}");
        }
    }
    for table in PG_TABLES {
        for col in table
            .columns()
            .iter()
            .filter(|col| col.hide_column_in_documentation)
        {
            for suffix in [
                "CreateSchema",
                "UpdateSchema",
                "QuerySchema",
                "SelectSchema",
                "SortSchema",
            ] {
                let schema = format!("{}{suffix}", table.table_name);
                assert!(!has(&schema, col.name), "{schema}.{}", col.name);
            }
        }
        // A create answers what a read does, `version` too, and its schema takes no other field.
        let kind = table.table_name;
        for made in [format!("{kind}ReadSchema"), format!("{kind}CreatedSchema")] {
            let Some(made) = schemas[&made]["properties"].as_object() else {
                continue;
            };
            let read = schemas[kind]["properties"].as_object().ok_or(kind)?;
            for (field, described) in read {
                assert_eq!(made.get(field), Some(described), "{kind}.{field}");
            }
        }
    }
    Ok(())
}

#[test]
fn an_operation_the_server_always_refuses_says_so_and_what_to_do_instead() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let paths = spec.document["paths"].as_object().ok_or("no paths")?;
    let refused: Vec<(&str, &str)> = paths
        .iter()
        .flat_map(|(_, operations)| operations.as_object().into_iter().flatten())
        .filter_map(|(_, operation)| {
            let told = operation["description"].as_str()?;
            let (_, way) = told.split_once(". OneUptime refuses it whatever is sent: ")?;
            Some((operation["operationId"].as_str()?, way))
        })
        .collect();
    assert_eq!(
        refused,
        [
            (
                "createNetworkEndpoint",
                "an endpoint is listed once a network device or a network controller has seen it."
            ),
            (
                "createRunbookExecution",
                "a run starts with its runbook, by POST /runbook/run/{runbookId} or with Run Now on the runbook."
            ),
            (
                "deleteSecurityBlockCloudWaf",
                "OneUptime takes its rules out of the WAF first, by POST /security-block-cloud-waf/{id}/remove or with Remove on the Blocklist page."
            ),
        ]
    );
    Ok(())
}

#[test]
fn an_update_names_the_lists_it_changes_entry_by_entry() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let body = |path: &str| {
        &spec.document["paths"][path]["put"]["requestBody"]["content"]["application/json"]["schema"]
    };
    let monitor = body("/monitor/{id}");
    assert_eq!(monitor["required"], json!(["data"]));
    for lists in ["addToList", "removeFromList"] {
        let lists = &monitor["properties"][lists];
        assert_eq!(lists["additionalProperties"], false);
        let lists = lists["properties"].as_object().ok_or("no lists")?;
        for (name, list) in lists {
            assert_eq!(
                *list,
                json!({ "type": "array", "items": { "type": "string", "format": "uuid" } }),
                "{name}"
            );
        }
        for name in ["labels", "dependsOnMonitors", "hosts"] {
            assert!(lists.contains_key(name), "{name} of {:?}", lists.keys());
        }
        assert!(!lists.contains_key("name"), "a name is no list");
    }
    let severity = body("/incident-severity/{id}");
    assert_eq!(severity["required"], json!(["data"]));
    assert_eq!(
        severity["properties"].as_object().map(|p| p.len()),
        Some(1),
        "a severity has no list"
    );
    Ok(())
}

/// The operators among `forms`, each with what it takes beside its name.
fn operators_of(forms: &Value) -> BTreeMap<String, Vec<String>> {
    let forms = forms["anyOf"].as_array().into_iter().flatten();
    forms
        .filter_map(|form| {
            let name = form["properties"]["_type"]["enum"][0].as_str()?;
            let required = form["required"].as_array()?.iter();
            let takes = required.filter_map(Value::as_str);
            let takes = takes.filter(|field| *field != "_type").map(str::to_owned);
            Some((name.to_string(), takes.collect()))
        })
        .collect()
}

#[test]
fn a_filter_says_what_each_of_its_operators_takes() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = &spec.document["components"]["schemas"];
    let by_key = |name: &str| schemas[name]["additionalProperties"].clone();
    let whole_and_by_key = &schemas["QueryFilterJson"];
    let json_keys = whole_and_by_key["anyOf"][2]["additionalProperties"].clone();
    for (filter, forms, family) in [
        ("Presence", None, QueryOperatorFamily::Presence),
        ("Common", None, QueryOperatorFamily::Common),
        ("Boolean", None, QueryOperatorFamily::Common),
        ("Id", None, QueryOperatorFamily::Id),
        ("WholeText", None, QueryOperatorFamily::Id),
        ("Text", None, QueryOperatorFamily::Text),
        ("Number", None, QueryOperatorFamily::Range),
        ("WideNumber", None, QueryOperatorFamily::Range),
        ("Date", None, QueryOperatorFamily::Range),
        ("Json", Some(json_keys), QueryOperatorFamily::Json),
        (
            "Map",
            Some(by_key("QueryFilterMap")),
            QueryOperatorFamily::Json,
        ),
        ("EntityArray", None, QueryOperatorFamily::EntityArray),
    ] {
        let schema = &schemas[format!("QueryFilter{filter}")];
        let operators = operators_of(forms.as_ref().unwrap_or(schema));
        assert_eq!(
            operators.keys().map(String::as_str).collect::<Vec<_>>(),
            family.operators(),
            "{filter}"
        );
        for (operator, takes) in &operators {
            let expected: &[&str] = match operator.as_str() {
                "IsNull" | "NotNull" => &[],
                "InBetween" => &["startValue", "endValue"],
                _ => &["value"],
            };
            assert_eq!(takes, expected, "{filter} {operator}");
        }
        for told in ["description", "example"] {
            assert!(!schema[told].is_null(), "{filter} has no {told}");
        }
    }

    let date = json!({ "type": "string", "format": "date-time" });
    let forms = schemas["QueryFilterDate"]["anyOf"].as_array();
    let forms = forms.ok_or("a date has no filter")?;
    assert_eq!(forms.first(), Some(&date));
    assert!(forms.contains(&json!({
        "type": "object",
        "required": ["_type", "startValue", "endValue"],
        "properties": {
            "_type": { "type": "string", "enum": ["InBetween"] },
            "startValue": date,
            "endValue": date
        }
    })));
    // JSON is asked whether it holds anything, and a map by its keys alone.
    assert_eq!(
        operators_of(whole_and_by_key)
            .into_keys()
            .collect::<Vec<_>>(),
        ["IsNull", "NotNull"]
    );
    let logs = &schemas["LogItemV3QuerySchema"]["properties"];
    assert_eq!(
        logs["attributes"]["$ref"],
        "#/components/schemas/QueryFilterMap"
    );
    let incidents = &schemas["IncidentQuerySchema"]["properties"];
    assert_eq!(
        incidents["customFields"]["$ref"],
        "#/components/schemas/QueryFilterJson"
    );
    Ok(())
}

/// A record's field sorts by a direction, or by one that says where the records without a value
/// go; ClickHouse sorts telemetry by a direction alone.
#[test]
fn a_sort_says_where_the_records_without_a_value_go() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = &spec.document["components"]["schemas"];
    let order_of = |schema: &str, field: &str| schemas[schema]["properties"][field]["$ref"].clone();
    let record_order = "#/components/schemas/SortFieldOrder";
    assert_eq!(order_of("IncidentSortSchema", "createdAt"), record_order);
    assert_eq!(
        order_of("MonitorStatusRelationSortSchema", "priority"),
        record_order
    );
    assert_eq!(
        order_of("LogItemV3SortSchema", "time"),
        "#/components/schemas/SortOrder"
    );
    let [direction, with_nulls] = [0_usize, 1].map(|at| &schemas["SortFieldOrder"]["anyOf"][at]);
    assert_eq!(direction["$ref"], "#/components/schemas/SortOrder");
    assert_eq!(with_nulls["required"], json!(["direction"]));
    assert_eq!(
        with_nulls["properties"]["nulls"]["enum"],
        json!(["FIRST", "LAST"])
    );
    assert_eq!(
        schemas["LogItemV3GroupBySchema"]["example"],
        json!({ "primaryEntityId": true })
    );
    Ok(())
}

#[test]
fn telemetry_is_described_as_the_api_takes_and_answers_it() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let paths = &spec.document["paths"];
    let schemas = &spec.document["components"]["schemas"];
    assert_eq!(paths["/logs"]["post"]["operationId"], "createLogItemV3");
    assert_eq!(paths["/logs/{id}"]["put"]["operationId"], "updateLogItemV3");
    assert_eq!(
        paths["/logs/{id}"]["delete"]["operationId"],
        "deleteLogItemV3"
    );
    // Nobody may update a change event.
    assert!(paths["/change-events"]["post"].is_object());
    assert!(paths["/change-events/{id}"]["put"].is_null());

    let sent = &schemas["LogItemV3CreateSchema"];
    let answered = &schemas["LogItemV3"]["properties"];
    assert_eq!(sent["additionalProperties"], false);
    let required = sent["required"].as_array().ok_or("required")?;
    assert!(required.contains(&json!("time")));
    assert!(!required.contains(&json!("projectId")));
    assert_eq!(sent["properties"]["time"]["type"], "string");
    assert_eq!(sent["properties"]["time"]["format"], "date-time");
    assert_eq!(answered["time"]["x-oneuptime-type"], "DateTime");
    assert_eq!(answered["projectId"]["x-oneuptime-type"], "ObjectID");
    assert_eq!(answered["timeUnixNano"]["format"], "int64");
    assert_eq!(
        answered["attributes"]["additionalProperties"],
        json!({ "type": "string" })
    );
    assert_eq!(answered.get("retentionDate"), None);
    // No column of a log may be updated.
    assert_eq!(schemas["LogItemV3UpdateSchema"]["properties"], json!({}));
    Ok(())
}

#[test]
fn the_spec_types_columns_faithfully_and_serves_analytics_models_under_api() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions {
        version: OpenApiVersion::V3_1,
        ..OpenApiBuildOptions::default()
    })?;
    let schemas = &spec.document["components"]["schemas"];
    let paths = spec.document["paths"].as_object().ok_or("paths")?;

    // A model's columns, by their declared types. The database holds a list place NOT NULL,
    // so no read of one is ever null.
    assert_eq!(
        schemas["AlertSeverity"]["properties"]["order"]["type"],
        json!("integer")
    );
    assert_eq!(
        schemas["DataAsset"]["properties"]["rowCount"]["type"],
        json!(["number", "null"])
    );
    assert_eq!(
        schemas["Monitor"]["properties"]["monitorSteps"]["x-oneuptime-type"],
        json!("MonitorSteps")
    );
    assert_eq!(
        schemas["Incident"]["properties"]["projectId"]["properties"]["value"]["format"],
        json!("uuid")
    );

    // ClickHouse models: typed columns, served under `/api` as the backend mounts them.
    assert_eq!(
        schemas["LogItemV3"]["properties"]["time"]["properties"]["value"]["format"],
        json!("date-time")
    );
    assert_eq!(
        schemas["LogItemV3"]["properties"]["attributes"]["type"],
        json!("object")
    );
    assert_eq!(
        schemas["LogItemV3"]["properties"]["attributeKeys"]["items"],
        json!({ "type": "string" })
    );
    assert!(paths.contains_key("/logs/get-list"));
    assert!(paths.contains_key("/logs/count"));
    assert!(paths.contains_key("/logs/{id}/get-item"));
    assert!(paths
        .keys()
        .all(|path| path.starts_with('/') && !path.starts_with("/api/")));
    assert_eq!(normalize_crud_path("/incident"), "/incident");
    assert_eq!(normalize_crud_path("incident"), "/incident");

    // Scoped to telemetry: only telemetry ClickHouse & Postgres models (e.g. LogItemV3,
    // SpanItemV3, TelemetryIngestionKey — excluding non-telemetry CH models like CloudCostV1).
    let telemetry = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["telemetry".to_string()])),
        ..OpenApiBuildOptions::default()
    })?;
    assert!(telemetry.ch_model_count > 0);
    assert!(telemetry.ch_model_count < spec.ch_model_count);
    assert!(telemetry.pg_model_count < spec.pg_model_count);
    Ok(())
}

#[test]
fn budget_and_encoding_failures_are_reported() -> TestResult {
    let oversized = GeneratedOpenApiSpec {
        document: Value::Null,
        json_bytes: Bytes::from_static(b"{}"),
        gzip_bytes: Bytes::from(vec![0u8; OPENAPI_MAX_GZIP_BYTES + 1]),
        json_sha256: String::new(),
        gzip_sha256: String::new(),
        pg_model_count: 0,
        ch_model_count: 0,
    };
    let err = oversized.check_budget().err().ok_or("over budget")?;
    assert_eq!(
        err,
        OpenApiError::BudgetExceeded {
            json_bytes: 2,
            max_json: OPENAPI_MAX_JSON_BYTES,
            gzip_bytes: OPENAPI_MAX_GZIP_BYTES + 1,
            max_gzip: OPENAPI_MAX_GZIP_BYTES,
        }
    );
    assert!(err.to_string().contains("exceeded budget"));

    // A writer that refuses bytes fails the write, or (with nothing to write) the finish.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("spec.json.gz");
    std::fs::write(&path, b"")?;
    let read_only = || std::fs::File::open(&path);
    assert!(matches!(
        gzip_into(read_only()?, b"{}"),
        Err(OpenApiError::Encoding(_))
    ));
    assert!(matches!(
        gzip_into(read_only()?, b""),
        Err(OpenApiError::Encoding(_))
    ));
    assert_eq!(gunzip(&deterministic_gzip(b"{}")?)?, b"{}");
    assert!(matches!(
        gunzip(b"not gzip"),
        Err(OpenApiError::Encoding(_))
    ));
    Ok(())
}

async fn get(
    router: &Router,
    uri: &str,
    gzip: bool,
) -> Result<Response, Box<dyn std::error::Error>> {
    let mut request = axum::http::Request::builder().uri(uri);
    if gzip {
        request = request.header(header::ACCEPT_ENCODING, "gzip");
    }
    Ok(router.clone().oneshot(request.body(Body::empty())?).await?)
}

#[tokio::test]
async fn the_handler_serves_every_group_when_none_is_named_and_maps_errors() -> TestResult {
    let state = Arc::new(OpenApiHttpState::new(
        "18.8.0",
        "https://oneuptime.example",
        OpenApiVersion::V3_1,
    ));
    let debug = format!("{state:?}");
    assert!(debug.contains("https://oneuptime.example"));
    assert!(!debug.contains("cache"));
    let router = Arc::clone(&state).into_router();

    let all = get(&router, "/api/openapi/spec", true).await?;
    assert_eq!(all.status(), StatusCode::OK);
    assert_eq!(all.headers()[header::CONTENT_ENCODING], "gzip");
    let gz_etag = all.headers()[header::ETAG].to_str()?.to_string();
    assert!(
        gz_etag.ends_with("-gzip\""),
        "expected -gzip ETag: {gz_etag}"
    );

    // An empty group list is no group: the whole spec, from the cache, as plain JSON,
    // with a distinct identity strong ETag (RFC 9110 §8.8.3.3).
    let blank = get(&router, "/api/openapi/spec?group=%20,", false).await?;
    assert_eq!(blank.status(), StatusCode::OK);
    let raw_etag = blank.headers()[header::ETAG].to_str()?.to_string();
    assert_eq!(format!("\"{}-gzip\"", raw_etag.trim_matches('"')), gz_etag);
    let body = blank.into_body().collect().await?.to_bytes();
    let document: Value = serde_json::from_slice(&body)?;
    assert_eq!(document["servers"][0]["url"], "https://oneuptime.example");
    assert!(document["paths"]["/logs/get-list"].is_object());

    // A cached spec that no longer decompresses answers 500, not a broken body.
    state.cache.insert(
        "*".to_string(),
        Arc::new(CachedSpecEntry {
            gzip: Bytes::from_static(b"not gzip"),
            etag_hash: "corrupt".to_string(),
        }),
    );
    let corrupt = get(&router, "/api/openapi/spec", false).await?;
    assert_eq!(corrupt.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let groups: Vec<&str> = OPENAPI_SPEC_GROUPS.iter().map(|group| group.key).collect();
    let expected_unknown_group = format!(
        "Unknown OpenAPI spec group: nope. Choose one or more of: {}.",
        groups.join(", ")
    );
    for (err, status, message) in [
        (
            OpenApiError::UnknownGroup("nope".to_string()),
            StatusCode::BAD_REQUEST,
            expected_unknown_group.as_str(),
        ),
        (
            OpenApiError::Encoding("boom".to_string()),
            StatusCode::INTERNAL_SERVER_ERROR,
            "OpenAPI encoding error: boom",
        ),
    ] {
        let response = openapi_error_response(&err);
        assert_eq!(response.status(), status);
        let body = response.into_body().collect().await?.to_bytes();
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({ "error": message })
        );
    }
    Ok(())
}

#[tokio::test]
async fn openapi_3_1_and_3_0_determinism_budget_operators_and_http_handler() -> TestResult {
    // 1. Byte-for-byte determinism across two independent full OpenAPI 3.1 runs
    let opts_31 = OpenApiBuildOptions {
        version: OpenApiVersion::V3_1,
        api_version: "18.8.0".to_string(),
        server_url: "https://oneuptime.com".to_string(),
        groups: None,
    };
    let run_a = generate_openapi_spec(&opts_31)?;
    let run_b = generate_openapi_spec(&opts_31)?;
    assert_eq!(run_a.json_sha256, run_b.json_sha256);
    assert_eq!(run_a.gzip_sha256, run_b.gzip_sha256);
    assert_eq!(run_a.json_bytes, run_b.json_bytes);
    assert_eq!(run_a.gzip_bytes, run_b.gzip_bytes);
    assert!(
        run_a.pg_model_count > 50,
        "expected full Schema-IR PG models"
    );
    assert!(
        run_a.ch_model_count > 0,
        "expected ClickHouse telemetry models"
    );
    assert!(run_a.json_bytes.len() <= OPENAPI_MAX_JSON_BYTES);
    assert!(run_a.gzip_bytes.len() <= OPENAPI_MAX_GZIP_BYTES);
    // Verify gzip deterministic header bytes: mtime bytes [4..8] == 0, OS byte [9] == 3 (Unix)
    assert_eq!(&run_a.gzip_bytes[4..8], &[0, 0, 0, 0]);
    assert_eq!(run_a.gzip_bytes[9], 3);
    assert_eq!(run_a.document["openapi"], "3.1.0");
    assert_eq!(
        run_a.document["components"]["securitySchemes"]["ApiKey"]["name"],
        "APIKey"
    );
    assert!(run_a.document["components"]["schemas"]["RecordId"].is_object());
    assert!(run_a.document["components"]["responses"]["BadRequest"].is_object());

    // 2. OpenAPI 3.0.0 parity mode emits `"nullable": true`
    let opts_30 = OpenApiBuildOptions {
        version: OpenApiVersion::V3_0,
        ..opts_31.clone()
    };
    let spec_30 = generate_openapi_spec(&opts_30)?;
    assert_eq!(spec_30.document["openapi"], "3.0.0");
    assert!(spec_30.document.get("jsonSchemaDialect").is_none());
    let json_30_str = String::from_utf8(spec_30.json_bytes.to_vec())?;
    assert!(json_30_str.contains("\"nullable\":true"));

    // 3. Query operator matrix, keyed by TableColumnType values as ou-schema-ir holds them
    //    (Entity Array MUST NOT include NotEqual!)
    assert_eq!(
        QueryOperatorFamily::for_column_type(Some("Monitor Steps")).operators(),
        &["IsNull", "NotNull"]
    );
    for text in [
        None,
        Some("Text"),
        Some("Long Text"),
        Some("Very Long Text"),
    ] {
        assert_eq!(
            QueryOperatorFamily::for_column_type(text),
            QueryOperatorFamily::Text
        );
    }
    assert!(QueryOperatorFamily::for_column_type(Some("Text"))
        .operators()
        .contains(&"Search"));
    for range in [
        "Number",
        "Positive Number",
        "Small Number",
        "Small Positive Number",
        "Big Number",
        "Big Positive Number",
        "Date",
    ] {
        assert!(QueryOperatorFamily::for_column_type(Some(range))
            .operators()
            .contains(&"InBetween"));
    }
    for id in ["Object ID", "Email", "Phone", "Hashed String", "Slug"] {
        assert_eq!(
            QueryOperatorFamily::for_column_type(Some(id)),
            QueryOperatorFamily::Id
        );
    }
    assert!(QueryOperatorFamily::for_column_type(Some("Object ID"))
        .operators()
        .contains(&"Includes"));
    assert!(QueryOperatorFamily::for_column_type(Some("JSON"))
        .operators()
        .contains(&"Search"));
    assert!(QueryOperatorFamily::for_column_type(Some("Boolean"))
        .operators()
        .contains(&"EqualToOrNull"));
    let entity_ops = QueryOperatorFamily::for_column_type(Some("Entity Array")).operators();
    assert!(entity_ops.contains(&"Includes"));
    assert!(!entity_ops.contains(&"NotEqual"));

    // 4. Permission filter & category mapping across all 21 groups
    assert_eq!(OPENAPI_SPEC_GROUPS.len(), 21);
    assert!(should_exclude_api_for_permissions(&[]));
    assert!(should_exclude_api_for_permissions(&[
        "Public",
        "CurrentUser"
    ]));
    assert!(!should_exclude_api_for_permissions(&["ProjectOwner"]));
    for (tbl, is_tel, expected) in [
        ("Log", true, "telemetry"),
        ("Incident", false, "incidents"),
        ("Alert", false, "alerts"),
        ("Monitor", false, "monitors"),
        ("OnCallDutyPolicy", false, "on-call"),
        ("StatusPage", false, "status-pages"),
        ("ServiceLevelObjective", false, "slos"),
        ("SloHistory", true, "slos"),
        ("Service", false, "services"),
        ("KubernetesCluster", false, "kubernetes"),
        ("KubernetesCostAllocationV1", true, "cloud-costs"),
        ("CloudCostV1", true, "cloud-costs"),
        ("CloudBudget", false, "cloud-costs"),
        ("CloudAccount", false, "cloud"),
        ("Workflow", false, "workflows"),
        ("DataStore", false, "data-security"),
        ("DataSecurityIssue", false, "data-security"),
        ("DataAsset", false, "data-observability"),
        ("DataCheck", false, "data-observability"),
        ("DataObservabilityCheck", false, "data-observability"),
        ("SecurityEventItemV1", true, "security"),
        ("AiAgent", false, "ai"),
        ("TeamMember", false, "teams"),
        ("DatabaseServer", false, "infrastructure"),
        ("BillingPaymentMethod", false, "billing"),
        ("Project", false, "project"),
        ("Label", false, "project"),
    ] {
        assert_eq!(category_for_table(tbl, is_tel), expected, "{tbl}");
    }

    // Invalid group returns UnknownGroup
    let bad_group = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["nonexistent-group".to_string()])),
        ..opts_31
    });
    assert!(matches!(bad_group, Err(OpenApiError::UnknownGroup(_))));

    // 5. Live HTTP handler `GET /api/openapi/spec`: CSV 400, bad group 400, gzip + ETag + 304, plain JSON gunzip
    let http_state = Arc::new(OpenApiHttpState::new(
        "18.8.0",
        "https://api.acme.test",
        OpenApiVersion::V3_1,
    ));
    let app = http_state.into_router();

    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?output-type=csv")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=bogus")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    let r_gz = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=incidents,monitors")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_gz.status(), StatusCode::OK);
    assert_eq!(
        r_gz.headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let etag = r_gz
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .ok_or("etag")?
        .to_string();
    let r_304 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=incidents,monitors")
                .header(header::ACCEPT_ENCODING, "gzip")
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_304.status(), StatusCode::NOT_MODIFIED);

    let r_plain = app
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=incidents")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_plain.status(), StatusCode::OK);
    let plain_bytes = r_plain.into_body().collect().await?.to_bytes();
    let plain_val: serde_json::Value = serde_json::from_slice(&plain_bytes)?;
    assert_eq!(plain_val["servers"][0]["url"], "https://api.acme.test");

    let gz_check = deterministic_gzip(b"deterministic")?;
    assert_eq!(
        sha256_hex(&gz_check),
        sha256_hex(&deterministic_gzip(b"deterministic")?)
    );
    Ok(())
}

#[test]
fn tags_relations_secrets_required_and_m2m_match_terraform_parser_contract() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions {
        version: OpenApiVersion::V3_1,
        ..OpenApiBuildOptions::default()
    })?;
    let tags = spec.document["tags"].as_array().ok_or("tags")?;
    let paths = spec.document["paths"].as_object().ok_or("paths")?;
    let schemas = &spec.document["components"]["schemas"];

    let find_tag = |table: &str| {
        tags.iter()
            .find(|t| t["x-oneuptime-table"].as_str() == Some(table))
    };

    // 1. Tag names use kept API singular names (not table_name), keeping
    //    StatusPageSubscriberNotificationTemplate and its status-page link distinct!
    let tmpl = find_tag("StatusPageSubscriberNotificationTemplate")
        .ok_or("missing StatusPageSubscriberNotificationTemplate tag")?;
    assert_eq!(tmpl["name"], "Subscriber Notification Template");
    assert!(tmpl.get("x-former-names").is_none());

    let link = find_tag("StatusPageSubscriberNotificationTemplateStatusPage")
        .ok_or("missing StatusPageSubscriberNotificationTemplateStatusPage tag")?;
    assert_eq!(link["name"], "Status Page Subscriber Notification Template");
    assert_eq!(
        link["x-former-names"],
        json!(["Subscriber Notification Template"])
    );

    // Operation tags match tags[].name while operationIds and schema refs stay table_name.
    let tmpl_create = &paths["/status-page-subscriber-notification-template"]["post"];
    assert_eq!(
        tmpl_create["operationId"],
        "createStatusPageSubscriberNotificationTemplate"
    );
    assert_eq!(
        tmpl_create["tags"],
        json!(["Subscriber Notification Template"])
    );

    let link_create = &paths["/status-page-subscriber-notification-template-status-page"]["post"];
    assert_eq!(
        link_create["operationId"],
        "createStatusPageSubscriberNotificationTemplateStatusPage"
    );
    assert_eq!(
        link_create["tags"],
        json!(["Status Page Subscriber Notification Template"])
    );

    // Relation tag on the link points at the template's singular tag, not its table name.
    assert_eq!(
        schemas["StatusPageSubscriberNotificationTemplateStatusPageCreateSchema"]["properties"]
            ["statusPageSubscriberNotificationTemplateId"]["x-oneuptime-relation"],
        json!({
            "tag": "Subscriber Notification Template",
            "tableName": "StatusPageSubscriberNotificationTemplate"
        })
    );

    // 2. Preserved ModelApiName singular names & x-former-names.
    let schedule = find_tag("OnCallDutyPolicySchedule").ok_or("missing schedule tag")?;
    assert_eq!(schedule["name"], "On-Call Policy Schedule");
    let rule_user =
        find_tag("OnCallDutyPolicyEscalationRuleUser").ok_or("missing rule user tag")?;
    assert_eq!(rule_user["name"], "User's On-Call Duty Escalation Rule");
    let ai_rule = find_tag("AutoRemediationRule").ok_or("missing AutoRemediationRule tag")?;
    assert_eq!(ai_rule["name"], "AI Rule");
    assert_eq!(ai_rule["x-former-names"], json!(["Auto Remediation Rule"]));

    // ClickHouse telemetry tags use singular_name (`Log`), while schema & operationId use table_name (`LogItemV3`).
    let log_tag = find_tag("LogItemV3").ok_or("missing LogItemV3 tag")?;
    assert_eq!(log_tag["name"], "Log");
    assert_eq!(log_tag["x-oneuptime-telemetry"], true);
    assert_eq!(paths["/logs/get-list"]["post"]["tags"], json!(["Log"]));
    assert_eq!(
        paths["/logs/get-list"]["post"]["operationId"],
        "listLogItemV3"
    );

    // 3. Read permission filtering, encrypted/hashed secrets, and changes-only-with.
    assert!(
        schemas["MonitorSecret"]["properties"]
            .get("secretValue")
            .is_none(),
        "write-only secretValue must not appear in read schema"
    );
    let secret_val = &schemas["MonitorSecretCreateSchema"]["properties"]["secretValue"];
    assert_eq!(secret_val["x-oneuptime-secret"], true);
    assert_eq!(secret_val["format"], "password");
    assert_eq!(
        schemas["MonitorSecretCreateSchema"]["properties"]["secretType"]
            ["x-oneuptime-changes-only-with"],
        "secretValue"
    );
    assert_eq!(
        schemas["ApiKeyCreatedSchema"]["properties"]["apiKey"]["x-oneuptime-secret"],
        true
    );
    assert_eq!(
        schemas["ApiKeyCreatedSchema"]["properties"]["apiKey"]["x-oneuptime-shown-once"],
        true
    );
    assert!(schemas["ApiKey"]["properties"].get("apiKey").is_none());
    assert!(schemas["Monitor"]["properties"]
        .get("incomingRequestSecretKeyHash")
        .is_none());

    // 4. CreateSchema.required omits default_value columns, Slug columns, projectId, and server-defaulted states.
    let monitor_required = schemas["MonitorCreateSchema"]["required"]
        .as_array()
        .ok_or("MonitorCreateSchema.required")?;
    let monitor_req_names: Vec<&str> = monitor_required.iter().filter_map(Value::as_str).collect();
    assert!(monitor_req_names.contains(&"name"));
    assert!(monitor_req_names.contains(&"monitorType"));
    for optional_col in [
        "projectId",
        "slug",
        "isArchived",
        "disableActiveMonitoring",
        "currentMonitorStatusId",
    ] {
        assert!(
            !monitor_req_names.contains(&optional_col),
            "MonitorCreateSchema.required must not include {optional_col}"
        );
    }

    // 5. Many-to-many EntityArray relations (e.g. Monitor.labels) emitted as object arrays with _id & shared server-owned.
    let monitor_labels = &schemas["MonitorCreateSchema"]["properties"]["labels"];
    assert_eq!(monitor_labels["type"], json!(["array", "null"]));
    assert_eq!(monitor_labels["items"]["type"], "object");
    assert_eq!(
        monitor_labels["items"]["properties"]["_id"]["format"],
        "uuid"
    );
    assert_eq!(
        monitor_labels["x-oneuptime-relation"],
        json!({ "tag": "Label", "tableName": "Label" })
    );
    assert_eq!(monitor_labels["x-oneuptime-server-owned"], "shared");

    // Read-only many-to-many (ServiceLevelObjective.autoAddedMonitors) appears in read schema only.
    assert!(schemas["ServiceLevelObjective"]["properties"]
        .get("autoAddedMonitors")
        .is_some());
    assert!(schemas["ServiceLevelObjectiveCreateSchema"]["properties"]
        .get("autoAddedMonitors")
        .is_none());

    // 6. Drag-ordered list metadata (`x-oneuptime-list-order`) and human tag descriptions.
    let incident_state = find_tag("IncidentState").ok_or("missing IncidentState tag")?;
    assert_eq!(incident_state["x-oneuptime-list-order"]["column"], "order");
    assert_eq!(
        incident_state["x-oneuptime-list-order"]["insertsAbove"],
        "resolved state"
    );
    assert_eq!(
        incident_state["x-oneuptime-list-order"]["keepsInOrder"],
        json!(["created state", "acknowledged state", "resolved state"])
    );
    assert!(
        incident_state["description"]
            .as_str()
            .is_some_and(|d| !d.ends_with(" API")),
        "tag description should come from table_description"
    );

    // 7. Volatile telemetry timestamps, readOnly, allowedValues enums,
    //    base-model merged column ACLs (RuleBaseModel & OnCallRuleBaseModel), and column descriptions.
    for col_name in [
        "telemetryMonitorLastMonitorAt",
        "telemetryMonitorNextMonitorAt",
    ] {
        let prop = &schemas["Monitor"]["properties"][col_name];
        assert_eq!(prop["x-oneuptime-volatile"], true);
        assert_eq!(prop["readOnly"], true);
        assert!(schemas["MonitorCreateSchema"]["properties"]
            .get(col_name)
            .is_none());
    }
    assert!(
        schemas["LogDropFilterCreateSchema"]["properties"]["action"]["enum"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "drop"))
    );
    // A create must give these: only the database has a first value for them, not the model.
    for (schema_name, prop_name) in [
        ("LogDropFilterCreateSchema", "action"),
        ("TraceDropFilterCreateSchema", "action"),
        ("WorkspaceNotificationSummaryCreateSchema", "isEnabled"),
        (
            "WorkspaceNotificationSummaryCreateSchema",
            "numberOfDaysOfData",
        ),
        ("InventoryItemRelationshipCreateSchema", "source"),
    ] {
        let reqs = schemas[schema_name]["required"]
            .as_array()
            .ok_or(schema_name)?;
        assert!(
            reqs.iter().any(|v| v.as_str() == Some(prop_name)),
            "{schema_name}.required must include {prop_name}"
        );
    }
    // Global invariant: no CreateSchema property may be both required and carry an OpenAPI default.
    if let Some(schemas_map) = schemas.as_object() {
        for (schema_name, schema_val) in schemas_map {
            if !schema_name.ends_with("CreateSchema") {
                continue;
            }
            let Some(reqs) = schema_val.get("required").and_then(Value::as_array) else {
                continue;
            };
            let Some(props) = schema_val.get("properties").and_then(Value::as_object) else {
                continue;
            };
            for req_field in reqs.iter().filter_map(Value::as_str) {
                if let Some(prop) = props.get(req_field) {
                    assert!(
                        prop.get("default").is_none(),
                        "{schema_name}.{req_field} is both in `required` and carries `default`: {prop}"
                    );
                }
            }
        }
    }
    assert!(
        schemas["CloudConnectionCreateSchema"]["properties"]["provider"]["enum"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "aws"))
    );
    assert!(
        schemas["IncidentCustomFieldCreateSchema"]["properties"]["customFieldType"]["enum"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "Text"))
    );
    assert!(
        schemas["IncidentOnCallRuleCreateSchema"]["properties"]["whenToPage"]["enum"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "Right Away"))
    );
    assert!(schemas["IncidentOnCallRuleCreateSchema"]["properties"]
        .get("workingHours")
        .is_some());
    assert!(schemas["IncidentOnCallRuleCreateSchema"]["properties"]
        .get("criteria")
        .is_some());
    assert!(schemas["IncidentOnCallRule"]["properties"]
        .get("emptiedLimits")
        .is_some());
    assert!(schemas["IncidentOnCallRuleCreateSchema"]["properties"]
        .get("emptiedLimits")
        .is_none());
    assert!(
        schemas["ProbeCreateSchema"]["properties"]["key"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("Leave it out and"))
    );
    assert!(
        schemas["AIAgentCreateSchema"]["properties"]["aiAgentVersion"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("Leave it out and"))
    );
    assert!(
        schemas["RunnerCreateSchema"]["properties"]["key"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("Leave it out and"))
    );

    // 8. CurrentUser-scoped documented PG models (such as `User`) still emit
    //    tag, base schema, POST /get-list, and POST /count while omitting
    //    permission-excluded get-item/create/update/delete endpoints — required
    //    for Terraform's hand-written `oneuptime_user` data source.
    let user_tag = find_tag("User").ok_or("missing User tag")?;
    assert_eq!(user_tag["name"], "User");
    assert_eq!(paths["/user/get-list"]["post"]["operationId"], "listUser");
    assert_eq!(paths["/user/get-list"]["post"]["tags"], json!(["User"]));
    assert_eq!(paths["/user/count"]["post"]["operationId"], "countUser");
    assert!(paths.get("/user/{id}/get-item").is_none());
    assert!(paths.get("/user").is_none());
    assert!(paths.get("/user/{id}").is_none());
    assert!(schemas.get("User").is_some());
    assert!(schemas.get("UserCreateSchema").is_none());
    assert!(schemas.get("UserUpdateSchema").is_none());

    Ok(())
}

#[tokio::test]
async fn openapi_node_parity_default_v3_0_schemas_operations_count_by_group_delete_choices_and_telemetry(
) -> TestResult {
    // Default build emits OpenAPI 3.0.0 with no jsonSchemaDialect and stays within budget.
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    assert_eq!(spec.document["openapi"], "3.0.0");
    assert!(spec.document.get("jsonSchemaDialect").is_none());
    spec.check_budget()?;

    // Info block matches Node product description (no "ou-schema-ir" internal phrasing).
    assert_eq!(
        spec.document["info"]["title"],
        "OneUptime OpenAPI Specification"
    );
    let desc = spec.document["info"]["description"]
        .as_str()
        .ok_or("info.description")?;
    assert!(desc.contains("OpenAPI specification for OneUptime"));
    assert!(!desc.contains("ou-schema-ir"));

    let schemas = &spec.document["components"]["schemas"];
    let paths = spec.document["paths"].as_object().ok_or("paths")?;

    // Per-model schema families exist for Monitor (and every documented model).
    for suffix in [
        "",
        "ReadSchema",
        "CreateSchema",
        "UpdateSchema",
        "DeleteSchema",
        "QuerySchema",
        "SelectSchema",
        "SortSchema",
        "GroupBySchema",
    ] {
        let name = format!("Monitor{suffix}");
        assert!(
            schemas.get(&name).is_some(),
            "expected component schema {name}"
        );
    }

    // List/count/get-item/create/update/delete operations carry summary, description, and typed $refs.
    let monitor_list = &paths["/monitor/get-list"]["post"];
    assert_eq!(monitor_list["summary"], "List Monitor");
    assert_eq!(
        monitor_list["description"],
        "Endpoint to list all Monitor items"
    );
    let list_req =
        &monitor_list["requestBody"]["content"]["application/json"]["schema"]["properties"];
    assert_eq!(
        list_req["query"]["$ref"],
        "#/components/schemas/MonitorQuerySchema"
    );
    assert_eq!(
        list_req["select"]["$ref"],
        "#/components/schemas/MonitorSelectSchema"
    );
    assert_eq!(
        list_req["sort"]["$ref"],
        "#/components/schemas/MonitorSortSchema"
    );

    // A create and a read of one record answer the record itself, an update an empty object.
    let monitor_create = &paths["/monitor"]["post"];
    assert_eq!(monitor_create["summary"], "Create Monitor");
    let api_key_create = &paths["/api-key"]["post"];
    for (operation, schema) in [
        (monitor_create, "MonitorReadSchema"),
        (api_key_create, "ApiKeyCreatedSchema"),
        (&paths["/monitor/{id}/get-item"]["post"], "Monitor"),
        (&paths["/logs"]["post"], "LogItemV3ReadSchema"),
    ] {
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"],
            serde_json::json!({ "$ref": format!("#/components/schemas/{schema}") })
        );
    }
    assert_eq!(
        paths["/monitor/{id}"]["put"]["responses"]["200"]["content"]["application/json"]["schema"],
        serde_json::json!({ "type": "object" })
    );
    assert!(api_key_create["description"]
        .as_str()
        .is_some_and(|d| d.contains("apiKey")));

    // POST /monitor/count-by-group exists with MonitorGroupBySchema and CountByGroupAnswer ({groups, hasMore}).
    let monitor_cbg = &paths["/monitor/count-by-group"]["post"];
    assert_eq!(monitor_cbg["operationId"], "countByGroupMonitor");
    assert_eq!(monitor_cbg["summary"], "Count Monitor by group");
    assert_eq!(
        monitor_cbg["requestBody"]["content"]["application/json"]["schema"]["properties"]
            ["groupBy"]["$ref"],
        "#/components/schemas/MonitorGroupBySchema"
    );
    assert_eq!(
        monitor_cbg["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CountByGroupAnswer"
    );
    assert!(schemas["CountByGroupAnswer"]["properties"]["groups"].is_object());
    assert!(schemas["CountByGroupAnswer"]["properties"]["hasMore"].is_object());
    // Refused tables (e.g. Alert, ApiKey) do NOT emit count-by-group.
    assert!(paths.get("/alert/count-by-group").is_none());
    assert!(schemas.get("AlertGroupBySchema").is_none());

    // CustomRole DELETE documents delete choices in miscDataProps.
    let role_del = &paths["/custom-role/{id}"]["delete"];
    assert_eq!(role_del["summary"], "Delete Custom Role");
    let role_choices = &role_del["requestBody"]["content"]["application/json"]["schema"]
        ["properties"]["miscDataProps"]["properties"];
    assert_eq!(
        role_choices["workflowsRunAs"]["enum"],
        json!(["Default", "CustomRole"])
    );
    assert_eq!(
        role_choices["workflowsRunAsCustomRoleId"]["x-oneuptime-required-with"],
        json!({ "key": "workflowsRunAs", "value": "CustomRole" })
    );

    // Telemetry (ClickHouse) models emit Query/Select/Sort/GroupBy schemas and full request bodies.
    let log_list = &paths["/logs/get-list"]["post"];
    assert_eq!(log_list["summary"], "List Log");
    let log_req = &log_list["requestBody"]["content"]["application/json"]["schema"]["properties"];
    assert_eq!(
        log_req["query"]["$ref"],
        "#/components/schemas/LogItemV3QuerySchema"
    );
    assert_eq!(
        log_req["select"]["$ref"],
        "#/components/schemas/LogItemV3SelectSchema"
    );
    assert_eq!(
        log_req["sort"]["$ref"],
        "#/components/schemas/LogItemV3SortSchema"
    );
    assert_eq!(
        log_req["groupBy"]["$ref"],
        "#/components/schemas/LogItemV3GroupBySchema"
    );
    assert_eq!(log_req["limit"]["$ref"], "#/components/schemas/ListLimit");
    assert_eq!(schemas["ListLimit"]["default"], json!(10));
    assert_eq!(schemas["ListLimit"]["maximum"], json!(10_000));

    // Every operation across the entire spec has non-empty summary and description.
    for (path_key, path_item) in paths {
        let ops = path_item.as_object().ok_or("path_item object")?;
        for (method, op) in ops {
            assert!(
                op.get("summary")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                "{method} {path_key} missing summary"
            );
            assert!(
                op.get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                "{method} {path_key} missing description"
            );
        }
    }

    // HTTP handler serves 3.0.0 by default when configured with V3_0, allows ?version=3.1,
    // and lists all valid groups on unknown ?group=.
    let app = Arc::new(OpenApiHttpState::new(
        "18.8.0",
        "https://api.acme.test",
        OpenApiVersion::V3_0,
    ))
    .into_router();

    let bad_group_resp = get(&app, "/api/openapi/spec?group=bogus", false).await?;
    assert_eq!(bad_group_resp.status(), StatusCode::BAD_REQUEST);
    let bad_body: Value =
        serde_json::from_slice(&bad_group_resp.into_body().collect().await?.to_bytes())?;
    let bad_msg = bad_body["error"].as_str().ok_or("error msg")?;
    assert!(bad_msg.contains("Unknown OpenAPI spec group: bogus"));
    assert!(bad_msg.contains("incidents"));
    assert!(bad_msg.contains("telemetry"));

    // A group given twice is two groups, as one with a comma between them is.
    let scoped = get(
        &app,
        "/api/openapi/spec?group=incidents&group=monitors",
        false,
    )
    .await?;
    assert_eq!(scoped.status(), StatusCode::OK);
    let scoped = scoped.into_body().collect().await?.to_bytes();
    let listed = get(&app, "/api/openapi/spec?group=monitors,incidents", false).await?;
    assert_eq!(scoped, listed.into_body().collect().await?.to_bytes());
    for refused in [
        "/api/openapi/spec?group=incidents&group=bogus",
        "/api/openapi/spec?version=3.0&version=2",
        "/api/openapi/spec?output-type=json&output-type=csv",
        "/api/openapi/spec?group=%ff",
    ] {
        let answer = get(&app, refused, false).await?;
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{refused}");
        let body: Value = serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
        assert!(body["error"].is_string(), "{refused}: {body}");
    }

    let v31_resp = get(&app, "/api/openapi/spec?group=incidents&version=3.1", false).await?;
    assert_eq!(v31_resp.status(), StatusCode::OK);
    let v31_doc: Value = serde_json::from_slice(&v31_resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(v31_doc["openapi"], "3.1.0");
    assert!(v31_doc.get("jsonSchemaDialect").is_some());

    Ok(())
}

/// The fixture is Node's list, less the names that OneUptime gives when nobody does (#18710), and
/// with the team and the schedule that an escalation rule pages (#20587).
#[test]
fn every_pg_create_schema_required_matches_node_model_schema(
) -> Result<(), Box<dyn std::error::Error>> {
    let golden: BTreeMap<String, Vec<String>> = serde_json::from_str(include_str!(
        "../../tests/fixtures/node_pg_create_schema_required.json"
    ))?;
    assert!(
        golden.len() >= 480,
        "expected golden fixture for all creatable PG models, got {}",
        golden.len()
    );

    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = spec.document["components"]["schemas"]
        .as_object()
        .ok_or("components.schemas object")?;

    let mut actual: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (schema_name, schema) in schemas {
        let table_name = schema_name
            .strip_suffix("CreateSchema")
            .filter(|table_name| ou_schema_ir::find_pg_table(table_name).is_some());
        if let Some(table_name) = table_name {
            let mut req: Vec<String> = schema
                .get("required")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            req.sort();
            actual.insert(table_name.to_string(), req);
        }
    }

    let mut diffs = Vec::new();
    for (table_name, expected_req) in &golden {
        match actual.get(table_name) {
            Some(got_req) if got_req == expected_req => {}
            Some(got_req) => diffs.push(format!(
                "{table_name}: expected {expected_req:?}, got {got_req:?}"
            )),
            None => diffs.push(format!("{table_name}: missing CreateSchema in Rust spec")),
        }
    }
    for table_name in actual.keys() {
        if !golden.contains_key(table_name) {
            diffs.push(format!(
                "{table_name}: unexpected CreateSchema not in Node golden"
            ));
        }
    }
    assert!(
        diffs.is_empty(),
        "OpenAPI CreateSchema.required drifted from Node's ModelSchema ({} diffs):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
    Ok(())
}

/// Verifies `#16156`:
/// 1. Every table in `PG_TABLES` and `CH_TABLES` matches `ou_schema_ir::api_resource_category`.
/// 2. Every single group in `OPENAPI_SPEC_GROUPS` (including `core`, `cloud-costs`,
///    `data-security`, `data-observability`, and `slos`) produces non-empty OpenAPI paths.
/// 3. `GET /api/openapi/spec` honors RFC 9110 `Accept-Encoding: gzip;q=0`, emits distinct
///    ETags for gzip vs identity, and honors `*`, comma-separated, and `W/` `If-None-Match`.
#[tokio::test]
async fn unified_categories_and_rfc9110_accept_encoding_and_etag() -> TestResult {
    for table in PG_TABLES {
        assert_eq!(
            category_for_table(table.table_name, false),
            api_resource_category(table.table_name),
            "PG {}",
            table.table_name
        );
    }
    for table in CH_TABLES {
        assert_eq!(
            category_for_table(table.table_name, true),
            api_resource_category(table.table_name),
            "CH {}",
            table.table_name
        );
    }

    for group in OPENAPI_SPEC_GROUPS.iter().map(|group| group.key) {
        let scoped = generate_openapi_spec(&OpenApiBuildOptions {
            groups: Some(BTreeSet::from([group.to_string()])),
            ..OpenApiBuildOptions::default()
        })?;
        let paths = scoped.document["paths"]
            .as_object()
            .ok_or("missing paths")?;
        if group != "billing" {
            assert!(
                !paths.is_empty(),
                "OpenAPI group `{group}` produced 0 paths"
            );
        }
    }

    let cloud_costs = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["cloud-costs".to_string()])),
        ..OpenApiBuildOptions::default()
    })?;
    let cc_tags: Vec<&str> = cloud_costs.document["tags"]
        .as_array()
        .ok_or("cloud-costs tags")?
        .iter()
        .filter_map(|t| t["x-oneuptime-table"].as_str())
        .collect();
    assert!(cc_tags.contains(&"CloudBudget"), "tags: {cc_tags:?}");
    assert!(cc_tags.contains(&"CloudCostV1"), "tags: {cc_tags:?}");
    assert!(
        cc_tags.contains(&"KubernetesCostAllocationV1"),
        "tags: {cc_tags:?}"
    );

    let data_sec = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["data-security".to_string()])),
        ..OpenApiBuildOptions::default()
    })?;
    let ds_tags: Vec<&str> = data_sec.document["tags"]
        .as_array()
        .ok_or("data-security tags")?
        .iter()
        .filter_map(|t| t["x-oneuptime-table"].as_str())
        .collect();
    assert!(ds_tags.contains(&"DataStore"), "tags: {ds_tags:?}");

    let data_obs = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["data-observability".to_string()])),
        ..OpenApiBuildOptions::default()
    })?;
    let do_tags: Vec<&str> = data_obs.document["tags"]
        .as_array()
        .ok_or("data-observability tags")?
        .iter()
        .filter_map(|t| t["x-oneuptime-table"].as_str())
        .collect();
    assert!(do_tags.contains(&"DataAsset"), "tags: {do_tags:?}");
    assert!(do_tags.contains(&"DataCheck"), "tags: {do_tags:?}");

    let slos = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["slos".to_string()])),
        ..OpenApiBuildOptions::default()
    })?;
    let slo_tags: Vec<&str> = slos.document["tags"]
        .as_array()
        .ok_or("slos tags")?
        .iter()
        .filter_map(|t| t["x-oneuptime-table"].as_str())
        .collect();
    assert!(
        slo_tags.contains(&"ServiceLevelObjective"),
        "tags: {slo_tags:?}"
    );
    assert!(slo_tags.contains(&"SloHistory"), "tags: {slo_tags:?}");

    let core = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["core".to_string()])),
        ..OpenApiBuildOptions::default()
    })?;
    let core_tags: Vec<&str> = core.document["tags"]
        .as_array()
        .ok_or("core tags")?
        .iter()
        .filter_map(|t| t["x-oneuptime-table"].as_str())
        .collect();
    assert!(core_tags.contains(&"Monitor"), "tags: {core_tags:?}");
    assert!(core_tags.contains(&"LogItemV3"), "tags: {core_tags:?}");

    // HTTP content-negotiation & strong ETag tests
    let app = Arc::new(OpenApiHttpState::new(
        "18.8.0",
        "https://api.acme.test",
        OpenApiVersion::V3_1,
    ))
    .into_router();

    // `Accept-Encoding: gzip;q=0` MUST return raw JSON (no Content-Encoding: gzip).
    let refused_gz = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=cloud-costs")
                .header(header::ACCEPT_ENCODING, "gzip;q=0")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(refused_gz.status(), StatusCode::OK);
    assert!(refused_gz.headers().get(header::CONTENT_ENCODING).is_none());
    let raw_etag = refused_gz.headers()[header::ETAG].to_str()?.to_string();
    let raw_body = refused_gz.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&raw_body)?;
    assert!(!parsed["paths"].as_object().ok_or("paths")?.is_empty());

    // Gzip response has a distinct ETag ending in `-gzip"`.
    let gz_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=cloud-costs")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(gz_resp.status(), StatusCode::OK);
    assert_eq!(gz_resp.headers()[header::CONTENT_ENCODING], "gzip");
    let gz_etag = gz_resp.headers()[header::ETAG].to_str()?.to_string();
    assert_ne!(raw_etag, gz_etag);
    assert!(gz_etag.ends_with("-gzip\""));

    // Weak tag, comma-separated list, and `*` all return 304 Not Modified.
    for inm in [
        format!("W/{raw_etag}"),
        format!("\"other\", W/{raw_etag}, \"another\""),
        "*".to_string(),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=cloud-costs")
                    .header(header::IF_NONE_MATCH, &inm)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::NOT_MODIFIED, "inm={inm}");
    }

    // Sending the gzip ETag on an identity request does NOT match (200 OK).
    let mismatch = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=cloud-costs")
                .header(header::IF_NONE_MATCH, &gz_etag)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(mismatch.status(), StatusCode::OK);

    // Explicit ?version=3.0 succeeds and unknown ?version=9.9 returns 400 Bad Request.
    let v30 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=cloud-costs&version=3.0")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(v30.status(), StatusCode::OK);

    let bad_ver = app
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?version=9.9")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad_ver.status(), StatusCode::BAD_REQUEST);
    let bad_body = String::from_utf8(bad_ver.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(bad_body.contains("Unsupported OpenAPI version '9.9'"));

    Ok(())
}

#[test]
fn openapi_helper_edge_cases_cover_fallbacks_and_relation_filters() -> TestResult {
    let base_table = ou_schema_ir::find_pg_table("Monitor").ok_or("Monitor table")?;
    let sample_col = base_table.columns().first().ok_or("Monitor column")?;

    let mut hidden = *sample_col;
    hidden.can_read_on_relation_query = true;
    assert!(is_read_through_a_relation(base_table, &hidden));
    hidden.hide_column_in_documentation = true;
    assert!(!is_read_through_a_relation(base_table, &hidden));

    let mut common_col = *sample_col;
    common_col.column_type = Some("Port");
    assert_eq!(
        pg_query_filter(base_table, &common_col),
        "QueryFilterCommon"
    );

    // Non-existent target table yields None for relation select & sort schemas.
    let mut schemas = BTreeMap::new();
    assert_eq!(
        ensure_relation_select_schema("NoSuchTable", &mut schemas),
        None
    );
    assert_eq!(
        ensure_relation_sort_schema("NoSuchTable", &mut schemas),
        None
    );
    Ok(())
}

#[test]
fn protected_columns_only_describe_presence_filters_and_never_sort() -> TestResult {
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let schemas = &spec.document["components"]["schemas"];

    for (model, field) in [
        ("Dashboard", "masterPassword"),
        ("DataProduct", "badgeToken"),
        ("IoTDeviceCredential", "secretKey"),
        // Masked when it is read.
        ("MonitorProbe", "lastMonitoringLog"),
        ("StatusPageSubscriber", "subscriberWebhook"),
    ] {
        let query_props = &schemas[format!("{model}QuerySchema")]["properties"];
        assert_eq!(
            query_props[field]["$ref"], "#/components/schemas/QueryFilterPresence",
            "{model}.{field} must only describe presence filters"
        );
        let sort_props = &schemas[format!("{model}SortSchema")]["properties"];
        assert!(
            sort_props.get(field).is_none(),
            "{model}.{field} must not appear in SortSchema"
        );
    }

    // Unfilterable sign-in secret columns must not appear in QuerySchema or SortSchema at all.
    assert!(
        schemas["UserTotpAuthQuerySchema"]["properties"]
            .get("twoFactorOtpUrl")
            .is_none(),
        "UserTotpAuth.twoFactorOtpUrl must not appear in QuerySchema"
    );
    assert!(
        schemas["UserTotpAuthSortSchema"]["properties"]
            .get("twoFactorOtpUrl")
            .is_none(),
        "UserTotpAuth.twoFactorOtpUrl must not appear in SortSchema"
    );
    Ok(())
}
