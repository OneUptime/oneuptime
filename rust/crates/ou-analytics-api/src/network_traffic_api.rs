//! Controller Usage endpoints (`/network-traffic/usage-*`), using the actual ClickHouse
//! schema (`NetworkTrafficUsageV1`: `kind, controllerNetworkId, controllerNetworkName,
//! deviceSerial, deviceName, interfaceName, application, destination, protocol, port,
//! clientKey, clientName, clientIp, clientMac, clientManufacturer, sentOctets,
//! receivedOctets, flows, clients, lossPercent, latencyMs, windowStartAt, windowEndAt`).

use crate::caller::RequestCaller;
use crate::network_traffic::{body_of, PageRequest, Reader};
use crate::scope::TelemetryServiceFilter;
use crate::telemetry_api::{json_to_f64, json_to_u64};
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_ch::{
    escape_ilike_pattern, format_clickhouse_datetime, parse_datetime_value, ChParamType,
    ParamOptions, QuerySettings, Statement,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;

struct NetScope {
    project_id: String,
    devices: TelemetryServiceFilter,
    body: Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

async fn prepare_net_scope(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    raw_body: Value,
    table: &str,
) -> Result<NetScope, AnalyticsApiError> {
    let reader = Reader::of(state, headers, &raw_body, table).await?;
    let body = body_of(&raw_body);
    let page = PageRequest::parse_window(&body, Utc::now())?;
    Ok(NetScope {
        devices: reader.devices(&page).await?,
        project_id: reader.project_id,
        body,
        start: page.start,
        end: page.end,
    })
}

fn bucket_seconds_for_range(start: DateTime<Utc>, end: DateTime<Utc>, min_secs: u64) -> u64 {
    let span = (end - start).num_seconds().max(60) as u64;
    if span <= 3600 {
        min_secs
    } else if span <= 6 * 3600 {
        300
    } else if span <= 24 * 3600 {
        900
    } else if span <= 7 * 86_400 {
        3600
    } else {
        86_400
    }
}

fn fmt_ts(val: Option<&Value>) -> String {
    val.and_then(|v| parse_datetime_value(v).ok())
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| val.and_then(Value::as_str).unwrap_or("").to_string())
}

fn append_usage_where(stmt: &mut Statement, ns: &NetScope, filters: Option<&Map<String, Value>>) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, ns.project_id.clone());
    stmt.push_sql(" AND windowStartAt >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(ns.start));
    stmt.push_sql(" AND windowStartAt <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(ns.end));

    ns.devices.append_to_statement(stmt, "networkDeviceId");

    if let Some(f) = filters {
        if let Some(s) = f
            .get("controllerNetworkId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND controllerNetworkId = ");
            stmt.push_text_param(s, ParamOptions::plain());
        }
        if let Some(s) = f
            .get("deviceSerial")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND deviceSerial = ");
            stmt.push_text_param(s, ParamOptions::plain());
        }
        if let Some(s) = f
            .get("interfaceName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND interfaceName = ");
            stmt.push_text_param(s, ParamOptions::plain());
        }
    }
}

/// `POST /network-traffic/usage-summary`
pub async fn network_traffic_usage_summary(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let ns = prepare_net_scope(&st, &h, raw_body, "NetworkTrafficUsageV1").await?;
    let filters = ns.body.get("filters").and_then(Value::as_object);
    let bucket_secs = bucket_seconds_for_range(ns.start, ns.end, 300);
    let db = st.client.database();

    let mut kind_stmt = Statement::from_sql(
        "SELECT kind, sum(sentOctets) AS sentOctets, sum(receivedOctets) AS receivedOctets, \
         sum(flows) AS flows, max(windowEndAt) AS lastWindowAt FROM ",
    );
    kind_stmt.push_identifier(db);
    kind_stmt.push_sql(".NetworkTrafficUsageV1");
    append_usage_where(&mut kind_stmt, &ns, filters);
    kind_stmt.push_sql(" GROUP BY kind");

    let mut series_stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(windowStartAt, INTERVAL {bucket_secs} SECOND) AS bucket, \
         sum(sentOctets) AS sentOctets, sum(receivedOctets) AS receivedOctets FROM "
    ));
    series_stmt.push_identifier(db);
    series_stmt.push_sql(".NetworkTrafficUsageV1");
    append_usage_where(&mut series_stmt, &ns, filters);
    series_stmt.push_sql(" GROUP BY bucket ORDER BY bucket ASC LIMIT 2000");

    let mut health_stmt = Statement::from_sql(
        "SELECT interfaceName, avg(lossPercent) AS lossPercent, avg(latencyMs) AS latencyMs FROM ",
    );
    health_stmt.push_identifier(db);
    health_stmt.push_sql(".NetworkTrafficUsageV1");
    append_usage_where(&mut health_stmt, &ns, filters);
    health_stmt.push_sql(" AND kind = 'uplinkHealth' GROUP BY interfaceName LIMIT 50");

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (kind_rows, series_rows, health_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&kind_stmt, &qs),
        st.client.query_statement_json_values(&series_stmt, &qs),
        st.client.query_statement_json_values(&health_stmt, &qs),
    )?;

    let mut primary_kind = "uplink";
    let mut totals_sent: u64 = 0;
    let mut totals_recv: u64 = 0;
    let mut totals_flows: u64 = 0;
    let mut app_sent: u64 = 0;
    let mut app_recv: u64 = 0;
    let mut client_sent: u64 = 0;
    let mut client_recv: u64 = 0;
    let mut has_uplink = false;
    let mut has_app = false;
    let mut has_client = false;

    for o in kind_rows.iter().filter_map(Value::as_object) {
        let kind = o.get("kind").and_then(Value::as_str).unwrap_or("");
        let sent = json_to_u64(o.get("sentOctets"));
        let recv = json_to_u64(o.get("receivedOctets"));
        let flows = json_to_u64(o.get("flows"));
        match kind {
            "uplink" => {
                has_uplink = true;
                totals_sent = sent;
                totals_recv = recv;
                totals_flows = flows;
            }
            "application" => {
                has_app = true;
                app_sent = sent;
                app_recv = recv;
                if !has_uplink {
                    totals_sent = sent;
                    totals_recv = recv;
                    totals_flows = flows;
                    primary_kind = "application";
                }
            }
            "client" => {
                has_client = true;
                client_sent = sent;
                client_recv = recv;
                if !has_uplink && !has_app {
                    totals_sent = sent;
                    totals_recv = recv;
                    totals_flows = flows;
                    primary_kind = "client";
                }
            }
            _ => {}
        }
    }

    let is_available = has_uplink || has_app || has_client || !health_rows.is_empty();
    let series: Vec<Value> = series_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "time": fmt_ts(o.get("bucket")),
                "sentOctets": json_to_u64(o.get("sentOctets")),
                "receivedOctets": json_to_u64(o.get("receivedOctets")),
            })
        })
        .collect();
    let uplink_health: Vec<Value> = health_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "interfaceName": o.get("interfaceName").and_then(Value::as_str).unwrap_or(""),
                "lossPercent": json_to_f64(o.get("lossPercent")),
                "latencyMs": json_to_f64(o.get("latencyMs")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "isAvailable": is_available,
            "windowStartAt": ns.start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "windowEndAt": ns.end.to_rfc3339_opts(SecondsFormat::Millis, true),
            "bucketSeconds": bucket_secs,
            "totals": {
                "sentOctets": totals_sent,
                "receivedOctets": totals_recv,
                "flows": totals_flows,
            },
            "primaryKind": primary_kind,
            "applicationTotals": {
                "sentOctets": app_sent,
                "receivedOctets": app_recv,
            },
            "clientTotals": {
                "sentOctets": client_sent,
                "receivedOctets": client_recv,
            },
            "series": series,
            "uplinkHealth": uplink_health,
        })),
    )
        .into_response())
}

/// `POST /network-traffic/usage-list`
pub async fn network_traffic_usage_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let ns = prepare_net_scope(&st, &h, raw_body, "NetworkTrafficUsageV1").await?;
    let filters = ns.body.get("filters").and_then(Value::as_object);
    let list = match ns.body.get("list").and_then(Value::as_str) {
        Some(l @ ("networks" | "applications" | "clients")) => l,
        None => "clients",
        Some(other) => {
            return Err(AnalyticsApiError::BadData(format!(
                "Invalid list: {other}. Expected networks, applications, or clients."
            )));
        }
    };
    let primary_kind = match ns.body.get("primaryKind").and_then(Value::as_str) {
        Some("application") => "application",
        _ => "uplink",
    };
    let search = ns
        .body
        .get("search")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if search.len() > 100 {
        return Err(AnalyticsApiError::BadData(
            "search cannot exceed 100 characters".to_string(),
        ));
    }
    let order_expr = match ns.body.get("sortBy").and_then(Value::as_str) {
        Some("in") => "receivedOctets DESC",
        Some("out") => "sentOctets DESC",
        _ => "(receivedOctets + sentOctets) DESC",
    };
    let skip = ns
        .body
        .get("skip")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(100_000);
    let limit = ns
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(25)
        .clamp(1, 100);

    let db = st.client.database();
    let mut stmt = match list {
        "networks" => Statement::from_sql(
            "SELECT controllerNetworkId, any(controllerNetworkName) AS controllerNetworkName, \
             sum(sentOctets) AS sentOctets, sum(receivedOctets) AS receivedOctets, \
             sum(flows) AS flows, max(clients) AS clients FROM ",
        ),
        "applications" => Statement::from_sql(
            "SELECT application, any(destination) AS destination, any(protocol) AS protocol, \
             any(port) AS port, sum(sentOctets) AS sentOctets, sum(receivedOctets) AS receivedOctets, \
             sum(flows) AS flows FROM ",
        ),
        _ => Statement::from_sql(
            "SELECT clientKey, any(clientName) AS clientName, any(clientIp) AS clientIp, \
             any(clientMac) AS clientMac, any(clientManufacturer) AS clientManufacturer, \
             sum(sentOctets) AS sentOctets, sum(receivedOctets) AS receivedOctets, \
             sum(flows) AS flows FROM ",
        ),
    };
    stmt.push_identifier(db);
    stmt.push_sql(".NetworkTrafficUsageV1");
    append_usage_where(&mut stmt, &ns, filters);

    match list {
        "networks" => {
            stmt.push_sql(" AND kind = ");
            stmt.push_text_param(primary_kind, ParamOptions::plain());
            if !search.is_empty() {
                let pat = format!("%{}%", escape_ilike_pattern(&search));
                stmt.push_sql(" AND (controllerNetworkName ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
                stmt.push_sql(" OR controllerNetworkId ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
                stmt.push_sql(")");
            }
            stmt.push_sql(&format!(
                " GROUP BY controllerNetworkId ORDER BY {order_expr} LIMIT {limit} OFFSET {skip}"
            ));
        }
        "applications" => {
            stmt.push_sql(" AND kind = 'application'");
            if !search.is_empty() {
                let pat = format!("%{}%", escape_ilike_pattern(&search));
                stmt.push_sql(" AND (application ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
                stmt.push_sql(" OR destination ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
                stmt.push_sql(")");
            }
            stmt.push_sql(&format!(
                " GROUP BY application ORDER BY {order_expr} LIMIT {limit} OFFSET {skip}"
            ));
        }
        _ => {
            stmt.push_sql(" AND kind = 'client'");
            if !search.is_empty() {
                let pat = format!("%{}%", escape_ilike_pattern(&search));
                stmt.push_sql(" AND (clientName ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
                stmt.push_sql(" OR clientIp ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
                stmt.push_sql(" OR clientMac ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
                stmt.push_sql(")");
            }
            stmt.push_sql(&format!(
                " GROUP BY clientKey ORDER BY {order_expr} LIMIT {limit} OFFSET {skip}"
            ));
        }
    }

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut networks = Vec::new();
    let mut applications = Vec::new();
    let mut clients = Vec::new();

    for o in rows.iter().filter_map(Value::as_object) {
        match list {
            "networks" => networks.push(json!({
                "controllerNetworkId": o.get("controllerNetworkId").and_then(Value::as_str).unwrap_or(""),
                "controllerNetworkName": o.get("controllerNetworkName").and_then(Value::as_str).unwrap_or(""),
                "sentOctets": json_to_u64(o.get("sentOctets")),
                "receivedOctets": json_to_u64(o.get("receivedOctets")),
                "flows": json_to_u64(o.get("flows")),
                "clients": json_to_u64(o.get("clients")),
            })),
            "applications" => applications.push(json!({
                "application": o.get("application").and_then(Value::as_str).unwrap_or(""),
                "destination": o.get("destination").and_then(Value::as_str).unwrap_or(""),
                "protocol": o.get("protocol").and_then(Value::as_str).unwrap_or(""),
                "port": json_to_u64(o.get("port")),
                "sentOctets": json_to_u64(o.get("sentOctets")),
                "receivedOctets": json_to_u64(o.get("receivedOctets")),
                "flows": json_to_u64(o.get("flows")),
            })),
            _ => clients.push(json!({
                "clientKey": o.get("clientKey").and_then(Value::as_str).unwrap_or(""),
                "clientName": o.get("clientName").and_then(Value::as_str).unwrap_or(""),
                "clientIp": o.get("clientIp").and_then(Value::as_str).unwrap_or(""),
                "clientMac": o.get("clientMac").and_then(Value::as_str).unwrap_or(""),
                "clientManufacturer": o.get("clientManufacturer").and_then(Value::as_str).unwrap_or(""),
                "sentOctets": json_to_u64(o.get("sentOctets")),
                "receivedOctets": json_to_u64(o.get("receivedOctets")),
                "flows": json_to_u64(o.get("flows")),
            })),
        }
    }

    let count = match list {
        "networks" => networks.len(),
        "applications" => applications.len(),
        _ => clients.len(),
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "list": list,
            "count": count,
            "networks": networks,
            "applications": applications,
            "clients": clients,
        })),
    )
        .into_response())
}
