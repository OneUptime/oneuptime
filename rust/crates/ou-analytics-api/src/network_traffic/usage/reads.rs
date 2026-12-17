//! What a Traffic page reads of what a controller reported, straight from
//! `NetworkTrafficUsageV1` (`NetworkTrafficUsageAggregationService.ts`).
//!
//! Each row totals a window, so every number is the windows' share of the page's range: a window
//! wholly inside counts whole, one that runs past an edge counts for the part inside. The chart
//! splits each window over the buckets it spans the same way. An uplink's loss and latency are
//! measurements, not totals: they are averaged, never shared out.
//!
//! Every read is bounded by project, kind and time (the table's sort key), by who is asking (the
//! caller's devices), and by time and memory: a timeout is an error the page can explain, never
//! an empty page. Every value from the request is a bound parameter.

use super::connection::KnownAppliance;
use super::request::{ListKind, ListRequest, ListSort, UsageFilters, UsageKind};
use crate::scope::TelemetryServiceFilter;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, ParamOptions,
    QuerySettings, Statement,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type Row = Map<String, Value>;

const TABLE: &str = "NetworkTrafficUsageV1";
/// Rows in each top table.
const TOP_LIMIT: usize = 10;
/// The longest window one row may cover, with room to spare: how far a read looks back past
/// the range's start for windows that run into it (`MAX_NETWORK_TRAFFIC_USAGE_WINDOW_HOURS`).
const MAX_WINDOW: TimeDelta = TimeDelta::hours(25);
/// How far back a page's freshness is read: the longest range, and a day
/// (`MAX_NETWORK_TRAFFIC_RANGE_DAYS + 1`).
const FRESHNESS_LOOKBACK: TimeDelta = TimeDelta::days(32);

fn settings() -> QuerySettings {
    QuerySettings::interactive().with_bound_scan_memory(true)
}

fn number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// A byte, flow or row count as a page shows it: whole, never below 0 (`toBytes`).
fn whole(row: &Row, column: &str) -> u64 {
    let value = number(row.get(column));
    match value.is_finite() && value > 0.0 {
        true => value.round() as u64,
        false => 0,
    }
}

fn text(row: &Row, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// A measurement as ClickHouse answers it: `null` when nothing was measured, never 0, which
/// would read as a perfect line (`toMeasurement`).
fn measurement(row: Option<&Row>, column: &str) -> Value {
    match row.and_then(|row| row.get(column)) {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(text)) if text.is_empty() => Value::Null,
        value => {
            let measured = number(value);
            match measured.is_finite() {
                true => json!(measured),
                false => Value::Null,
            }
        }
    }
}

/// Epoch milliseconds as the page writes a time: ISO, UTC.
fn iso_of_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn ms(row: &Row, column: &str) -> i64 {
    number(row.get(column)) as i64
}

/// Whose rows a page reads, of which range, narrowed how.
pub(super) struct UsageQuery<'a> {
    pub(super) client: &'a ClickHouseClient,
    pub(super) project_id: &'a str,
    /// The caller's read scope narrowed to the page's devices.
    pub(super) devices: &'a TelemetryServiceFilter,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    pub(super) filters: &'a UsageFilters,
}

/// The newest window of each kind a page has (`NetworkTrafficUsageFreshness`).
#[derive(Debug, Default)]
pub(super) struct Freshness {
    pub(super) last_uplink_at: Option<String>,
    pub(super) last_analytics_at: Option<String>,
    /// The connections whose uplinks are on the page, and their newest row's end.
    pub(super) uplink_ends: BTreeMap<String, DateTime<Utc>>,
}

/// Everything a page shows of its range (`NetworkTrafficUsageAggregates`), as the summary
/// writes it.
#[derive(Debug, Default)]
pub(super) struct Aggregates {
    pub(super) fields: Map<String, Value>,
    /// The busiest uplinks: which appliance a device's page is of.
    pub(super) top_uplinks: Vec<super::connection::UplinkAppliance>,
}

impl UsageQuery<'_> {
    fn select_from(&self, columns: &str) -> Statement {
        let mut statement = Statement::from_sql(format!("SELECT {columns} FROM "));
        statement.push_identifier(self.client.database());
        statement.push_sql(".");
        statement.push_sql(TABLE);
        statement
    }

    fn push_ms(statement: &mut Statement, at: DateTime<Utc>) {
        statement.push_param(ChParamType::Int64, at.timestamp_millis().to_string());
    }

    fn push_time(statement: &mut Statement, at: DateTime<Utc>) {
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
    }

    /// A row's share of the range, from 0 to 1: the part of its window inside it over the
    /// window's length (`buildWeight`).
    fn push_weight(&self, statement: &mut Statement) {
        statement.push_sql("(greatest(0, least(toUnixTimestamp64Milli(windowEndAt), ");
        Self::push_ms(statement, self.end);
        statement.push_sql(") - greatest(toUnixTimestamp64Milli(windowStartAt), ");
        Self::push_ms(statement, self.start);
        statement.push_sql(
            ")) / greatest(1, toUnixTimestamp64Milli(windowEndAt) - toUnixTimestamp64Milli(windowStartAt)))",
        );
    }

    /// `sum(toFloat64(<column>) * <weight>) AS <alias>` for each pair.
    fn push_weighted_sums(&self, statement: &mut Statement, sums: &[(&str, &str)]) {
        for (index, (column, alias)) in sums.iter().enumerate() {
            if index > 0 {
                statement.push_sql(", ");
            }
            statement.push_sql(&format!("sum(toFloat64({column}) * "));
            self.push_weight(statement);
            statement.push_sql(&format!(") AS {alias}"));
        }
    }

    /// ` WHERE <project> AND <kind> AND <windows that reach into the range> AND <devices> AND
    /// <filters>`: what every page read shares (`buildWhere`). An appliance's and an uplink's
    /// filter hold the uplinks and their health; the network filter holds every kind.
    fn push_where(&self, statement: &mut Statement, kind: UsageKind, filters: &UsageFilters) {
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ChParamType::String, self.project_id);
        statement.push_sql(" AND kind = ");
        statement.push_text_param(kind.as_str(), ParamOptions::plain());
        statement.push_sql(" AND windowStartAt >= ");
        Self::push_time(statement, self.start - MAX_WINDOW);
        statement.push_sql(" AND windowStartAt < ");
        Self::push_time(statement, self.end);
        statement.push_sql(" AND windowEndAt > ");
        Self::push_time(statement, self.start);
        self.devices
            .append_to_statement(statement, "networkDeviceId");
        if let Some(network_id) = &filters.controller_network_id {
            statement.push_sql(" AND controllerNetworkId = ");
            statement.push_text_param(network_id, ParamOptions::plain());
        }
        if kind.is_uplink() {
            if let Some(serial) = &filters.device_serial {
                statement.push_sql(" AND deviceSerial = ");
                statement.push_text_param(serial, ParamOptions::plain());
            }
            if let Some(name) = &filters.interface_name {
                statement.push_sql(" AND interfaceName = ");
                statement.push_text_param(name, ParamOptions::plain());
            }
        }
    }

    async fn run(&self, statement: Statement) -> Result<Vec<Row>, ClickHouseError> {
        let rows = self
            .client
            .query_statement_json_values(&statement, &settings())
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| match row {
                Value::Object(row) => Some(row),
                _ => None,
            })
            .collect())
    }

    /// One kind's bytes in the range, with the applications' flows, and how many rows the
    /// kind's lists have in all, by the same keys and with the same rows left out
    /// (`buildTotalsStatement`).
    fn totals(&self, kind: UsageKind) -> Statement {
        let mut statement = Statement::from_sql("SELECT ");
        self.push_weighted_sums(
            &mut statement,
            &[
                ("sentOctets", "totalSent"),
                ("receivedOctets", "totalReceived"),
                ("flows", "totalFlows"),
            ],
        );
        statement.push_sql(", uniqExact(controllerNetworkId) AS networkTotal");
        statement.push_sql(match kind {
            UsageKind::Application => ", uniqExactIf(application, application != '') AS listTotal",
            UsageKind::Client => ", uniqExactIf(clientKey, clientKey != '') AS listTotal",
            _ => "",
        });
        self.push_from_where(&mut statement, kind, self.filters);
        statement
    }

    fn push_from_where(&self, statement: &mut Statement, kind: UsageKind, filters: &UsageFilters) {
        statement.push_sql(" FROM ");
        statement.push_identifier(self.client.database());
        statement.push_sql(".");
        statement.push_sql(TABLE);
        self.push_where(statement, kind, filters);
    }

    /// Traffic over time: each window split over the buckets it spans, each bucket given the
    /// part of the window's bytes its overlap is (`buildBucketsStatement`).
    fn buckets(&self, kind: UsageKind, bucket_seconds: i64, by_uplink: bool) -> Statement {
        let bucket_ms = bucket_seconds.max(60) * 1000;
        let filters = match by_uplink {
            true => self.filters.without_uplink(),
            false => self.filters.clone(),
        };
        let mut statement = Statement::from_sql("SELECT");
        if by_uplink {
            statement.push_sql(" uplinkKey,");
        }
        statement.push_sql(" bucketIndex * ");
        statement.push_param(ChParamType::Int64, bucket_ms.to_string());
        statement.push_sql(" AS bucketStartMs");
        for (column, alias) in [("sent", "bucketSent"), ("received", "bucketReceived")] {
            statement.push_sql(&format!(
                ", sum({column} * (least(clippedEnd, (bucketIndex + 1) * "
            ));
            statement.push_param(ChParamType::Int64, bucket_ms.to_string());
            statement.push_sql(") - greatest(clippedStart, bucketIndex * ");
            statement.push_param(ChParamType::Int64, bucket_ms.to_string());
            statement.push_sql(&format!(")) / windowLength) AS {alias}"));
        }
        statement.push_sql(" FROM (SELECT");
        if by_uplink {
            statement.push_sql(" interfaceName AS uplinkKey,");
        }
        statement.push_sql(
            " toFloat64(sentOctets) AS sent, toFloat64(receivedOctets) AS received, greatest(toUnixTimestamp64Milli(windowStartAt), ",
        );
        Self::push_ms(&mut statement, self.start);
        statement.push_sql(") AS clippedStart, least(toUnixTimestamp64Milli(windowEndAt), ");
        Self::push_ms(&mut statement, self.end);
        statement.push_sql(
            ") AS clippedEnd, greatest(1, toUnixTimestamp64Milli(windowEndAt) - toUnixTimestamp64Milli(windowStartAt)) AS windowLength",
        );
        self.push_from_where(&mut statement, kind, &filters);
        statement.push_sql(") ARRAY JOIN range(intDiv(clippedStart, ");
        statement.push_param(ChParamType::Int64, bucket_ms.to_string());
        statement.push_sql("), intDiv(clippedEnd - 1, ");
        statement.push_param(ChParamType::Int64, bucket_ms.to_string());
        statement.push_sql(") + 1) AS bucketIndex WHERE clippedEnd > clippedStart");
        statement.push_sql(match by_uplink {
            true => " GROUP BY bucketIndex, uplinkKey ORDER BY bucketIndex ASC, uplinkKey ASC",
            false => " GROUP BY bucketIndex ORDER BY bucketIndex ASC",
        });
        statement
    }

    /// The busiest rows of a kind, grouped by `group`, with `columns` before the sums
    /// (`buildTop*Statement`).
    fn top(
        &self,
        kind: UsageKind,
        columns: &str,
        sums: &[(&str, &str)],
        and: &str,
        group: &str,
        filters: &UsageFilters,
    ) -> Statement {
        let mut statement = Statement::from_sql(format!("SELECT {columns}, "));
        self.push_weighted_sums(&mut statement, sums);
        self.push_from_where(&mut statement, kind, filters);
        statement.push_sql(and);
        statement.push_sql(&format!(
            " GROUP BY {group} ORDER BY (totalSent + totalReceived) DESC LIMIT {TOP_LIMIT}"
        ));
        statement
    }

    const BYTES: [(&'static str, &'static str); 2] = [
        ("sentOctets", "totalSent"),
        ("receivedOctets", "totalReceived"),
    ];
    const BYTES_AND_FLOWS: [(&'static str, &'static str); 3] = [
        ("sentOctets", "totalSent"),
        ("receivedOctets", "totalReceived"),
        ("flows", "totalFlows"),
    ];
    const BUSIEST: &'static str = "toFloat64(sentOctets) + toFloat64(receivedOctets)";

    fn top_networks(&self, kind: UsageKind) -> Statement {
        self.top(
            kind,
            "controllerNetworkId AS networkKey, any(controllerNetworkName) AS networkName",
            &Self::BYTES,
            "",
            "networkKey",
            self.filters,
        )
    }

    fn top_uplinks(&self) -> Statement {
        self.top(
            UsageKind::Uplink,
            "deviceSerial AS serialKey, interfaceName AS uplinkKey, any(deviceName) AS applianceName, any(controllerNetworkId) AS networkKey, any(controllerNetworkName) AS networkName, any(networkDeviceId) AS deviceId",
            &Self::BYTES,
            "",
            "serialKey, uplinkKey",
            self.filters,
        )
    }

    /// The row that sums a busy window's rest (application '') is left out.
    fn top_applications(&self) -> Statement {
        self.top(
            UsageKind::Application,
            &format!(
                "application AS applicationKey, argMax(protocol, {busiest}) AS topProtocol, argMax(port, {busiest}) AS topPort",
                busiest = Self::BUSIEST
            ),
            &Self::BYTES_AND_FLOWS,
            " AND application != ''",
            "applicationKey",
            self.filters,
        )
    }

    fn top_destinations(&self) -> Statement {
        self.top(
            UsageKind::Application,
            &format!(
                "destination AS destinationKey, argMax(application, {busiest}) AS topApplication, argMax(protocol, {busiest}) AS topProtocol, argMax(port, {busiest}) AS topPort",
                busiest = Self::BUSIEST
            ),
            &Self::BYTES,
            " AND destination != ''",
            "destinationKey",
            self.filters,
        )
    }

    /// The row that sums a busy window's other clients (clientKey '') is left out.
    fn top_clients(&self) -> Statement {
        self.top(
            UsageKind::Client,
            "clientKey AS clientKeyValue, any(clientName) AS clientNameValue, any(clientIp) AS clientIpValue, any(clientMac) AS clientMacValue, any(clientManufacturer) AS manufacturerValue, any(controllerNetworkName) AS networkName",
            &Self::BYTES,
            " AND clientKey != ''",
            "clientKeyValue",
            self.filters,
        )
    }

    /// What each network reached, by destination, protocol and port: the nearest thing to a
    /// conversation Meraki reports. A row with no destination stays, kept apart by its
    /// application; only the row that sums a busy window's rest, which names neither, is left
    /// out (`buildTopConversationsStatement`).
    fn top_conversations(&self) -> Statement {
        self.top(
            UsageKind::Application,
            &format!(
                "controllerNetworkId AS networkKey, any(controllerNetworkName) AS networkName, destination AS destinationKey, protocol AS protocolKey, port AS portKey, if(destination = '', application, '') AS applicationWithoutDestination, argMax(application, {busiest}) AS topApplication, max(clients) AS mostClients",
                busiest = Self::BUSIEST
            ),
            &Self::BYTES_AND_FLOWS,
            " AND (destination != '' OR application != '')",
            "networkKey, destinationKey, protocolKey, portKey, applicationWithoutDestination",
            self.filters,
        )
    }

    /// What each uplink carried in the range, across the page's appliances. Never held to an
    /// uplink's filter: narrowing to one still lists the others beside it.
    fn uplink_interfaces(&self) -> Statement {
        self.top(
            UsageKind::Uplink,
            "interfaceName AS uplinkKey, uniqExact(deviceSerial) AS applianceTotal",
            &Self::BYTES,
            "",
            "uplinkKey",
            &self.filters.without_uplink(),
        )
    }

    /// What Meraki measured on each uplink in the range, on average over every window and
    /// appliance alike. A measurement Meraki did not make counts for nothing, not for 0.
    fn uplink_health(&self) -> Statement {
        let mut statement = Statement::from_sql(
            "SELECT interfaceName AS uplinkKey, avg(lossPercent) AS averageLoss, avg(latencyMs) AS averageLatency",
        );
        self.push_from_where(
            &mut statement,
            UsageKind::UplinkHealth,
            &self.filters.without_uplink(),
        );
        statement.push_sql(&format!(
            " GROUP BY uplinkKey ORDER BY uplinkKey ASC LIMIT {TOP_LIMIT}"
        ));
        statement
    }

    /// The same, bucket by bucket. Measurements are never split: no bucket is narrower than a
    /// window.
    fn uplink_health_series(&self, bucket_seconds: i64) -> Statement {
        let bucket_ms = bucket_seconds.max(60) * 1000;
        let mut statement =
            Statement::from_sql("SELECT intDiv(toUnixTimestamp64Milli(windowStartAt), ");
        statement.push_param(ChParamType::Int64, bucket_ms.to_string());
        statement.push_sql(") * ");
        statement.push_param(ChParamType::Int64, bucket_ms.to_string());
        statement.push_sql(
            " AS bucketStartMs, interfaceName AS uplinkKey, avg(lossPercent) AS averageLoss, avg(latencyMs) AS averageLatency",
        );
        self.push_from_where(
            &mut statement,
            UsageKind::UplinkHealth,
            &self.filters.without_uplink(),
        );
        statement.push_sql(
            " GROUP BY bucketStartMs, uplinkKey ORDER BY bucketStartMs ASC, uplinkKey ASC",
        );
        statement
    }

    /// The newest window of each kind the page's devices have, within retention
    /// (`getFreshness`): how fresh the page is, and which kind its totals are of.
    pub(super) async fn freshness(&self, now: DateTime<Utc>) -> Result<Freshness, ClickHouseError> {
        let mut statement = self.select_from(
            "kind AS usageKind, connectionId AS connectionKey, toUnixTimestamp64Milli(max(windowEndAt)) AS lastWindowEndMs",
        );
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ChParamType::String, self.project_id);
        statement.push_sql(" AND windowStartAt >= ");
        Self::push_time(&mut statement, now - FRESHNESS_LOOKBACK);
        self.devices
            .append_to_statement(&mut statement, "networkDeviceId");
        statement.push_sql(" GROUP BY usageKind, connectionKey");

        let mut freshness = Freshness::default();
        for row in self.run(statement).await? {
            let last_ms = ms(&row, "lastWindowEndMs");
            if last_ms <= 0 {
                continue;
            }
            let last = iso_of_ms(last_ms);
            let newer = |current: &Option<String>| current.as_ref().is_none_or(|at| last > *at);
            match text(&row, "usageKind").as_str() {
                "uplink" => {
                    if newer(&freshness.last_uplink_at) {
                        freshness.last_uplink_at = Some(last.clone());
                    }
                    let connection = text(&row, "connectionKey");
                    if let (false, Some(at)) = (
                        connection.is_empty(),
                        DateTime::<Utc>::from_timestamp_millis(last_ms),
                    ) {
                        freshness.uplink_ends.insert(connection, at);
                    }
                }
                "application" => {
                    if newer(&freshness.last_analytics_at) {
                        freshness.last_analytics_at = Some(last);
                    }
                }
                _ => {}
            }
        }
        Ok(freshness)
    }

    /// Everything the page shows of its range (`getAggregates`).
    pub(super) async fn aggregates(
        &self,
        bucket_seconds: i64,
        primary_kind: UsageKind,
    ) -> Result<Aggregates, ClickHouseError> {
        let (
            uplink_totals,
            application_totals,
            client_totals,
            series,
            networks,
            uplinks,
            applications,
            destinations,
            clients,
            uplink_interfaces,
            uplink_health,
            uplink_series,
            uplink_health_series,
            conversations,
        ) = tokio::try_join!(
            self.run(self.totals(UsageKind::Uplink)),
            self.run(self.totals(UsageKind::Application)),
            self.run(self.totals(UsageKind::Client)),
            self.run(self.buckets(primary_kind, bucket_seconds, false)),
            self.run(self.top_networks(primary_kind)),
            self.run(self.top_uplinks()),
            self.run(self.top_applications()),
            self.run(self.top_destinations()),
            self.run(self.top_clients()),
            self.run(self.uplink_interfaces()),
            self.run(self.uplink_health()),
            self.run(self.buckets(UsageKind::Uplink, bucket_seconds, true)),
            self.run(self.uplink_health_series(bucket_seconds)),
            self.run(self.top_conversations()),
        )?;

        let first = |rows: &[Row]| rows.first().cloned().unwrap_or_default();
        let (uplink_totals, application_totals, client_totals) = (
            first(&uplink_totals),
            first(&application_totals),
            first(&client_totals),
        );
        let kind_totals = |row: &Row| {
            json!({
                "sentOctets": whole(row, "totalSent"),
                "receivedOctets": whole(row, "totalReceived"),
            })
        };
        let primary = match primary_kind {
            UsageKind::Uplink => &uplink_totals,
            _ => &application_totals,
        };
        let project_id = self.project_id;
        let top_uplinks: Vec<Value> = uplinks
            .iter()
            .map(|row| {
                let mut uplink = json!({
                    "deviceSerial": text(row, "serialKey"),
                    "deviceName": text(row, "applianceName"),
                    "controllerNetworkId": text(row, "networkKey"),
                    "controllerNetworkName": text(row, "networkName"),
                    "interfaceName": text(row, "uplinkKey"),
                    "sentOctets": whole(row, "totalSent"),
                    "receivedOctets": whole(row, "totalReceived"),
                });
                let device_id = text(row, "deviceId");
                if !device_id.is_empty() && device_id != project_id {
                    if let Some(uplink) = uplink.as_object_mut() {
                        uplink.insert("networkDeviceId".into(), json!(device_id));
                    }
                }
                uplink
            })
            .collect();

        let mut fields = Map::new();
        fields.insert("primaryKind".into(), json!(primary_kind.as_str()));
        fields.insert(
            "totals".into(),
            json!({
                "sentOctets": whole(primary, "totalSent"),
                "receivedOctets": whole(primary, "totalReceived"),
                "flows": whole(&application_totals, "totalFlows"),
            }),
        );
        fields.insert("applicationTotals".into(), kind_totals(&application_totals));
        fields.insert("clientTotals".into(), kind_totals(&client_totals));
        fields.insert("networkCount".into(), json!(whole(primary, "networkTotal")));
        fields.insert(
            "applicationCount".into(),
            json!(whole(&application_totals, "listTotal")),
        );
        fields.insert(
            "clientCount".into(),
            json!(whole(&client_totals, "listTotal")),
        );
        fields.insert(
            "series".into(),
            Value::Array(
                series
                    .iter()
                    .map(|row| {
                        json!({
                            "time": iso_of_ms(ms(row, "bucketStartMs")),
                            "sentOctets": whole(row, "bucketSent"),
                            "receivedOctets": whole(row, "bucketReceived"),
                        })
                    })
                    .collect(),
            ),
        );
        fields.insert(
            "topNetworks".into(),
            networks.iter().map(network_row).collect(),
        );
        fields.insert("topUplinks".into(), Value::Array(top_uplinks));
        fields.insert(
            "uplinkInterfaces".into(),
            Value::Array(read_uplink_interfaces(&uplink_interfaces, &uplink_health)),
        );
        fields.insert(
            "uplinkSeries".into(),
            Value::Array(read_uplink_series(&uplink_series, &uplink_health_series)),
        );
        fields.insert(
            "topApplications".into(),
            applications.iter().map(application_row).collect(),
        );
        fields.insert(
            "topDestinations".into(),
            destinations
                .iter()
                .map(|row| {
                    json!({
                        "destination": text(row, "destinationKey"),
                        "application": text(row, "topApplication"),
                        "protocol": text(row, "topProtocol"),
                        "port": whole(row, "topPort"),
                        "sentOctets": whole(row, "totalSent"),
                        "receivedOctets": whole(row, "totalReceived"),
                    })
                })
                .collect(),
        );
        fields.insert(
            "topClients".into(),
            clients.iter().map(client_row).collect(),
        );
        fields.insert(
            "topConversations".into(),
            conversations
                .iter()
                .map(|row| {
                    json!({
                        "controllerNetworkId": text(row, "networkKey"),
                        "controllerNetworkName": text(row, "networkName"),
                        "destination": text(row, "destinationKey"),
                        "application": text(row, "topApplication"),
                        "protocol": text(row, "protocolKey"),
                        "port": whole(row, "portKey"),
                        "sentOctets": whole(row, "totalSent"),
                        "receivedOctets": whole(row, "totalReceived"),
                        "flows": whole(row, "totalFlows"),
                        "clients": whole(row, "mostClients"),
                    })
                })
                .collect(),
        );
        Ok(Aggregates {
            fields,
            top_uplinks: uplinks
                .iter()
                .map(|row| super::connection::UplinkAppliance {
                    device_serial: text(row, "serialKey"),
                    device_name: text(row, "applianceName"),
                    controller_network_name: text(row, "networkName"),
                })
                .collect(),
        })
    }

    /// A list's rows of one kind, before they are grouped: the rows its top list reads, with
    /// the search (`buildListWhere`).
    fn push_list_from_where(&self, statement: &mut Statement, request: &ListRequest) {
        let (kind, and, searched): (UsageKind, &str, &[&str]) = match request.list {
            ListKind::Applications => (
                UsageKind::Application,
                " AND application != ''",
                &["application"][..],
            ),
            ListKind::Clients => (
                UsageKind::Client,
                " AND clientKey != ''",
                &["clientName", "clientIp", "clientMac", "clientManufacturer"][..],
            ),
            ListKind::Networks => (
                request.primary_kind,
                "",
                &["controllerNetworkName", "controllerNetworkId"][..],
            ),
        };
        self.push_from_where(statement, kind, self.filters);
        statement.push_sql(and);
        // A plain substring search without case: no pattern, nothing to escape.
        if !request.search.is_empty() {
            for (index, column) in searched.iter().enumerate() {
                statement.push_sql(if index == 0 { " AND (" } else { " OR " });
                statement.push_sql(&format!("positionCaseInsensitiveUTF8({column}, "));
                statement.push_text_param(&request.search, ParamOptions::plain());
                statement.push_sql(") > 0");
            }
            statement.push_sql(")");
        }
    }

    /// One page of a whole list, grouped as its top list groups, sorted as asked, busiest
    /// first and then by its key, so a row never moves between two pages read one after
    /// another (`buildListStatement`).
    fn list_page(&self, request: &ListRequest) -> Statement {
        let (columns, sums, key): (String, &[(&str, &str)], &str) = match request.list {
            ListKind::Applications => (
                format!(
                    "application AS applicationKey, argMax(protocol, {busiest}) AS topProtocol, argMax(port, {busiest}) AS topPort",
                    busiest = Self::BUSIEST
                ),
                &Self::BYTES_AND_FLOWS[..],
                "applicationKey",
            ),
            ListKind::Clients => (
                "clientKey AS clientKeyValue, any(clientName) AS clientNameValue, any(clientIp) AS clientIpValue, any(clientMac) AS clientMacValue, any(clientManufacturer) AS manufacturerValue, any(controllerNetworkName) AS networkName".to_string(),
                &Self::BYTES[..],
                "clientKeyValue",
            ),
            ListKind::Networks => (
                "controllerNetworkId AS networkKey, any(controllerNetworkName) AS networkName".to_string(),
                &Self::BYTES[..],
                "networkKey",
            ),
        };
        let mut statement = Statement::from_sql(format!("SELECT {columns}, "));
        self.push_weighted_sums(&mut statement, sums);
        self.push_list_from_where(&mut statement, request);
        let busiest = match request.sort_by {
            ListSort::In => "totalReceived DESC",
            ListSort::Out => "totalSent DESC",
            ListSort::Total => "(totalSent + totalReceived) DESC",
        };
        // Both whole numbers, checked when the request was read.
        statement.push_sql(&format!(
            " GROUP BY {key} ORDER BY {busiest}, {key} ASC LIMIT {} OFFSET {}",
            request.limit, request.skip
        ));
        statement
    }

    /// How many rows the search matches in all (`buildListCountStatement`).
    fn list_count(&self, request: &ListRequest) -> Statement {
        let key = match request.list {
            ListKind::Applications => "application",
            ListKind::Clients => "clientKey",
            ListKind::Networks => "controllerNetworkId",
        };
        let mut statement = Statement::from_sql(format!("SELECT uniqExact({key}) AS listTotal"));
        self.push_list_from_where(&mut statement, request);
        statement
    }

    /// One page of a whole list, and how many rows the search matches (`getList`).
    pub(super) async fn list(&self, request: &ListRequest) -> Result<Value, ClickHouseError> {
        let (rows, count) = tokio::try_join!(
            self.run(self.list_page(request)),
            self.run(self.list_count(request)),
        )?;
        let of = |list: ListKind, read: fn(&Row) -> Value| -> Value {
            match request.list == list {
                true => rows.iter().map(read).collect(),
                false => json!([]),
            }
        };
        Ok(json!({
            "list": request.list.as_str(),
            "count": count.first().map(|row| whole(row, "listTotal")).unwrap_or(0),
            "networks": of(ListKind::Networks, network_row),
            "applications": of(ListKind::Applications, application_row),
            "clients": of(ListKind::Clients, client_row),
        }))
    }

    /// The appliances the project's connections reported uplink traffic of since `since`, of
    /// `serials`, each as its newest window describes it (`getAppliances`): a window that named
    /// none never wins over one that did.
    pub(super) async fn appliances(
        &self,
        since: DateTime<Utc>,
        serials: &[String],
    ) -> Result<Vec<KnownAppliance>, ClickHouseError> {
        let mut statement = self.select_from(
            "deviceSerial AS serialKey, argMaxIf(deviceName, windowEndAt, deviceName != '') AS applianceName, argMaxIf(controllerNetworkName, windowEndAt, controllerNetworkName != '') AS networkName",
        );
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ChParamType::String, self.project_id);
        statement.push_sql(" AND kind = ");
        statement.push_text_param(UsageKind::Uplink.as_str(), ParamOptions::plain());
        statement.push_sql(" AND windowStartAt >= ");
        Self::push_time(&mut statement, since);
        statement.push_sql(" AND deviceSerial != ''");
        self.devices
            .append_to_statement(&mut statement, "networkDeviceId");
        statement.push_sql(" AND has(");
        statement.push_text_array_param(serials, ParamOptions::plain());
        statement.push_sql(&format!(
            ", deviceSerial) GROUP BY serialKey ORDER BY serialKey ASC LIMIT {}",
            serials.len().max(1)
        ));
        Ok(self
            .run(statement)
            .await?
            .iter()
            .map(|row| KnownAppliance {
                serial: text(row, "serialKey"),
                name: text(row, "applianceName"),
                controller_network_name: text(row, "networkName"),
            })
            .filter(|appliance| !appliance.serial.is_empty())
            .collect())
    }
}

/// A row of Top networks, or of the whole list of them.
fn network_row(row: &Row) -> Value {
    json!({
        "controllerNetworkId": text(row, "networkKey"),
        "name": text(row, "networkName"),
        "sentOctets": whole(row, "totalSent"),
        "receivedOctets": whole(row, "totalReceived"),
    })
}

fn application_row(row: &Row) -> Value {
    json!({
        "application": text(row, "applicationKey"),
        "protocol": text(row, "topProtocol"),
        "port": whole(row, "topPort"),
        "sentOctets": whole(row, "totalSent"),
        "receivedOctets": whole(row, "totalReceived"),
        "flows": whole(row, "totalFlows"),
    })
}

fn client_row(row: &Row) -> Value {
    json!({
        "clientKey": text(row, "clientKeyValue"),
        "name": text(row, "clientNameValue"),
        "ip": text(row, "clientIpValue"),
        "mac": text(row, "clientMacValue"),
        "manufacturer": text(row, "manufacturerValue"),
        "controllerNetworkName": text(row, "networkName"),
        "sentOctets": whole(row, "totalSent"),
        "receivedOctets": whole(row, "totalReceived"),
    })
}

/// The page's uplinks: what each carried, with what was measured on it. An uplink that carried
/// nothing and was measured is listed all the same: a standby line, up and healthy
/// (`readUplinkInterfaces`).
fn read_uplink_interfaces(traffic: &[Row], health: &[Row]) -> Vec<Value> {
    let measured: BTreeMap<String, &Row> = health
        .iter()
        .map(|row| (text(row, "uplinkKey"), row))
        .collect();
    let mut rows: Vec<Value> = traffic
        .iter()
        .map(|row| {
            let name = text(row, "uplinkKey");
            let health = measured.get(&name).copied();
            json!({
                "interfaceName": name,
                "applianceCount": whole(row, "applianceTotal"),
                "sentOctets": whole(row, "totalSent"),
                "receivedOctets": whole(row, "totalReceived"),
                "lossPercent": measurement(health, "averageLoss"),
                "latencyMs": measurement(health, "averageLatency"),
            })
        })
        .collect();
    for (name, health) in &measured {
        let is_listed = rows
            .iter()
            .any(|row| row["interfaceName"].as_str() == Some(name.as_str()));
        if !name.is_empty() && !is_listed {
            rows.push(json!({
                "interfaceName": name,
                "applianceCount": 0,
                "sentOctets": 0,
                "receivedOctets": 0,
                "lossPercent": measurement(Some(health), "averageLoss"),
                "latencyMs": measurement(Some(health), "averageLatency"),
            }));
        }
    }
    rows.truncate(TOP_LIMIT);
    rows
}

/// Each uplink's buckets, with what was measured in them: a bucket of an uplink that carried
/// nothing but was measured holds no bytes (`readUplinkSeries`).
fn read_uplink_series(traffic: &[Row], health: &[Row]) -> Vec<Value> {
    let mut points: BTreeMap<(String, String), Map<String, Value>> = BTreeMap::new();
    let mut point_of = |row: &Row| -> (String, String) {
        let time = iso_of_ms(ms(row, "bucketStartMs"));
        let name = text(row, "uplinkKey");
        let key = (time.clone(), name.clone());
        points.entry(key.clone()).or_insert_with(|| {
            json!({
                "time": time,
                "interfaceName": name,
                "sentOctets": 0,
                "receivedOctets": 0,
                "lossPercent": null,
                "latencyMs": null,
            })
            .as_object()
            .cloned()
            .unwrap_or_default()
        });
        key
    };
    let mut updates = Vec::new();
    for row in traffic {
        let key = point_of(row);
        updates.push((
            key,
            [
                ("sentOctets", json!(whole(row, "bucketSent"))),
                ("receivedOctets", json!(whole(row, "bucketReceived"))),
            ],
        ));
    }
    for row in health {
        let key = point_of(row);
        updates.push((
            key,
            [
                ("lossPercent", measurement(Some(row), "averageLoss")),
                ("latencyMs", measurement(Some(row), "averageLatency")),
            ],
        ));
    }
    for (key, fields) in updates {
        if let Some(point) = points.get_mut(&key) {
            for (field, value) in fields {
                point.insert(field.to_string(), value);
            }
        }
    }
    // By time, then by uplink: the keys' own order.
    points.into_values().map(Value::Object).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> Row {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn counts_are_whole_and_never_below_zero_and_measurements_are_null_when_none() {
        let counts = row(json!({ "a": "12.6", "b": -3, "c": "not a number", "d": 7 }));
        assert_eq!(whole(&counts, "a"), 13);
        assert_eq!(whole(&counts, "b"), 0);
        assert_eq!(whole(&counts, "c"), 0);
        assert_eq!(whole(&counts, "d"), 7);
        assert_eq!(whole(&counts, "missing"), 0);
        let measured = row(json!({ "loss": 0.0, "latency": null, "empty": "" }));
        assert_eq!(measurement(Some(&measured), "loss"), json!(0.0));
        assert_eq!(measurement(Some(&measured), "latency"), Value::Null);
        assert_eq!(measurement(Some(&measured), "empty"), Value::Null);
        assert_eq!(measurement(None, "loss"), Value::Null);
    }

    #[test]
    fn a_standby_uplink_that_was_measured_is_listed_beside_the_busy_one() {
        let traffic = [row(
            json!({ "uplinkKey": "wan1", "applianceTotal": "2", "totalSent": 10.0, "totalReceived": 20.0 }),
        )];
        let health = [
            row(json!({ "uplinkKey": "wan1", "averageLoss": 0.5, "averageLatency": 21.0 })),
            row(json!({ "uplinkKey": "wan2", "averageLoss": 0.0, "averageLatency": null })),
        ];
        assert_eq!(
            read_uplink_interfaces(&traffic, &health),
            vec![
                json!({ "interfaceName": "wan1", "applianceCount": 2, "sentOctets": 10, "receivedOctets": 20, "lossPercent": 0.5, "latencyMs": 21.0 }),
                json!({ "interfaceName": "wan2", "applianceCount": 0, "sentOctets": 0, "receivedOctets": 0, "lossPercent": 0.0, "latencyMs": null }),
            ]
        );
    }

    #[test]
    fn each_uplink_s_buckets_hold_its_bytes_and_what_was_measured() {
        let traffic = [row(
            json!({ "bucketStartMs": "1765000800000", "uplinkKey": "wan1", "bucketSent": 5.4, "bucketReceived": 9.6 }),
        )];
        let health = [
            row(
                json!({ "bucketStartMs": "1765000800000", "uplinkKey": "wan1", "averageLoss": 1.5, "averageLatency": 30.0 }),
            ),
            row(
                json!({ "bucketStartMs": "1765000500000", "uplinkKey": "wan2", "averageLoss": null, "averageLatency": 12.0 }),
            ),
        ];
        assert_eq!(
            read_uplink_series(&traffic, &health),
            vec![
                json!({ "time": "2025-12-06T05:55:00.000Z", "interfaceName": "wan2", "sentOctets": 0, "receivedOctets": 0, "lossPercent": null, "latencyMs": 12.0 }),
                json!({ "time": "2025-12-06T06:00:00.000Z", "interfaceName": "wan1", "sentOctets": 5, "receivedOctets": 10, "lossPercent": 1.5, "latencyMs": 30.0 }),
            ]
        );
    }
}
