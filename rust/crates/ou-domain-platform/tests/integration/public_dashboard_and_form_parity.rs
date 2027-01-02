//! Legacy-parity integration tests for Public Dashboard APIs (`view-config`,
//! `overview`, `metadata`, `resource-list/slo`, `slo-history-aggregate`,
//! `master-password`, private dashboard 401) and Public Form APIs (`GET`
//! schema & sanitization + `POST /submit` validation and PostgreSQL record
//! creation), mirroring `SloPublicDashboard.spec.ts`,
//! `DashboardStoredInAnotherShape.spec.ts`, and `Forms.spec.ts`.
use crate::common;
use crate::common::{send, send_json, TestResult};
use axum::http::{Method, StatusCode};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::public_form::FORM_SUBMISSION_BODY_MESSAGE;
use ou_domain_platform::state::{
    DashboardRecord, DataSourceExecutor, DataSourceQueryRequest, DataSourceQueryResult,
    DataSourceRecord, FormRecord, InMemoryDataSourceExecutor, InMemoryOAuthProvider,
    PlatformConfig, PlatformDomainState, PlatformStore, SliType, SloMultiMonitorMode, SloRecord,
    SloStatus, SloWindowType, StatusPageRecord,
};
use ou_domain_platform::status_pages_forms::{FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

const ALLOWED_PUBLIC_SLO_FIELDS: &[&str] = &[
    "_id",
    "name",
    "targetPercentage",
    "currentSliPercentage",
    "errorBudgetRemainingPercentage",
    "errorBudgetRemainingSeconds",
    "currentBurnRate",
    "sloStatus",
    "sliType",
    "errorBudgetRemainingEvents",
    "serviceHours",
    "serviceHoursTimezone",
];

fn make_slo(project_id: &str, id: &str, name: &str, target: f64) -> SloRecord {
    SloRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: name.to_string(),
        sli_type: SliType::MonitorUptime,
        target_percentage: target,
        window_type: SloWindowType::Rolling,
        window_days: Some(30),
        timezone: None,
        multi_monitor_mode: SloMultiMonitorMode::AnyDown,
        monitor_ids: Vec::new(),
        monitor_names: BTreeMap::new(),
        downtime_status_ids: Vec::new(),
        monitor_timelines: Vec::new(),
        event_buckets: Vec::new(),
        metric_query_config: None,
        status: SloStatus::Healthy,
        at_risk_threshold_percentage: 20.0,
        active_policy_tier_id: None,
        active_policy_tier_name: None,
        deployments_allowed: true,
        deployments_frozen_at: None,
    }
}

#[tokio::test]
async fn public_dashboard_slo_parity_in_memory() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let slo_a_id = Uuid::new_v4().to_string();
    let slo_b_id = Uuid::new_v4().to_string();
    let tile_comp_id = Uuid::new_v4().to_string();
    let chart_comp_id = Uuid::new_v4().to_string();
    let text_comp_id = Uuid::new_v4().to_string();
    let pub_dash_id = Uuid::new_v4().to_string();
    let priv_dash_id = Uuid::new_v4().to_string();
    let locked_dash_id = Uuid::new_v4().to_string();
    let logo_id = Uuid::new_v4().to_string();
    let dark_logo_id = Uuid::new_v4().to_string();

    store.seed_slo(make_slo(&project_id, &slo_a_id, "Checkout API 99.9%", 99.9));
    store.seed_slo(make_slo(
        &project_id,
        &slo_b_id,
        "Private Billing SLO",
        99.95,
    ));

    let view_config = json!({
        "_type": "DashboardViewConfig",
        "components": [
            {
                "componentId": tile_comp_id,
                "componentType": "Slo",
                "topInDashboardUnits": 0,
                "leftInDashboardUnits": 0,
                "widthInDashboardUnits": 6,
                "heightInDashboardUnits": 4,
                "arguments": {
                    "serviceLevelObjectiveId": slo_a_id,
                    "sloMetric": "Sli",
                    "displayType": "Tile",
                    "widgetTitle": "Checkout SLI Tile",
                    "unexpectedSecretArg": "NEVER_SERVED"
                }
            },
            {
                "componentId": chart_comp_id,
                "componentType": "Slo",
                "topInDashboardUnits": 0,
                "leftInDashboardUnits": 6,
                "widthInDashboardUnits": 6,
                "heightInDashboardUnits": 4,
                "arguments": {
                    "serviceLevelObjectiveId": slo_a_id,
                    "sloMetric": "ErrorBudgetRemaining",
                    "displayType": "Chart",
                    "widgetTitle": "Checkout Budget Chart"
                }
            },
            {
                "componentId": text_comp_id,
                "componentType": "Text",
                "topInDashboardUnits": 4,
                "leftInDashboardUnits": 0,
                "widthInDashboardUnits": 12,
                "heightInDashboardUnits": 2,
                "arguments": {
                    "text": "Status banner"
                }
            }
        ],
        "heightInDashboardUnits": 24
    });

    store.seed_dashboard(DashboardRecord {
        id: pub_dash_id.clone(),
        project_id: project_id.clone(),
        name: "Reliability Board".to_string(),
        description: "Public SLO overview".to_string(),
        page_title: "Reliability Status".to_string(),
        page_description: "Live service level objectives".to_string(),
        theme: Some("Dark".to_string()),
        is_public: true,
        logo_file_id: Some(logo_id.clone()),
        dark_theme_logo_file_id: Some(dark_logo_id.clone()),
        view_config: view_config.clone(),
        ..DashboardRecord::default()
    });

    store.seed_dashboard(DashboardRecord {
        id: priv_dash_id.clone(),
        project_id: project_id.clone(),
        name: "Private SLO Board".to_string(),
        is_public: false,
        view_config: view_config.clone(),
        ..DashboardRecord::default()
    });

    store.seed_dashboard(DashboardRecord {
        id: locked_dash_id.clone(),
        project_id: project_id.clone(),
        name: "Protected Board".to_string(),
        description: "Secret board details".to_string(),
        page_title: "Protected Title".to_string(),
        page_description: "Secret page desc".to_string(),
        is_public: true,
        enable_master_password: true,
        master_password: Some(common::hashed("board-secret")),
        view_config,
        ..DashboardRecord::default()
    });

    let router = common::router(Arc::clone(&state));

    // 1. Both GET and POST /view-config return legacy shape & strip unknown args.
    for method in [Method::GET, Method::POST] {
        let vc = send(
            &router,
            method.clone(),
            &format!("/api/dashboard/view-config/{pub_dash_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(vc.status, StatusCode::OK);
        let body = vc.json()?;
        assert_eq!(body["_id"], pub_dash_id);
        assert_eq!(body["name"], "Reliability Board");
        assert_eq!(body["description"], "Public SLO overview");
        assert_eq!(body["pageTitle"], "Reliability Status");
        assert_eq!(body["pageDescription"], "Live service level objectives");
        assert_eq!(body["logoFileId"], logo_id);
        assert_eq!(body["darkThemeLogoFileId"], dark_logo_id);
        let body_text = serde_json::to_string(&body)?;
        assert!(!body_text.contains("NEVER_SERVED"));
        let comps = body["dashboardViewConfig"]["components"]
            .as_array()
            .ok_or("expected components array")?;
        assert_eq!(comps.len(), 3);
        assert_eq!(comps[0]["componentId"], tile_comp_id);
        assert_eq!(comps[0]["arguments"]["widgetTitle"], "Checkout SLI Tile");
    }

    // 2. /resource-list/:id/slo returns strictly the 10 allowed columns & ignores forged query/select.
    let list_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/resource-list/{pub_dash_id}/slo"),
        &[],
        &json!({
            "componentId": tile_comp_id,
            "query": { "_id": slo_b_id },
            "select": { "projectId": true, "description": true, "monitorIds": true }
        }),
    )
    .await?;
    assert_eq!(list_ok.status, StatusCode::OK);
    let list_json = list_ok.json()?;
    assert_eq!(list_json["count"], 1);
    let rows = list_json["data"].as_array().ok_or("expected data array")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["_id"], slo_a_id);
    assert_eq!(rows[0]["name"], "Checkout API 99.9%");
    assert_eq!(rows[0]["targetPercentage"], 99.9);
    let row_obj = rows[0].as_object().ok_or("expected object row")?;
    let allowed: BTreeSet<&str> = ALLOWED_PUBLIC_SLO_FIELDS.iter().copied().collect();
    for key in row_obj.keys() {
        assert!(
            allowed.contains(key.as_str()),
            "unexpected leaked SLO field: {key}"
        );
    }

    // Missing componentId (2 SLO widgets exist), random UUID, and non-SLO Text widget -> 400.
    for payload in [
        json!({}),
        json!({ "componentId": Uuid::new_v4().to_string() }),
        json!({ "componentId": text_comp_id }),
    ] {
        let bad = send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/resource-list/{pub_dash_id}/slo"),
            &[],
            &payload,
        )
        .await?;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{payload}");
    }

    // 3. /slo-history-aggregate: Chart -> 200 `{ data: [] }`, Tile -> 400, missing/unknown -> 400.
    let valid_agg = json!({
        "startTimestamp": { "_type": "DateTime", "value": "2026-03-01T00:00:00.000Z" },
        "endTimestamp": { "_type": "DateTime", "value": "2026-03-02T00:00:00.000Z" },
        "query": { "sloId": slo_b_id }
    });
    let hist_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/slo-history-aggregate/{pub_dash_id}"),
        &[],
        &json!({ "componentId": chart_comp_id, "aggregateBy": valid_agg }),
    )
    .await?;
    assert_eq!(hist_ok.status, StatusCode::OK);
    assert!(hist_ok.json()?["data"].is_array());

    let hist_tile = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/slo-history-aggregate/{pub_dash_id}"),
        &[],
        &json!({ "componentId": tile_comp_id, "aggregateBy": valid_agg }),
    )
    .await?;
    assert_eq!(hist_tile.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        hist_tile.json()?["message"],
        "This dashboard widget does not chart SLO history."
    );

    for bad_payload in [
        json!({ "componentId": chart_comp_id }),
        json!({ "componentId": text_comp_id, "aggregateBy": valid_agg }),
        json!({ "componentId": Uuid::new_v4().to_string(), "aggregateBy": valid_agg }),
        json!({ "aggregateBy": valid_agg }),
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/slo-history-aggregate/{pub_dash_id}"),
            &[],
            &bad_payload,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{bad_payload}");
    }

    // 4. /overview returns strict 5-key component summaries & metricsUsed.
    let ov = send(
        &router,
        Method::GET,
        &format!("/api/dashboard/overview/{pub_dash_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(ov.status, StatusCode::OK);
    let ov_json = ov.json()?;
    assert_eq!(ov_json["_id"], pub_dash_id);
    assert_eq!(ov_json["pageTitle"], "Reliability Status");
    assert_eq!(ov_json["metricsUsed"], json!([]));
    let summaries = ov_json["components"]
        .as_array()
        .ok_or("expected overview components")?;
    assert_eq!(summaries.len(), 3);
    let expected_keys: Vec<&str> = vec![
        "componentType",
        "description",
        "metricNames",
        "text",
        "title",
    ];
    for summary in summaries {
        let mut keys: Vec<&str> = summary
            .as_object()
            .ok_or("summary object")?
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, expected_keys);
    }
    assert_eq!(summaries[0]["componentType"], "Slo");
    assert_eq!(summaries[0]["title"], "Checkout SLI Tile");
    assert_eq!(summaries[0]["description"], Value::Null);
    assert_eq!(summaries[0]["text"], Value::Null);
    assert_eq!(summaries[0]["metricNames"], json!([]));
    assert_eq!(summaries[2]["componentType"], "Text");
    assert_eq!(summaries[2]["text"], "Status banner");

    // 5. A dashboard that is not shared and one that does not exist are refused in the same
    //    words, so trying links tells nobody which dashboards exist.
    for (method, uri, body) in [
        (
            Method::POST,
            format!("/api/dashboard/resource-list/{priv_dash_id}/slo"),
            Some(json!({ "componentId": tile_comp_id })),
        ),
        (
            Method::POST,
            format!("/api/dashboard/slo-history-aggregate/{priv_dash_id}"),
            Some(json!({ "componentId": chart_comp_id, "aggregateBy": valid_agg })),
        ),
        (
            Method::GET,
            format!("/api/dashboard/view-config/{priv_dash_id}"),
            None,
        ),
        (
            Method::GET,
            format!("/api/dashboard/overview/{priv_dash_id}"),
            None,
        ),
    ] {
        let resp = match body {
            Some(ref b) => send_json(&router, method, &uri, &[], b).await?,
            None => send(&router, method, &uri, &[], None).await?,
        };
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{uri}");
    }

    let missing_id = Uuid::new_v4();
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/dashboard/view-config/{missing_id}"),
            &[],
            None
        )
        .await?
        .json()?["message"],
        "This dashboard is not available."
    );

    // 6. Master password enforcement + unlock cookie lifecycle.
    let locked_meta = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/metadata/{locked_dash_id}"),
        &[],
        &json!({ "images": "routes" }),
    )
    .await?;
    assert_eq!(locked_meta.status, StatusCode::OK);
    let lm_json = locked_meta.json()?;
    assert_eq!(lm_json["isPublicDashboard"], true);
    assert_eq!(lm_json["enableMasterPassword"], true);
    assert_eq!(lm_json["description"], "");
    assert_eq!(lm_json["pageDescription"], "");

    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/dashboard/view-config/{locked_dash_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );

    let unlock = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/master-password/{locked_dash_id}"),
        &[],
        &json!({ "password": "board-secret" }),
    )
    .await?;
    assert_eq!(unlock.status, StatusCode::OK);
    let set_cookie = unlock
        .header("set-cookie")
        .ok_or("expected dashboard unlock cookie")?;
    let cookie_pair = set_cookie.split(';').next().ok_or("cookie pair")?;

    let unlocked_vc = send(
        &router,
        Method::POST,
        &format!("/api/dashboard/view-config/{locked_dash_id}"),
        &[("cookie", cookie_pair)],
        None,
    )
    .await?;
    assert_eq!(unlocked_vc.status, StatusCode::OK);

    let unlocked_meta = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/metadata/{locked_dash_id}"),
        &[("cookie", cookie_pair)],
        &json!({ "images": "routes" }),
    )
    .await?;
    assert_eq!(unlocked_meta.status, StatusCode::OK);
    assert_eq!(unlocked_meta.json()?["description"], "Secret board details");

    Ok(())
}

/// A dashboard's images are named by their files, whatever the request asks, and none is read for
/// the answer: each has a route of its own, and the browser keeps what that sends (#12684).
#[tokio::test]
async fn a_dashboards_images_are_named_and_never_sent_along() -> TestResult {
    const IMAGES: [&str; 3] = ["favicon", "logo", "dark-theme-logo"];
    let store = Arc::new(common::ScriptedStore::default());
    let router = common::router(common::state_over(store.clone()));
    let [open, locked, private] = [(); 3].map(|()| Uuid::new_v4().to_string());
    let dashboard = |id: &str| DashboardRecord {
        id: id.to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Reliability".to_string(),
        is_public: true,
        favicon_file_id: Some("file of the favicon".to_string()),
        logo_file_id: Some("file of the logo".to_string()),
        dark_theme_logo_file_id: Some("file of the dark logo".to_string()),
        assets: IMAGES
            .map(|name| (name.to_string(), format!("bytes of {name}").into_bytes()))
            .into(),
        ..DashboardRecord::default()
    };
    store.inner.seed_dashboard(dashboard(&open));
    store.inner.seed_dashboard(DashboardRecord {
        enable_master_password: true,
        master_password: Some(common::hashed("board-secret")),
        ..dashboard(&locked)
    });
    store.inner.seed_dashboard(DashboardRecord {
        is_public: false,
        ..dashboard(&private)
    });

    // No image can be read here, so an answer that reads one fails.
    store.fail("image_of");
    let answers = [
        (
            "metadata",
            &open,
            StatusCode::OK,
            json!({ "faviconFileId": "file of the favicon", "logoFileId": "file of the logo" }),
        ),
        (
            "view-config",
            &open,
            StatusCode::OK,
            json!({
                "logoFileId": "file of the logo",
                "darkThemeLogoFileId": "file of the dark logo",
            }),
        ),
        // The password prompt shows the favicon, and nothing else of the dashboard.
        (
            "metadata",
            &locked,
            StatusCode::OK,
            json!({ "faviconFileId": "file of the favicon", "logoFileId": null }),
        ),
        ("view-config", &locked, StatusCode::UNAUTHORIZED, json!({})),
        ("metadata", &private, StatusCode::NOT_FOUND, json!({})),
        ("view-config", &private, StatusCode::UNAUTHORIZED, json!({})),
    ];
    for asked in ["", "{}", r#"{"images":"routes"}"#, r#"{"images":"bytes"}"#] {
        for (route, id, status, images) in &answers {
            let uri = format!("/api/dashboard/{route}/{id}");
            let answer = send(&router, Method::POST, &uri, &[], Some(asked.into())).await?;
            assert_eq!(answer.status, *status, "{route} asked {asked}");
            let mut of_files = answer.json()?;
            if let Some(answer) = of_files.as_object_mut() {
                answer.retain(|name, _| name.contains("File"));
            }
            assert_eq!(of_files, *images, "{route} asked {asked}");
        }
    }

    store.heal();
    for name in IMAGES {
        let uri = format!("/api/dashboard/{name}/{open}");
        let image = send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(image.status, StatusCode::OK, "{name}");
        assert_eq!(image.body, format!("bytes of {name}").as_bytes(), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn public_dashboard_stored_in_another_shape_strips_external_data_source_and_unknown_args(
) -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let dash_id = Uuid::new_v4().to_string();
    let ext_ds_id = Uuid::new_v4().to_string();
    let sql_secret = "SQL_SECRET_MARKER_948271";
    let text_body = "Board stored in another shape — text visible.";

    let envelope_config = json!({
        "_type": "DashboardViewConfig",
        "value": {
            "components": [
                {
                    "_type": "DashboardComponent",
                    "value": {
                        "componentType": "Text",
                        "arguments": { "text": text_body }
                    }
                },
                {
                    "_type": "DashboardComponent",
                    "value": {
                        "componentType": "DataSourceChart",
                        "arguments": {
                            "chartTitle": "External Secret SQL",
                            "queries": [
                                {
                                    "dataSourceId": ext_ds_id,
                                    "query": format!("SELECT * FROM private_ledger -- {sql_secret}")
                                }
                            ]
                        }
                    }
                },
                {
                    "componentType": "HostMetricChart",
                    "arguments": {
                        "metricName": "host.cpu.secret",
                        "secretHint": "DO_NOT_LEAK_UNKNOWN_ARGS"
                    }
                },
                {
                    "componentType": "DataSourceValue",
                    "arguments": {
                        "title": "Internal PromQL Value",
                        "query": {
                            "dataSourceId": "oneuptime-metrics",
                            "query": "sum(secret_internal_counter{job=\"payments\"})",
                            "legend": "Errors"
                        }
                    }
                },
                {
                    "componentType": "LogChart",
                    "arguments": { "title": "Errors", "bodyContains": "WHAT_THE_TEAM_SEARCHES_FOR" }
                },
                "junk-non-widget-string"
            ],
            "versionHistory": [{
                "config": {
                    "components": [{
                        "componentType": "Text",
                        "arguments": { "text": "TEXT_OF_AN_EARLIER_VERSION" }
                    }]
                }
            }],
            "variables": [
                {
                    "id": "v-1",
                    "name": "env",
                    "type": "Query",
                    "query": "SELECT secret FROM clickhouse_table",
                    "customListValues": "prod,staging"
                }
            ]
        }
    });

    store.seed_dashboard(DashboardRecord {
        id: dash_id.clone(),
        project_id,
        name: "Another Shape Board".to_string(),
        description: "Envelope board".to_string(),
        is_public: true,
        view_config: envelope_config,
        ..DashboardRecord::default()
    });

    let router = common::router(Arc::clone(&state));

    // /metadata returns isPublicDashboard: true so PublicDashboard/src/App.tsx mounts the viewer.
    let meta = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/metadata/{dash_id}"),
        &[],
        &json!({ "images": "routes" }),
    )
    .await?;
    assert_eq!(meta.status, StatusCode::OK);
    let meta_json = meta.json()?;
    assert_eq!(meta_json["isPublicDashboard"], true);
    assert_eq!(meta_json["theme"], "Light");

    // /view-config strips external DataSourceChart, PromQL query text, unknown widget args, and variable query.
    let vc = send(
        &router,
        Method::POST,
        &format!("/api/dashboard/view-config/{dash_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(vc.status, StatusCode::OK);
    let body = vc.json()?;
    let serialized = serde_json::to_string(&body)?;
    assert!(!serialized.contains(sql_secret));
    assert!(!serialized.contains("DataSourceChart"));
    assert!(!serialized.contains("DO_NOT_LEAK_UNKNOWN_ARGS"));
    assert!(!serialized.contains("host.cpu.secret"));
    assert!(!serialized.contains("secret_internal_counter"));
    assert!(!serialized.contains("clickhouse_table"));
    assert!(!serialized.contains("WHAT_THE_TEAM_SEARCHES_FOR"));
    assert!(!serialized.contains("TEXT_OF_AN_EARLIER_VERSION"));
    assert!(!serialized.contains("versionHistory"));

    let comps = body["dashboardViewConfig"]["components"]
        .as_array()
        .ok_or("expected components array")?;
    assert_eq!(comps.len(), 4);

    let text_widget = comps
        .iter()
        .find(|c| c["componentType"] == "Text")
        .ok_or("expected Text widget")?;
    assert_eq!(text_widget["arguments"]["text"], text_body);

    let unknown_widget = comps
        .iter()
        .find(|c| c["componentType"] == "HostMetricChart")
        .ok_or("expected HostMetricChart fallback widget")?;
    assert!(unknown_widget.get("arguments").is_none());

    let prom_widget = comps
        .iter()
        .find(|c| c["componentType"] == "DataSourceValue")
        .ok_or("expected project-metrics DataSourceValue widget")?;
    assert_eq!(
        prom_widget["arguments"]["query"]["dataSourceId"],
        "oneuptime-metrics"
    );
    assert!(prom_widget["arguments"]["query"].get("query").is_none());

    // /overview names the widgets, and says no more of them.
    let overview = send(
        &router,
        Method::GET,
        &format!("/api/dashboard/overview/{dash_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(overview.status, StatusCode::OK);
    let overview = overview.text()?;
    assert!(overview.contains(text_body), "{overview}");
    for withheld in [
        sql_secret,
        "DO_NOT_LEAK_UNKNOWN_ARGS",
        "secret_internal_counter",
        "clickhouse_table",
        "WHAT_THE_TEAM_SEARCHES_FOR",
        "TEXT_OF_AN_EARLIER_VERSION",
    ] {
        assert!(!overview.contains(withheld), "{withheld}: {overview}");
    }

    Ok(())
}

#[tokio::test]
async fn public_dashboard_slo_and_stored_shape_on_live_postgres() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_incident_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    let hooked_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(hooked_service),
    );
    let router = common::router(Arc::clone(&state));

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    for (pid, name) in [(project_id, "Acme"), (other_project_id, "Other")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(name)
        .bind(format!("p-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }

    let own_logo_id = Uuid::new_v4();
    let foreign_dark_logo_id = Uuid::new_v4();
    for (fid, pid) in [
        (own_logo_id, project_id),
        (foreign_dark_logo_id, other_project_id),
    ] {
        sqlx::query(
            r#"INSERT INTO "File" (
                   "_id", "projectId", "file", "name", "fileType", "slug",
                   "isPublic", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, 'logo.png', 'image/png', $4, false, 1, 'System', NOW(), NOW())"#,
        )
        .bind(fid)
        .bind(pid)
        .bind(b"PNG".as_slice())
        .bind(format!("f-{}", fid.simple()))
        .execute(&pool)
        .await?;
    }

    let slo_a_id = Uuid::new_v4();
    let slo_b_id = Uuid::new_v4();
    for (sid, name, target, current_sli) in [
        (slo_a_id, "Checkout API SLO", 99.9_f64, 99.95_f64),
        (slo_b_id, "Hidden Billing SLO", 99.99_f64, 98.0_f64),
    ] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" (
                   "_id", "projectId", "name", "description", "slug", "sliType",
                   "targetPercentage", "currentSliPercentage",
                   "errorBudgetRemainingPercentage", "errorBudgetRemainingSeconds",
                   "currentBurnRate", "sloStatus", "windowType", "windowDays",
                   "multiMonitorMode", "atRiskThresholdPercentage", "deploymentsAllowed",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, 'Internal SLO description', $4, 'Monitor Uptime',
                   $5::float8::numeric, $6::float8::numeric, 85.5, 2200, 0.4, 'Healthy', 'Rolling', 30,
                   'Any Monitor Down', 20, true, 1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("slo-{}", sid.simple()))
        .bind(target)
        .bind(current_sli)
        .execute(&pool)
        .await?;
    }

    let tile_id = Uuid::new_v4();
    let chart_id = Uuid::new_v4();
    let dash_id = Uuid::new_v4();
    let priv_dash_id = Uuid::new_v4();
    let view_config = json!({
        "_type": "DashboardViewConfig",
        "value": {
            "components": [
                {
                    "componentId": tile_id.to_string(),
                    "componentType": "Slo",
                    "arguments": {
                        "serviceLevelObjectiveId": slo_a_id.to_string(),
                        "sloMetric": "Sli",
                        "displayType": "Tile",
                        "widgetTitle": "Checkout Tile"
                    }
                },
                {
                    "componentId": chart_id.to_string(),
                    "componentType": "Slo",
                    "arguments": {
                        "serviceLevelObjectiveId": slo_a_id.to_string(),
                        "sloMetric": "Sli",
                        "displayType": "Chart",
                        "widgetTitle": "Checkout Chart"
                    }
                },
                {
                    "componentType": "DataSourceChart",
                    "arguments": {
                        "queries": [{ "dataSourceId": Uuid::new_v4().to_string(), "query": "SELECT PG_SQL_SECRET" }]
                    }
                }
            ]
        }
    });

    for (did, is_pub) in [(dash_id, true), (priv_dash_id, false)] {
        sqlx::query(
            r#"INSERT INTO "Dashboard" (
                   "_id", "projectId", "name", "slug", "description",
                   "pageTitle", "pageDescription", "theme",
                   "logoFileId", "darkThemeLogoFileId",
                   "dashboardViewConfig", "isPublicDashboard", "isArchived",
                   "enableMasterPassword", "requireSignIn",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, 'Live SLO Board', $3, 'Board desc',
                   'Live Page Title', 'Live Page Desc', 'Dark',
                   $4, $5, $6, $7, false, false, false,
                   1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(did)
        .bind(project_id)
        .bind(format!("d-{}", did.simple()))
        .bind(own_logo_id)
        .bind(foreign_dark_logo_id)
        .bind(&view_config)
        .bind(is_pub)
        .execute(&pool)
        .await?;
    }

    // /view-config: keeps own logoFileId, drops foreign darkThemeLogoFileId, strips PG_SQL_SECRET.
    let vc = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/view-config/{dash_id}"),
        &[],
        &json!({ "images": "routes" }),
    )
    .await?;
    assert_eq!(vc.status, StatusCode::OK);
    let vc_json = vc.json()?;
    assert_eq!(vc_json["pageTitle"], "Live Page Title");
    assert_eq!(vc_json["pageDescription"], "Live Page Desc");
    assert_eq!(vc_json["logoFileId"], own_logo_id.to_string());
    assert_eq!(vc_json["darkThemeLogoFileId"], Value::Null);
    assert!(!serde_json::to_string(&vc_json)?.contains("PG_SQL_SECRET"));

    // /resource-list/slo returns live PG evaluated numbers with strictly the 10 allowed keys.
    let rl = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/resource-list/{dash_id}/slo"),
        &[],
        &json!({ "componentId": tile_id.to_string(), "query": { "_id": slo_b_id.to_string() } }),
    )
    .await?;
    assert_eq!(rl.status, StatusCode::OK);
    let rl_json = rl.json()?;
    let row = &rl_json["data"][0];
    assert_eq!(row["_id"], slo_a_id.to_string());
    assert_eq!(row["name"], "Checkout API SLO");
    assert_eq!(row["targetPercentage"], 99.9);
    assert_eq!(row["currentSliPercentage"], 99.95);
    assert_eq!(row["errorBudgetRemainingPercentage"], 85.5);
    assert_eq!(row["errorBudgetRemainingSeconds"], 2200);
    assert_eq!(row["currentBurnRate"], 0.4);
    assert_eq!(row["sloStatus"], "Healthy");
    assert_eq!(row["sliType"], "Monitor Uptime");
    assert!(row.get("projectId").is_none());
    assert!(row.get("description").is_none());

    // Private dashboard returns 401 for anonymous /resource-list/slo and /slo-history-aggregate.
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/resource-list/{priv_dash_id}/slo"),
            &[],
            &json!({ "componentId": tile_id.to_string() }),
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/slo-history-aggregate/{priv_dash_id}"),
            &[],
            &json!({
                "componentId": chart_id.to_string(),
                "aggregateBy": {
                    "startTimestamp": "2026-03-01T00:00:00Z",
                    "endTimestamp": "2026-03-02T00:00:00Z"
                }
            }),
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );

    pool.close().await;
    drop(db);
    Ok(())
}

#[tokio::test]
async fn public_form_get_and_submit_parity_in_memory() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let share_key = Uuid::new_v4().to_string();
    let tpl_id = Uuid::new_v4().to_string();

    store.seed_form(FormRecord {
        id: form_id.clone(),
        project_id: project_id.clone(),
        share_key: share_key.clone(),
        title: "Customer Issue Intake".to_string(),
        description: "Our on-call team reads every submission.".to_string(),
        fields: vec![
            json!({
                "id": "title",
                "source": "TargetField",
                "targetField": "title",
                "label": "Summary",
                "helpText": "Short summary of the problem.",
                "isRequired": true
            }),
            json!({
                "id": "region",
                "source": "Question",
                "type": "Dropdown",
                "label": "Region",
                "isRequired": false,
                "dropdownOptions": r##"[{"label":"US-East","color":"#2563EB"},{"label":"EU-West","color":"#10B981"}]"##
            }),
            json!({
                "id": "office",
                "source": "Question",
                "type": "Text",
                "label": "Office",
                "isRequired": false
            }),
            json!({
                "id": "hidden_note",
                "source": "Question",
                "type": "Text",
                "label": "Hidden Category",
                "isHidden": true,
                "isRequired": false
            }),
            json!({
                "id": "email",
                "source": "Submitter",
                "submitterField": "Email",
                "label": "Your email",
                "isRequired": true
            }),
        ],
        target_type: "Incident".to_string(),
        target_settings: Some(json!({ "defaultTitle": "Fallback Title" })),
        templates: Some(json!([
            {
                "id": tpl_id,
                "name": "Outage Template",
                "isDefault": true,
                "fieldSettings": { "office": "Required" },
                "answers": {
                    "region": "US-East",
                    "hidden_note": "SECRET_HIDDEN_PREFILL"
                }
            }
        ])),
        success_message: Some("Thanks for telling us. **We are on it.**".to_string()),
        enable_follow_ups: true,
        logo_alt_text: Some("Acme Logo".to_string()),
        branding_logo: Some(("image/png".to_string(), b"\x89PNG\r\n\x1a\nfake".to_vec())),
        ..FormRecord::default()
    });

    let router = common::router(Arc::clone(&state));
    let hdrs = [
        ("origin", "https://oneuptime.com"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];

    // 1. GET /api/form/public/{shareKey}: exact legacy PublicForm without internal leakage.
    let get_resp = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(get_resp.status, StatusCode::OK);
    let cache_ctrl = get_resp.header("cache-control").unwrap_or("");
    assert!(cache_ctrl.contains("no-store"));

    let pf = get_resp.json()?;
    assert_eq!(pf["name"], "Customer Issue Intake");
    assert_eq!(
        pf["description"],
        "Our on-call team reads every submission."
    );
    assert_eq!(pf["isCaptchaRequired"], false);
    assert_eq!(pf["isFollowUpOn"], true);
    assert_eq!(pf["logo"]["type"], "image/png");
    assert_eq!(pf["logoAltText"], "Acme Logo");
    assert!(pf.get("id").is_none());
    assert!(pf.get("_id").is_none());
    assert!(pf.get("projectId").is_none());
    assert!(pf.get("shareKey").is_none());
    assert!(pf.get("successMessage").is_none());

    let pf_text = serde_json::to_string(&pf)?;
    for secret in [
        form_id.as_str(),
        project_id.as_str(),
        share_key.as_str(),
        "We are on it.",
        "SECRET_HIDDEN_PREFILL",
        "Hidden Category",
    ] {
        assert!(!pf_text.contains(secret), "public form leaked {secret}");
    }

    let fields = pf["fields"].as_array().ok_or("fields array")?;
    let labels: Vec<&str> = fields.iter().filter_map(|f| f["label"].as_str()).collect();
    assert_eq!(labels, vec!["Summary", "Region", "Office", "Your email"]);
    assert_eq!(fields[1]["options"][0]["value"], "US-East");
    assert_eq!(fields[1]["options"][0]["color"], "#2563EB");

    // 2. Non-JSON Content-Type -> 400 with exact legacy message.
    let non_json = send(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &[
            ("origin", "https://oneuptime.com"),
            ("content-type", "text/plain"),
        ],
        Some(b"hello".to_vec()),
    )
    .await?;
    assert_eq!(non_json.status, StatusCode::BAD_REQUEST);
    assert_eq!(non_json.json()?["message"], FORM_SUBMISSION_BODY_MESSAGE);

    // 3. Invalid dropdown option -> 400 with exact legacy message.
    let bad_opt = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &hdrs,
        &json!({
            "data": {
                "answers": {
                    "title": "Checkout down",
                    "region": "Mars-1",
                    "email": "jane@acme.test"
                }
            }
        }),
    )
    .await?;
    assert_eq!(bad_opt.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_opt.json()?["message"],
        "Region must be one of the options the form lists."
    );

    // 4. Template makes optional Office field required -> missing Office rejected.
    let missing_tpl_req = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &hdrs,
        &json!({
            "data": {
                "templateId": tpl_id,
                "answers": {
                    "title": "Checkout down",
                    "region": "US-East",
                    "email": "jane@acme.test"
                }
            }
        }),
    )
    .await?;
    assert_eq!(missing_tpl_req.status, StatusCode::BAD_REQUEST);
    assert_eq!(missing_tpl_req.json()?["message"], "Office is required.");

    // 5. Valid submission returns `{ reference, successMessage, followUp }`.
    let ok_sub = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &hdrs,
        &json!({
            "data": {
                "templateId": tpl_id,
                "answers": {
                    "title": "Checkout down",
                    "region": "EU-West",
                    "office": "Berlin",
                    "email": "jane@acme.test"
                }
            }
        }),
    )
    .await?;
    assert_eq!(ok_sub.status, StatusCode::OK);
    let sub_json = ok_sub.json()?;
    assert_eq!(sub_json["reference"], "#1");
    assert_eq!(
        sub_json["successMessage"],
        "Thanks for telling us. **We are on it.**"
    );
    assert_eq!(sub_json["followUp"]["emailedTo"], "jane@acme.test");

    Ok(())
}

#[tokio::test]
async fn public_form_get_and_submit_full_lifecycle_on_live_postgres() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_incident_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    let hooked_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(hooked_service),
    );
    let router = common::router(Arc::clone(&state));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "incidentNumberPrefix",
               "scheduledMaintenanceNumberPrefix", "paymentProviderPlanId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, 'Acme', $2, 'INC-', 'MAINT-', 'Growth', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color", "isCreatedState", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Investigating', $3, '#EF4444', TRUE, 1, 1, 'System', NOW(), NOW())"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("st-{}", state_id.simple()))
    .execute(&pool)
    .await?;

    let sev_default_id = Uuid::new_v4();
    let sev_high_id = Uuid::new_v4();
    for (sid, name, order) in [
        (sev_default_id, "Minor", 1_i16),
        (sev_high_id, "Critical", 2_i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (
                   "_id", "projectId", "name", "slug", "color", "order",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, '#EF4444', $5, 1, 'System', NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sev-{}", sid.simple()))
        .bind(order)
        .execute(&pool)
        .await?;
    }

    let settings_label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" (
               "_id", "projectId", "name", "slug", "color",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'from-form', $3, '#2563EB', 1, 'System', NOW(), NOW())"#,
    )
    .bind(settings_label_id)
    .bind(project_id)
    .bind(format!("lbl-{}", settings_label_id.simple()))
    .execute(&pool)
    .await?;

    let impact_cf_id = Uuid::new_v4();
    let internal_cf_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" (
               "_id", "projectId", "name", "customFieldType", "dropdownOptions",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, $2, 'Customer Impact', 'Dropdown', E'Single customer\nAll customers', 1, 'System', NOW(), NOW()),
           ($3, $2, 'Internal Reference', 'Text', NULL, 1, 'System', NOW(), NOW())"#,
    )
    .bind(impact_cf_id)
    .bind(project_id)
    .bind(internal_cf_id)
    .execute(&pool)
    .await?;

    let inc_tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentTemplate" (
               "_id", "projectId", "title", "templateName", "templateDescription", "slug",
               "incidentSeverityId", "customFields",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Default Title', 'Intake Tpl', 'Desc', $3, $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(inc_tpl_id)
    .bind(project_id)
    .bind(format!("tpl-{}", inc_tpl_id.simple()))
    .bind(sev_default_id)
    .bind(json!({ "Internal Reference": "TPL-REF-999" }))
    .execute(&pool)
    .await?;

    let form_id = Uuid::new_v4();
    let share_key = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Form" (
               "_id", "projectId", "name", "description", "isEnabled", "shareKey",
               "targetType", "fields", "targetSettings", "successMessage",
               "enableFollowUps", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Report an Outage', 'Our on-call team reads every submission.', TRUE, $3,
               'Incident', $4, $5, 'Thanks for telling us. **We are on it.**',
               TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(form_id)
    .bind(project_id)
    .bind(share_key)
    .bind(json!([
        { "id": "q_title", "source": "TargetField", "targetField": "title", "label": "What is wrong?", "isRequired": true },
        { "id": "q_desc", "source": "TargetField", "targetField": "description", "label": "Tell us more", "isRequired": true },
        { "id": "q_sev", "source": "TargetField", "targetField": "incidentSeverityId", "label": "How urgent is it?", "isRequired": false },
        { "id": "q_impact", "source": "TargetCustomField", "customFieldId": impact_cf_id.to_string(), "label": "Who is affected?", "isRequired": true },
        { "id": "q_office", "source": "Question", "type": "Text", "label": "Office", "isRequired": false },
        { "id": "q_name", "source": "Submitter", "submitterField": "Name", "label": "Your name", "isRequired": true },
        { "id": "q_email", "source": "Submitter", "submitterField": "Email", "label": "Your email", "isRequired": true }
    ]))
    .bind(json!({
        "incidentSeverityId": sev_default_id.to_string(),
        "incidentTemplateId": inc_tpl_id.to_string(),
        "labelIds": [settings_label_id.to_string()]
    }))
    .execute(&pool)
    .await?;

    let hdrs = [
        ("origin", "https://oneuptime.com"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];

    // 1. Public GET resolves PG severities, custom field options, defaultValue, and leaks no internals.
    let get_resp = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(get_resp.status, StatusCode::OK);
    let pf = get_resp.json()?;
    assert_eq!(pf["isCaptchaRequired"], false);
    assert_eq!(pf["name"], "Report an Outage");
    let sev_field = &pf["fields"][2];
    assert_eq!(sev_field["defaultValue"], sev_default_id.to_string());
    assert_eq!(sev_field["options"].as_array().map(Vec::len), Some(2));
    let impact_field = &pf["fields"][3];
    assert_eq!(impact_field["type"], "Dropdown");
    assert_eq!(impact_field["options"][0]["value"], "Single customer");
    let pf_text = serde_json::to_string(&pf)?;
    for secret in [
        "Internal Reference",
        "TPL-REF-999",
        &project_id.to_string(),
        &form_id.to_string(),
        &inc_tpl_id.to_string(),
        &share_key.to_string(),
        &settings_label_id.to_string(),
        "We are on it.",
    ] {
        assert!(!pf_text.contains(secret), "leaked {secret}");
    }

    // 2. Invalid option creates zero incidents.
    let bad_sub = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &hdrs,
        &json!({
            "data": {
                "answers": {
                    "q_title": "Should not create",
                    "q_desc": "Details",
                    "q_impact": "Not an option",
                    "q_name": "Jane",
                    "q_email": "jane@acme.test"
                }
            }
        }),
    )
    .await?;
    assert_eq!(bad_sub.status, StatusCode::BAD_REQUEST);
    let inc_count_after_bad: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "Incident" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(inc_count_after_bad, 0);

    // 3. Valid submit with smuggled keys creates Incident + label + internal note + FormSubmission.
    let ok_sub = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &hdrs,
        &json!({
            "data": {
                "projectId": Uuid::new_v4().to_string(),
                "isVisibleOnStatusPage": true,
                "createdByUserId": Uuid::new_v4().to_string(),
                "answers": {
                    "q_title": "Checkout 500 errors",
                    "q_desc": "**Every** checkout fails.",
                    "q_sev": sev_high_id.to_string(),
                    "q_impact": "All customers",
                    "q_office": "Dublin",
                    "q_name": "Jane Doe",
                    "q_email": "jane@acme.test",
                    "unknownKey": "ignored"
                }
            }
        }),
    )
    .await?;
    assert_eq!(ok_sub.status, StatusCode::OK);
    let sub_json = ok_sub.json()?;
    assert_eq!(sub_json["reference"], "INC-1");
    assert_eq!(
        sub_json["successMessage"],
        "Thanks for telling us. **We are on it.**"
    );

    let inc_row = sqlx::query(
        r#"SELECT "_id", "title", "description", "incidentSeverityId",
                  "createdIncidentTemplateId", "customFields", "isVisibleOnStatusPage",
                  "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
                  "isPrivate", "createdByUserId", "incidentNumberWithPrefix"
           FROM "Incident" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let created_inc_id: Uuid = inc_row.try_get("_id")?;
    assert_eq!(
        inc_row.try_get::<String, _>("title")?,
        "Checkout 500 errors"
    );
    assert_eq!(
        inc_row.try_get::<Uuid, _>("incidentSeverityId")?,
        sev_high_id
    );
    assert_eq!(
        inc_row
            .try_get::<Option<String>, _>("createdIncidentTemplateId")?
            .as_deref(),
        Some(inc_tpl_id.to_string().as_str())
    );
    assert_eq!(
        inc_row.try_get::<Option<bool>, _>("isVisibleOnStatusPage")?,
        Some(false)
    );
    assert_eq!(
        inc_row
            .try_get::<Option<bool>, _>("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated")?,
        Some(false)
    );
    assert_eq!(
        inc_row.try_get::<Option<bool>, _>("isPrivate")?,
        Some(false)
    );
    assert_eq!(inc_row.try_get::<Option<Uuid>, _>("createdByUserId")?, None);
    let cf: Value = inc_row.try_get("customFields")?;
    assert_eq!(cf["Customer Impact"], "All customers");
    assert_eq!(cf["Internal Reference"], "TPL-REF-999");

    let label_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "IncidentLabel" WHERE "incidentId" = $1"#)
            .bind(created_inc_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(label_ids, vec![settings_label_id]);

    let note: String =
        sqlx::query_scalar(r#"SELECT "note" FROM "IncidentInternalNote" WHERE "incidentId" = $1"#)
            .bind(created_inc_id)
            .fetch_one(&pool)
            .await?;
    assert!(note.contains(
        "Submitted through the form **Report an Outage** by Jane Doe (<jane@acme.test>)."
    ));
    assert!(note.contains("**Office**"));
    assert!(note.contains("Dublin"));

    let sub_row = sqlx::query(
        r#"SELECT "incidentId", "submitterName", "submitterEmail", "answers"
           FROM "FormSubmission" WHERE "formId" = $1"#,
    )
    .bind(form_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        sub_row.try_get::<Option<Uuid>, _>("incidentId")?,
        Some(created_inc_id)
    );
    assert_eq!(
        sub_row
            .try_get::<Option<String>, _>("submitterName")?
            .as_deref(),
        Some("Jane Doe")
    );
    assert_eq!(
        sub_row
            .try_get::<Option<String>, _>("submitterEmail")?
            .as_deref(),
        Some("jane@acme.test")
    );
    let stored_answers: Value = sub_row.try_get("answers")?;
    let ans_arr = stored_answers.as_array().ok_or("answers array")?;
    assert!(ans_arr
        .iter()
        .any(|a| a["fieldId"] == "q_office" && a["displayValue"] == "Dublin"));

    // 4. ScheduledMaintenance form with template hidden answer & window validation.
    let sm_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" (
               "_id", "projectId", "name", "slug", "color", "isScheduledState", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Scheduled', $3, '#2563EB', TRUE, 1, 1, 'System', NOW(), NOW())"#,
    )
    .bind(sm_state_id)
    .bind(project_id)
    .bind(format!("smst-{}", sm_state_id.simple()))
    .execute(&pool)
    .await?;

    let sm_form_id = Uuid::new_v4();
    let sm_share_key = Uuid::new_v4();
    let sm_tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Form" (
               "_id", "projectId", "name", "isEnabled", "shareKey", "targetType",
               "fields", "templates", "enableFollowUps",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Change Window', TRUE, $3, 'ScheduledMaintenance', $4, $5, FALSE,
               1, 'System', NOW(), NOW())"#,
    )
    .bind(sm_form_id)
    .bind(project_id)
    .bind(sm_share_key)
    .bind(json!([
        { "id": "title", "source": "TargetField", "targetField": "title", "label": "Change Title", "isRequired": true },
        { "id": "starts", "source": "TargetField", "targetField": "startsAt", "label": "Starts At", "isRequired": true },
        { "id": "ends", "source": "TargetField", "targetField": "endsAt", "label": "Ends At", "isRequired": true },
        { "id": "kind", "source": "Question", "type": "Text", "label": "Kind", "isHidden": true, "isRequired": false }
    ]))
    .bind(json!([
        {
            "id": sm_tpl_id.to_string(),
            "name": "Emergency Patch",
            "answers": { "kind": "Not planned" }
        }
    ]))
    .execute(&pool)
    .await?;

    // Ends before starts -> 400.
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/form/public/{sm_share_key}/submit"),
            &hdrs,
            &json!({
                "data": {
                    "templateId": sm_tpl_id.to_string(),
                    "answers": {
                        "title": "DB Upgrade",
                        "starts": "2026-06-01T12:00:00Z",
                        "ends": "2026-06-01T10:00:00Z"
                    }
                }
            }),
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Valid window -> 200 `{ reference: "MAINT-1" }` + hidden template answer persisted.
    let sm_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{sm_share_key}/submit"),
        &hdrs,
        &json!({
            "data": {
                "templateId": sm_tpl_id.to_string(),
                "answers": {
                    "title": "DB Upgrade",
                    "starts": "2026-06-01T10:00:00Z",
                    "ends": "2026-06-01T12:00:00Z"
                }
            }
        }),
    )
    .await?;
    assert_eq!(sm_ok.status, StatusCode::OK);
    assert_eq!(sm_ok.json()?["reference"], "MAINT-1");

    let sm_answers: Value =
        sqlx::query_scalar(r#"SELECT "answers" FROM "FormSubmission" WHERE "formId" = $1"#)
            .bind(sm_form_id)
            .fetch_one(&pool)
            .await?;
    let sm_arr = sm_answers.as_array().ok_or("sm answers array")?;
    assert!(sm_arr
        .iter()
        .any(|a| a["fieldId"] == "kind" && a["displayValue"] == "Not planned"));

    pool.close().await;
    drop(db);
    Ok(())
}

#[tokio::test]
async fn status_page_master_password_enforces_ip_allowlist_and_propagates_signing_errors(
) -> TestResult {
    let page_id = Uuid::new_v4().to_string();
    let project_id = Uuid::new_v4().to_string();
    let dash_id = Uuid::new_v4().to_string();
    let password_hash = common::hashed("correct-secret");

    // 1. Disallowed client IP is refused with 403 BEFORE validating the master password.
    let (state, store) = common::platform();
    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Allowlisted Status".to_string(),
        is_public: false,
        master_password: Some(password_hash.clone()),
        ip_allowlist: vec!["10.20.30.0/24".to_string()],
        ..StatusPageRecord::default()
    });
    let router = common::router(Arc::clone(&state));

    for password in ["wrong-secret", "correct-secret"] {
        let blocked = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/master-password/{page_id}"),
            &[("x-forwarded-for", "203.0.113.50")],
            &json!({ "password": password }),
        )
        .await?;
        assert_eq!(
            blocked.status,
            StatusCode::FORBIDDEN,
            "non-allowlisted IP must receive 403 before password check ({password})"
        );
        assert!(blocked.headers.get("set-cookie").is_none());
    }

    // Allowlisted IP succeeds and receives the master-password cookie.
    let allowed = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{page_id}"),
        &[("x-forwarded-for", "10.20.30.42")],
        &json!({ "password": "correct-secret" }),
    )
    .await?;
    assert_eq!(allowed.status, StatusCode::OK);
    assert!(allowed.headers.get("set-cookie").is_some());

    // 2. Missing / empty signing key returns 500 instead of silently issuing an empty-token cookie.
    let bad_store = Arc::new(ou_domain_platform::state::InMemoryPlatformStore::new());
    bad_store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Unconfigured Signer Status".to_string(),
        is_public: false,
        master_password: Some(password_hash.clone()),
        ..StatusPageRecord::default()
    });
    bad_store.seed_dashboard(DashboardRecord {
        id: dash_id.clone(),
        project_id: project_id.clone(),
        name: "Unconfigured Signer Dashboard".to_string(),
        is_public: true,
        enable_master_password: true,
        master_password: Some(password_hash),
        ..DashboardRecord::default()
    });
    let bad_config = PlatformConfig {
        token_signing_key: String::new(),
        ..PlatformConfig::default()
    };
    let bad_state = Arc::new(PlatformDomainState::with_components(
        bad_config,
        bad_store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    let bad_router = common::router(bad_state);

    let sp_500 = send_json(
        &bad_router,
        Method::POST,
        &format!("/api/status-page/master-password/{page_id}"),
        &[],
        &json!({ "password": "correct-secret" }),
    )
    .await?;
    assert_eq!(sp_500.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(sp_500.headers.get("set-cookie").is_none());

    let dash_500 = send_json(
        &bad_router,
        Method::POST,
        &format!("/api/dashboard/master-password/{dash_id}"),
        &[],
        &json!({ "password": "correct-secret" }),
    )
    .await?;
    assert_eq!(dash_500.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(dash_500.headers.get("set-cookie").is_none());
    Ok(())
}

#[tokio::test]
async fn public_dashboard_retention_attribute_allowlist_error_propagation_and_table_shaping(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, ch_client) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3", "SloHistory"]).await?
    );

    let project_id = Uuid::new_v4();
    let dash_id = Uuid::new_v4();
    let chart_id = Uuid::new_v4();
    let table_id = Uuid::new_v4();
    let slo_chart_id = Uuid::new_v4();
    let slo_id = Uuid::new_v4();
    let now = chrono::Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'PubDash', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("pubdash-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let view_config = json!({
        "variables": [
            {
                "id": "var-env",
                "name": "env",
                "type": "TelemetryAttribute",
                "attributeKey": "deployment.env"
            },
            {
                "id": "var-region",
                "name": "region",
                "type": "TelemetryAttribute",
                "attributeKey": "cloud.region"
            }
        ],
        "components": [
            {
                "componentId": chart_id.to_string(),
                "componentType": "Chart",
                "arguments": {
                    "chartTitle": "Latency",
                    "metricQueryConfig": {
                        "metricQueryData": {
                            "filterData": {
                                "metricName": "http.latency",
                                "attributes": {
                                    "http.route": "/api/v1"
                                }
                            }
                        }
                    }
                }
            },
            {
                "componentId": table_id.to_string(),
                "componentType": "DataSourceTable",
                "arguments": {
                    "tableTitle": "Top Hosts",
                    "maxRows": 2,
                    "sort": "latency:desc",
                    "query": {
                        "dataSourceId": "oneuptime-metrics",
                        "query": "http_latency"
                    }
                }
            },
            {
                "componentId": slo_chart_id.to_string(),
                "componentType": "Slo",
                "arguments": {
                    "serviceLevelObjectiveId": slo_id.to_string(),
                    "sloMetric": "Sli",
                    "displayType": "Chart",
                    "widgetTitle": "API SLO"
                }
            }
        ]
    });

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "projectId", "name", "description", "slug", "sliType",
               "targetPercentage", "currentSliPercentage",
               "errorBudgetRemainingPercentage", "errorBudgetRemainingSeconds",
               "currentBurnRate", "sloStatus", "windowType", "windowDays",
               "multiMonitorMode", "atRiskThresholdPercentage", "deploymentsAllowed",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, 'API SLO', 'API availability SLO', $3, 'Monitor Uptime',
               99.9, 99.95, 85.5, 2200, 0.4, 'Healthy', 'Rolling', 30,
               'Any Monitor Down', 20, true, 1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .bind(format!("api-slo-{}", slo_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
               "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Public Metrics', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dash_id)
    .bind(project_id)
    .bind(format!("pub-metrics-{}", dash_id.simple()))
    .bind(&view_config)
    .execute(&pool)
    .await?;

    // Seed one active row (retentionDate in future) and one expired row (retentionDate in past).
    let ts_str = (now - chrono::Duration::minutes(5))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let keep_ret = (now + chrono::Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let expired_ret = (now - chrono::Duration::days(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MetricItemV3 \
             (projectId, name, time, metricPointType, value, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', 'http.latency', '{ts_str}', 'Gauge', 42.0, {{'deployment.env': 'prod', 'http.route': '/api/v1', 'secret.user': 'alice'}}, ['deployment.env', 'http.route', 'secret.user'], '{keep_ret}'), \
             ('{project_id}', 'http.latency', '{ts_str}', 'Gauge', 999.0, {{'deployment.env': 'expired-env', 'http.route': '/api/v1'}}, ['deployment.env', 'http.route'], '{expired_ret}')",
            ch_client.database()
        ))
        .await?;

    #[derive(Debug)]
    struct StaticTableExecutor(DataSourceQueryResult);

    #[async_trait::async_trait]
    impl DataSourceExecutor for StaticTableExecutor {
        async fn test_connection(&self, _source: &DataSourceRecord) -> Result<(), String> {
            Ok(())
        }

        async fn execute_query(
            &self,
            _req: DataSourceQueryRequest<'_>,
        ) -> Result<DataSourceQueryResult, String> {
            Ok(self.0.clone())
        }
    }

    let executor = Arc::new(StaticTableExecutor(DataSourceQueryResult {
        result_kind: "Table".to_string(),
        result: json!({
            "columns": [
                { "key": "host", "title": "host", "type": "Text" },
                { "key": "latency", "title": "latency", "type": "Number" }
            ],
            "rows": [
                { "host": "node10", "latency": 12.0 },
                { "host": "node2", "latency": 55.0 },
                { "host": "node1", "latency": 30.0 },
                { "host": "z-missing", "latency": null }
            ]
        })
        .into(),
        narrowed_service_ids: None,
        narrowed_series_labels: None,
    }));

    let config = PlatformConfig::default();
    let store =
        Arc::new(PgPlatformStore::new(pool.clone(), &config).with_clickhouse(ch_client.clone()));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        store,
        executor,
        Arc::new(InMemoryOAuthProvider),
    ));
    let router = common::router(state);

    // 1. Retention filter excludes expired rows on /attribute-values AND /metrics-aggregate.
    let attr_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/attribute-values/{dash_id}"),
        &[],
        &json!({ "attributeKey": "deployment.env", "telemetryType": "Metric" }),
    )
    .await?;
    assert_eq!(attr_resp.status, StatusCode::OK);
    assert_eq!(attr_resp.json()?["values"], json!(["prod"]));

    let start_iso = (now - chrono::Duration::hours(1)).to_rfc3339();
    let end_iso = (now + chrono::Duration::minutes(5)).to_rfc3339();
    let agg_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/metrics-aggregate/{dash_id}"),
        &[],
        &json!({
            "aggregateBy": {
                "query": {
                    "name": "http.latency",
                    "attributes": { "deployment.env": "prod", "http.route": "/api/v1" }
                },
                "aggregationType": "Max",
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(agg_ok.status, StatusCode::OK);
    let agg_data = agg_ok.json()?["data"]
        .as_array()
        .cloned()
        .ok_or("agg data array")?;
    assert_eq!(agg_data.len(), 1);
    assert_eq!(agg_data[0]["value"].as_f64(), Some(42.0));

    // 2. Unpermitted attribute filter probe is rejected with 400 BadData.
    let agg_probe = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/metrics-aggregate/{dash_id}"),
        &[],
        &json!({
            "aggregateBy": {
                "query": {
                    "name": "http.latency",
                    "attributes": { "secret.user": "alice" }
                },
                "aggregationType": "Max",
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(agg_probe.status, StatusCode::BAD_REQUEST);

    // 3. DataSourceTable applies widget sort (`latency:desc`) then `maxRows: 2`, honors viewer
    //    `widgetSort: "host:asc"` with natural ordering (`node1`, `node2` before `node10`), and
    //    pushes null values to the bottom on `latency:asc`.
    let tbl_default = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &[],
        &json!({
            "componentId": table_id.to_string(),
            "startDate": start_iso,
            "endDate": end_iso
        }),
    )
    .await?;
    assert_eq!(tbl_default.status, StatusCode::OK);
    let rows_default = tbl_default.json()?["result"]["rows"]
        .as_array()
        .cloned()
        .ok_or("table rows")?;
    assert_eq!(rows_default.len(), 2);
    assert_eq!(rows_default[0]["host"], json!("node2"));
    assert_eq!(rows_default[1]["host"], json!("node1"));

    let tbl_override = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &[],
        &json!({
            "componentId": table_id.to_string(),
            "startDate": start_iso,
            "endDate": end_iso,
            "widgetSort": "host:asc"
        }),
    )
    .await?;
    assert_eq!(tbl_override.status, StatusCode::OK);
    let rows_override = tbl_override.json()?["result"]["rows"]
        .as_array()
        .cloned()
        .ok_or("table override rows")?;
    assert_eq!(rows_override.len(), 2);
    assert_eq!(rows_override[0]["host"], json!("node1"));
    assert_eq!(rows_override[1]["host"], json!("node2"));

    let tbl_nulls_last = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &[],
        &json!({
            "componentId": table_id.to_string(),
            "startDate": start_iso,
            "endDate": end_iso,
            "widgetSort": "latency:asc"
        }),
    )
    .await?;
    assert_eq!(tbl_nulls_last.status, StatusCode::OK);
    let rows_nulls_last = tbl_nulls_last.json()?["result"]["rows"]
        .as_array()
        .cloned()
        .ok_or("table nulls-last rows")?;
    assert_eq!(rows_nulls_last.len(), 2);
    assert_eq!(rows_nulls_last[0]["host"], json!("node10"));
    assert_eq!(rows_nulls_last[1]["host"], json!("node1"));

    // 4. ClickHouse query errors propagate as 500 instead of silent empty 200 OK.
    ch_client
        .execute(&format!(
            "DROP TABLE `{}`.MetricItemV3",
            ch_client.database()
        ))
        .await?;
    ch_client
        .execute(&format!("DROP TABLE `{}`.SloHistory", ch_client.database()))
        .await?;

    // The values of `deployment.env` are kept since they were read.
    let attr_err = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/attribute-values/{dash_id}"),
        &[],
        &json!({ "attributeKey": "cloud.region", "telemetryType": "Metric" }),
    )
    .await?;
    assert_eq!(attr_err.status, StatusCode::INTERNAL_SERVER_ERROR);

    let agg_err = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/metrics-aggregate/{dash_id}"),
        &[],
        &json!({
            "aggregateBy": {
                "query": { "name": "http.latency" },
                "aggregationType": "Avg",
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(agg_err.status, StatusCode::INTERNAL_SERVER_ERROR);

    let slo_err = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/slo-history-aggregate/{dash_id}"),
        &[],
        &json!({
            "componentId": slo_chart_id.to_string(),
            "aggregateBy": {
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(slo_err.status, StatusCode::INTERNAL_SERVER_ERROR);

    pool.close().await;
    Ok(())
}
