//! What a Traffic page reads of the stored flows (`NetworkTrafficAggregationService.ts`).

use super::request::{Filters, PageRequest};
use crate::scope::TelemetryServiceFilter;
use crate::telemetry_api::{json_to_f64, json_to_u64};
use crate::AnalyticsApiError;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, parse_datetime_value, ChParamType, ClickHouseClient,
    ClickHouseError, ParamOptions, QuerySettings, Statement,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// Rows in each top table.
const TOP_LIMIT: usize = 10;
/// How far back "sending now" looks, for the list of exporters.
const SOURCES_LOOKBACK: TimeDelta = TimeDelta::minutes(60);
/// Exporters listed at most.
const SOURCES_LIMIT: usize = 100;
/// Addresses "find an address" answers with at most.
pub(super) const FIND_LIMIT: usize = 10;
/// The most names "find an address" reads from the flows themselves.
const FIND_NAMES_LIMIT: usize = 50;

/// The port that names a row's service: a side the probe folded to 0 leaves the other, and
/// otherwise the lower port. 0 for protocols without ports, whatever their port fields hold
/// (NetFlow v5 puts ICMP's type and code in the destination port).
const SERVICE_PORT: &str = "if(protocol IN (6, 17, 33, 132), if(srcPort = 0, dstPort, \
                            if(dstPort = 0, srcPort, least(srcPort, dstPort))), 0)";

/// Rows stored before the probe counted the records it summed read 0 here: one record each.
/// Every aggregate below is named as no column is: ClickHouse reads a column's name in an
/// expression as an alias of that name, which would nest one aggregate in the other.
const FLOW_COUNT: &str = "greatest(flowCount, 1)";

type Row = Map<String, Value>;

/// Whose flows a page reads, of which window.
pub(super) struct Flows<'a> {
    pub(super) client: &'a ClickHouseClient,
    pub(super) project_id: &'a str,
    /// The devices the page may read: the caller's read scope narrowed to the page's own.
    pub(super) devices: &'a TelemetryServiceFilter,
    pub(super) page: &'a PageRequest,
}

/// An exporter, or a device, as a page lists it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Sender {
    /// The device; the project's own ID for an exporter that is no device yet.
    pub(super) network_device_id: String,
    pub(super) exporter_ip: String,
    /// The rest of its row.
    pub(super) row: Row,
}

/// Everything a Traffic page shows of a window, before it is named.
#[derive(Debug, Default)]
pub(super) struct Aggregates {
    pub(super) totals: Value,
    pub(super) max_sampling_rate: u64,
    pub(super) series: Vec<Value>,
    pub(super) top_sources: Vec<Value>,
    pub(super) top_destinations: Vec<Value>,
    pub(super) top_conversations: Vec<Value>,
    pub(super) top_applications: Vec<Value>,
    pub(super) top_interfaces: Vec<(u64, Row)>,
    pub(super) top_devices: Vec<Sender>,
    /// The newest DNS name the listed addresses' flows carried, by address.
    pub(super) dns_names: BTreeMap<String, String>,
}

fn settings() -> QuerySettings {
    QuerySettings::interactive().with_bound_scan_memory(true)
}

fn text(row: &Row, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// A time as ClickHouse answers it, in ISO 8601; empty for none.
fn time(row: &Row, column: &str) -> String {
    row.get(column)
        .and_then(|value| parse_datetime_value(value).ok())
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

fn octets_and_packets(row: &Row) -> Row {
    Map::from_iter([
        (
            "octets".to_string(),
            json!(json_to_u64(row.get("totalOctets"))),
        ),
        (
            "packets".to_string(),
            json!(json_to_u64(row.get("totalPackets"))),
        ),
    ])
}

fn with(mut row: Row, set: &[(&str, Value)]) -> Value {
    for (key, value) in set {
        row.insert((*key).to_string(), value.clone());
    }
    Value::Object(row)
}

/// The newer of two names of one address is the later flow's: a name read twice (an address
/// that sent and received) keeps the latest (`keepNewestDnsName`).
#[derive(Default)]
struct NewestNames(HashMap<String, (DateTime<Utc>, String)>);

impl NewestNames {
    fn keep(&mut self, row: &Row, address: &str, name: &str, at: &str) {
        let (address, name) = (text(row, address), text(row, name));
        let at = row.get(at).and_then(|at| parse_datetime_value(at).ok());
        let Some(at) = at.filter(|_| !address.is_empty() && !name.is_empty()) else {
            return;
        };
        let newest = self.0.entry(address).or_insert((at, name.clone()));
        if at > newest.0 {
            *newest = (at, name);
        }
    }

    fn names(self) -> BTreeMap<String, String> {
        self.0
            .into_iter()
            .map(|(address, (_, name))| (address, name))
            .collect()
    }
}

impl Flows<'_> {
    /// A statement that selects `columns` of the page's flows.
    fn select(&self, columns: &str, filters: &Filters) -> Statement {
        let mut statement = self.select_from(columns);
        self.push_where(&mut statement, filters);
        statement
    }

    fn select_from(&self, columns: &str) -> Statement {
        let mut statement = Statement::from_sql(format!("SELECT {columns} FROM "));
        statement.push_identifier(self.client.database());
        statement.push_sql(".NetworkFlowV1");
        statement
    }

    /// ` WHERE <project> AND <window> AND <devices> AND <filters>`: the part every read shares.
    fn push_where(&self, statement: &mut Statement, filters: &Filters) {
        self.push_project_since(statement, self.page.start);
        statement.push_sql(" AND flowStartAt < ");
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(self.page.end),
        );
        self.devices
            .append_to_statement(statement, "networkDeviceId");

        let mut push_equal = |columns: &[&str], value: &dyn Fn(&mut Statement)| {
            for (index, column) in columns.iter().enumerate() {
                statement.push_sql(match (index, columns.len()) {
                    (0, 1) => " AND ",
                    (0, _) => " AND (",
                    _ => " OR ",
                });
                statement.push_sql(column);
                statement.push_sql(" = ");
                value(statement);
            }
            if columns.len() > 1 {
                statement.push_sql(")");
            }
        };
        for (columns, value) in [
            (&["srcIp"][..], &filters.source_ip),
            (&["dstIp"], &filters.destination_ip),
            (&["srcIp", "dstIp"], &filters.host_ip),
            (&["networkDeviceId"], &filters.network_device_id),
            (&["exporterIp"], &filters.exporter_ip),
        ] {
            if let Some(value) = value {
                push_equal(columns, &|statement| {
                    statement.push_text_param(value, ParamOptions::plain());
                });
            }
        }
        for (columns, value) in [
            (&["protocol"][..], filters.protocol_number),
            (&["srcPort", "dstPort"], filters.port),
            (
                &["inputInterfaceIndex", "outputInterfaceIndex"],
                filters.interface_index,
            ),
        ] {
            if let Some(value) = value {
                push_equal(columns, &|statement| {
                    statement.push_param(ChParamType::Int64, value.to_string());
                });
            }
        }
    }

    fn push_project_since(&self, statement: &mut Statement, since: DateTime<Utc>) {
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ChParamType::String, self.project_id);
        statement.push_sql(" AND flowStartAt >= ");
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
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

    /// Everything the page shows of its window. A device's page lists its interfaces, a site's
    /// and the network's their devices.
    pub(super) async fn aggregates(&self) -> Result<Aggregates, ClickHouseError> {
        let is_device_page = self.page.network_device_id.is_some();
        let (
            totals,
            series,
            sources,
            destinations,
            conversations,
            applications,
            interfaces,
            devices,
        ) = tokio::try_join!(
            self.run(self.totals()),
            self.run(self.series()),
            self.run(self.top_addresses("srcIp", "srcName")),
            self.run(self.top_addresses("dstIp", "dstName")),
            self.run(self.top_conversations()),
            self.run(self.top_applications()),
            async {
                match is_device_page {
                    true => self.run(self.top_interfaces()).await,
                    false => Ok(Vec::new()),
                }
            },
            async {
                match is_device_page {
                    true => Ok(Vec::new()),
                    false => self.run(self.top_devices()).await,
                }
            },
        )?;

        let mut names = NewestNames::default();
        for row in sources.iter().chain(&destinations) {
            names.keep(row, "ip", "resolvedName", "resolvedAt");
        }
        for row in &conversations {
            names.keep(row, "sourceIp", "sourceName", "sourceNameAt");
            names.keep(row, "destinationIp", "destinationName", "destinationNameAt");
        }
        let totals = totals.into_iter().next().unwrap_or_default();
        let address_rows = |rows: Vec<Row>| {
            rows.iter()
                .map(|row| with(octets_and_packets(row), &[("ip", json!(text(row, "ip")))]))
                .collect()
        };
        let has_interface_filter = self.page.filters.interface_index.is_some();
        Ok(Aggregates {
            totals: with(
                octets_and_packets(&totals),
                &[("flows", json!(json_to_u64(totals.get("totalFlows"))))],
            ),
            max_sampling_rate: json_to_u64(totals.get("maxSamplingRate")).max(1),
            series: series
                .iter()
                .map(|row| {
                    let mut point = json!({
                        "time": time(row, "bucket"),
                        "octets": json_to_u64(row.get("bucketOctets")),
                    });
                    if has_interface_filter {
                        point["inOctets"] = json!(json_to_u64(row.get("inOctets")));
                        point["outOctets"] = json!(json_to_u64(row.get("outOctets")));
                    }
                    point
                })
                .collect(),
            top_sources: address_rows(sources),
            top_destinations: address_rows(destinations),
            top_conversations: conversations
                .iter()
                .map(|row| {
                    with(
                        octets_and_packets(row),
                        &[
                            ("sourceIp", json!(text(row, "sourceIp"))),
                            ("destinationIp", json!(text(row, "destinationIp"))),
                        ],
                    )
                })
                .collect(),
            top_applications: applications
                .iter()
                .map(|row| {
                    with(
                        octets_and_packets(row),
                        &[
                            (
                                "protocolNumber",
                                json!(json_to_u64(row.get("protocolNumber"))),
                            ),
                            ("port", json!(json_to_u64(row.get("servicePort")))),
                        ],
                    )
                })
                .collect(),
            top_interfaces: interfaces
                .iter()
                .map(|row| {
                    let index = json_to_u64(row.get("interfaceIndex"));
                    let listed = Map::from_iter([
                        ("interfaceIndex".to_string(), json!(index)),
                        (
                            "inOctets".to_string(),
                            json!(json_to_u64(row.get("inOctets"))),
                        ),
                        (
                            "outOctets".to_string(),
                            json!(json_to_u64(row.get("outOctets"))),
                        ),
                    ]);
                    (index, listed)
                })
                .collect(),
            top_devices: devices
                .iter()
                .map(|row| Sender {
                    network_device_id: text(row, "networkDeviceId"),
                    exporter_ip: text(row, "exporterAddress"),
                    row: octets_and_packets(row),
                })
                .collect(),
            dns_names: names.names(),
        })
    }

    fn totals(&self) -> Statement {
        self.select(
            &format!(
                "sum(octets) AS totalOctets, sum(packets) AS totalPackets, \
                 sum({FLOW_COUNT}) AS totalFlows, max(greatest(samplingRate, 1)) AS maxSamplingRate"
            ),
            &self.page.filters,
        )
    }

    fn series(&self) -> Statement {
        let mut columns = format!(
            "toStartOfInterval(flowStartAt, INTERVAL {} SECOND) AS bucket, \
             sum(octets) AS bucketOctets",
            self.page.bucket_seconds()
        );
        if let Some(index) = self.page.filters.interface_index {
            columns.push_str(&format!(
                ", sumIf(octets, inputInterfaceIndex = {index}) AS inOctets, \
                 sumIf(octets, outputInterfaceIndex = {index}) AS outOctets"
            ));
        }
        let mut statement = self.select(&columns, &self.page.filters);
        statement.push_sql(" GROUP BY bucket ORDER BY bucket ASC");
        statement
    }

    /// The busiest sources (or destinations), each with the newest DNS name its flows carried
    /// in the window: read in the same pass as the bytes, never one lookup a row.
    fn top_addresses(&self, address: &str, name: &str) -> Statement {
        let mut statement = self.select(
            &format!(
                "{address} AS ip, argMaxIf({name}, flowStartAt, {name} != '') AS resolvedName, \
                 maxIf(flowStartAt, {name} != '') AS resolvedAt, sum(octets) AS totalOctets, \
                 sum(packets) AS totalPackets"
            ),
            &self.page.filters,
        );
        statement.push_sql(&format!(
            " GROUP BY ip ORDER BY totalOctets DESC LIMIT {TOP_LIMIT}"
        ));
        statement
    }

    fn top_conversations(&self) -> Statement {
        let mut statement = self.select(
            "srcIp AS sourceIp, dstIp AS destinationIp, \
             argMaxIf(srcName, flowStartAt, srcName != '') AS sourceName, \
             maxIf(flowStartAt, srcName != '') AS sourceNameAt, \
             argMaxIf(dstName, flowStartAt, dstName != '') AS destinationName, \
             maxIf(flowStartAt, dstName != '') AS destinationNameAt, \
             sum(octets) AS totalOctets, sum(packets) AS totalPackets",
            &self.page.filters,
        );
        statement.push_sql(&format!(
            " GROUP BY sourceIp, destinationIp ORDER BY totalOctets DESC LIMIT {TOP_LIMIT}"
        ));
        statement
    }

    fn top_applications(&self) -> Statement {
        let mut statement = self.select(
            &format!(
                "protocol AS protocolNumber, {SERVICE_PORT} AS servicePort, \
                 sum(octets) AS totalOctets, sum(packets) AS totalPackets"
            ),
            &self.page.filters,
        );
        statement.push_sql(&format!(
            " GROUP BY protocolNumber, servicePort ORDER BY totalOctets DESC LIMIT {TOP_LIMIT}"
        ));
        statement
    }

    /// A device's busiest interfaces, in and out, from one scan: each row is counted once for
    /// the interface it came in through and once for the one it left through, and an unknown
    /// interface (0) is left out.
    fn top_interfaces(&self) -> Statement {
        let mut statement = self.select_from(
            "tupleElement(direction, 1) AS interfaceIndex, \
             sumIf(octets, tupleElement(direction, 2) = 1) AS inOctets, \
             sumIf(octets, tupleElement(direction, 2) = 2) AS outOctets",
        );
        statement.push_sql(
            " ARRAY JOIN [(toUInt64(inputInterfaceIndex), 1), \
             (toUInt64(outputInterfaceIndex), 2)] AS direction",
        );
        self.push_where(&mut statement, &self.page.filters);
        statement.push_sql(&format!(
            " GROUP BY interfaceIndex HAVING interfaceIndex > 0 \
             ORDER BY (inOctets + outOctets) DESC LIMIT {TOP_LIMIT}"
        ));
        statement
    }

    /// The devices sending the most, on a site's or the network's page. The exporters that are
    /// no device yet, whose rows have the project's own ID, are told apart by address; a
    /// device's rows sum whatever address it sent from.
    fn top_devices(&self) -> Statement {
        let mut statement = self.select(
            "networkDeviceId, any(exporterIp) AS exporterAddress, sum(octets) AS totalOctets, \
             sum(packets) AS totalPackets",
            &self.page.filters,
        );
        statement.push_sql(" GROUP BY networkDeviceId, if(networkDeviceId = ");
        statement.push_param(ChParamType::String, self.project_id);
        statement.push_sql(&format!(
            ", exporterIp, '') ORDER BY totalOctets DESC LIMIT {TOP_LIMIT}"
        ));
        statement
    }

    /// Who has sent flows in the past hour, within the page's devices: one row per device and
    /// address it sent from, newest first.
    pub(super) async fn sources(&self, now: DateTime<Utc>) -> Result<Vec<Sender>, ClickHouseError> {
        let mut statement = self.select_from(&format!(
            "networkDeviceId, exporterIp, \
             argMaxIf(flowFormat, ingestedAt, flowFormat != '') AS latestFormat, \
             max(greatest(samplingRate, 1)) AS maxSamplingRate, \
             argMax(probeId, ingestedAt) AS latestProbeId, \
             max(ingestedAt) AS lastFlowAt, sum({FLOW_COUNT}) AS totalFlows, \
             sum(octets) AS totalOctets"
        ));
        self.push_project_since(&mut statement, now - SOURCES_LOOKBACK);
        self.devices
            .append_to_statement(&mut statement, "networkDeviceId");
        statement.push_sql(&format!(
            " GROUP BY networkDeviceId, exporterIp ORDER BY lastFlowAt DESC LIMIT {SOURCES_LIMIT}"
        ));
        let rows = self.run(statement).await?;
        Ok(rows
            .iter()
            .map(|row| {
                let mut source = Map::from_iter([
                    ("flowFormat".to_string(), json!(text(row, "latestFormat"))),
                    (
                        "samplingRate".to_string(),
                        json!(json_to_u64(row.get("maxSamplingRate")).max(1)),
                    ),
                    ("lastFlowAt".to_string(), json!(time(row, "lastFlowAt"))),
                    (
                        "flows".to_string(),
                        json!(json_to_u64(row.get("totalFlows"))),
                    ),
                    (
                        "octets".to_string(),
                        json!(json_to_u64(row.get("totalOctets"))),
                    ),
                ]);
                let probe_id = text(row, "latestProbeId");
                if !probe_id.is_empty() {
                    source.insert("probeId".to_string(), json!(probe_id));
                }
                Sender {
                    network_device_id: text(row, "networkDeviceId"),
                    exporter_ip: text(row, "exporterIp"),
                    row: source,
                }
            })
            .collect())
    }

    /// When the device's newest flow started, within retention; `None` when it has sent none.
    pub(super) async fn last_flow_at(
        &self,
        network_device_id: &str,
    ) -> Result<Option<String>, ClickHouseError> {
        if self.devices.denies_all() {
            return Ok(None);
        }
        let mut statement = self.select_from("flowStartAt");
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ChParamType::String, self.project_id);
        statement.push_sql(" AND networkDeviceId = ");
        statement.push_text_param(network_device_id, ParamOptions::plain());
        self.devices
            .append_to_statement(&mut statement, "networkDeviceId");
        // The sort key ends in flowStartAt, so reading it backwards stops at the first row.
        statement.push_sql(" ORDER BY flowStartAt DESC LIMIT 1");
        let rows = self.run(statement).await?;
        Ok(rows
            .first()
            .map(|row| time(row, "flowStartAt"))
            .filter(|at| !at.is_empty()))
    }

    /// The addresses on either side of the page's flows whose DNS name holds `text`, each with
    /// the newest such name. The text is matched literally, without case.
    pub(super) async fn addresses_by_dns_name(
        &self,
        text: &str,
    ) -> Result<BTreeMap<String, String>, ClickHouseError> {
        let side = |address: &str, name: &str| {
            let mut statement = self.select(
                &format!(
                    "{address} AS ip, argMax({name}, flowStartAt) AS resolvedName, \
                     max(flowStartAt) AS resolvedAt"
                ),
                &Filters::default(),
            );
            statement.push_sql(&format!(" AND positionCaseInsensitive({name}, "));
            statement.push_text_param(text, ParamOptions::plain());
            statement.push_sql(") > 0 GROUP BY ip");
            statement
        };
        let mut statement = Statement::from_sql(
            "SELECT ip, argMax(resolvedName, resolvedAt) AS foundName, \
             max(resolvedAt) AS foundAt FROM (",
        );
        statement.append(&side("srcIp", "srcName"));
        statement.push_sql(" UNION ALL ");
        statement.append(&side("dstIp", "dstName"));
        statement.push_sql(&format!(
            ") GROUP BY ip ORDER BY foundAt DESC LIMIT {FIND_NAMES_LIMIT}"
        ));
        let rows = self.run(statement).await?;
        Ok(rows
            .iter()
            .map(|row| (self::text(row, "ip"), self::text(row, "foundName")))
            .filter(|(address, name)| !address.is_empty() && !name.is_empty())
            .collect())
    }

    /// Of these addresses, those the page's window has traffic of, busiest first, sent and
    /// received together.
    pub(super) async fn traffic_of(
        &self,
        addresses: &[String],
    ) -> Result<Vec<(String, f64)>, ClickHouseError> {
        if addresses.is_empty() {
            return Ok(Vec::new());
        }
        let side = |address: &str| {
            let mut statement = self.select(
                &format!("{address} AS ip, sum(octets) AS sideOctets"),
                &Filters::default(),
            );
            statement.push_sql(&format!(" AND {address} IN "));
            // A network's hosts, its people's among them: kept out of ClickHouse's own records
            // of the query (#11623).
            statement.push_text_array_param(addresses, ParamOptions::read_by_index());
            statement.push_sql(" GROUP BY ip");
            statement
        };
        let mut statement = Statement::from_sql("SELECT ip, sum(sideOctets) AS totalOctets FROM (");
        statement.append(&side("srcIp"));
        statement.push_sql(" UNION ALL ");
        statement.append(&side("dstIp"));
        statement.push_sql(&format!(
            ") GROUP BY ip ORDER BY totalOctets DESC LIMIT {FIND_LIMIT}"
        ));
        let rows = self.run(statement).await?;
        Ok(rows
            .iter()
            .map(|row| (text(row, "ip"), json_to_f64(row.get("totalOctets"))))
            .filter(|(address, _)| !address.is_empty())
            .collect())
    }
}

/// A read ClickHouse refused to finish in time, in the page's own words, and any other failure
/// as it is. 504, not 408: a browser sends a request answered 408 again.
pub(super) fn refused(error: ClickHouseError, when_it_times_out: &str) -> AnalyticsApiError {
    match error {
        ClickHouseError::Timeout(_) => AnalyticsApiError::Timeout(when_it_times_out.to_string()),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::ClickHouseConfig;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn last_flow_at_respects_device_scope_and_short_circuits_when_denied(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hits = Arc::new(AtomicUsize::new(0));
        let last_sql = Arc::new(parking_lot::Mutex::new(String::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let hits_srv = Arc::clone(&hits);
        let sql_srv = Arc::clone(&last_sql);
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                *sql_srv.lock() = req;
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
        let now = Utc::now();
        let page = PageRequest {
            start: now - TimeDelta::hours(1),
            end: now,
            network_device_id: Some("dev-b".to_string()),
            network_site_id: None,
            filters: Filters::default(),
        };

        // 1. When devices.denies_all() is true, last_flow_at returns None without querying ClickHouse.
        let denied = TelemetryServiceFilter {
            service_ids: Some(Vec::new()),
            excluded_service_ids: None,
        };
        let flows = Flows {
            client: &client,
            project_id: "proj-1",
            devices: &denied,
            page: &page,
        };
        assert_eq!(flows.last_flow_at("dev-b").await?, None);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 2. When devices restricts to dev-a, last_flow_at appends the device filter to SQL.
        let scoped = TelemetryServiceFilter {
            service_ids: Some(vec!["dev-a".to_string()]),
            excluded_service_ids: None,
        };
        let flows_scoped = Flows {
            client: &client,
            project_id: "proj-1",
            devices: &scoped,
            page: &page,
        };
        assert_eq!(flows_scoped.last_flow_at("dev-b").await?, None);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let sql = last_sql.lock().clone();
        assert!(
            sql.contains("networkDeviceId") && sql.contains("dev-a"),
            "last_flow_at must apply device scope filter: {sql}"
        );
        server.abort();
        Ok(())
    }
}
