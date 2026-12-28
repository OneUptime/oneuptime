//! Which Meraki appliance a network device is, as a person says it on the device's Traffic page
//! (Node's `NetworkControllerApplianceLink`, issue #5762): the appliances the project's
//! connections reported, the likely ones first, and the traffic stored for one, filed under the
//! device it is or back under the project.

use super::inventory::stored_reading;
use super::matching::{discovered_value, to_serial_key};
use super::meraki::ControllerDevice;
use super::name_likeness::{KnownNames, Likeness};
use super::runner::match_appliances;
use super::store::{
    read_ms, read_text, refile_since, text, time, ProjectTraffic, Refile, RefileFrom, USAGE_TABLE,
};
use super::usage::UsageKind;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{ClickHouseError, Statement};
use ou_kubernetes::js_builtins::locale_compare;
use ou_model_hooks::js;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::HashMap;
use uuid::Uuid;

/// How far back the appliances a device can be linked to are looked for
/// (`LINKABLE_APPLIANCE_DAYS`).
pub(crate) const LINKABLE_DAYS: i64 = 7;
/// The most appliances one answer lists: a search narrows the rest (`MAX_LISTED_APPLIANCES`).
const MAX_LISTED: usize = 50;
/// The most likely ones offered first (`MAX_LIKELY_APPLIANCES`).
const MAX_LIKELY: usize = 3;
/// The most appliances read, an organization's ceiling (`MAX_LINKABLE_APPLIANCES`).
const MAX_READ: usize = 20_000;

/// Since when an appliance was reported that a device can be linked to at `now`.
pub(crate) fn linkable_since(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::days(LINKABLE_DAYS)
}

/// An appliance the project's connections reported uplink traffic of, as its newest window
/// describes it (`NetworkTrafficUsageApplianceRow`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReportedAppliance {
    /// Its serial number, as Meraki prints it.
    pub(crate) serial: String,
    /// What Meraki calls it.
    name: String,
    /// Its Meraki network.
    network_id: String,
    network_name: String,
    /// The connection that read it.
    connection_id: Option<Uuid>,
    /// Whom its newest traffic is filed under: a device, or the project while it is none here.
    holder: Option<Uuid>,
    last_seen_at: Option<DateTime<Utc>>,
    octets: u64,
}

impl ReportedAppliance {
    /// A row of [`ProjectTraffic::appliances`].
    fn of(row: &Map<String, Value>) -> Self {
        let id = |key: &str| Uuid::parse_str(&read_text(row, key)).ok();
        let octets = row.get("totalOctets").map_or(0.0, js::to_number);
        Self {
            serial: read_text(row, "serialKey"),
            name: read_text(row, "applianceName"),
            network_id: read_text(row, "networkKey"),
            network_name: read_text(row, "networkName"),
            connection_id: id("connectionKey"),
            holder: id("deviceKey"),
            last_seen_at: read_ms(row, "lastWindowEndMs").and_then(DateTime::from_timestamp_millis),
            octets: js::round(octets) as u64,
        }
    }

    /// The network device its traffic is filed under, when it is one here already.
    pub(crate) fn device_id(&self, project_id: Uuid) -> Option<Uuid> {
        self.holder.filter(|holder| *holder != project_id)
    }
}

/// Which of the project's appliances are asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Among<'a> {
    /// Every one.
    All,
    /// The one of this serial number.
    Serial(&'a str),
    /// Those of this Meraki network.
    Network(&'a str),
}

impl ProjectTraffic<'_> {
    /// `getAppliances`: the appliances behind the uplink rows since `since` whose rows
    /// `readable` lets through, each by its newest window: a window that named no appliance or
    /// network never wins over one that did. In serial order, so a list cut at its limit is the
    /// same list each time.
    pub(crate) async fn appliances(
        &self,
        among: Among<'_>,
        readable: &TelemetryServiceFilter,
        since: DateTime<Utc>,
    ) -> Result<Vec<ReportedAppliance>, ClickHouseError> {
        let mut statement = Statement::from_sql(format!(
            "SELECT deviceSerial AS serialKey, \
             argMaxIf(deviceName, windowEndAt, deviceName != '') AS applianceName, \
             argMax(controllerNetworkId, windowEndAt) AS networkKey, \
             argMaxIf(controllerNetworkName, windowEndAt, controllerNetworkName != '') AS networkName, \
             argMax(connectionId, windowEndAt) AS connectionKey, \
             argMax(networkDeviceId, windowEndAt) AS deviceKey, \
             toUnixTimestamp64Milli(max(windowEndAt)) AS lastWindowEndMs, \
             sum(toFloat64(sentOctets) + toFloat64(receivedOctets)) AS totalOctets \
             FROM {USAGE_TABLE} WHERE projectId = "
        ));
        text(&mut statement, &self.project_id.to_string());
        statement.push_sql(" AND kind = ");
        text(&mut statement, UsageKind::Uplink.as_str());
        statement.push_sql(" AND windowStartAt >= ");
        time(&mut statement, since);
        statement.push_sql(" AND deviceSerial != ''");
        readable.append_to_statement(&mut statement, "networkDeviceId");
        let limit = match among {
            Among::All => MAX_READ,
            Among::Serial(serial) => {
                statement.push_sql(" AND deviceSerial = ");
                text(&mut statement, serial);
                1
            }
            Among::Network(network_id) => {
                statement.push_sql(" AND controllerNetworkId = ");
                text(&mut statement, network_id);
                MAX_READ
            }
        };
        statement.push_sql(&format!(
            " GROUP BY serialKey ORDER BY serialKey ASC LIMIT {limit}"
        ));
        let rows = self.rows(&statement).await?;
        Ok(rows.iter().map(ReportedAppliance::of).collect())
    }
}

/// What a network device is known by (`LinkableDeviceIdentity`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeviceIdentity {
    /// Its id.
    pub(crate) id: Uuid,
    /// Its names: a person's, its own, what a scan or Meraki calls it, and its host name.
    names: Vec<String>,
    /// Its serial numbers: its own, and the one Meraki's record of it names.
    serials: Vec<String>,
    /// The serial number on the device itself, which a link writes.
    pub(crate) serial: Option<String>,
}

impl DeviceIdentity {
    /// The device `id` of the project, read as the server for a caller who may read it; none
    /// when the project has no such device.
    pub(crate) async fn read(
        pool: &PgPool,
        project_id: Uuid,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "name", "sysName", "hostname", "serialNumber", "discoveredDetails"
               FROM "NetworkDevice"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let details: Option<Value> = row.try_get("discoveredDetails")?;
        let names = [
            row.try_get("name")?,
            row.try_get("sysName")?,
            row.try_get("hostname")?,
        ];
        let serial: Option<String> = row.try_get("serialNumber")?;
        Ok(Some(Self::of(id, names, serial, details.as_ref())))
    }

    /// `getDeviceIdentity`, from the device's own names, its serial number and what was
    /// discovered of it.
    fn of(
        id: Uuid,
        [name, sys_name, hostname]: [Option<String>; 3],
        serial: Option<String>,
        details: Option<&Value>,
    ) -> Self {
        let by_meraki = |field: &str| {
            let (reading, _) = stored_reading(details, "controller")?;
            let value = reading.get("values")?.get(field)?.as_str()?;
            Some(value.to_string())
        };
        let is_said = |text: &String| !text.trim().is_empty();
        let names = [
            name,
            sys_name,
            discovered_value(details, "sysName"),
            by_meraki("name"),
            hostname,
        ];
        let serial = serial.map(|serial| to_serial_key(&serial)).filter(is_said);
        let serial_by_meraki = by_meraki("serialNumber").map(|serial| to_serial_key(&serial));
        Self {
            id,
            names: names.into_iter().flatten().filter(is_said).collect(),
            serials: [serial.clone(), serial_by_meraki]
                .into_iter()
                .flatten()
                .collect(),
            serial,
        }
    }
}

/// An appliance a device can be linked to (`NetworkControllerLinkableAppliance`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkableAppliance {
    serial: String,
    name: String,
    controller_network_id: String,
    controller_network_name: String,
    connection_name: String,
    last_seen_at: String,
    octets: u64,
    /// The device here it is already.
    #[serde(skip_serializing_if = "Option::is_none")]
    linked_device_id: Option<Uuid>,
    /// That device's name, for somebody who may read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    linked_device_name: Option<String>,
    /// Whether it is offered first, and why.
    is_likely: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    likeness_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    likeness_shared: Option<String>,
}

impl LinkableAppliance {
    fn of(
        row: ReportedAppliance,
        project_id: Uuid,
        connection_names: &HashMap<Uuid, String>,
    ) -> Self {
        Self {
            linked_device_id: row.device_id(project_id),
            connection_name: row
                .connection_id
                .and_then(|id| connection_names.get(&id).cloned())
                .unwrap_or_default(),
            last_seen_at: row
                .last_seen_at
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_default(),
            serial: row.serial,
            name: row.name,
            controller_network_id: row.network_id,
            controller_network_name: row.network_name,
            octets: row.octets,
            ..Self::default()
        }
    }

    /// The appliance offered among the first, and why.
    fn likely(self, likeness: &Likeness) -> Self {
        Self {
            is_likely: true,
            likeness_reason: Some(likeness.reason()),
            likeness_shared: likeness.shared().map(ToString::to_string),
            ..self
        }
    }

    /// Whether `search`, in lower case, is a part of what the appliance is known by.
    fn matches(&self, search: &str) -> bool {
        [
            &self.name,
            &self.serial,
            &self.controller_network_name,
            &self.connection_name,
        ]
        .into_iter()
        .any(|text| text.to_lowercase().contains(search))
    }

    /// The order of the ones not offered first: by name, or serial number without one, numbers
    /// in their order ("Store 2" before "Store 10").
    fn compare(&self, other: &Self) -> Ordering {
        let called = |appliance: &Self| match appliance.name.is_empty() {
            true => appliance.serial.clone(),
            false => appliance.name.clone(),
        };
        locale_compare(&called(self), &called(other))
            .then_with(|| locale_compare(&self.serial, &other.serial))
    }
}

/// The appliances a device can be linked to (`NetworkControllerLinkableApplianceList`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct LinkableAppliances {
    /// The likely ones first, then the rest by name, [`MAX_LISTED`] of them at most.
    appliances: Vec<LinkableAppliance>,
    /// How many there are.
    total: usize,
    /// How many of them the search matches.
    matching: usize,
}

impl LinkableAppliances {
    /// `rankLinkableAppliances`: every one of `rows`, saying whether a device here is it
    /// already; the likely ones first, those whose names are like the device's and that no
    /// other device is; narrowed to `search`, a part of what an appliance is known by.
    pub(crate) fn rank(
        rows: Vec<ReportedAppliance>,
        device: &DeviceIdentity,
        project_id: Uuid,
        connection_names: &HashMap<Uuid, String>,
        search: &str,
    ) -> Self {
        let known = KnownNames::new(
            device.names.iter().map(String::as_str),
            device.serials.iter().map(String::as_str),
        );
        let total = rows.len();
        let mut likely: Vec<(Likeness, LinkableAppliance)> = Vec::new();
        let mut rest: Vec<LinkableAppliance> = Vec::new();
        for row in rows {
            let is_free = row.device_id(project_id).is_none_or(|id| id == device.id);
            let likeness = known
                .likeness(&[&row.name, &row.network_name], &row.serial)
                .filter(|likeness| is_free && likeness.is_likely());
            let appliance = LinkableAppliance::of(row, project_id, connection_names);
            match likeness {
                Some(likeness) => likely.push((likeness, appliance)),
                None => rest.push(appliance),
            }
        }
        likely.sort_by(|(likeness, a), (other_likeness, b)| {
            other_likeness
                .score()
                .cmp(&likeness.score())
                .then_with(|| b.octets.cmp(&a.octets))
                .then_with(|| locale_compare(&a.name, &b.name))
        });
        let mut first: Vec<LinkableAppliance> = Vec::new();
        for (likeness, appliance) in likely {
            if first.len() < MAX_LIKELY {
                first.push(appliance.likely(&likeness));
            } else {
                rest.push(appliance);
            }
        }
        let search = search.trim().to_lowercase();
        if !search.is_empty() {
            first.retain(|appliance| appliance.matches(&search));
            rest.retain(|appliance| appliance.matches(&search));
        }
        let matching = first.len() + rest.len();
        // Only those listed are put in order.
        let room = MAX_LISTED - first.len();
        if rest.len() > room {
            rest.select_nth_unstable_by(room, LinkableAppliance::compare);
            rest.truncate(room);
        }
        rest.sort_by(LinkableAppliance::compare);
        first.append(&mut rest);
        Self {
            appliances: first,
            total,
            matching,
        }
    }

    /// The devices the listed appliances are already.
    pub(crate) fn linked_devices(&self) -> Vec<Uuid> {
        self.appliances
            .iter()
            .filter_map(|appliance| appliance.linked_device_id)
            .collect()
    }

    /// The list with the names of those devices in `names`: the caller's to read.
    pub(crate) fn with_device_names(mut self, names: &HashMap<Uuid, String>) -> Self {
        for appliance in &mut self.appliances {
            let name = appliance.linked_device_id.and_then(|id| names.get(&id));
            appliance.linked_device_name = name.cloned();
        }
        self
    }
}

/// Another device of the project than `device_id` that is the appliance `serial`: by its own
/// serial number, or else by Meraki's record of it.
pub(crate) async fn find_other_holder(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
    serial: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT nd."_id" FROM "NetworkDevice" AS nd
           WHERE nd."projectId" = $1 AND nd."deletedAt" IS NULL AND nd."_id" <> $2
             AND (
               upper(btrim(nd."serialNumber")) = $3
               OR upper(btrim(nd."discoveredDetails" -> 'controller' -> 'values' ->> 'serialNumber')) = $3
             )
           ORDER BY COALESCE(upper(btrim(nd."serialNumber")) = $3, false) DESC,
             nd."createdAt" ASC, nd."_id" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(device_id)
    .bind(serial)
    .fetch_optional(pool)
    .await
}

/// `fileUnder`: the traffic already stored for an appliance a device was just linked to, filed
/// under the device: its uplinks, and its network's applications and clients when the device is
/// the one they go to, the network's first appliance that is a device here. Whether there was
/// any to file. What this cannot file the connection's next read does.
pub(crate) async fn file_under(
    pool: &PgPool,
    traffic: ProjectTraffic<'_>,
    device_id: Uuid,
    appliance: &ReportedAppliance,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let mut refile = Refile {
        appliances: vec![(appliance.serial.clone(), device_id)],
        networks: Vec::new(),
    };
    let network_id = &appliance.network_id;
    if !network_id.is_empty() {
        let everything = TelemetryServiceFilter::default();
        let of_network: Vec<ControllerDevice> = traffic
            .appliances(Among::Network(network_id), &everything, linkable_since(now))
            .await
            .map_err(|err| format!("The network's appliances could not be read: {err}"))?
            .into_iter()
            .map(|other| ControllerDevice {
                serial: other.serial,
                controller_network_id: other.network_id,
                ..ControllerDevice::default()
            })
            .collect();
        let matches = match_appliances(pool, traffic.project_id, &of_network)
            .await
            .map_err(|err| format!("The network's devices could not be read: {err}"))?;
        if matches.by_network.get(network_id) == Some(&device_id) {
            refile.networks.push((network_id.clone(), device_id));
        }
    }
    let from = RefileFrom {
        holder: traffic.project_id,
        connection_id: None,
        since: refile_since(now),
    };
    traffic.refile(from, &refile).await
}

/// The traffic of the appliance `serial` that the device `device_id` no longer is, back where an
/// appliance no device is keeps it, under the project, with its network's applications and
/// clients. Whether there was any to move.
pub(crate) async fn return_to_project(
    traffic: ProjectTraffic<'_>,
    device_id: Uuid,
    serial: &str,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let project_id = traffic.project_id;
    let since = refile_since(now);
    // As far back as it moves: an appliance that went silent leaves nothing behind.
    let reported = traffic
        .appliances(
            Among::Serial(serial),
            &TelemetryServiceFilter::default(),
            since,
        )
        .await
        .map_err(|err| format!("The appliance's network could not be read: {err}"))?;
    let refile = Refile {
        appliances: vec![(serial.to_string(), project_id)],
        networks: reported
            .into_iter()
            .map(|appliance| appliance.network_id)
            .filter(|network_id| !network_id.is_empty())
            .map(|network_id| (network_id, project_id))
            .collect(),
    };
    let from = RefileFrom {
        holder: device_id,
        connection_id: None,
        since,
    };
    traffic.refile(from, &refile).await
}

#[cfg(test)]
mod tests;
