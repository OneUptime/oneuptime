//! Network Traffic & Controller Usage endpoints (`/network-traffic/*`), using the actual
//! ClickHouse schemas (`NetworkFlowV1`: `srcIp, dstIp, srcPort, dstPort, protocol,
//! inputInterfaceIndex, outputInterfaceIndex, octets, packets, flowStartAt, flowEndAt,
//! samplingRate, flowCount, exporterIp, probeId, flowFormat, srcName, dstName`;
//! `NetworkTrafficUsageV1`: `kind, controllerNetworkId, controllerNetworkName,
//! deviceSerial, deviceName, interfaceName, application, destination, protocol, port,
//! clientKey, clientName, clientIp, clientMac, clientManufacturer, sentOctets,
//! receivedOctets, flows, clients, lossPercent, latencyMs, windowStartAt, windowEndAt`).

use crate::caller::RequestCaller;
use crate::telemetry_api::{authorize_guarded_read, json_to_f64, json_to_u64};
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{
    escape_ilike_pattern, format_clickhouse_datetime, parse_datetime_value, ChParamType,
    ParamOptions, QuerySettings, Statement,
};
use ou_wire::copy_safe_json_value;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

const MAX_NET_WINDOW_DAYS: i64 = 31;

struct NetScope {
    project_id: String,
    network_device_ids: Option<Vec<String>>,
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
    let (project_id, scope) =
        authorize_guarded_read(headers, Some(&raw_body), table, "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let device_id = body
        .get("networkDeviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let site_id = body
        .get("networkSiteId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if device_id.is_some() && site_id.is_some() {
        return Err(AnalyticsApiError::BadData(
            "networkDeviceId and networkSiteId cannot both be specified".to_string(),
        ));
    }

    let mut requested_devices: Option<Vec<String>> = None;
    if let Some(ref did) = device_id {
        if Uuid::parse_str(did).is_err() {
            return Err(AnalyticsApiError::BadData(
                "Invalid networkDeviceId".to_string(),
            ));
        }
        requested_devices = Some(vec![did.clone()]);
    } else if let Some(ref sid) = site_id {
        if Uuid::parse_str(sid).is_err() {
            return Err(AnalyticsApiError::BadData(
                "Invalid networkSiteId".to_string(),
            ));
        }
        if let Some(pool) = state.pg_pool() {
            let ids: Vec<String> = sqlx::query_scalar(
                r#"SELECT "_id"::text FROM "NetworkDevice"
                   WHERE "projectId" = $1::uuid
                     AND "networkSiteId" = $2::uuid
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&project_id)
            .bind(sid)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            requested_devices = Some(ids);
        } else {
            requested_devices = Some(Vec::new());
        }
    }

    let service_filter = scope.to_service_filter(requested_devices.as_deref(), None);
    let effective_devices = if service_filter.denies_all() {
        Some(Vec::new())
    } else if let Some(ids) = service_filter.service_ids {
        Some(ids)
    } else {
        requested_devices
    };

    let now = Utc::now();
    let end = body
        .get("endTime")
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or(now);
    let start = body
        .get("startTime")
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or_else(|| end - ChronoDuration::minutes(60));
    if end - start > ChronoDuration::days(MAX_NET_WINDOW_DAYS) {
        return Err(AnalyticsApiError::BadData(format!(
            "Time range cannot exceed {MAX_NET_WINDOW_DAYS} days"
        )));
    }

    Ok(NetScope {
        project_id,
        network_device_ids: effective_devices,
        body,
        start,
        end,
    })
}

fn append_flow_where(stmt: &mut Statement, ns: &NetScope, filters: Option<&Map<String, Value>>) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, ns.project_id.clone());
    stmt.push_sql(" AND flowStartAt >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(ns.start));
    stmt.push_sql(" AND flowStartAt <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(ns.end));

    if let Some(ref ids) = ns.network_device_ids {
        if ids.is_empty() {
            stmt.push_sql(" AND 1 = 0");
        } else {
            stmt.push_sql(" AND networkDeviceId IN ");
            stmt.push_text_array_param(ids, ParamOptions::plain());
        }
    }

    if let Some(f) = filters {
        if let Some(s) = f
            .get("sourceIp")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND srcIp = ");
            stmt.push_text_param(s, ParamOptions::plain());
        }
        if let Some(d) = f
            .get("destinationIp")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND dstIp = ");
            stmt.push_text_param(d, ParamOptions::plain());
        }
        if let Some(h) = f
            .get("hostIp")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND (srcIp = ");
            stmt.push_text_param(h, ParamOptions::plain());
            stmt.push_sql(" OR dstIp = ");
            stmt.push_text_param(h, ParamOptions::plain());
            stmt.push_sql(")");
        }
        if let Some(proto) = f.get("protocolNumber").and_then(Value::as_i64) {
            stmt.push_sql(" AND protocol = ");
            stmt.push_param(ChParamType::Int32, proto.to_string());
        }
        if let Some(port) = f.get("port").and_then(Value::as_i64) {
            stmt.push_sql(" AND (srcPort = ");
            stmt.push_param(ChParamType::Int32, port.to_string());
            stmt.push_sql(" OR dstPort = ");
            stmt.push_param(ChParamType::Int32, port.to_string());
            stmt.push_sql(")");
        }
        if let Some(if_idx) = f.get("interfaceIndex").and_then(Value::as_i64) {
            stmt.push_sql(" AND (inputInterfaceIndex = ");
            stmt.push_param(ChParamType::Int32, if_idx.to_string());
            stmt.push_sql(" OR outputInterfaceIndex = ");
            stmt.push_param(ChParamType::Int32, if_idx.to_string());
            stmt.push_sql(")");
        }
        if let Some(did) = f
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND networkDeviceId = ");
            stmt.push_text_param(did, ParamOptions::plain());
        }
        if let Some(exp) = f
            .get("exporterIp")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            stmt.push_sql(" AND exporterIp = ");
            stmt.push_text_param(exp, ParamOptions::plain());
        }
    }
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

/// `POST /network-traffic/summary`
pub async fn network_traffic_summary(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let ns = prepare_net_scope(&st, &h, raw_body, "NetworkFlowV1").await?;
    let filters = ns.body.get("filters").and_then(Value::as_object);
    let if_filter = filters
        .and_then(|f| f.get("interfaceIndex"))
        .and_then(Value::as_i64);
    let bucket_secs = bucket_seconds_for_range(ns.start, ns.end, 60);
    let db = st.client.database();

    // 1. Totals + maxSamplingRate + lastFlowAt
    let mut totals_stmt = Statement::from_sql(
        "SELECT sum(octets) AS octets, sum(packets) AS packets, sum(flowCount) AS flows, \
         max(samplingRate) AS maxSamplingRate, max(flowEndAt) AS lastFlowAt FROM ",
    );
    totals_stmt.push_identifier(db);
    totals_stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut totals_stmt, &ns, filters);

    // 2. Time series
    let mut series_stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(flowStartAt, INTERVAL {bucket_secs} SECOND) AS bucket, \
         sum(octets) AS octets"
    ));
    if let Some(if_idx) = if_filter {
        series_stmt.push_sql(&format!(
            ", sumIf(octets, inputInterfaceIndex = {if_idx}) AS inOctets, \
             sumIf(octets, outputInterfaceIndex = {if_idx}) AS outOctets"
        ));
    }
    series_stmt.push_sql(" FROM ");
    series_stmt.push_identifier(db);
    series_stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut series_stmt, &ns, filters);
    series_stmt.push_sql(" GROUP BY bucket ORDER BY bucket ASC LIMIT 2000");

    // 3. Top sources
    let mut src_stmt = Statement::from_sql(
        "SELECT srcIp AS ip, sum(octets) AS octets, sum(packets) AS packets FROM ",
    );
    src_stmt.push_identifier(db);
    src_stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut src_stmt, &ns, filters);
    src_stmt.push_sql(" GROUP BY srcIp ORDER BY octets DESC LIMIT 20");

    // 4. Top destinations
    let mut dst_stmt = Statement::from_sql(
        "SELECT dstIp AS ip, sum(octets) AS octets, sum(packets) AS packets FROM ",
    );
    dst_stmt.push_identifier(db);
    dst_stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut dst_stmt, &ns, filters);
    dst_stmt.push_sql(" GROUP BY dstIp ORDER BY octets DESC LIMIT 20");

    // 5. Top conversations
    let mut conv_stmt = Statement::from_sql(
        "SELECT srcIp, dstIp, sum(octets) AS octets, sum(packets) AS packets FROM ",
    );
    conv_stmt.push_identifier(db);
    conv_stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut conv_stmt, &ns, filters);
    conv_stmt.push_sql(" GROUP BY srcIp, dstIp ORDER BY octets DESC LIMIT 20");

    // 6. Top applications (protocol + dstPort)
    let mut app_stmt = Statement::from_sql(
        "SELECT protocol AS protocolNumber, dstPort AS port, sum(octets) AS octets, sum(packets) AS packets FROM ",
    );
    app_stmt.push_identifier(db);
    app_stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut app_stmt, &ns, filters);
    app_stmt.push_sql(" GROUP BY protocol, dstPort ORDER BY octets DESC LIMIT 20");

    // 7. Top devices / sources
    let mut dev_stmt = Statement::from_sql(
        "SELECT networkDeviceId, exporterIp, any(probeId) AS probeId, any(flowFormat) AS flowFormat, \
         max(samplingRate) AS samplingRate, max(flowEndAt) AS lastFlowAt, \
         sum(flowCount) AS flows, sum(octets) AS octets, sum(packets) AS packets FROM ",
    );
    dev_stmt.push_identifier(db);
    dev_stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut dev_stmt, &ns, filters);
    dev_stmt.push_sql(" GROUP BY networkDeviceId, exporterIp ORDER BY octets DESC LIMIT 50");

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (totals_r, series_r, src_r, dst_r, conv_r, app_r, dev_r) = tokio::try_join!(
        st.client.query_statement_json_values(&totals_stmt, &qs),
        st.client.query_statement_json_values(&series_stmt, &qs),
        st.client.query_statement_json_values(&src_stmt, &qs),
        st.client.query_statement_json_values(&dst_stmt, &qs),
        st.client.query_statement_json_values(&conv_stmt, &qs),
        st.client.query_statement_json_values(&app_stmt, &qs),
        st.client.query_statement_json_values(&dev_stmt, &qs),
    )?;

    let t = totals_r.first().and_then(Value::as_object);
    let total_octets = t.map_or(0, |o| json_to_u64(o.get("octets")));
    let total_packets = t.map_or(0, |o| json_to_u64(o.get("packets")));
    let total_flows = t.map_or(0, |o| json_to_u64(o.get("flows")));
    let max_sampling = t.map_or(1, |o| json_to_u64(o.get("maxSamplingRate")).max(1));
    let last_flow_at = if total_flows > 0 {
        t.and_then(|o| o.get("lastFlowAt"))
            .map(|v| Value::String(fmt_ts(Some(v))))
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };

    let series: Vec<Value> = series_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let mut m = Map::new();
            m.insert("time".into(), json!(fmt_ts(o.get("bucket"))));
            m.insert("octets".into(), json!(json_to_u64(o.get("octets"))));
            if if_filter.is_some() {
                m.insert("inOctets".into(), json!(json_to_u64(o.get("inOctets"))));
                m.insert("outOctets".into(), json!(json_to_u64(o.get("outOctets"))));
            }
            Value::Object(m)
        })
        .collect();

    let top_sources: Vec<Value> = src_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "ip": o.get("ip").and_then(Value::as_str).unwrap_or(""),
                "octets": json_to_u64(o.get("octets")),
                "packets": json_to_u64(o.get("packets")),
            })
        })
        .collect();

    let top_destinations: Vec<Value> = dst_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "ip": o.get("ip").and_then(Value::as_str).unwrap_or(""),
                "octets": json_to_u64(o.get("octets")),
                "packets": json_to_u64(o.get("packets")),
            })
        })
        .collect();

    let top_conversations: Vec<Value> = conv_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "sourceIp": o.get("srcIp").and_then(Value::as_str).unwrap_or(""),
                "destinationIp": o.get("dstIp").and_then(Value::as_str).unwrap_or(""),
                "octets": json_to_u64(o.get("octets")),
                "packets": json_to_u64(o.get("packets")),
            })
        })
        .collect();

    let top_applications: Vec<Value> = app_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "protocolNumber": json_to_u64(o.get("protocolNumber")),
                "port": json_to_u64(o.get("port")),
                "octets": json_to_u64(o.get("octets")),
                "packets": json_to_u64(o.get("packets")),
            })
        })
        .collect();

    let mut top_devices = Vec::with_capacity(dev_r.len());
    let mut sources = Vec::with_capacity(dev_r.len());
    for o in dev_r.iter().filter_map(Value::as_object) {
        let did = o
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let exp = o.get("exporterIp").and_then(Value::as_str).unwrap_or("");
        let octets = json_to_u64(o.get("octets"));
        let packets = json_to_u64(o.get("packets"));
        top_devices.push(json!({
            "networkDeviceId": did,
            "name": "",
            "exporterIp": exp,
            "octets": octets,
            "packets": packets,
        }));
        sources.push(json!({
            "networkDeviceId": did,
            "name": "",
            "exporterIp": exp,
            "probeId": o.get("probeId").and_then(Value::as_str).unwrap_or(""),
            "flowFormat": o.get("flowFormat").and_then(Value::as_str).unwrap_or(""),
            "samplingRate": json_to_u64(o.get("samplingRate")).max(1),
            "lastFlowAt": fmt_ts(o.get("lastFlowAt")),
            "flows": json_to_u64(o.get("flows")),
            "octets": octets,
        }));
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "windowStartAt": ns.start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "windowEndAt": ns.end.to_rfc3339_opts(SecondsFormat::Millis, true),
            "bucketSeconds": bucket_secs,
            "totals": {
                "octets": total_octets,
                "packets": total_packets,
                "flows": total_flows,
            },
            "maxSamplingRate": max_sampling,
            "series": series,
            "topSources": top_sources,
            "topDestinations": top_destinations,
            "topConversations": top_conversations,
            "topApplications": top_applications,
            "topInterfaces": [],
            "topDevices": top_devices,
            "sources": sources,
            "lastFlowAt": last_flow_at,
            "addressNames": {},
        })),
    )
        .into_response())
}

/// `POST /network-traffic/find-address`
pub async fn network_traffic_find_address(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let ns = prepare_net_scope(&st, &h, raw_body, "NetworkFlowV1").await?;
    let query_text = ns
        .body
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if query_text.len() > 100 {
        return Err(AnalyticsApiError::BadData(
            "query cannot exceed 100 characters".to_string(),
        ));
    }

    let db = st.client.database();
    let mut stmt = Statement::from_sql(
        "SELECT address, any(name) AS name, sum(octets) AS octets FROM (\
         SELECT srcIp AS address, srcName AS name, octets FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut stmt, &ns, None);
    if !query_text.is_empty() {
        let pat = format!("%{}%", escape_ilike_pattern(&query_text));
        stmt.push_sql(" AND (srcIp ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR srcName ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(")");
    }
    stmt.push_sql(" UNION ALL SELECT dstIp AS address, dstName AS name, octets FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".NetworkFlowV1");
    append_flow_where(&mut stmt, &ns, None);
    if !query_text.is_empty() {
        let pat = format!("%{}%", escape_ilike_pattern(&query_text));
        stmt.push_sql(" AND (dstIp ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR dstName ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(")");
    }
    stmt.push_sql(") GROUP BY address ORDER BY octets DESC LIMIT 50");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let matches: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let addr = o.get("address").and_then(Value::as_str).unwrap_or("");
            let name = o.get("name").and_then(Value::as_str).unwrap_or("");
            json!({
                "address": addr,
                "name": name,
                "source": if name.is_empty() { "flow" } else { "dns" },
                "octets": json_to_u64(o.get("octets")),
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "matches": matches }))).into_response())
}

fn append_usage_where(stmt: &mut Statement, ns: &NetScope, filters: Option<&Map<String, Value>>) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, ns.project_id.clone());
    stmt.push_sql(" AND windowStartAt >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(ns.start));
    stmt.push_sql(" AND windowStartAt <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(ns.end));

    if let Some(ref ids) = ns.network_device_ids {
        if ids.is_empty() {
            stmt.push_sql(" AND 1 = 0");
        } else {
            stmt.push_sql(" AND networkDeviceId IN ");
            stmt.push_text_array_param(ids, ParamOptions::plain());
        }
    }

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
