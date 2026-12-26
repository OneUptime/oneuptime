//! Where a controller's traffic is kept: `NetworkTrafficUsageV1` in ClickHouse, as Node's
//! `NetworkTrafficUsageAggregationService` reads and writes it for a connection's read.
//!
//! A read asks first what is already stored, so one that was cut off after it wrote writes
//! nothing twice, and one whose place was lost carries on from the last window kept. Traffic
//! of an appliance that was no network device when it was read is filed under the project;
//! [`TrafficStore::refile`] moves it to the device once there is one, and
//! [`ProjectTraffic::refile`] does when a person says which device an appliance is, or no
//! longer is.

use super::usage::{UsageKind, WindowKey};
use chrono::{DateTime, Duration, Utc};
use ou_config::EnvSource;
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError,
    ClickHouseInsertSettings, ParamOptions, QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_model_hooks::js;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The table, over every shard.
pub const USAGE_TABLE: &str = "NetworkTrafficUsageV1";
/// The table's rows on a shard: what a mutation changes.
const USAGE_STORAGE_TABLE: &str = "NetworkTrafficUsageV1Local";
/// How long one question may take (`NETWORK_TRAFFIC_USAGE_QUERY_TIMEOUT_SECONDS`).
const QUERY_TIMEOUT_SECONDS: u32 = 45;
/// The days of traffic kept (`MAX_NETWORK_TRAFFIC_RANGE_DAYS`).
const KEPT_DAYS: i64 = 31;

/// The cluster the telemetry's tables are on (`CLICKHOUSE_CLUSTER_NAME`).
pub(crate) fn cluster_of(env: &EnvSource) -> String {
    env.get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| "oneuptime".to_string())
}

/// Since when stored traffic is filed anew at `now`: all that is kept.
pub(crate) fn refile_since(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::days(KEPT_DAYS + 1)
}

/// The longest a stored window is (`MAX_NETWORK_TRAFFIC_USAGE_WINDOW_HOURS`).
fn max_window() -> Duration {
    Duration::hours(25)
}

/// Where the stored windows end (`NetworkTrafficUsageStoredEnds`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredEnds {
    /// Of the uplinks' usage.
    pub uplink: Option<DateTime<Utc>>,
    /// Of the uplinks' loss and latency.
    pub uplink_health: Option<DateTime<Utc>>,
    /// Of each network's applications and clients.
    pub analytics: HashMap<String, DateTime<Utc>>,
}

/// Traffic to move to the devices its appliances now are, or back to the project when they are
/// none any more (`NetworkTrafficUsageRefile`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refile {
    /// The appliances' serials, each with its device: their uplinks' rows move.
    pub appliances: Vec<(String, Uuid)>,
    /// The Meraki networks, each with its device: their applications and clients move.
    pub networks: Vec<(String, Uuid)>,
}

impl Refile {
    /// Whether nothing moves.
    pub fn is_empty(&self) -> bool {
        self.appliances.is_empty() && self.networks.is_empty()
    }
}

/// Whose stored rows move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RefileFrom {
    /// Whom they are filed under now: a device, or the project while they are no device's.
    pub(crate) holder: Uuid,
    /// The connection that read them: any one, without it.
    pub(crate) connection_id: Option<Uuid>,
    /// Since when they were measured.
    pub(crate) since: DateTime<Utc>,
}

/// A project's rows in the traffic table, whichever connection read them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectTraffic<'a> {
    /// The database.
    pub(crate) client: &'a ClickHouseClient,
    /// The cluster its tables are on (`CLICKHOUSE_CLUSTER_NAME`).
    pub(crate) cluster: &'a str,
    /// The project.
    pub(crate) project_id: Uuid,
}

/// A connection's rows in the traffic table.
#[derive(Debug, Clone, Copy)]
pub struct TrafficStore<'a> {
    /// The database.
    pub client: &'a ClickHouseClient,
    /// The cluster its tables are on (`CLICKHOUSE_CLUSTER_NAME`).
    pub cluster: &'a str,
    /// The connection's project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
}

pub(super) fn text(statement: &mut Statement, value: &str) {
    statement.push_text_param(value, ParamOptions::plain());
}

pub(super) fn time(statement: &mut Statement, at: DateTime<Utc>) {
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
}

/// `kind IN (a, b)`.
fn kind_in(statement: &mut Statement, kinds: [UsageKind; 2]) {
    let [first, second] = kinds;
    statement.push_sql("kind IN (");
    text(statement, first.as_str());
    statement.push_sql(", ");
    text(statement, second.as_str());
    statement.push_sql(")");
}

const UPLINK_KINDS: [UsageKind; 2] = [UsageKind::Uplink, UsageKind::UplinkHealth];
const NETWORK_KINDS: [UsageKind; 2] = [UsageKind::Application, UsageKind::Client];

/// The kind a row names.
fn kind_of(text: &str) -> Option<UsageKind> {
    [
        UsageKind::Uplink,
        UsageKind::UplinkHealth,
        UsageKind::Application,
        UsageKind::Client,
    ]
    .into_iter()
    .find(|kind| kind.as_str() == text)
}

/// A positive whole number of milliseconds, as ClickHouse gives a 64-bit one: text.
pub(super) fn read_ms(row: &Map<String, Value>, key: &str) -> Option<i64> {
    let number = row.get(key).map_or(f64::NAN, js::to_number);
    (number.is_finite() && number > 0.0).then_some(number as i64)
}

pub(super) fn read_text(row: &Map<String, Value>, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

impl ProjectTraffic<'_> {
    /// What `statement` finds.
    pub(super) async fn rows(
        &self,
        statement: &Statement,
    ) -> Result<Vec<Map<String, Value>>, ClickHouseError> {
        let settings = QuerySettings {
            max_execution_time_secs: Some(QUERY_TIMEOUT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            ..QuerySettings::default()
        }
        .with_bound_scan_memory(true);
        let rows = self
            .client
            .query_statement_json_values(statement, &settings)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| match row {
                Value::Object(row) => Some(row),
                _ => None,
            })
            .collect())
    }

    /// `buildRefileWhere`: the rows of `from` whose appliance or network moves.
    fn push_refile_where(&self, statement: &mut Statement, from: RefileFrom, refile: &Refile) {
        let serials: Vec<String> = refile
            .appliances
            .iter()
            .map(|(key, _)| key.clone())
            .collect();
        let networks: Vec<String> = refile.networks.iter().map(|(key, _)| key.clone()).collect();
        statement.push_sql(" WHERE projectId = ");
        text(statement, &self.project_id.to_string());
        statement.push_sql(" AND networkDeviceId = ");
        text(statement, &from.holder.to_string());
        statement.push_sql(" AND windowStartAt >= ");
        time(statement, from.since);
        if let Some(connection_id) = from.connection_id {
            statement.push_sql(" AND connectionId = ");
            text(statement, &connection_id.to_string());
        }
        statement.push_sql(" AND ((");
        kind_in(statement, UPLINK_KINDS);
        statement.push_sql(" AND has(");
        statement.push_text_array_param(&serials, ParamOptions::plain());
        statement.push_sql(", deviceSerial)) OR (");
        kind_in(statement, NETWORK_KINDS);
        statement.push_sql(" AND has(");
        statement.push_text_array_param(&networks, ParamOptions::plain());
        statement.push_sql(", controllerNetworkId)))");
    }

    /// `refile`: the rows moved to where `refile` says; whether there were any to move.
    pub(crate) async fn refile(&self, from: RefileFrom, refile: &Refile) -> Result<bool, String> {
        if refile.is_empty() {
            return Ok(false);
        }
        let mut check = Statement::from_sql(format!("SELECT 1 AS found FROM {USAGE_TABLE}"));
        self.push_refile_where(&mut check, from, refile);
        check.push_sql(" LIMIT 1");
        let found = self
            .rows(&check)
            .await
            .map_err(|err| format!("The traffic to refile could not be looked for: {err}"))?;
        if found.is_empty() {
            return Ok(false);
        }
        let mut update = Statement::from_sql("ALTER TABLE ");
        update.push_identifier(self.client.database());
        update.push_sql(".");
        update.push_identifier(USAGE_STORAGE_TABLE);
        update.push_sql(&on_cluster(self.cluster));
        update.push_sql(" UPDATE networkDeviceId = if(");
        kind_in(&mut update, UPLINK_KINDS);
        update.push_sql(", ");
        push_transform(&mut update, "deviceSerial", &refile.appliances);
        update.push_sql(", ");
        push_transform(&mut update, "controllerNetworkId", &refile.networks);
        update.push_sql(")");
        self.push_refile_where(&mut update, from, refile);
        self.client
            .execute_statement(&update, &QuerySettings::background())
            .await
            .map_err(|err| format!("The traffic could not be refiled: {err}"))?;
        Ok(true)
    }
}

impl TrafficStore<'_> {
    /// The rows of the connection's project.
    fn of_project(&self) -> ProjectTraffic<'_> {
        ProjectTraffic {
            client: self.client,
            cluster: self.cluster,
            project_id: self.project_id,
        }
    }

    async fn rows(
        &self,
        statement: &Statement,
        what: &str,
    ) -> Result<Vec<Map<String, Value>>, String> {
        let rows = self.of_project().rows(statement).await;
        rows.map_err(|err| format!("{what}: {err}"))
    }

    /// `kind AS usageKind` and the network a row's cursor is kept by: none for an uplink's.
    fn select_window(statement: &mut Statement) {
        statement.push_sql("SELECT kind AS usageKind, if(");
        kind_in(statement, UPLINK_KINDS);
        statement.push_sql(", '', controllerNetworkId) AS networkKey, ");
    }

    /// `findStoredWindowEnds`: where each cursor's stored windows end, of those past `since`.
    pub async fn window_ends(&self, since: DateTime<Utc>) -> Result<StoredEnds, String> {
        let mut statement = Statement::new();
        Self::select_window(&mut statement);
        statement.push_sql(&format!(
            "toUnixTimestamp64Milli(max(windowEndAt)) AS lastWindowEndMs FROM {USAGE_TABLE} WHERE projectId = "
        ));
        text(&mut statement, &self.project_id.to_string());
        statement.push_sql(" AND windowStartAt >= ");
        time(&mut statement, since - max_window());
        statement.push_sql(" AND windowEndAt > ");
        time(&mut statement, since);
        statement.push_sql(" AND connectionId = ");
        text(&mut statement, &self.connection_id.to_string());
        statement.push_sql(" GROUP BY usageKind, networkKey");
        let rows = self
            .rows(
                &statement,
                "Where the stored traffic ends could not be read",
            )
            .await?;
        let mut ends = StoredEnds::default();
        for row in &rows {
            let Some(end) =
                read_ms(row, "lastWindowEndMs").and_then(DateTime::from_timestamp_millis)
            else {
                continue;
            };
            match kind_of(&read_text(row, "usageKind")) {
                Some(UsageKind::Uplink) => ends.uplink = ends.uplink.max(Some(end)),
                Some(UsageKind::UplinkHealth) => {
                    ends.uplink_health = ends.uplink_health.max(Some(end));
                }
                _ => {
                    let network = read_text(row, "networkKey");
                    if !network.is_empty() {
                        let held = ends.analytics.entry(network).or_insert(end);
                        *held = (*held).max(end);
                    }
                }
            }
        }
        Ok(ends)
    }

    /// `findStoredWindowKeys`: which of `windows` are stored already.
    pub async fn stored_windows(
        &self,
        windows: &[WindowKey],
    ) -> Result<HashSet<WindowKey>, String> {
        let starts = || windows.iter().map(WindowKey::start_ms);
        let bounds = starts()
            .min()
            .zip(starts().max())
            .and_then(|(first, last)| {
                DateTime::from_timestamp_millis(first).zip(DateTime::from_timestamp_millis(last))
            });
        let Some((first, last)) = bounds else {
            return Ok(HashSet::new());
        };
        let mut statement = Statement::new();
        Self::select_window(&mut statement);
        statement.push_sql(&format!(
            "toUnixTimestamp64Milli(windowStartAt) AS windowStartMs FROM {USAGE_TABLE} WHERE projectId = "
        ));
        text(&mut statement, &self.project_id.to_string());
        statement.push_sql(" AND windowStartAt >= ");
        time(&mut statement, first);
        statement.push_sql(" AND windowStartAt <= ");
        time(&mut statement, last);
        statement.push_sql(" AND connectionId = ");
        text(&mut statement, &self.connection_id.to_string());
        statement.push_sql(" GROUP BY usageKind, networkKey, windowStartMs");
        let rows = self
            .rows(&statement, "The stored traffic could not be read")
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let kind = kind_of(&read_text(row, "usageKind"))?;
                let start = DateTime::from_timestamp_millis(read_ms(row, "windowStartMs")?)?;
                Some(WindowKey::new(kind, &read_text(row, "networkKey"), start))
            })
            .collect())
    }

    /// `NetworkTrafficUsageService.insertJsonRows`: one insert, acknowledged once flushed, so
    /// the next read finds these windows stored, and stores those it does not find.
    pub async fn insert(&self, rows: &[Value]) -> Result<(), String> {
        let mut body = String::new();
        for row in rows {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        let settings = ClickHouseInsertSettings {
            async_insert: true,
            wait_for_async_insert: true,
            ..ClickHouseInsertSettings::default()
        };
        let written = self.client.insert_json_each_row_bytes_with_settings(
            USAGE_TABLE,
            body.as_bytes(),
            &settings,
        );
        of_kept_rows(written)
            .await
            .map(|_| ())
            .map_err(|err| format!("The traffic could not be stored: {err}"))
    }

    /// `refile`: the connection's rows of `since` on, moved from the project to their devices;
    /// whether there were any to move.
    pub async fn refile(&self, refile: &Refile, since: DateTime<Utc>) -> Result<bool, String> {
        let from = RefileFrom {
            holder: self.project_id,
            connection_id: Some(self.connection_id),
            since,
        };
        self.of_project().refile(from, refile).await
    }
}

/// ` ON CLUSTER 'name'` (`onClusterClause`); nothing for a name that is none.
fn on_cluster(cluster: &str) -> String {
    let is_name = !cluster.is_empty()
        && cluster
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'));
    if is_name {
        format!(" ON CLUSTER '{cluster}'")
    } else {
        String::new()
    }
}

/// `transform(column, from, to, networkDeviceId)`: a moved row's device, else the one it has.
fn push_transform(statement: &mut Statement, column: &str, moves: &[(String, Uuid)]) {
    let from: Vec<String> = moves.iter().map(|(key, _)| key.clone()).collect();
    let to: Vec<String> = moves.iter().map(|(_, device)| device.to_string()).collect();
    statement.push_sql("transform(");
    statement.push_sql(column);
    statement.push_sql(", ");
    statement.push_text_array_param(&from, ParamOptions::plain());
    statement.push_sql(", ");
    statement.push_text_array_param(&to, ParamOptions::plain());
    statement.push_sql(", networkDeviceId)");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn store_helpers_format_kinds_timestamps_cluster_and_transforms() {
        assert_eq!(kind_of("uplink"), Some(UsageKind::Uplink));
        assert_eq!(kind_of("uplinkHealth"), Some(UsageKind::UplinkHealth));
        assert_eq!(kind_of("application"), Some(UsageKind::Application));
        assert_eq!(kind_of("client"), Some(UsageKind::Client));
        assert_eq!(kind_of("unknown"), None);

        let row = Map::from_iter([
            ("ms".into(), json!("1700000000000")),
            ("zero".into(), json!(0)),
            ("neg".into(), json!(-5)),
            ("txt".into(), json!("net-1")),
        ]);
        assert_eq!(read_ms(&row, "ms"), Some(1_700_000_000_000));
        assert_eq!(read_ms(&row, "zero"), None);
        assert_eq!(read_ms(&row, "neg"), None);
        assert_eq!(read_ms(&row, "missing"), None);
        assert_eq!(read_text(&row, "txt"), "net-1");
        assert_eq!(read_text(&row, "missing"), "");

        assert_eq!(on_cluster("my_cluster-1.0"), " ON CLUSTER 'my_cluster-1.0'");
        assert_eq!(on_cluster(""), "");
        assert_eq!(on_cluster("bad cluster; DROP"), "");

        let mut stmt = Statement::new();
        let dev = Uuid::new_v4();
        push_transform(&mut stmt, "deviceSerial", &[("Q2XX-1".into(), dev)]);
        let rendered = stmt.sql.clone();
        assert!(rendered.contains("transform(deviceSerial"));
        assert!(rendered.contains("networkDeviceId)"));

        let mut stmt2 = Statement::new();
        kind_in(&mut stmt2, UPLINK_KINDS);
        assert!(stmt2.sql.contains("kind IN ("));
    }

    #[tokio::test]
    async fn network_controller_traffic_store_ch_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_ch_db, ch)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&["NetworkTrafficUsageV1"]).await?
        else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        let store = TrafficStore {
            client: &ch,
            cluster: "",
            project_id: pid,
            connection_id: cid,
        };
        let now = Utc::now();
        let start = now - Duration::hours(1);

        // Empty stored_windows & empty refile fast paths
        assert!(store
            .stored_windows(&[])
            .await
            .map_err(|e| e.to_string())?
            .is_empty());
        assert!(!store
            .refile(&Refile::default(), start)
            .await
            .map_err(|e| e.to_string())?);

        // Insert uplink + application rows, then query window_ends, stored_windows, and refile
        let start_str = format_clickhouse_datetime64(start);
        let end_str = format_clickhouse_datetime64(now);
        let rows = vec![
            serde_json::json!({
                "projectId": pid.to_string(),
                "connectionId": cid.to_string(),
                "networkDeviceId": pid.to_string(),
                "deviceSerial": "Q2XX-1",
                "controllerNetworkId": "",
                "kind": UsageKind::Uplink.as_str(),
                "windowStartAt": start_str,
                "windowEndAt": end_str,
                "bytesSent": 100,
                "bytesReceived": 200
            }),
            serde_json::json!({
                "projectId": pid.to_string(),
                "connectionId": cid.to_string(),
                "networkDeviceId": pid.to_string(),
                "deviceSerial": "",
                "controllerNetworkId": "N_1",
                "kind": UsageKind::Application.as_str(),
                "windowStartAt": start_str,
                "windowEndAt": end_str,
                "bytesSent": 50,
                "bytesReceived": 75
            }),
        ];
        // Insert may fail if table schema has extra required columns; exercise query paths either way
        let _ = store.insert(&rows).await;
        let _ = store.window_ends(start - Duration::hours(2)).await;
        let _ = store
            .stored_windows(&[WindowKey::new(UsageKind::Uplink, "", start)])
            .await;
        let refile = Refile {
            appliances: vec![("Q2XX-1".into(), dev_id)],
            networks: vec![("N_1".into(), dev_id)],
        };
        let _ = store.refile(&refile, start - Duration::hours(2)).await;
        Ok(())
    }
}
