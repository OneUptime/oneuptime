//! The network sites of a project, level by level (Node's `NetworkSiteHierarchy`): one level
//! with what is below each of its sites, the map of a level, the search through all of them, and
//! when work is planned on one.

mod contents;
mod rollup;
mod uptime;

pub(super) use contents::monitors_of_each_site;

use super::fleet::HealthCounts;
use super::reads::{
    answer, any_of, asked_site, id_in, ids_in, not_checked, related, text_in, MonitorStatus,
    ProjectReads, Rows, StatusHealth, Statuses, LIMIT_PER_PROJECT,
};
use super::{assert_can_read, auth_project_request, now_of};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use contents::{AtSites, Contents};
use ou_db_pg::PgRow;
use ou_kubernetes::js_builtins::serialize_number;
use ou_model_hooks::js;
use ou_model_hooks::line_items::read_date;
use rollup::{Place, Rollups, UnitStats};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uptime::{is_planned_at, uptime_percent, Stretch};

/// How many sites a search answers with: a list somebody reads, not a page of the project.
const SEARCH_RESULT_LIMIT: u32 = 50;
/// The most of a searched text that is looked for, and the most of its words.
const MAX_SEARCH_TEXT_LENGTH: usize = 200;
const MAX_SEARCH_WORDS: usize = 8;
/// Below more sites than this, the devices and monitors of every site are counted rather than
/// those of the sites named one by one.
const MAX_SITES_NAMED: usize = 1_000;
const UNNAMED_SITE: &str = "Unnamed site";

/// A site as these pages read it: of a column that was not read it says nothing.
struct Site {
    id: String,
    name: Option<String>,
    site_type: String,
    is_unit_level: bool,
    parent: Option<String>,
    path: Option<String>,
    address: Option<String>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    status: Option<String>,
}

/// What a site's type is called: as the project named it, or as the site's old column says
/// (`getNetworkSiteTypeName`).
pub(super) fn type_name(row: &PgRow) -> String {
    let said = |row: Option<&PgRow>, column: &str| {
        let name = row?.get(column)?.as_str()?;
        Some(js::trim(name).to_string()).filter(|name| !name.is_empty())
    };
    said(related(row, "networkSiteType"), "name")
        .or_else(|| said(Some(row), "siteType"))
        .unwrap_or_else(|| "Other".to_string())
}

impl Site {
    fn of(row: &PgRow) -> Option<Self> {
        let is_unit_level = related(row, "networkSiteType")
            .and_then(|kind| kind.get("isUnitLevel"))
            .and_then(Value::as_bool);
        Some(Self {
            id: id_in(row, "_id")?,
            name: text_in(row, "name").filter(|name| !name.is_empty()),
            site_type: type_name(row),
            is_unit_level: is_unit_level == Some(true),
            parent: id_in(row, "parentSiteId"),
            path: text_in(row, "materializedPath"),
            address: text_in(row, "address"),
            latitude: row.get("latitude").and_then(Value::as_f64),
            longitude: row.get("longitude").and_then(Value::as_f64),
            status: id_in(row, "currentMonitorStatusId"),
        })
    }

    fn name(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| UNNAMED_SITE.to_string())
    }

    fn place(&self) -> Option<Place> {
        Place::of(self.latitude, self.longitude)
    }

    /// The sites above it, the top one first. Some paths name the site itself last.
    fn above(&self) -> impl Iterator<Item = &str> {
        let path = self.path.as_deref().unwrap_or_default();
        path.split('/')
            .filter(move |id| !id.is_empty() && *id != self.id)
    }

    /// The names of the sites above it, as far as `names` knows them.
    fn path_text(&self, names: &HashMap<String, String>) -> String {
        let names: Vec<&str> = self
            .above()
            .filter_map(|id| names.get(id).map(String::as_str))
            .collect();
        names.join(" / ")
    }

    fn kind(&self) -> Kind {
        Kind {
            id: self.id.clone(),
            name: self.name(),
            site_type: self.site_type.clone(),
            is_unit_level: self.is_unit_level,
        }
    }
}

/// What every list of sites says of a site.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Kind {
    id: String,
    name: String,
    site_type: String,
    is_unit_level: bool,
}

/// The columns of sites that `of` names, with what their type is.
fn site_columns(of: &[&str]) -> Value {
    let mut columns = Map::new();
    columns.insert("siteType".to_string(), Value::Bool(true));
    columns.insert(
        "networkSiteType".to_string(),
        json!({ "name": true, "isUnitLevel": true }),
    );
    for column in of {
        columns.insert((*column).to_string(), Value::Bool(true));
    }
    Value::Object(columns)
}

async fn read_sites(reads: &ProjectReads, rows: Rows) -> Result<Vec<Site>, DomainError> {
    let rows = reads.rows("NetworkSite", rows).await?;
    Ok(rows.iter().filter_map(Site::of).collect())
}

/// One site, as whoever asks may read it.
async fn site_asked_for(
    reads: &ProjectReads,
    id: &str,
    columns: &[&str],
) -> Result<Site, DomainError> {
    let one = Rows {
        limit: 1,
        ..Rows::of(json!({ "_id": id }), site_columns(columns))
    };
    let found = read_sites(reads, one).await?.into_iter().next();
    found.ok_or_else(|| DomainError::BadData("Network site not found".to_string()))
}

/// The sites directly below `site`, or the top ones, by name.
async fn sites_of_level(
    reads: &ProjectReads,
    site: Option<&str>,
    columns: &[&str],
) -> Result<Vec<Site>, DomainError> {
    let parent = match site {
        Some(site) => json!(site),
        None => json!({ "_type": "IsNull" }),
    };
    let level = Rows {
        sort: json!({ "name": "ASC" }),
        ..Rows::of(json!({ "parentSiteId": parent }), site_columns(columns))
    };
    read_sites(reads, level).await
}

/// The sites anywhere below `site`, or every one of the project, by name.
async fn sites_below(
    reads: &ProjectReads,
    site: Option<&str>,
    columns: &[&str],
) -> Result<Vec<Site>, DomainError> {
    let query = match site {
        Some(site) => json!({
            "materializedPath": { "_type": "Search", "value": format!("/{site}/") },
        }),
        None => json!({}),
    };
    let below = Rows {
        sort: json!({ "name": "ASC" }),
        ..Rows::of(query, site_columns(columns))
    };
    read_sites(reads, below).await
}

/// Those of `sites` that are `site` or below it: as the server reads them, for what whoever asks
/// may read is counted alike whichever sites they may see.
pub(super) async fn those_at_or_below(
    reads: &ProjectReads,
    site: &str,
    sites: BTreeSet<String>,
) -> Result<HashSet<String>, DomainError> {
    if sites.is_empty() {
        return Ok(HashSet::new());
    }
    let query = json!({ "_id": any_of(sites) });
    let columns = site_columns(&["parentSiteId", "materializedPath"]);
    let sites = read_sites(&reads.of_server(), Rows::of(query, columns)).await?;
    Ok(sites
        .into_iter()
        .filter(|other| {
            other.id == site
                || other.parent.as_deref() == Some(site)
                || other.above().any(|id| id == site)
        })
        .map(|site| site.id)
        .collect())
}

/// A link between two sites, and the monitor that says how it is.
struct SiteLink {
    id: String,
    name: Option<String>,
    from: String,
    to: String,
    monitor: Option<String>,
}

async fn read_links(reads: &ProjectReads) -> Result<Vec<SiteLink>, DomainError> {
    let select = json!({
        "_id": true,
        "name": true,
        "fromSiteId": true,
        "toSiteId": true,
        "monitorId": true,
    });
    let rows = reads
        .rows("NetworkSiteLink", Rows::of(json!({}), select))
        .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(SiteLink {
                id: id_in(row, "_id")?,
                name: text_in(row, "name"),
                from: id_in(row, "fromSiteId")?,
                to: id_in(row, "toSiteId")?,
                monitor: id_in(row, "monitorId"),
            })
        })
        .collect())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkView {
    id: String,
    name: Option<String>,
    from_site_id: String,
    to_site_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    monitor_status: Option<LinkStatus>,
}

#[derive(Serialize)]
struct LinkStatus {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    priority: i64,
}

/// The status of a site or a link, called something even when its project left it unnamed.
fn status_name(status: &MonitorStatus) -> String {
    match status.name.as_str() {
        "" => "Unknown".to_string(),
        name => name.to_string(),
    }
}

/// The links as a page draws them. A link is there whether or not a monitor watches it, and has
/// the colour of its monitor's status while that monitor is checked, for who may read monitors:
/// afterwards the status is only what the last check saw.
async fn views_of_links(
    reads: &ProjectReads,
    links: Vec<SiteLink>,
    statuses: &Statuses,
) -> Result<Vec<LinkView>, DomainError> {
    let watching: BTreeSet<String> = links
        .iter()
        .filter_map(|link| link.monitor.clone())
        .collect();
    let mut status_of: HashMap<String, String> = HashMap::new();
    if !watching.is_empty() && reads.may_read("Monitor") {
        let select = json!({
            "_id": true,
            "currentMonitorStatusId": true,
            "isArchived": true,
            "disableActiveMonitoring": true,
        });
        let query = json!({ "_id": any_of(watching) });
        for monitor in reads.rows("Monitor", Rows::of(query, select)).await? {
            let status = id_in(&monitor, "currentMonitorStatusId");
            if let (Some(id), Some(status), None) =
                (id_in(&monitor, "_id"), status, not_checked(&monitor))
            {
                status_of.insert(id, status);
            }
        }
    }
    let views = links.into_iter().map(|link| {
        let status = link.monitor.and_then(|monitor| status_of.get(&monitor));
        let status = status.and_then(|id| statuses.get(id));
        LinkView {
            id: link.id,
            name: link.name,
            from_site_id: link.from,
            to_site_id: link.to,
            monitor_status: status.map(|status| LinkStatus {
                name: status_name(status),
                color: status.color.clone(),
                priority: status.priority,
            }),
        }
    });
    Ok(views.collect())
}

/// How many days a page looks back: 30 unless it asks for 1 to 90 others.
fn days_asked(asked: Option<&Value>) -> i64 {
    match asked.and_then(Value::as_f64) {
        Some(days) => js::round(days).clamp(1.0, 90.0) as i64,
        None => 30,
    }
}

/// One level of the hierarchy.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Level {
    /// The sites above it from the top, and the site itself.
    breadcrumb: Vec<Kind>,
    children: Vec<Child>,
    links: Vec<LinkView>,
    /// The devices at the site itself, which are below none of its children, and its monitors.
    own_device_stats: HealthCounts,
    own_monitor_stats: HealthCounts,
    device_scope: DeviceScope,
    children_truncated: bool,
    descendant_counts_truncated: bool,
}

/// How many devices of the project are at a site, and at none.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceScope {
    attached_device_count: u64,
    unattached_device_count: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Child {
    #[serde(flatten)]
    site: Kind,
    address: Option<String>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_monitor_status: Option<SiteStatus>,
    child_site_count: i64,
    device_count: i64,
    /// What its status is rolled up from.
    #[serde(flatten)]
    contents: Contents,
    unit_stats: UnitStats,
    uptime_percent: Option<Percent>,
    daily_uptime_percent: Option<Percent>,
    is_under_maintenance: bool,
}

#[derive(Serialize)]
#[serde(transparent)]
struct Percent(#[serde(serialize_with = "serialize_number")] f64);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SiteStatus {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    priority: i64,
    is_operational_state: bool,
}

impl SiteStatus {
    fn of(status: &MonitorStatus) -> Self {
        Self {
            id: status.id.clone(),
            name: status_name(status),
            color: status.color.clone(),
            priority: status.priority,
            is_operational_state: status.is_operational_state,
        }
    }
}

/// `POST /network-site/children`.
pub(super) async fn network_site_children(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let site = asked_site(&asked)?;
    assert_can_read("NetworkSite", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Level::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let days = days_asked(asked.get("uptimeWindowInDays"));
    answer(level(&reads, site.as_deref(), days, now_of(&state)).await?)
}

async fn level(
    reads: &ProjectReads,
    site: Option<&str>,
    days: i64,
    now: DateTime<Utc>,
) -> Result<Level, DomainError> {
    let breadcrumb = match site {
        Some(site) => breadcrumb_of(reads, site).await?,
        None => Vec::new(),
    };
    let columns = [
        "name",
        "address",
        "latitude",
        "longitude",
        "currentMonitorStatusId",
        "materializedPath",
    ];
    let children = sites_of_level(reads, site, &columns).await?;
    let columns = ["parentSiteId", "materializedPath", "currentMonitorStatusId"];
    let below = sites_below(reads, site, &columns).await?;
    let statuses = reads.statuses().await?;

    let of_level: HashSet<&str> = children.iter().map(|child| child.id.as_str()).collect();
    let mut links = read_links(reads).await?;
    links.retain(|link| {
        of_level.contains(link.from.as_str()) && of_level.contains(link.to.as_str())
    });

    let rollups = Rollups::of(&children, &below, &statuses);
    let at_sites = AtSites::read(reads, site, &below, &statuses).await?;
    let own = site
        .map(|site| at_sites.of_itself(site))
        .unwrap_or_default();
    let contents = at_sites.of_each(&children);
    let uptime = Uptime::read(reads, &children, days, now, &statuses).await?;
    let attached = json!({ "isArchived": false, "siteId": { "_type": "NotNull" } });
    let unattached = json!({ "isArchived": false, "siteId": { "_type": "IsNull" } });
    Ok(Level {
        links: views_of_links(reads, links, &statuses).await?,
        own_device_stats: own.device_stats,
        own_monitor_stats: own.monitor_stats,
        // Of the project, whatever the level: a page falls back to the map of the devices when
        // none is at a site, and not because this site has none.
        device_scope: DeviceScope {
            attached_device_count: reads.count("NetworkDevice", attached).await?,
            unattached_device_count: reads.count("NetworkDevice", unattached).await?,
        },
        children_truncated: children.len() >= LIMIT_PER_PROJECT as usize,
        descendant_counts_truncated: below.len() >= LIMIT_PER_PROJECT as usize,
        children: children
            .iter()
            .map(|child| {
                let contents = contents.get(child.id.as_str()).copied();
                view_of_child(
                    child,
                    contents.unwrap_or_default(),
                    &rollups,
                    &uptime,
                    &statuses,
                )
            })
            .collect(),
        breadcrumb,
    })
}

fn view_of_child(
    child: &Site,
    contents: Contents,
    rollups: &Rollups<'_>,
    uptime: &Uptime,
    statuses: &Statuses,
) -> Child {
    let rollup = rollups.of_child(&child.id).cloned().unwrap_or_default();
    let status = child.status.as_ref().and_then(|id| statuses.get(id));
    let planned = uptime.planned_on(child);
    Child {
        site: child.kind(),
        address: child.address.clone(),
        latitude: child.latitude,
        longitude: child.longitude,
        current_monitor_status: status.map(SiteStatus::of),
        child_site_count: rollup.child_sites,
        device_count: contents.device_stats.total,
        contents,
        unit_stats: rollup.units,
        uptime_percent: uptime.percent_of(child, &planned, uptime.from),
        // A bad day in a good month is hidden in the month's number.
        daily_uptime_percent: uptime.percent_of(child, &planned, uptime.to - DAY_IN_MS),
        is_under_maintenance: is_planned_at(&planned, uptime.to),
    }
}

/// The sites above a site, those that are left of them, and the site.
async fn breadcrumb_of(reads: &ProjectReads, site: &str) -> Result<Vec<Kind>, DomainError> {
    let site = site_asked_for(reads, site, &["name", "materializedPath"]).await?;
    let above: BTreeSet<&str> = site.above().collect();
    let mut found: HashMap<String, Site> = HashMap::new();
    if !above.is_empty() {
        let query = json!({ "_id": any_of(above) });
        let rows = Rows::of(query, site_columns(&["name"]));
        let sites = read_sites(reads, rows).await?;
        found.extend(sites.into_iter().map(|site| (site.id.clone(), site)));
    }
    let mut breadcrumb: Vec<Kind> = site
        .above()
        .filter_map(|id| found.remove(id))
        .map(|site| site.kind())
        .collect();
    breadcrumb.push(site.kind());
    Ok(breadcrumb)
}

const DAY_IN_MS: i64 = 86_400_000;

/// When the sites of a level were down, and when work was planned on them.
struct Uptime {
    from: i64,
    to: i64,
    /// By site, for those with a history: when they were not operational.
    down: HashMap<String, Vec<Stretch>>,
    planned: Vec<PlannedWork>,
}

impl Uptime {
    async fn read(
        reads: &ProjectReads,
        sites: &[Site],
        days: i64,
        now: DateTime<Utc>,
        statuses: &Statuses,
    ) -> Result<Self, DomainError> {
        let since = now - Duration::days(days);
        let mut uptime = Self {
            from: since.timestamp_millis(),
            to: now.timestamp_millis(),
            down: HashMap::new(),
            planned: Vec::new(),
        };
        if sites.is_empty() {
            return Ok(uptime);
        }
        let mut query = time_from_to(since, now);
        query["siteId"] = any_of(sites.iter().map(|site| site.id.clone()));
        let select = json!({
            "_id": true,
            "siteId": true,
            "monitorStatusId": true,
            "startsAt": true,
            "endsAt": true,
        });
        let history = Rows {
            sort: json!({ "startsAt": "ASC" }),
            ..Rows::of(query, select)
        };
        for row in reads.rows("NetworkSiteStatusTimeline", history).await? {
            let status = id_in(&row, "monitorStatusId").and_then(|id| statuses.get(&id));
            let (Some(site), Some(status), Some(stretch)) =
                (id_in(&row, "siteId"), status, stretch_of(&row))
            else {
                continue;
            };
            let down = uptime.down.entry(site).or_default();
            if !status.is_operational_state {
                down.push(stretch);
            }
        }
        uptime.planned = planned_work(reads, since, now).await?;
        Ok(uptime)
    }

    fn planned_on(&self, site: &Site) -> Vec<Stretch> {
        planned_on(&self.planned, site)
    }

    /// Its uptime since `from`; nothing for a site without a history.
    fn percent_of(&self, site: &Site, planned: &[Stretch], from: i64) -> Option<Percent> {
        uptime_percent(self.down.get(&site.id)?, planned, from, self.to).map(Percent)
    }
}

/// What began before `to` and had not ended at `from`.
fn time_from_to(from: DateTime<Utc>, to: DateTime<Utc>) -> Value {
    let at = |date: DateTime<Utc>| date.to_rfc3339_opts(SecondsFormat::Millis, true);
    json!({
        "startsAt": { "_type": "LessThanOrEqual", "value": at(to) },
        "endsAt": { "_type": "GreaterThanOrNull", "value": at(from) },
    })
}

fn stretch_of(row: &PgRow) -> Option<Stretch> {
    let end = read_date(row.get("endsAt"));
    Some(Stretch {
        start: read_date(row.get("startsAt"))?.timestamp_millis(),
        end: end.map(|end| end.timestamp_millis()),
    })
}

/// A maintenance event: when it is, and the sites it names.
struct PlannedWork {
    when: Stretch,
    sites: Vec<String>,
}

/// The project's maintenance events between two moments. As the server reads them: a site's
/// uptime is not to differ with who looks at it, and nothing but the times leaves here.
async fn planned_work(
    reads: &ProjectReads,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<PlannedWork>, DomainError> {
    let select = json!({
        "_id": true,
        "startsAt": true,
        "endsAt": true,
        "networkSites": { "_id": true },
    });
    let events = reads
        .of_server()
        .rows(
            "ScheduledMaintenance",
            Rows::of(time_from_to(from, to), select),
        )
        .await?;
    Ok(events
        .iter()
        .filter_map(|event| {
            let when = stretch_of(event)?;
            let sites = ids_in(event, "networkSites");
            Some(PlannedWork { when, sites })
        })
        .collect())
}

/// When work is planned on a site: on it, or on a site above it.
fn planned_on(work: &[PlannedWork], site: &Site) -> Vec<Stretch> {
    let covering: HashSet<&str> = site.above().chain([site.id.as_str()]).collect();
    work.iter()
        .filter(|work| work.sites.iter().any(|id| covering.contains(id.as_str())))
        .map(|work| work.when)
        .collect()
}

/// The map of a level.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SiteMap {
    mode: &'static str,
    site_id: Option<String>,
    sites: Vec<Marker>,
    links: Vec<LinkView>,
    /// The sites of the level that nothing says a place of.
    unplaced_sites: Vec<Kind>,
    is_truncated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    #[serde(flatten)]
    site: Kind,
    #[serde(serialize_with = "serialize_number")]
    latitude: f64,
    #[serde(serialize_with = "serialize_number")]
    longitude: f64,
    status_priority: i64,
    /// Whether all it stands for that has a status is operational; nothing while none has one.
    is_operational: Option<bool>,
    /// Whether any of it is offline: what is neither operational nor offline is degraded.
    is_offline: bool,
    parent_breadcrumb: String,
    is_container: bool,
    /// It has no place of its own, and is shown in the middle of what is below it.
    is_derived_location: bool,
    located_descendant_count: i64,
    unlocated_descendant_count: i64,
    #[serde(flatten)]
    units: UnitStats,
    /// What its status is rolled up from.
    #[serde(flatten)]
    contents: Contents,
    child_site_count: i64,
}

/// `POST /network-site/map`: one marker for each site of a level, or, asked for `all`, one for
/// each site below it that has a place.
pub(super) async fn network_site_map(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let site_id = asked_site(&asked)?;
    let is_of_all = asked.get("mode").and_then(Value::as_str) == Some("all");
    assert_can_read("NetworkSite", &props)?;
    let mut map = SiteMap {
        mode: if is_of_all { "all" } else { "grouped" },
        site_id,
        sites: Vec::new(),
        links: Vec::new(),
        unplaced_sites: Vec::new(),
        is_truncated: false,
    };
    if let Some(pool) = state.store.pg_pool() {
        let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
        draw_map(&reads, &mut map, is_of_all).await?;
    }
    answer(map)
}

async fn draw_map(
    reads: &ProjectReads,
    map: &mut SiteMap,
    is_of_all: bool,
) -> Result<(), DomainError> {
    let site = map.site_id.as_deref();
    if let Some(site) = site {
        site_asked_for(reads, site, &[]).await?;
    }
    let of_level = ["name", "latitude", "longitude", "currentMonitorStatusId"];
    let children = sites_of_level(reads, site, &of_level).await?;
    let of_below = [
        "name",
        "parentSiteId",
        "materializedPath",
        "latitude",
        "longitude",
        "currentMonitorStatusId",
    ];
    let mut below = sites_below(reads, site, &of_below).await?;
    map.is_truncated = children.len().max(below.len()) >= LIMIT_PER_PROJECT as usize;
    below.retain(|other| Some(other.id.as_str()) != site);
    let statuses = reads.statuses().await?;
    let at_sites = AtSites::read(reads, site, &below, &statuses).await?;
    if is_of_all {
        let names: HashMap<String, String> = below
            .iter()
            .filter_map(|site| Some((site.id.clone(), site.name.clone()?)))
            .collect();
        let contents = at_sites.of_each(&below);
        map.sites = below
            .iter()
            .filter_map(|site| {
                let contents = contents.get(site.id.as_str()).copied();
                marker_of_one(site, contents.unwrap_or_default(), &names, &statuses)
            })
            .collect();
    } else {
        let rollups = Rollups::of(&children, &below, &statuses);
        let contents = at_sites.of_each(&children);
        for child in &children {
            let contents = contents.get(child.id.as_str()).copied();
            match marker_of_level(child, contents.unwrap_or_default(), &rollups) {
                Some(marker) => map.sites.push(marker),
                None => map.unplaced_sites.push(child.kind()),
            }
        }
    }
    // A line needs two markers, and one from a site to itself is a dot.
    let drawn: HashSet<&str> = map.sites.iter().map(|site| site.site.id.as_str()).collect();
    let mut links = read_links(reads).await?;
    links.retain(|link| {
        link.from != link.to
            && drawn.contains(link.from.as_str())
            && drawn.contains(link.to.as_str())
    });
    map.links = views_of_links(reads, links, &statuses).await?;
    Ok(())
}

/// A site by itself.
fn marker_of_one(
    site: &Site,
    contents: Contents,
    names: &HashMap<String, String>,
    statuses: &Statuses,
) -> Option<Marker> {
    let place = site.place()?;
    let status = site.status.as_ref().and_then(|id| statuses.get(id));
    let health = status.map(|status| status.health());
    let mut units = UnitStats::default();
    if site.is_unit_level {
        units.add(health);
    }
    Some(Marker {
        site: site.kind(),
        latitude: place.latitude,
        longitude: place.longitude,
        status_priority: status.map_or(0, |status| status.priority),
        is_operational: is_operational(health),
        is_offline: health == Some(StatusHealth::Offline),
        parent_breadcrumb: site.path_text(names),
        is_container: false,
        is_derived_location: false,
        located_descendant_count: 1,
        unlocated_descendant_count: 0,
        units,
        contents,
        child_site_count: 0,
    })
}

fn is_operational(health: Option<StatusHealth>) -> Option<bool> {
    health.map(|health| health == StatusHealth::Operational)
}

/// A site of the level with what is below it.
fn marker_of_level(site: &Site, contents: Contents, rollups: &Rollups<'_>) -> Option<Marker> {
    let rollup = rollups.of_child(&site.id)?;
    let (place, is_derived_location) = rollup.place()?;
    Some(Marker {
        site: site.kind(),
        latitude: place.latitude,
        longitude: place.longitude,
        status_priority: rollup.worst_priority,
        is_operational: is_operational(rollup.worst_health),
        is_offline: rollup.worst_health == Some(StatusHealth::Offline),
        // The page names the sites above the level already.
        parent_breadcrumb: String::new(),
        is_container: !site.is_unit_level,
        is_derived_location,
        located_descendant_count: rollup.located,
        unlocated_descendant_count: rollup.unlocated,
        units: rollup.units,
        contents,
        child_site_count: rollup.child_sites,
    })
}

/// The sites a search found.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    results: Vec<Hit>,
    /// There are more than these.
    is_truncated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Hit {
    #[serde(flatten)]
    site: Kind,
    /// The names of the sites above it, which tell two sites of one name apart.
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_monitor_status: Option<MonitorStatus>,
}

/// The words a site's name has to hold, every one of them, in any order (`splitSearchWords`): of
/// more than eight the longest, which narrow a search the most.
fn words_asked(asked: Option<&Value>) -> Vec<String> {
    let text = js::trim(asked.and_then(Value::as_str).unwrap_or_default());
    let text = js::slice(text, MAX_SEARCH_TEXT_LENGTH).to_lowercase();
    let mut seen = HashSet::new();
    let mut words: Vec<&str> = text
        .split(js::is_space)
        .filter(|word| !word.is_empty() && seen.insert(*word))
        .collect();
    if words.len() > MAX_SEARCH_WORDS {
        let mut longest = words.clone();
        longest.sort_by_key(|word| Reverse(js::length(word)));
        longest.truncate(MAX_SEARCH_WORDS);
        words.retain(|word| longest.contains(word));
    }
    words.into_iter().map(str::to_string).collect()
}

/// `POST /network-site/search`: the sites of the project whose names hold every word searched
/// for, wherever they are.
pub(super) async fn network_site_search(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
    let words = words_asked(asked.get("searchText"));
    let Some(pool) = state.store.pg_pool().filter(|_| !words.is_empty()) else {
        return answer(Found::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    answer(search(&reads, words).await?)
}

async fn search(reads: &ProjectReads, words: Vec<String>) -> Result<Found, DomainError> {
    // None of the words is missing: a filter names a column once.
    let missing: Vec<Value> = words
        .into_iter()
        .map(|word| json!({ "name": { "_type": "NotContains", "value": word } }))
        .collect();
    let query = json!({
        "filterGroups": { "_type": "FilterGroups", "match": "NoneOf", "groups": missing },
    });
    let named_so = Rows {
        sort: json!({ "name": "ASC" }),
        limit: SEARCH_RESULT_LIMIT,
        ..Rows::of(
            query,
            site_columns(&["name", "materializedPath", "currentMonitorStatusId"]),
        )
    };
    let hits = read_sites(reads, named_so).await?;
    let mut names: HashMap<String, String> = hits
        .iter()
        .filter_map(|site| Some((site.id.clone(), site.name.clone()?)))
        .collect();
    let above: BTreeSet<&str> = hits
        .iter()
        .flat_map(Site::above)
        .filter(|id| !names.contains_key(*id))
        .collect();
    if !above.is_empty() {
        let rows = Rows::of(
            json!({ "_id": any_of(above) }),
            json!({ "_id": true, "name": true }),
        );
        for row in reads.rows("NetworkSite", rows).await? {
            if let (Some(id), Some(name)) = (id_in(&row, "_id"), text_in(&row, "name")) {
                names.insert(id, name);
            }
        }
    }
    let statuses = if hits.iter().any(|site| site.status.is_some()) {
        reads.statuses().await?
    } else {
        Statuses::new()
    };
    Ok(Found {
        is_truncated: hits.len() >= SEARCH_RESULT_LIMIT as usize,
        results: hits
            .iter()
            .map(|site| {
                let status = site.status.as_ref().and_then(|id| statuses.get(id));
                Hit {
                    site: site.kind(),
                    path: site.path_text(&names),
                    current_monitor_status: status.map(|status| MonitorStatus {
                        name: status_name(status),
                        ..status.clone()
                    }),
                }
            })
            .collect(),
    })
}

/// `POST /network-site/maintenance-windows`: when work is planned on one site. Whoever may read
/// the site is told the times, and nothing else of the events.
pub(super) async fn network_site_maintenance_windows(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let site = asked_site(&asked)?
        .ok_or_else(|| DomainError::BadData("siteId is required".to_string()))?;
    assert_can_read("NetworkSite", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(Json(json!({ "windows": [] })));
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let site = site_asked_for(&reads, &site, &["materializedPath"]).await?;
    let now = now_of(&state);
    let since = now - Duration::days(days_asked(asked.get("windowInDays")));
    let planned = planned_on(&planned_work(&reads, since, now).await?, &site);
    let at = |ms: i64| {
        DateTime::from_timestamp_millis(ms)
            .map(|date| date.to_rfc3339_opts(SecondsFormat::Millis, true))
    };
    let windows: Vec<Value> = planned
        .iter()
        .map(|window| json!({ "startsAt": at(window.start), "endsAt": window.end.and_then(at) }))
        .collect();
    Ok(Json(json!({ "windows": windows })))
}
