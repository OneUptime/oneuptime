//! One read of a Meraki organization, as Node's `Meraki/MerakiTrafficReader` makes it.
//!
//! A read asks, in this order, for what matters most while its budget lasts: the organization
//! with its networks and devices, the bytes the uplinks moved (in 5-minute windows, an hour at
//! a time when catching up), their loss and latency, what is plugged into what in the networks
//! not asked for six hours, and the applications and clients of the networks whose last
//! answer is two hours old. Each has a cursor, so a read that stops carries on the next time;
//! after a pause at most a day is read back, and the read says so.

use super::clients::{read_meraki_clients, ControllerClient};
use super::links::{read_meraki_links, ControllerLink};
use super::meraki::{
    encode, meraki_text, organization_path, query, read_organization, with_commas,
    ControllerDevice, ListError, MerakiClient, MerakiFailure, MerakiNetwork, MerakiSettings,
    LIST_PAGE_SIZE, MAX_LIST_PAGES,
};
use super::store::StoredEnds;
use super::usage::{
    appliances_of, application_records, client_records, uplink_health_records, uplink_records,
    UsageKind, UsageRecord, Window, WindowKey,
};
use crate::cloud_savings::cloud::FailureKind;
use chrono::{DateTime, Duration, SecondsFormat, TimeDelta, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

const MINUTE_MS: i64 = 60 * 1000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
/// The windows uplinks are read in (`UPLINK_WINDOW_MS`).
const UPLINK_WINDOW_MS: i64 = 5 * MINUTE_MS;
/// How long Meraki takes to have a window's figures (`UPLINK_LAG_MS`).
const UPLINK_LAG_MS: i64 = 5 * MINUTE_MS;
/// How far back a read goes (`BACKFILL_MS`).
pub const BACKFILL_MS: i64 = 24 * HOUR_MS;
const MAX_UPLINK_WINDOWS_PER_READ: usize = 60;
const MAX_UPLINK_HEALTH_WINDOWS_PER_READ: i64 = 24;
/// How old a network's last answer is when it is asked again (`ANALYTICS_WINDOW_MS`).
const ANALYTICS_WINDOW_MS: i64 = 2 * HOUR_MS;
const TOPOLOGY_WINDOW_MS: i64 = 6 * HOUR_MS;
const MAX_TOPOLOGY_NETWORKS_PER_READ: usize = 300;
/// How long a network whose traffic analysis is off is not asked again
/// (`TRAFFIC_ANALYSIS_RETRY_MS`).
const TRAFFIC_ANALYSIS_RETRY_MS: i64 = 24 * HOUR_MS;
const CLIENT_PAGE_SIZE: usize = 5000;
const MAX_CLIENT_PAGES: usize = 4;
const MAX_UNAVAILABLE_NETWORKS_IN_A_ROW: usize = 3;
/// The warnings a read keeps (`MAX_READ_SUMMARY_WARNINGS`).
pub const MAX_READ_WARNINGS: usize = 10;

/// `STOPPED_ANSWERING_WARNING`.
pub const STOPPED_ANSWERING_WARNING: &str = "Meraki's API stopped answering part way through: the next read carries on where this one stopped.";
/// `RATE_LIMITED_WARNING`.
pub const RATE_LIMITED_WARNING: &str = "Meraki asked OneUptime to slow down during this read: the organization's API budget is shared with every application that reads it.";
/// `NO_APPLIANCE_WARNING`.
pub const NO_APPLIANCE_WARNING: &str = "The organization has no MX or Z appliance, so there is no uplink usage to read: only applications and clients are shown.";
/// `ANALYTICS_GAP_WARNING`.
pub const ANALYTICS_GAP_WARNING: &str = "Some networks' applications and clients were not read for more than a day: only the last day is read back.";

/// A time as the cursors keep it.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time_of(value: Option<&String>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn at_ms(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

/// Where the reads got to (`NetworkControllerPullState`): kept on the connection, `pullState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullState {
    /// The uplinks' usage is read up to here.
    pub uplink_cursor: Option<String>,
    /// Their loss and latency up to here.
    pub uplink_health_cursor: Option<String>,
    /// Each network's applications and clients up to here.
    pub analytics_cursors: BTreeMap<String, String>,
    /// The networks Meraki keeps no applications for, each with when it said so.
    pub traffic_analysis_off: BTreeMap<String, String>,
    /// When each network was last asked what is plugged into what.
    pub topology_cursors: BTreeMap<String, String>,
    /// The device each appliance's stored traffic is filed under, by serial.
    pub filed_appliances: BTreeMap<String, String>,
    /// The device each network's stored traffic is filed under.
    pub filed_networks: BTreeMap<String, String>,
}

impl PullState {
    /// `readPullState`: the stored state read without trusting it.
    pub fn read(value: Option<&Value>) -> Self {
        let state = value.and_then(Value::as_object);
        let text = |key: &str| {
            state?
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let map = |key: &str| -> BTreeMap<String, String> {
            state
                .and_then(|state| state.get(key))
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(id, value)| Some((id.clone(), value.as_str()?.to_string())))
                .collect()
        };
        Self {
            uplink_cursor: text("uplinkCursor"),
            uplink_health_cursor: text("uplinkHealthCursor"),
            analytics_cursors: map("analyticsCursors"),
            traffic_analysis_off: map("trafficAnalysisOff"),
            topology_cursors: map("topologyCursors"),
            filed_appliances: map("filedAppliances"),
            filed_networks: map("filedNetworks"),
        }
    }

    /// As the connection keeps it.
    pub fn to_json(&self) -> Value {
        let mut state = Map::new();
        for (key, cursor) in [
            ("uplinkCursor", &self.uplink_cursor),
            ("uplinkHealthCursor", &self.uplink_health_cursor),
        ] {
            if let Some(cursor) = cursor {
                state.insert(key.to_string(), json!(cursor));
            }
        }
        for (key, map) in [
            ("analyticsCursors", &self.analytics_cursors),
            ("trafficAnalysisOff", &self.traffic_analysis_off),
            ("topologyCursors", &self.topology_cursors),
            ("filedAppliances", &self.filed_appliances),
            ("filedNetworks", &self.filed_networks),
        ] {
            state.insert(key.to_string(), json!(map));
        }
        Value::Object(state)
    }

    /// `reconcilePullState`: no cursor is behind what is stored, so a read whose place was not
    /// kept writes nothing twice.
    pub fn reconcile(mut self, ends: &StoredEnds) -> Self {
        let later = |cursor: Option<String>, stored: Option<DateTime<Utc>>| match stored {
            Some(stored) if time_of(cursor.as_ref()).is_none_or(|at| at < stored) => {
                Some(iso(stored))
            }
            _ => cursor,
        };
        self.uplink_cursor = later(self.uplink_cursor.take(), ends.uplink);
        self.uplink_health_cursor = later(self.uplink_health_cursor.take(), ends.uplink_health);
        for (network, end) in &ends.analytics {
            let cursor = self.analytics_cursors.remove(network);
            if let Some(cursor) = later(cursor, Some(*end)) {
                self.analytics_cursors.insert(network.clone(), cursor);
            }
        }
        self
    }

    /// `forgetGoneNetworks`.
    fn forget_gone_networks(&mut self, networks: &[MerakiNetwork]) {
        let known: HashSet<&str> = networks.iter().map(|network| network.id.as_str()).collect();
        for map in [
            &mut self.analytics_cursors,
            &mut self.traffic_analysis_off,
            &mut self.topology_cursors,
        ] {
            map.retain(|network, _| known.contains(network.as_str()));
        }
    }
}

/// Where the last window that can be read ends.
fn latest_uplink_end(now: DateTime<Utc>) -> i64 {
    (now.timestamp_millis() - UPLINK_LAG_MS).div_euclid(UPLINK_WINDOW_MS) * UPLINK_WINDOW_MS
}

/// `planUplinkWindows`: the windows to read, and where the usage that can no longer be read
/// back begins.
fn plan_uplink_windows(
    cursor: Option<&String>,
    now: DateTime<Utc>,
) -> (Vec<Window>, Option<DateTime<Utc>>) {
    let latest = latest_uplink_end(now);
    let earliest = (now.timestamp_millis() - BACKFILL_MS).div_euclid(HOUR_MS) * HOUR_MS;
    let mut start = time_of(cursor).map_or(earliest, |at| {
        at.timestamp_millis().div_euclid(UPLINK_WINDOW_MS) * UPLINK_WINDOW_MS
    });
    let mut gap_from = None;
    if start < earliest {
        gap_from = Some(at_ms(start));
        start = earliest;
    }
    let mut windows = Vec::new();
    while start < latest && windows.len() < MAX_UPLINK_WINDOWS_PER_READ {
        let is_whole_hour = start % HOUR_MS == 0 && latest - start >= HOUR_MS;
        let end = start
            + if is_whole_hour {
                HOUR_MS
            } else {
                UPLINK_WINDOW_MS
            };
        windows.push(Window {
            start: at_ms(start),
            end: at_ms(end),
        });
        start = end;
    }
    (windows, gap_from)
}

/// `planUplinkHealthWindows`: the last two hours' 5-minute windows not read yet.
fn plan_uplink_health_windows(cursor: Option<&String>, now: DateTime<Utc>) -> Vec<Window> {
    let latest = latest_uplink_end(now);
    let earliest = latest - MAX_UPLINK_HEALTH_WINDOWS_PER_READ * UPLINK_WINDOW_MS;
    let mut start = time_of(cursor).map_or(earliest, |at| {
        earliest.max(at.timestamp_millis().div_euclid(UPLINK_WINDOW_MS) * UPLINK_WINDOW_MS)
    });
    let mut windows = Vec::new();
    while start < latest {
        windows.push(Window {
            start: at_ms(start),
            end: at_ms(start + UPLINK_WINDOW_MS),
        });
        start += UPLINK_WINDOW_MS;
    }
    windows
}

/// What a network's applications and clients are asked from (`getAnalyticsStart`).
struct AnalyticsStart {
    start: DateTime<Utc>,
    is_due: bool,
    had_gap: bool,
}

fn analytics_start(cursor: Option<&String>, now: DateTime<Utc>) -> AnalyticsStart {
    let earliest = now - TimeDelta::milliseconds(BACKFILL_MS);
    let cursor = time_of(cursor);
    let had_gap = cursor.is_some_and(|at| at < earliest);
    let start = cursor.filter(|_| !had_gap).unwrap_or(earliest);
    AnalyticsStart {
        start,
        is_due: now - start >= Duration::milliseconds(ANALYTICS_WINDOW_MS),
        had_gap,
    }
}

/// `getTopologyDueNetworks`: the networks to ask what is plugged into what, those asked
/// longest ago first.
fn topology_due_networks<'a>(
    networks: &'a [MerakiNetwork],
    cursors: &BTreeMap<String, String>,
    now: DateTime<Utc>,
) -> Vec<&'a MerakiNetwork> {
    let mut due: Vec<(i64, &MerakiNetwork)> = networks
        .iter()
        .filter(|network| network.has_topology)
        .filter_map(|network| {
            let asked_at = time_of(cursors.get(&network.id)).map(|at| at.timestamp_millis());
            let is_due = asked_at
                .is_none_or(|asked_at| now.timestamp_millis() - asked_at >= TOPOLOGY_WINDOW_MS);
            is_due.then_some((asked_at.unwrap_or(0), network))
        })
        .collect();
    due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
    due.into_iter().map(|(_, network)| network).collect()
}

/// `isTrafficAnalysisOff`: Meraki refuses a network's applications because it keeps none.
fn is_traffic_analysis_off(failure: &MerakiFailure) -> bool {
    matches!(failure.status, Some(400 | 403 | 404))
        && format!("{} {}", failure.message, failure.said)
            .to_lowercase()
            .contains("traffic analysis")
}

/// What one read found (`NetworkControllerReadResult`).
#[derive(Debug, Clone, Default)]
pub struct ControllerRead {
    /// The organization's name.
    pub organization_name: String,
    /// Its networks.
    pub network_count: usize,
    /// Its MX and Z appliances.
    pub appliances: Vec<ControllerDevice>,
    /// All its devices.
    pub devices: Vec<ControllerDevice>,
    /// Whether those are all of them.
    pub is_device_list_complete: bool,
    /// The clients of the networks read.
    pub clients: Vec<ControllerClient>,
    /// What is plugged into what in the networks asked.
    pub links: Vec<ControllerLink>,
    /// The networks asked.
    pub link_network_ids: Vec<String>,
    /// The traffic, as records.
    pub records: Vec<UsageRecord>,
    /// The windows those records cover.
    pub windows: Vec<WindowKey>,
    /// The uplinks' windows read.
    pub uplink_windows: usize,
    /// Where the last of them ends.
    pub newest_uplink_at: Option<DateTime<Utc>>,
    /// The networks whose applications and clients were read.
    pub analytics_networks: usize,
    /// Those that were due and were not.
    pub analytics_networks_waiting: usize,
    /// Those Meraki keeps no applications for.
    pub traffic_analysis_off_networks: usize,
    /// Requests made.
    pub request_count: usize,
    /// Whether Meraki asked for fewer.
    pub was_rate_limited: bool,
    /// What the person should know.
    pub warnings: Vec<String>,
    /// Whether everything due was read.
    pub complete: bool,
    /// Where the next read carries on.
    pub next_state: PullState,
}

/// What became of a network's applications and clients.
enum NetworkOutcome {
    Read,
    Unavailable,
    Stopped,
}

/// A read under way (`ReadProgress`).
struct Reading<'a> {
    client: MerakiClient,
    clock: &'a (dyn Fn() -> DateTime<Utc> + Send + Sync),
    now: DateTime<Utc>,
    organization_path: String,
    networks: Vec<MerakiNetwork>,
    network_names: HashMap<String, String>,
    state: PullState,
    read: ControllerRead,
    analytics_due: usize,
}

/// One read of the organization (`MerakiTrafficReader.read`): what it found, or the failure
/// that kept it from finding anything.
pub async fn read_meraki(
    mut client: MerakiClient,
    settings: &MerakiSettings,
    state: PullState,
    clock: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
) -> Result<ControllerRead, ListError> {
    let now = clock();
    let organization_path = organization_path(settings)?;
    let organization = read_organization(&mut client, &organization_path).await?;
    let mut appliances = appliances_of(&organization.devices);
    if !organization.is_device_list_complete {
        // An appliance past the end of the list would be missed: they are listed on their own.
        let listed = client
            .get_all(
                &format!(
                    "{organization_path}/devices{}",
                    query(&[
                        ("perPage", &LIST_PAGE_SIZE.to_string()),
                        ("productTypes[]", "appliance"),
                    ])
                ),
                "list of appliances",
                MAX_LIST_PAGES,
            )
            .await?;
        appliances = super::meraki::read_meraki_devices(&listed.items, &organization.networks);
    }
    let network_names = organization.network_names();
    let mut reading = Reading {
        client,
        clock,
        now,
        organization_path,
        network_names,
        networks: organization.networks,
        state,
        read: ControllerRead {
            organization_name: organization.name,
            appliances,
            devices: organization.devices,
            is_device_list_complete: organization.is_device_list_complete,
            complete: true,
            ..ControllerRead::default()
        },
        analytics_due: 0,
    };
    for warning in organization.warnings {
        reading.warn(warning);
    }
    match reading.read_traffic().await {
        Ok(()) => {}
        Err(ListError::BudgetSpent) => reading.read.complete = false,
        Err(failure) => return Err(failure),
    }
    Ok(reading.finish())
}

impl Reading<'_> {
    /// `Warnings.add`: each once, and the first ten.
    fn warn(&mut self, warning: impl Into<String>) {
        let warning = warning.into();
        let warnings = &mut self.read.warnings;
        if warnings.len() < MAX_READ_WARNINGS && !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }

    async fn read_traffic(&mut self) -> Result<(), ListError> {
        self.read_uplinks().await?;
        self.read_uplink_health().await?;
        self.read_topology().await?;
        self.read_analytics().await
    }

    /// The failure a part goes on past, or the one that ends the read: the key refused, or the
    /// budget spent.
    fn keep_going(error: ListError) -> Result<MerakiFailure, ListError> {
        match error {
            ListError::Provider(failure) if failure.kind != FailureKind::Authentication => {
                Ok(failure)
            }
            other => Err(other),
        }
    }

    fn window_query(window: Window) -> String {
        query(&[("t0", &iso(window.start)), ("t1", &iso(window.end))])
    }

    /// `readUplinks`.
    async fn read_uplinks(&mut self) -> Result<(), ListError> {
        let (windows, gap_from) = plan_uplink_windows(self.state.uplink_cursor.as_ref(), self.now);
        let (Some(first), Some(last)) = (windows.first(), windows.last()) else {
            return Ok(());
        };
        if let Some(gap_from) = gap_from {
            self.warn(format!(
                "Uplink usage from {} to {} was not read: OneUptime reads at most a day back after a pause.",
                iso(gap_from),
                iso(first.start)
            ));
        }
        if self.read.appliances.is_empty() {
            self.state.uplink_cursor = Some(iso(last.end));
            return Ok(());
        }
        for window in windows {
            let path = format!(
                "{}/appliance/uplinks/usage/byNetwork{}",
                self.organization_path,
                Self::window_query(window)
            );
            let page = match self.client.get(&path, "uplink usage").await {
                Ok(page) => page,
                Err(error) => {
                    let failure = Self::keep_going(error)?;
                    self.warn(if failure.kind == FailureKind::RateLimited {
                        RATE_LIMITED_WARNING.to_string()
                    } else {
                        format!("Couldn't read the uplink usage: {}", failure.message)
                    });
                    self.read.complete = false;
                    return Ok(());
                }
            };
            self.read.records.extend(uplink_records(
                page.list(),
                &self.read.appliances,
                &self.network_names,
                window,
            ));
            self.read
                .windows
                .push(WindowKey::new(UsageKind::Uplink, "", window.start));
            self.state.uplink_cursor = Some(iso(window.end));
            self.read.uplink_windows += 1;
            self.read.newest_uplink_at = Some(window.end);
        }
        let (left, _) = plan_uplink_windows(self.state.uplink_cursor.as_ref(), self.now);
        if !left.is_empty() {
            self.read.complete = false;
        }
        Ok(())
    }

    /// `readUplinkHealth`.
    async fn read_uplink_health(&mut self) -> Result<(), ListError> {
        let windows =
            plan_uplink_health_windows(self.state.uplink_health_cursor.as_ref(), self.now);
        let Some(last) = windows.last() else {
            return Ok(());
        };
        if self.read.appliances.is_empty() {
            self.state.uplink_health_cursor = Some(iso(last.end));
            return Ok(());
        }
        for window in windows {
            let path = format!(
                "{}/devices/uplinksLossAndLatency{}",
                self.organization_path,
                Self::window_query(window)
            );
            let page = match self.client.get(&path, "uplink loss and latency").await {
                Ok(page) => page,
                Err(error) => {
                    let failure = Self::keep_going(error)?;
                    self.warn(if failure.kind == FailureKind::RateLimited {
                        RATE_LIMITED_WARNING.to_string()
                    } else {
                        format!(
                            "Couldn't read the uplinks' loss and latency: {}",
                            failure.message
                        )
                    });
                    return Ok(());
                }
            };
            self.read.records.extend(uplink_health_records(
                page.list(),
                &self.read.appliances,
                &self.network_names,
                window,
            ));
            self.read
                .windows
                .push(WindowKey::new(UsageKind::UplinkHealth, "", window.start));
            self.state.uplink_health_cursor = Some(iso(window.end));
        }
        Ok(())
    }

    /// `readTopology`: what is plugged into what. A network that cannot be read is told of once
    /// for all of them; three in a row that do not answer end it.
    async fn read_topology(&mut self) -> Result<(), ListError> {
        let asked: Vec<MerakiNetwork> =
            topology_due_networks(&self.networks, &self.state.topology_cursors, self.now)
                .into_iter()
                .take(MAX_TOPOLOGY_NETWORKS_PER_READ)
                .cloned()
                .collect();
        let mut failures: (usize, String) = (0, String::new());
        let outcome = self.read_links_of(&asked, &mut failures).await;
        let (failed, first_failure) = failures;
        if failed > 0 {
            self.warn(format!(
                "Couldn't read the links of {failed} {}: {first_failure}",
                if failed == 1 { "network" } else { "networks" }
            ));
        }
        if let Some(why_it_paused) = outcome? {
            self.warn(why_it_paused);
            self.read.complete = false;
        }
        Ok(())
    }

    /// The links of `networks`: `Some` is why it ends part way, for the next read to carry on.
    async fn read_links_of(
        &mut self,
        networks: &[MerakiNetwork],
        failures: &mut (usize, String),
    ) -> Result<Option<&'static str>, ListError> {
        let mut unavailable_in_a_row = 0;
        for network in networks {
            let path = format!("/networks/{}/topology/linkLayer", encode(&network.id));
            let step = format!("links of network \"{}\"", label(network));
            match self.client.get(&path, &step).await {
                Ok(page) => {
                    self.read
                        .links
                        .extend(read_meraki_links(page.body.as_ref()));
                    self.read.link_network_ids.push(network.id.clone());
                    unavailable_in_a_row = 0;
                }
                Err(error) => {
                    let failure = Self::keep_going(error)?;
                    if failure.kind == FailureKind::RateLimited {
                        return Ok(Some(RATE_LIMITED_WARNING));
                    }
                    failures.0 += 1;
                    if failures.1.is_empty() {
                        failures.1 = failure.message;
                    }
                    if failure.kind == FailureKind::Unavailable {
                        unavailable_in_a_row += 1;
                        if unavailable_in_a_row >= MAX_UNAVAILABLE_NETWORKS_IN_A_ROW {
                            return Ok(Some(STOPPED_ANSWERING_WARNING));
                        }
                        // Asked again by the next read.
                        continue;
                    }
                }
            }
            self.state
                .topology_cursors
                .insert(network.id.clone(), iso(self.now));
        }
        Ok(None)
    }

    /// `readAnalytics`: the networks' applications and clients, those read longest ago first.
    async fn read_analytics(&mut self) -> Result<(), ListError> {
        let mut due: Vec<(DateTime<Utc>, MerakiNetwork)> = Vec::new();
        let mut had_gap = false;
        for network in self.networks.iter().filter(|network| network.has_traffic) {
            let next = analytics_start(self.state.analytics_cursors.get(&network.id), self.now);
            had_gap |= next.had_gap;
            if next.is_due {
                due.push((next.start, network.clone()));
            }
        }
        if had_gap {
            self.warn(ANALYTICS_GAP_WARNING);
        }
        due.sort_by_key(|(start, _)| *start);
        self.analytics_due = due.len();
        let mut unavailable_in_a_row = 0;
        for (start, network) in due {
            match self.read_network_analytics(&network, start).await? {
                NetworkOutcome::Stopped => {
                    self.read.complete = false;
                    return Ok(());
                }
                NetworkOutcome::Unavailable => unavailable_in_a_row += 1,
                NetworkOutcome::Read => unavailable_in_a_row = 0,
            }
            if unavailable_in_a_row >= MAX_UNAVAILABLE_NETWORKS_IN_A_ROW {
                self.warn(STOPPED_ANSWERING_WARNING);
                self.read.complete = false;
                return Ok(());
            }
        }
        Ok(())
    }

    /// `readNetworkAnalytics`: a network's applications and clients, kept together or not at
    /// all: they share a cursor.
    async fn read_network_analytics(
        &mut self,
        network: &MerakiNetwork,
        start: DateTime<Utc>,
    ) -> Result<NetworkOutcome, ListError> {
        let is_known_off =
            time_of(self.state.traffic_analysis_off.get(&network.id)).is_some_and(|off_at| {
                (self.now - off_at).num_milliseconds() < TRAFFIC_ANALYSIS_RETRY_MS
            });
        let window = Window {
            start,
            end: (self.clock)(),
        };
        let mut records = Vec::new();
        if !is_known_off {
            match self.read_applications(network, window).await {
                Ok(read) => {
                    records.extend(read);
                    self.state.traffic_analysis_off.remove(&network.id);
                }
                Err(ListError::Provider(failure)) if is_traffic_analysis_off(&failure) => {
                    self.state
                        .traffic_analysis_off
                        .insert(network.id.clone(), iso(self.now));
                }
                Err(error) => return self.analytics_failed(error, "applications", network),
            }
        }
        let clients = match self.read_clients(network, window).await {
            Ok(clients) => clients,
            Err(error) => return self.analytics_failed(error, "clients", network),
        };
        if clients.is_truncated {
            self.warn(format!(
                "A network had more than {} clients in a window: the clients past them are left out of Top clients.",
                with_commas(CLIENT_PAGE_SIZE * MAX_CLIENT_PAGES)
            ));
        }
        records.extend(client_records(
            &clients.items,
            &network.id,
            &network.name,
            window,
        ));
        self.read
            .clients
            .extend(read_meraki_clients(&clients.items, self.now));
        self.read.records.extend(records);
        for kind in [UsageKind::Application, UsageKind::Client] {
            self.read
                .windows
                .push(WindowKey::new(kind, &network.id, start));
        }
        self.state
            .analytics_cursors
            .insert(network.id.clone(), iso(window.end));
        self.read.analytics_networks += 1;
        Ok(NetworkOutcome::Read)
    }

    async fn read_applications(
        &mut self,
        network: &MerakiNetwork,
        window: Window,
    ) -> Result<Vec<UsageRecord>, ListError> {
        let page = self
            .client
            .get(
                &format!(
                    "/networks/{}/traffic{}",
                    encode(&network.id),
                    query(&[("t0", &iso(window.start))])
                ),
                &format!("traffic analytics of network \"{}\"", label(network)),
            )
            .await?;
        Ok(application_records(
            page.list(),
            &network.id,
            &network.name,
            window,
        ))
    }

    async fn read_clients(
        &mut self,
        network: &MerakiNetwork,
        window: Window,
    ) -> Result<super::meraki::MerakiList, ListError> {
        self.client
            .get_all(
                &format!(
                    "/networks/{}/clients{}",
                    encode(&network.id),
                    query(&[
                        ("t0", &iso(window.start)),
                        ("perPage", &CLIENT_PAGE_SIZE.to_string()),
                    ])
                ),
                &format!("clients of network \"{}\"", label(network)),
                MAX_CLIENT_PAGES,
            )
            .await
    }

    /// What a network that could not be read means for the rest.
    fn analytics_failed(
        &mut self,
        error: ListError,
        what: &str,
        network: &MerakiNetwork,
    ) -> Result<NetworkOutcome, ListError> {
        let failure = Self::keep_going(error)?;
        if failure.kind == FailureKind::RateLimited {
            self.warn(RATE_LIMITED_WARNING);
            return Ok(NetworkOutcome::Stopped);
        }
        self.warn(format!(
            "Couldn't read the {what} of network \"{}\": {}",
            label(network),
            failure.message
        ));
        Ok(if failure.kind == FailureKind::Unavailable {
            NetworkOutcome::Unavailable
        } else {
            NetworkOutcome::Read
        })
    }

    /// The result, with what only the end of a read can tell.
    fn finish(mut self) -> ControllerRead {
        self.state.forget_gone_networks(&self.networks);
        let off = self.state.traffic_analysis_off.len();
        if off > 0 {
            let (networks, them) = if off == 1 {
                ("network", "it")
            } else {
                ("networks", "them")
            };
            self.warn(format!(
                "Traffic analysis is off on {off} {networks}, so Meraki keeps no applications for {them}. Turn it on in the Meraki dashboard under Network-wide > General > Traffic analysis."
            ));
        }
        if self.read.appliances.is_empty() {
            self.warn(NO_APPLIANCE_WARNING);
        }
        let waiting = self
            .analytics_due
            .saturating_sub(self.read.analytics_networks);
        if waiting > 0 {
            self.read.complete = false;
        }
        if self.client.was_rate_limited() {
            self.warn(RATE_LIMITED_WARNING);
        }
        let mut read = self.read;
        read.network_count = self.networks.len();
        read.analytics_networks_waiting = waiting;
        read.traffic_analysis_off_networks = off;
        read.request_count = self.client.request_count();
        read.was_rate_limited = self.client.was_rate_limited();
        read.next_state = self.state;
        read
    }
}

/// What a message calls a network.
fn label(network: &MerakiNetwork) -> &str {
    if network.name.is_empty() {
        &network.id
    } else {
        &network.name
    }
}

/// The organization's name as a read keeps it on the connection.
pub fn organization_name_of(config: Option<&Value>) -> String {
    meraki_text(
        config
            .and_then(Value::as_object)
            .and_then(|config| config.get("organizationName")),
        100,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_controller::meraki::{MerakiBudget, MerakiEndpoint};
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use std::time::Duration as StdDuration;
    use tokio::net::TcpListener;

    fn at(text: &str) -> DateTime<Utc> {
        time_of(Some(&text.to_string())).unwrap_or_default()
    }

    fn cursor(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    #[test]
    fn a_first_read_goes_a_day_back_an_hour_at_a_time() {
        let now = at("2026-12-17T10:23:30Z");
        let (windows, gap) = plan_uplink_windows(None, now);
        assert_eq!(gap, None);
        // 24 whole hours from 10:00 the day before, then 5 minutes at a time to 10:15.
        assert_eq!(windows.len(), 27);
        assert_eq!(
            windows.first().map(|window| (window.start, window.end)),
            Some((at("2026-12-16T10:00:00Z"), at("2026-12-16T11:00:00Z")))
        );
        assert_eq!(
            windows.last().map(|window| (window.start, window.end)),
            Some((at("2026-12-17T10:10:00Z"), at("2026-12-17T10:15:00Z")))
        );
    }

    #[test]
    fn a_read_carries_on_from_its_cursor_and_says_what_it_cannot_read_back() {
        let now = at("2026-12-17T10:23:30Z");
        let (windows, gap) = plan_uplink_windows(cursor("2026-12-17T10:10:00.000Z").as_ref(), now);
        assert_eq!((windows.len(), gap), (1, None));
        let (none, _) = plan_uplink_windows(cursor("2026-12-17T10:15:00.000Z").as_ref(), now);
        assert!(none.is_empty());
        let (windows, gap) = plan_uplink_windows(cursor("2026-12-10T00:00:00.000Z").as_ref(), now);
        assert_eq!(gap, Some(at("2026-12-10T00:00:00Z")));
        assert_eq!(
            windows.first().map(|window| window.start),
            Some(at("2026-12-16T10:00:00Z"))
        );
    }

    #[test]
    fn loss_and_latency_are_read_two_hours_back_at_most() {
        let now = at("2026-12-17T10:23:30Z");
        let windows = plan_uplink_health_windows(None, now);
        assert_eq!(windows.len(), 24);
        assert_eq!(
            windows.first().map(|window| window.start),
            Some(at("2026-12-17T08:15:00Z"))
        );
        let windows = plan_uplink_health_windows(cursor("2026-12-17T10:05:00Z").as_ref(), now);
        assert_eq!(windows.len(), 2);
    }

    #[test]
    fn a_network_is_asked_again_after_two_hours() {
        let now = at("2026-12-17T10:00:00Z");
        let first = analytics_start(None, now);
        assert!(first.is_due && !first.had_gap);
        assert_eq!(first.start, at("2026-12-16T10:00:00Z"));
        let recent = analytics_start(cursor("2026-12-17T08:30:00Z").as_ref(), now);
        assert!(!recent.is_due);
        let long_ago = analytics_start(cursor("2026-12-01T00:00:00Z").as_ref(), now);
        assert!(long_ago.is_due && long_ago.had_gap);
        assert_eq!(long_ago.start, at("2026-12-16T10:00:00Z"));
    }

    #[test]
    fn the_networks_asked_longest_ago_are_asked_first() {
        let network = |id: &str, has_topology: bool| MerakiNetwork {
            id: id.to_string(),
            has_topology,
            ..MerakiNetwork::default()
        };
        let networks = [
            network("recent", true),
            network("old", true),
            network("b-never", true),
            network("a-never", true),
            network("cameras", false),
        ];
        let cursors: BTreeMap<String, String> = [
            ("recent", "2026-12-17T09:00:00.000Z"),
            ("old", "2026-12-16T09:00:00.000Z"),
        ]
        .into_iter()
        .map(|(id, at)| (id.to_string(), at.to_string()))
        .collect();
        let due: Vec<&str> = topology_due_networks(&networks, &cursors, at("2026-12-17T10:00:00Z"))
            .iter()
            .map(|network| network.id.as_str())
            .collect();
        assert_eq!(due, vec!["a-never", "b-never", "old"]);
    }

    #[test]
    fn no_cursor_is_behind_what_is_stored() {
        let mut state = PullState {
            uplink_cursor: cursor("2026-12-17T09:00:00.000Z"),
            ..PullState::default()
        };
        state
            .analytics_cursors
            .insert("N_1".to_string(), "2026-12-17T09:00:00.000Z".to_string());
        let ends = StoredEnds {
            uplink: Some(at("2026-12-17T08:00:00Z")),
            uplink_health: Some(at("2026-12-17T09:30:00Z")),
            analytics: [
                ("N_1".to_string(), at("2026-12-17T09:45:00Z")),
                ("N_2".to_string(), at("2026-12-17T07:00:00Z")),
            ]
            .into(),
        };
        let state = state.reconcile(&ends);
        assert_eq!(state.uplink_cursor, cursor("2026-12-17T09:00:00.000Z"));
        assert_eq!(
            state.uplink_health_cursor,
            cursor("2026-12-17T09:30:00.000Z")
        );
        assert_eq!(
            state.analytics_cursors.get("N_1").map(String::as_str),
            Some("2026-12-17T09:45:00.000Z")
        );
        assert_eq!(
            state.analytics_cursors.get("N_2").map(String::as_str),
            Some("2026-12-17T07:00:00.000Z")
        );
    }

    #[test]
    fn the_state_is_kept_and_read_back_and_gone_networks_are_forgotten() {
        let mut state = PullState {
            uplink_cursor: cursor("2026-12-17T09:00:00.000Z"),
            ..PullState::default()
        };
        for network in ["N_1", "N_gone"] {
            state
                .topology_cursors
                .insert(network.to_string(), "2026-12-17T09:00:00.000Z".to_string());
            state
                .filed_networks
                .insert(network.to_string(), "device".to_string());
        }
        assert_eq!(PullState::read(Some(&state.to_json())), state);
        state.forget_gone_networks(&[MerakiNetwork {
            id: "N_1".to_string(),
            ..MerakiNetwork::default()
        }]);
        assert_eq!(state.topology_cursors.len(), 1);
        // What is filed where is not a cursor: the runner keeps it.
        assert_eq!(state.filed_networks.len(), 2);
        assert_eq!(PullState::read(Some(&json!("x"))), PullState::default());
        assert_eq!(
            PullState::read(Some(
                &json!({ "uplinkCursor": 5, "topologyCursors": ["x"] })
            )),
            PullState::default()
        );
    }

    #[tokio::test]
    async fn read_meraki_reads_org_uplinks_health_topology_analytics_and_error_warnings(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            organization_name_of(Some(&json!({"organizationName": "Acme Corp"}))),
            "Acme Corp"
        );
        let app = Router::new().route(
            "/api/v1/{*rest}",
            get(|Path(rest): Path<String>| async move {
                if rest == "organizations/101" {
                    return (StatusCode::OK, json!({"id": "101", "name": "Acme Org"}).to_string());
                }
                if rest == "organizations/101/networks" {
                    return (
                        StatusCode::OK,
                        json!([
                            { "id": "N_1", "name": "HQ", "productTypes": ["appliance", "switch"] },
                            { "id": "N_2", "name": "BranchOff", "productTypes": ["appliance"] }
                        ])
                        .to_string(),
                    );
                }
                if rest == "organizations/101/devices" {
                    return (
                        StatusCode::OK,
                        json!([
                            { "serial": "Q2HP-0001", "name": "MX-1", "model": "MX68", "productType": "appliance", "networkId": "N_1", "mac": "aa:bb:cc:dd:ee:01" }
                        ])
                        .to_string(),
                    );
                }
                if rest.contains("appliance/uplinks/usage/byNetwork") {
                    return (
                        StatusCode::OK,
                        json!([{
                            "networkId": "N_1",
                            "byUplink": [{ "serial": "Q2HP-0001", "interface": "wan1", "sent": 1000, "received": 2000 }]
                        }])
                        .to_string(),
                    );
                }
                if rest.contains("devices/uplinksLossAndLatency") {
                    return (
                        StatusCode::OK,
                        json!([{
                            "serial": "Q2HP-0001",
                            "networkId": "N_1",
                            "uplink": "wan1",
                            "ip": "8.8.8.8",
                            "timeSeries": [{ "ts": "2026-12-17T10:12:00Z", "lossPercent": 0.5, "latencyMs": 12.0 }]
                        }])
                        .to_string(),
                    );
                }
                if rest == "networks/N_1/topology/linkLayer" {
                    return (
                        StatusCode::OK,
                        json!({
                            "links": [{
                                "ends": [
                                    { "device": { "serial": "Q2HP-0001", "name": "MX-1" }, "discovered": { "lldp": { "portId": "1" } } },
                                    { "device": { "serial": "Q2SW-0002", "name": "SW-1" }, "discovered": { "lldp": { "portId": "24" } } }
                                ]
                            }]
                        })
                        .to_string(),
                    );
                }
                if rest == "networks/N_2/topology/linkLayer" {
                    return (StatusCode::FORBIDDEN, json!({"errors": ["no perm"]}).to_string());
                }
                if rest == "networks/N_1/traffic" {
                    return (
                        StatusCode::OK,
                        json!([{ "application": "HTTPS", "destination": "api.example", "protocol": "TCP", "port": 443, "recv": 500, "sent": 200, "flows": 3, "activeTime": 60, "numClients": 2 }]).to_string(),
                    );
                }
                if rest == "networks/N_2/traffic" {
                    return (
                        StatusCode::BAD_REQUEST,
                        json!({"errors": ["Traffic analysis is not enabled for this network"]}).to_string(),
                    );
                }
                if rest.ends_with("/clients") {
                    return (
                        StatusCode::OK,
                        json!([{ "id": "c1", "mac": "11:22:33:44:55:66", "description": "Laptop", "ip": "10.0.0.5", "usage": { "sent": 100, "recv": 200 } }]).to_string(),
                    );
                }
                (StatusCode::OK, "[]".to_string())
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let endpoint = MerakiEndpoint::fixed(&format!("http://{addr}"));
        let client = MerakiClient::new(
            endpoint,
            "0123456789abcdef0123456789abcdef01234567",
            MerakiBudget {
                max_requests: 50,
                max_duration: StdDuration::from_secs(15),
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        let settings = MerakiSettings {
            api_key: "0123456789abcdef0123456789abcdef01234567".to_string(),
            region: "global".to_string(),
            organization_id: "101".to_string(),
            organization_name: "Acme Org".to_string(),
        };
        let now = at("2026-12-17T10:20:00Z");
        // Seed recent cursors so uplink/health read 1 window each (fast!) and N_1/N_2 run topology + analytics
        let state = PullState {
            uplink_cursor: Some("2026-12-17T10:10:00.000Z".to_string()),
            uplink_health_cursor: Some("2026-12-17T10:10:00.000Z".to_string()),
            ..PullState::default()
        };
        let out = read_meraki(client, &settings, state, &move || now)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(out.organization_name, "Acme Org");
        assert_eq!(out.network_count, 2);
        assert_eq!(out.uplink_windows, 1);
        assert_eq!(out.analytics_networks, 2);
        assert_eq!(out.traffic_analysis_off_networks, 1);
        assert!(!out.records.is_empty());
        assert!(!out.warnings.is_empty());
        assert!(out.request_count >= 8);
        Ok(())
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::network_controller::meraki::{MerakiBudget, MerakiEndpoint};
    use axum::extract::Path;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::time::Duration as StdDuration;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn coverage_push_meraki_reader_no_appliances_gaps_rate_limit_and_unavailable(
    ) -> TestResult {
        // Server 1: no appliances, 4 networks returning 502 on topology & analytics (triggers 3-in-a-row stop!)
        let app1 = Router::new().route(
            "/api/v1/{*rest}",
            get(|Path(rest): Path<String>| async move {
                let mut h = HeaderMap::new();
                if rest == "organizations/202" {
                    return (StatusCode::OK, h, json!({"id": "202", "name": "NoAppOrg"}).to_string());
                }
                if rest == "organizations/202/networks" {
                    return (
                        StatusCode::OK,
                        h,
                        json!([
                            {"id": "N_A", "name": "A", "productTypes": ["switch"]},
                            {"id": "N_B", "name": "B", "productTypes": ["switch"]},
                            {"id": "N_C", "name": "", "productTypes": ["switch"]},
                            {"id": "N_D", "name": "D", "productTypes": ["switch"]}
                        ])
                        .to_string(),
                    );
                }
                if rest == "organizations/202/devices" {
                    return (
                        StatusCode::OK,
                        h,
                        json!([{"serial": "SW-1", "name": "SW", "productType": "switch", "networkId": "N_A"}]).to_string(),
                    );
                }
                if rest.contains("/topology/linkLayer") || rest.contains("/traffic") {
                    if rest.contains("N_D") {
                        if let Ok(v) = "999".parse() {
                            h.insert("retry-after", v);
                        }
                        return (StatusCode::TOO_MANY_REQUESTS, h, json!({"errors": ["slow"]}).to_string());
                    }
                    return (StatusCode::BAD_GATEWAY, h, json!({"errors": ["bad gw"]}).to_string());
                }
                (StatusCode::OK, h, "[]".to_string())
            }),
        );
        let l1 = TcpListener::bind("127.0.0.1:0").await?;
        let a1 = l1.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(l1, app1).await;
        });

        let key = "0123456789abcdef0123456789abcdef01234567";
        let settings = MerakiSettings {
            api_key: key.to_string(),
            region: "global".to_string(),
            organization_id: "202".to_string(),
            organization_name: "NoAppOrg".to_string(),
        };
        let now = DateTime::parse_from_rfc3339("2026-12-17T10:20:00Z")?.with_timezone(&Utc);
        // Old cursor (>24h ago) triggers gap warnings on uplinks & analytics!
        let old_state = PullState {
            uplink_cursor: Some("2026-12-10T10:00:00.000Z".to_string()),
            uplink_health_cursor: Some("2026-12-17T10:10:00.000Z".to_string()),
            analytics_cursors: BTreeMap::from([(
                "N_A".to_string(),
                "2026-12-10T10:00:00.000Z".to_string(),
            )]),
            ..PullState::default()
        };
        let client1 = MerakiClient::new(
            MerakiEndpoint::fixed(&format!("http://{a1}")),
            key,
            MerakiBudget {
                max_requests: 80,
                max_duration: StdDuration::from_secs(30),
            },
        );
        assert!(client1.is_ok());
        if let Ok(c) = client1 {
            let read1 = read_meraki(c, &settings, old_state, &move || now).await;
            assert!(read1
                .is_ok_and(|r| !r.complete && r.warnings.iter().any(|w| w.contains("appliance"))));
        }

        // Server 2: appliance present, uplinks/health/topology/analytics return 429 with long Retry-After
        let app2 = Router::new().route(
            "/api/v1/{*rest}",
            get(|Path(rest): Path<String>| async move {
                let mut h = HeaderMap::new();
                if rest == "organizations/202" {
                    return (StatusCode::OK, h, json!({"id": "202", "name": "RLOrg"}).to_string());
                }
                if rest == "organizations/202/networks" {
                    return (
                        StatusCode::OK,
                        h,
                        json!([{"id": "N_1", "name": "HQ", "productTypes": ["appliance", "switch"]}]).to_string(),
                    );
                }
                if rest == "organizations/202/devices" {
                    return (
                        StatusCode::OK,
                        h,
                        json!([{"serial": "MX-1", "name": "MX", "productType": "appliance", "networkId": "N_1"}]).to_string(),
                    );
                }
                if let Ok(v) = "999".parse() {
                    h.insert("retry-after", v);
                }
                (StatusCode::TOO_MANY_REQUESTS, h, json!({"errors": ["rate limited"]}).to_string())
            }),
        );
        let l2 = TcpListener::bind("127.0.0.1:0").await?;
        let a2 = l2.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(l2, app2).await;
        });
        let recent_state = PullState {
            uplink_cursor: Some("2026-12-17T10:10:00.000Z".to_string()),
            uplink_health_cursor: Some("2026-12-17T10:10:00.000Z".to_string()),
            traffic_analysis_off: BTreeMap::from([(
                "N_1".to_string(),
                "2026-12-17T10:00:00.000Z".to_string(),
            )]),
            ..PullState::default()
        };
        if let Ok(c2) = MerakiClient::new(
            MerakiEndpoint::fixed(&format!("http://{a2}")),
            key,
            MerakiBudget {
                max_requests: 30,
                max_duration: StdDuration::from_secs(15),
            },
        ) {
            let read2 = read_meraki(c2, &settings, recent_state, &move || now).await;
            assert!(read2.is_ok_and(|r| r.was_rate_limited && !r.complete));
        }

        // Server 3: uplinks & health return 403 (non-rate-limit provider error) & budget spent mid-read
        let app3 = Router::new().route(
            "/api/v1/{*rest}",
            get(|Path(rest): Path<String>| async move {
                if rest == "organizations/202" {
                    return (StatusCode::OK, json!({"id": "202", "name": "ErrOrg"}).to_string());
                }
                if rest == "organizations/202/networks" {
                    return (
                        StatusCode::OK,
                        json!([{"id": "N_1", "name": "HQ", "productTypes": ["appliance"]}]).to_string(),
                    );
                }
                if rest == "organizations/202/devices" {
                    return (
                        StatusCode::OK,
                        json!([{"serial": "MX-1", "name": "MX", "productType": "appliance", "networkId": "N_1"}]).to_string(),
                    );
                }
                (StatusCode::FORBIDDEN, json!({"errors": ["denied"]}).to_string())
            }),
        );
        let l3 = TcpListener::bind("127.0.0.1:0").await?;
        let a3 = l3.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(l3, app3).await;
        });
        let recent_state3 = PullState {
            uplink_cursor: Some("2026-12-17T10:10:00.000Z".to_string()),
            uplink_health_cursor: Some("2026-12-17T10:10:00.000Z".to_string()),
            ..PullState::default()
        };
        if let Ok(c3) = MerakiClient::new(
            MerakiEndpoint::fixed(&format!("http://{a3}")),
            key,
            MerakiBudget {
                max_requests: 30,
                max_duration: StdDuration::from_secs(15),
            },
        ) {
            let read3 = read_meraki(c3, &settings, recent_state3.clone(), &move || now).await;
            assert!(read3.is_ok_and(|r| !r.warnings.is_empty()));
        }
        // Budget spent during read_traffic -> complete = false
        if let Ok(c4) = MerakiClient::new(
            MerakiEndpoint::fixed(&format!("http://{a3}")),
            key,
            MerakiBudget {
                max_requests: 3,
                max_duration: StdDuration::from_secs(15),
            },
        ) {
            let read4 = read_meraki(c4, &settings, recent_state3, &move || now).await;
            assert!(read4.is_ok_and(|r| !r.complete));
        }

        // Server 5: truncated organization device list triggers dedicated appliance listing
        let l5 = TcpListener::bind("127.0.0.1:0").await?;
        let a5 = l5.local_addr()?;
        let base5 = format!("http://{a5}");
        let app5 = Router::new().route(
            "/api/v1/{*rest}",
            get(
                move |Path(rest): Path<String>,
                      axum::extract::RawQuery(raw_q): axum::extract::RawQuery| {
                    let base = base5.clone();
                    async move {
                        let mut headers = HeaderMap::new();
                        let q = raw_q.unwrap_or_default();
                        if rest == "organizations/202" {
                            return (
                                StatusCode::OK,
                                headers,
                                json!({"id": "202", "name": "BigOrg"}).to_string(),
                            );
                        }
                        if rest == "organizations/202/networks" {
                            return (
                                StatusCode::OK,
                                headers,
                                json!([{"id": "N_1", "name": "HQ", "productTypes": ["appliance"]}]).to_string(),
                            );
                        }
                        if rest == "organizations/202/devices" {
                            if q.contains("appliance") {
                                return (
                                    StatusCode::OK,
                                    headers,
                                    json!([{"serial": "MX-99", "name": "MX99", "productType": "appliance", "networkId": "N_1"}]).to_string(),
                                );
                            }
                            let next_link =
                                format!("<{base}/api/v1/organizations/202/devices?startingAfter=next>; rel=\"next\"");
                            if let Ok(val) = axum::http::HeaderValue::from_str(&next_link) {
                                headers.insert(axum::http::header::LINK, val);
                            }
                            return (
                                StatusCode::OK,
                                headers,
                                json!([{"serial": "SW-1", "name": "SW1", "productType": "switch", "networkId": "N_1"}]).to_string(),
                            );
                        }
                        (StatusCode::OK, headers, "[]".to_string())
                    }
                },
            ),
        );
        tokio::spawn(async move {
            let _ = axum::serve(l5, app5).await;
        });
        if let Ok(c5) = MerakiClient::new(
            MerakiEndpoint::fixed(&format!("http://{a5}")),
            key,
            MerakiBudget {
                max_requests: 80,
                max_duration: StdDuration::from_secs(15),
            },
        ) {
            let read5 = read_meraki(c5, &settings, PullState::default(), &move || now).await;
            assert!(read5
                .is_ok_and(|r| !r.is_device_list_complete
                    && r.appliances.iter().any(|a| a.serial == "MX-99")));
        }

        Ok(())
    }
}
