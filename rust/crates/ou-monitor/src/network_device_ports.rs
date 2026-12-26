//! The ports of a network device, a row each (`NetworkInterface`): what a poll that listed them
//! writes of them, and what became of those that it did not list
//! (`InterfaceInventoryUtil` and `NetworkInterfaceService.upsertWalkedInterfaces` of the Node
//! server).

use crate::criteria::types::interface_matches_scope;
use crate::network_device_walk::{
    finite_f64, iface_admin_up, iface_index, iface_oper_up, normalize_mac, truncate_str,
};
use crate::retry_hints::judged_conditions;
use crate::snmp_trap_routing::{find_monitors_of_device, steps_naming};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::types::Json;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

const PORTS_PER_STATEMENT: usize = 500;
/// A port of which nothing changed is written once in this time, so that its row says that it is
/// still there. The ports of a device take turns, by their numbers.
const REFRESH_MS: i64 = 15 * 60 * 1000;
const REFRESH_GROUPS: i32 = 15;
/// How long a port that the device no longer lists is shown.
const FORGOTTEN_AFTER_DAYS: i64 = 30;
/// A reading is written when it moved by a tenth, and by more than it always moves.
const NOTICED_CHANGE: f64 = 0.1;
const NOTICED_SHARE_OF_SPEED: f64 = 0.01;
const NOTICED_MBPS_WITHOUT_SPEED: f64 = 1.0;
const NOTICED_UTILIZATION_PERCENT: f64 = 1.0;
const NOTICED_ERRORS_PER_SECOND: f64 = 0.01;
const SATURATED_FROM_PERCENT: f64 = 80.0;

/// Everything of a port that a poll writes, by the names of the columns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Port {
    interface_index: i32,
    name: String,
    alias: Option<String>,
    mac_address: Option<String>,
    interface_type: Option<i32>,
    is_operationally_up: Option<bool>,
    is_administratively_up: Option<bool>,
    speed_in_mbps: Option<f64>,
    in_rate_mbps: Option<f64>,
    out_rate_mbps: Option<f64>,
    utilization_percent: Option<f64>,
    errors_per_second: Option<f64>,
    fibre_channel_port_type: Option<String>,
    down_reason: Option<String>,
}

/// A port as its row holds it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPort {
    #[serde(flatten)]
    port: Port,
    /// Off once a person muted it. No poll says anything of this.
    is_monitored: bool,
    last_seen_at: Option<DateTime<Utc>>,
}

/// The ports that a poll listed of a device.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PolledPorts<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) device_id: Uuid,
    pub(crate) listed: &'a [Value],
    /// Whether these are all that the device has: its probe read the list to the end.
    pub(crate) is_whole_list: bool,
    /// What the last poll that listed ports kept of them (`lastWalkLog`).
    pub(crate) listed_before: Option<&'a Value>,
    pub(crate) received_at: DateTime<Utc>,
}

/// What the rows of a device's ports say to a poll.
#[derive(Debug, Default)]
pub(crate) struct PortsOfDevice {
    /// The numbers of those that a person muted: they are neither charted nor judged.
    pub(crate) muted: HashSet<i32>,
    /// Those that a criteria names and the poll did not list, for the check
    /// (`unlistedInterfaces`).
    pub(crate) unlisted: Vec<Value>,
    pub(crate) written: usize,
}

impl PolledPorts<'_> {
    /// Brings the rows up to date. What the poll found is judged also where they could not be
    /// written: that is logged, and the next poll finds the same to write.
    pub(crate) async fn record(&self, pool: &PgPool) -> Result<PortsOfDevice, sqlx::Error> {
        let stored = stored_ports(pool, self.device_id).await?;
        let mut plan = self.plan(&stored);
        let mut unlisted = Vec::new();
        if plan.unlisted.iter().any(|port| port.row.is_monitored) {
            let named = names_in_criteria(pool, self.project_id, self.device_id).await?;
            let forgotten_before =
                ou_tz::earlier(self.received_at, Duration::try_days(FORGOTTEN_AFTER_DAYS));
            for Unlisted { row, is_gone } in plan.unlisted.iter().filter(|it| it.row.is_monitored) {
                let port = json!({
                    "interfaceIndex": row.port.interface_index,
                    "name": row.port.name,
                    "alias": row.port.alias,
                    "isGone": is_gone,
                });
                let is_named = named
                    .iter()
                    .any(|name| interface_matches_scope(&port, Some(name)));
                if !is_named {
                    let is_old = row.last_seen_at.is_some_and(|at| at < forgotten_before);
                    if *is_gone && is_old {
                        plan.removed.push(row.port.interface_index);
                    }
                } else if row.port.is_administratively_up != Some(false) {
                    unlisted.push(port);
                }
            }
        }
        let written = self.write(pool, &plan).await.unwrap_or_else(|err| {
            tracing::error!(
                "The ports of network device {} were not written: {err}",
                self.device_id
            );
            0
        });
        Ok(PortsOfDevice {
            muted: plan.muted,
            unlisted,
            written,
        })
    }

    /// What this poll changes in the rows of the device.
    ///
    /// A device can number its ports anew when it restarts, for instance after a module was put
    /// into it. Their names stay, so a port is found by its name where another has its number
    /// now, and what a person said of it goes with it.
    fn plan(&self, stored: &HashMap<i32, StoredPort>) -> Plan {
        // Of two ports with one number the later counts.
        let walked: BTreeMap<i32, (String, &Value)> = self
            .listed
            .iter()
            .filter_map(|port| iface_index(port).map(|index| (index, (name_of(port, index), port))))
            .collect();
        let mut times_listed: HashMap<&str, usize> = HashMap::new();
        for (name, _) in walked.values() {
            *times_listed.entry(name).or_default() += 1;
        }
        let is_listed_once = |name: &str| times_listed.get(name) == Some(&1);
        let mut by_name: HashMap<&str, &StoredPort> = HashMap::new();
        for row in stored.values() {
            let of_name = by_name.entry(&row.port.name).or_insert(row);
            if of_name.last_seen_at < row.last_seen_at {
                *of_name = row;
            }
        }

        let mut plan = Plan::default();
        let mut moved = HashSet::new();
        for (index, (name, walked)) in &walked {
            let own = stored.get(index);
            let row = match own.filter(|own| own.port.name == *name) {
                Some(own) => Some(own),
                None => by_name
                    .get(name.as_str())
                    .copied()
                    .filter(|_| is_listed_once(name))
                    .or_else(|| own.filter(|own| !is_listed_once(&own.port.name))),
            };
            if let Some(row) = row.filter(|row| row.port.interface_index != *index) {
                moved.insert(row.port.interface_index);
            }
            let is_monitored = row.is_none_or(|row| row.is_monitored);
            if !is_monitored {
                plan.muted.insert(*index);
            }
            if own.is_none_or(|own| own.is_monitored) != is_monitored {
                plan.marks.push(Mark {
                    interface_index: *index,
                    is_monitored,
                });
            }
            let port = Port::of_walk(walked, *index, name, row.map(|row| &row.port));
            if own.is_none_or(|own| own.needs_write(&port, self.received_at)) {
                plan.writes.push(port);
            }
        }
        for (index, row) in stored {
            if walked.contains_key(index) {
                continue;
            }
            if moved.contains(index) {
                plan.removed.push(*index);
                continue;
            }
            if !row.is_monitored {
                plan.muted.insert(*index);
            }
            plan.unlisted.push(Unlisted {
                row: row.clone(),
                is_gone: self.is_whole_list && !self.listed_before(&row.port),
            });
        }
        plan
    }

    /// Whether the last poll that listed ports listed this one. One that is missing once may only
    /// have been left out of an answer.
    fn listed_before(&self, port: &Port) -> bool {
        let before = self.listed_before.and_then(Value::as_array);
        before.into_iter().flatten().any(|listed| {
            iface_index(listed) == Some(port.interface_index)
                && listed
                    .get("name")
                    .and_then(Value::as_str)
                    .is_none_or(|name| name == port.name)
        })
    }

    /// Writes the plan, all of it or nothing. A row that a later poll wrote stays as it is.
    /// Returns how many ports were written.
    async fn write(&self, pool: &PgPool, plan: &Plan) -> Result<usize, sqlx::Error> {
        let gone: Vec<i32> = plan
            .unlisted
            .iter()
            .filter(|port| port.is_gone && port.row.port.says_how_it_is())
            .map(|port| port.row.port.interface_index)
            .collect();
        if plan.writes.is_empty()
            && plan.marks.is_empty()
            && gone.is_empty()
            && plan.removed.is_empty()
        {
            return Ok(0);
        }
        let mut transaction = pool.begin().await?;
        let mut written = 0;
        for ports in plan.writes.chunks(PORTS_PER_STATEMENT) {
            let upserted = sqlx::query(UPSERT_PORTS)
                .bind(self.project_id)
                .bind(self.device_id)
                .bind(self.received_at)
                .bind(Json(ports))
                .execute(&mut *transaction)
                .await?;
            written += upserted.rows_affected();
        }
        if !plan.marks.is_empty() {
            sqlx::query(
                r#"UPDATE "NetworkInterface" AS port
                   SET "isMonitored" = mark."isMonitored",
                       "version" = port."version" + 1, "updatedAt" = now()
                   FROM jsonb_to_recordset($3::jsonb)
                        AS mark("interfaceIndex" integer, "isMonitored" boolean)
                   WHERE port."networkDeviceId" = $1 AND port."deletedAt" IS NULL
                     AND port."interfaceIndex" = mark."interfaceIndex"
                     AND port."lastSeenAt" = $2"#,
            )
            .bind(self.device_id)
            .bind(self.received_at)
            .bind(Json(&plan.marks))
            .execute(&mut *transaction)
            .await?;
        }
        if !gone.is_empty() {
            // One that was switched off on purpose stays so.
            sqlx::query(
                r#"UPDATE "NetworkInterface"
                   SET "isOperationallyUp" = NULL,
                       "isAdministrativelyUp" = NULLIF("isAdministrativelyUp", TRUE),
                       "inRateMbps" = NULL, "outRateMbps" = NULL, "utilizationPercent" = NULL,
                       "errorsPerSecond" = NULL, "downReason" = NULL,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "networkDeviceId" = $1 AND "interfaceIndex" = ANY($2)
                     AND "deletedAt" IS NULL AND ("lastSeenAt" IS NULL OR "lastSeenAt" < $3)"#,
            )
            .bind(self.device_id)
            .bind(&gone)
            .bind(self.received_at)
            .execute(&mut *transaction)
            .await?;
        }
        if !plan.removed.is_empty() {
            sqlx::query(
                r#"UPDATE "NetworkInterface"
                   SET "deletedAt" = now(), "version" = "version" + 1, "updatedAt" = now()
                   WHERE "networkDeviceId" = $1 AND "interfaceIndex" = ANY($2)
                     AND "deletedAt" IS NULL AND ("lastSeenAt" IS NULL OR "lastSeenAt" < $3)"#,
            )
            .bind(self.device_id)
            .bind(&plan.removed)
            .bind(self.received_at)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(usize::try_from(written).unwrap_or(usize::MAX))
    }
}

/// What a poll changes in the rows of a device's ports.
#[derive(Debug, Default)]
struct Plan {
    writes: Vec<Port>,
    /// Whether a port is watched, where the row of its number says otherwise.
    marks: Vec<Mark>,
    /// The numbers of rows that go: their port has another number now, or is long gone.
    removed: Vec<i32>,
    unlisted: Vec<Unlisted>,
    muted: HashSet<i32>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Mark {
    interface_index: i32,
    is_monitored: bool,
}

/// A port with a row that a poll did not list.
#[derive(Debug)]
struct Unlisted {
    row: StoredPort,
    /// Whether the device no longer has it, as far as two lists can tell.
    is_gone: bool,
}

/// A device that answered a later poll by now takes nothing from this one.
const UPSERT_PORTS: &str = r#"
    INSERT INTO "NetworkInterface" (
        "version", "projectId", "networkDeviceId", "interfaceIndex", "name", "alias",
        "macAddress", "interfaceType", "isOperationallyUp", "isAdministrativelyUp",
        "speedInMbps", "inRateMbps", "outRateMbps", "utilizationPercent", "errorsPerSecond",
        "fibreChannelPortType", "downReason", "lastSeenAt", "createdByActorType")
    SELECT 1, $1, $2, "interfaceIndex", "name", "alias",
        "macAddress", "interfaceType", "isOperationallyUp", "isAdministrativelyUp",
        "speedInMbps", "inRateMbps", "outRateMbps", "utilizationPercent", "errorsPerSecond",
        "fibreChannelPortType", "downReason", $3, 'System'
    FROM jsonb_to_recordset($4::jsonb) AS port(
        "interfaceIndex" integer, "name" text, "alias" text,
        "macAddress" text, "interfaceType" integer,
        "isOperationallyUp" boolean, "isAdministrativelyUp" boolean,
        "speedInMbps" float8, "inRateMbps" float8, "outRateMbps" float8,
        "utilizationPercent" float8, "errorsPerSecond" float8,
        "fibreChannelPortType" text, "downReason" text)
    WHERE NOT EXISTS (
        SELECT 1 FROM "NetworkDevice" WHERE "_id" = $2 AND "lastSnmpSeenAt" > $3)
    ON CONFLICT ("networkDeviceId", "interfaceIndex") WHERE "deletedAt" IS NULL DO UPDATE
    SET "name" = EXCLUDED."name", "alias" = EXCLUDED."alias",
        "macAddress" = EXCLUDED."macAddress", "interfaceType" = EXCLUDED."interfaceType",
        "isOperationallyUp" = EXCLUDED."isOperationallyUp",
        "isAdministrativelyUp" = EXCLUDED."isAdministrativelyUp",
        "speedInMbps" = EXCLUDED."speedInMbps", "inRateMbps" = EXCLUDED."inRateMbps",
        "outRateMbps" = EXCLUDED."outRateMbps",
        "utilizationPercent" = EXCLUDED."utilizationPercent",
        "errorsPerSecond" = EXCLUDED."errorsPerSecond",
        "fibreChannelPortType" = EXCLUDED."fibreChannelPortType",
        "downReason" = EXCLUDED."downReason", "lastSeenAt" = EXCLUDED."lastSeenAt",
        "version" = "NetworkInterface"."version" + 1, "updatedAt" = now()
    WHERE "NetworkInterface"."lastSeenAt" IS NULL
       OR "NetworkInterface"."lastSeenAt" < EXCLUDED."lastSeenAt""#;

/// The numbers of a device's ports that a person muted, for a poll that lists none.
pub(crate) async fn muted_ports(
    pool: &PgPool,
    device_id: Uuid,
) -> Result<HashSet<i32>, sqlx::Error> {
    let muted: Vec<i32> = sqlx::query_scalar(
        r#"SELECT "interfaceIndex" FROM "NetworkInterface"
           WHERE "networkDeviceId" = $1 AND "deletedAt" IS NULL AND NOT "isMonitored""#,
    )
    .bind(device_id)
    .fetch_all(pool)
    .await?;
    Ok(muted.into_iter().collect())
}

/// The ports of a device, by their numbers.
async fn stored_ports(
    pool: &PgPool,
    device_id: Uuid,
) -> Result<HashMap<i32, StoredPort>, sqlx::Error> {
    let rows: Vec<Json<StoredPort>> = sqlx::query_scalar(
        r#"SELECT to_jsonb(port) FROM "NetworkInterface" AS port
           WHERE "networkDeviceId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(device_id)
    .fetch_all(pool)
    .await?;
    let rows = rows.into_iter().map(|Json(row)| row);
    Ok(rows.map(|row| (row.port.interface_index, row)).collect())
}

/// The names of ports that the criteria of a device's monitors ask for.
async fn names_in_criteria(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
) -> Result<HashSet<String>, sqlx::Error> {
    let monitors = find_monitors_of_device(pool, project_id, device_id).await?;
    let steps = monitors
        .iter()
        .flat_map(|(_, steps)| steps_naming(steps, device_id));
    let names = steps
        .filter_map(Value::as_object)
        .flat_map(judged_conditions)
        .filter_map(|condition| condition.get("snmpMonitorOptions")?.get("interfaceName"))
        .filter_map(|name| Some(name.as_str()?.trim().to_string()));
    Ok(names
        .filter(|name| !name.is_empty() && name != "*")
        .collect())
}

fn name_of(port: &Value, index: i32) -> String {
    let name = port.get("name").and_then(Value::as_str);
    truncate_str(name, 100).unwrap_or_else(|| format!("ifIndex-{index}"))
}

impl Port {
    /// A port as a poll found it. `before` is what was known of it: a poll can come without the
    /// Fibre Channel side of a port, and a port that is down does not say what it was when it
    /// was up.
    fn of_walk(walked: &Value, index: i32, name: &str, before: Option<&Self>) -> Self {
        let text = |value: Option<&Value>| truncate_str(value.and_then(Value::as_str), 100);
        let mbps = |of: &str| finite_f64(walked.get(of)).map(|bits| bits / 1_000_000.0);
        let rate = |of: &str| mbps(of).map(|rate| (rate * 1_000.0).round() / 1_000.0);
        let is_up = iface_oper_up(walked);
        let type_before = before.and_then(|port| port.fibre_channel_port_type.clone());
        let (port_type, reason) = match walked.get("fibreChannel").filter(|it| it.is_object()) {
            Some(read) => {
                let port_type = text(read.get("portType"));
                (
                    if is_up {
                        port_type
                    } else {
                        type_before.or(port_type)
                    },
                    text(read.get("downReason")),
                )
            }
            None => (
                type_before,
                before.and_then(|port| port.down_reason.clone()),
            ),
        };
        Self {
            interface_index: index,
            name: name.to_string(),
            alias: text(walked.get("alias")),
            mac_address: walked
                .get("macAddress")
                .and_then(Value::as_str)
                .and_then(normalize_mac),
            interface_type: finite_f64(walked.get("interfaceType")).map(|kind| kind as i32),
            is_operationally_up: Some(is_up),
            is_administratively_up: Some(iface_admin_up(walked)),
            speed_in_mbps: mbps("speedInBitsPerSecond"),
            in_rate_mbps: rate("inBitsPerSecond"),
            out_rate_mbps: rate("outBitsPerSecond"),
            utilization_percent: finite_f64(walked.get("utilizationPercent")),
            errors_per_second: finite_f64(walked.get("errorsPerSecond")),
            fibre_channel_port_type: port_type,
            down_reason: reason.filter(|_| !is_up),
        }
    }

    fn without_readings(&self) -> Self {
        Self {
            in_rate_mbps: None,
            out_rate_mbps: None,
            utilization_percent: None,
            errors_per_second: None,
            ..self.clone()
        }
    }

    /// Whether its row still says how the port is, which nobody knows of one that is gone.
    fn says_how_it_is(&self) -> bool {
        self.is_operationally_up.is_some()
            || self.is_administratively_up == Some(true)
            || self.down_reason.is_some()
            || *self != self.without_readings()
    }

    /// Whether a reading moved enough to be written for itself: noticeably, or over a line that
    /// the pages draw.
    fn readings_moved(&self, to: &Self) -> bool {
        let speed = to.speed_in_mbps.filter(|speed| *speed > 0.0);
        let of_traffic = speed.map_or(NOTICED_MBPS_WITHOUT_SPEED, |speed| {
            speed * NOTICED_SHARE_OF_SPEED
        });
        let (before, now) = (self.utilization_percent, to.utilization_percent);
        let is_saturated = |used: Option<f64>| used.unwrap_or(0.0) >= SATURATED_FROM_PERCENT;
        let has_errors = |port: &Self| port.errors_per_second.unwrap_or(0.0) > 0.0;
        has_moved(self.in_rate_mbps, to.in_rate_mbps, of_traffic)
            || has_moved(self.out_rate_mbps, to.out_rate_mbps, of_traffic)
            || has_moved(before, now, NOTICED_UTILIZATION_PERCENT)
            || is_saturated(before) != is_saturated(now)
            || has_moved(
                self.errors_per_second,
                to.errors_per_second,
                NOTICED_ERRORS_PER_SECOND,
            )
            || has_errors(self) != has_errors(to)
    }
}

/// Whether a reading appeared, went away, or moved by at least `least` and by a tenth.
fn has_moved(before: Option<f64>, now: Option<f64>, least: f64) -> bool {
    match (before, now) {
        (Some(before), Some(now)) => {
            let change = (now - before).abs();
            change >= least && change >= NOTICED_CHANGE * before.abs().max(now.abs())
        }
        (before, now) => before.is_some() != now.is_some(),
    }
}

impl StoredPort {
    /// Whether a poll at `received_at` writes the row again, with `port` as what it found: a
    /// device with hundreds of ports would have each of them written with every poll otherwise.
    fn needs_write(&self, port: &Port, received_at: DateTime<Utc>) -> bool {
        let Some(last_seen_at) = self.last_seen_at else {
            return true;
        };
        let turn = |at: DateTime<Utc>| {
            let group = i64::from(port.interface_index.rem_euclid(REFRESH_GROUPS));
            let shift = group * REFRESH_MS / i64::from(REFRESH_GROUPS);
            (at.timestamp_millis() + shift).div_euclid(REFRESH_MS)
        };
        last_seen_at < received_at
            && (turn(received_at) > turn(last_seen_at)
                || self.port.without_readings() != port.without_readings()
                || self.port.readings_moved(port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn poll<'a>(listed: &'a [Value], at: DateTime<Utc>) -> PolledPorts<'a> {
        PolledPorts {
            project_id: Uuid::nil(),
            device_id: Uuid::nil(),
            listed,
            is_whole_list: true,
            listed_before: None,
            received_at: at,
        }
    }

    fn by_number(rows: Vec<StoredPort>) -> HashMap<i32, StoredPort> {
        rows.into_iter()
            .map(|row| (row.port.interface_index, row))
            .collect()
    }

    /// Issues #17756 and #17758: which rows a poll writes and with what, beside what Node's server
    /// planned for the same rows and the same polls.
    #[test]
    fn a_poll_writes_the_ports_that_node_wrote() -> TestResult {
        let recorded: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/node_ports_of_a_device.json"
        ))?;
        let now = serde_json::from_value(recorded["now"].clone())?;
        let polls = recorded["polls"].as_array().ok_or("no polls")?;
        assert_eq!(polls.len(), 33);
        for recorded in polls {
            let about = &recorded["about"];
            let stored = by_number(serde_json::from_value(recorded["stored"].clone())?);
            let listed = recorded["walked"].as_array().ok_or("no walk")?;
            let plan = poll(listed, now).plan(&stored);
            let (updates, inserts): (Vec<Port>, Vec<Port>) = plan
                .writes
                .into_iter()
                .partition(|port| stored.contains_key(&port.interface_index));
            // Node leaves the readings out of a new row. They come with the second poll anyway.
            let inserts: Vec<Port> = inserts.iter().map(Port::without_readings).collect();
            let of_node = |rows: &str| -> Result<Vec<Port>, serde_json::Error> {
                let mut rows: Vec<Port> = serde_json::from_value(recorded[rows].clone())?;
                rows.sort_by_key(|port| port.interface_index);
                Ok(rows)
            };
            assert_eq!(updates, of_node("updates")?, "{about}");
            assert_eq!(inserts, of_node("inserts")?, "{about}");
            // Node names only those that the poll listed.
            let is_listed =
                |index: &i32| listed.iter().any(|port| iface_index(port) == Some(*index));
            let mut muted: Vec<i32> = plan.muted.into_iter().filter(is_listed).collect();
            muted.sort_unstable();
            assert_eq!(json!(muted), recorded["muted"], "{about}");
            assert!(plan.marks.is_empty() && plan.removed.is_empty(), "{about}");
        }
        Ok(())
    }

    fn row(index: i32, name: &str, is_monitored: bool) -> Result<StoredPort, serde_json::Error> {
        serde_json::from_value(json!({
            "interfaceIndex": index, "name": name, "isMonitored": is_monitored,
            "isOperationallyUp": true, "isAdministrativelyUp": true,
            "fibreChannelPortType": format!("was {name}"),
            "lastSeenAt": "2026-12-24T11:55:00Z",
        }))
    }

    fn listed(ports: &[(i32, &str)]) -> Vec<Value> {
        let listed = ports.iter().map(|(index, name)| {
            json!({
                "interfaceIndex": index, "name": name,
                "isOperationallyUp": true, "isAdministrativelyUp": true,
            })
        });
        listed.collect()
    }

    /// Issue #17759: what a person said of a port goes with its name when the device numbers its
    /// ports anew, and another port that has its number now does not get it.
    #[test]
    fn a_mark_goes_with_its_port_when_the_ports_are_numbered_anew() -> TestResult {
        type Case<'a> = (
            &'a str,
            &'a [(i32, &'a str, bool)],
            &'a [(i32, &'a str)],
            &'a [i32],
            &'a [(i32, bool)],
            &'a [i32],
        );
        let cases: [Case<'_>; 9] = [
            (
                "a module was put in: the ports moved by one",
                &[(1, "a", true), (2, "b", false), (3, "c", true)],
                &[(1, "new"), (2, "a"), (3, "b"), (4, "c")],
                &[3],
                &[(2, true), (3, false)],
                &[],
            ),
            (
                "numbers that no port had",
                &[(1, "a", false), (2, "b", true)],
                &[(101, "a"), (102, "b")],
                &[101],
                &[(101, false)],
                &[1, 2],
            ),
            (
                "two ports changed their places",
                &[(1, "a", false), (2, "b", true)],
                &[(1, "b"), (2, "a")],
                &[2],
                &[(1, true), (2, false)],
                &[],
            ),
            (
                "a port has another name",
                &[(1, "a", false), (2, "b", true)],
                &[(1, "uplink"), (2, "b")],
                &[1],
                &[],
                &[],
            ),
            (
                "a muted port left, and another came to its number",
                &[(1, "a", false), (2, "b", true)],
                &[(1, "b"), (7, "a")],
                &[7],
                &[(1, true), (7, false)],
                &[2],
            ),
            (
                "two ports of one name stay at their numbers",
                &[(1, "a", false), (2, "a", true)],
                &[(1, "a"), (2, "a")],
                &[1],
                &[],
                &[],
            ),
            (
                "a name that two ports have says of neither where it was",
                &[(1, "a", false), (2, "b", true)],
                &[(3, "a"), (4, "a"), (2, "b")],
                &[1],
                &[],
                &[],
            ),
            (
                "a port without a name is known by its number",
                &[(5, "ifIndex-5", false)],
                &[(5, "")],
                &[5],
                &[],
                &[],
            ),
            (
                "a new port",
                &[(1, "a", false)],
                &[(1, "a"), (2, "b")],
                &[1],
                &[],
                &[],
            ),
        ];
        let now = serde_json::from_value(json!("2026-12-24T12:00:00Z"))?;
        for (about, rows, ports, muted, marks, removed) in cases {
            let rows: Result<Vec<StoredPort>, _> = rows
                .iter()
                .map(|(index, name, is_monitored)| row(*index, name, *is_monitored))
                .collect();
            let ports = listed(ports);
            let mut plan = poll(&ports, now).plan(&by_number(rows?));
            assert_eq!(
                plan.muted,
                HashSet::from_iter(muted.iter().copied()),
                "{about}"
            );
            let marks: Vec<Mark> = marks
                .iter()
                .map(|(interface_index, is_monitored)| Mark {
                    interface_index: *interface_index,
                    is_monitored: *is_monitored,
                })
                .collect();
            assert_eq!(plan.marks, marks, "{about}");
            plan.removed.sort_unstable();
            assert_eq!(plan.removed, removed, "{about}");
            // What a Fibre Channel port was goes with it too.
            for port in plan.writes {
                let was = port.fibre_channel_port_type.as_deref();
                let of_name = format!("was {}", port.name);
                assert!(
                    was.is_none_or(|was| was == of_name) || port.name == "uplink",
                    "{about}: {port:?}"
                );
            }
        }
        Ok(())
    }

    /// Issue #17761: a port is gone when two whole lists in a row are without it.
    #[test]
    fn a_port_is_gone_when_two_whole_lists_are_without_it() -> TestResult {
        let now = serde_json::from_value(json!("2026-12-24T12:00:00Z"))?;
        let ports = listed(&[(1, "a")]);
        let stored = by_number(vec![row(1, "a", true)?, row(2, "b", true)?]);
        for (about, is_whole_list, before, is_gone) in [
            (
                "missing for the first time",
                true,
                json!([{ "index": 1 }, { "index": 2 }]),
                false,
            ),
            (
                "missing once more",
                true,
                json!([{ "index": 1, "name": "a" }]),
                true,
            ),
            (
                "its number was another port's before",
                true,
                json!([{ "index": 2, "name": "x" }]),
                true,
            ),
            (
                "the list was not read to its end",
                false,
                json!([{ "index": 1, "name": "a" }]),
                false,
            ),
        ] {
            let poll = PolledPorts {
                is_whole_list,
                listed_before: Some(&before),
                ..poll(&ports, now)
            };
            let plan = poll.plan(&stored);
            let unlisted: Vec<(i32, bool)> = plan
                .unlisted
                .iter()
                .map(|port| (port.row.port.interface_index, port.is_gone))
                .collect();
            assert_eq!(unlisted, [(2, is_gone)], "{about}");
        }
        Ok(())
    }
}
