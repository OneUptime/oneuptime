//! Status pages: what is on one, where it is and who is told of an update; and what was announced
//! on them (`Common/Server/Utils/AI/Toolbox/StatusPageTools.ts`).

use std::collections::HashMap;

use chrono::Duration;
use ou_ai::read_widgets::{Column, ReadCard, ReadWidget, Shown};
use ou_ai::setup_actions::words::{list, term, text as said, Sentence};
use ou_db_pg::PgRow;
use serde_json::{json, Map, Value};

use super::super::args::Args;
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::monitors::{is_not_checked_yet, is_off};
use super::super::read::{
    any_of, between, ids_of, is_set, moment_text, object, part, related, related_names,
    saying_what_is_hidden, text, value_of, Page, Reader,
};
use super::super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::super::shown::{cells_with, field, figure, joined, named};
use super::super::ToolOutput;

const ARCHIVED_NOTE: &str = "This status page is archived: its public page is not served and its subscribers are sent nothing, so an update reaches no one through it. Unarchive it to publish it again.";

/// The most resources of a page an answer names.
const MAX_RESOURCES: u32 = 50;

/// The most monitors, domains or members of groups one answer is worked out from.
const MAX_BEHIND: u32 = 10_000;

/// Where an installation serves its status pages: what a page's address is worked out from.
#[derive(Debug, Clone)]
pub struct StatusPageAddresses {
    /// The installation's own address, without a slash at its end.
    installation: String,
    /// Whether the server orders the certificates of custom domains itself.
    orders_certificates: bool,
}

impl StatusPageAddresses {
    /// The addresses of the installation at `installation`, such as
    /// `https://oneuptime.example.com`. A server that `orders_certificates` for custom domains
    /// names a page by its domain only once the domain has one.
    pub fn new(installation: &str, orders_certificates: bool) -> Self {
        Self {
            installation: installation.trim_end_matches('/').to_owned(),
            orders_certificates,
        }
    }

    /// The address visitors reach the page `id` at (`StatusPageService.getStatusPageURL`): one of
    /// its own `domains` that is served, over HTTPS when it has a certificate, or the
    /// installation's.
    fn address_of(&self, id: &str, domains: &[&PgRow]) -> String {
        let has_certificate = |domain: &PgRow| {
            is_set(domain, "isSslProvisioned") || is_set(domain, "isCustomCertificate")
        };
        let first = |is_served: &dyn Fn(&PgRow) -> bool| {
            domains.iter().copied().find(|domain| is_served(domain))
        };
        let own = first(&|domain| is_set(domain, "isSslProvisioned"))
            .or_else(|| {
                first(&|domain| has_certificate(domain) && is_set(domain, "isCnameVerified"))
            })
            .or_else(|| match self.orders_certificates {
                true => None,
                false => first(&|domain| is_set(domain, "isCnameVerified")),
            });
        match own.and_then(|domain| Some((domain, text(domain, "fullDomain")?))) {
            Some((domain, name))
                if has_certificate(domain) || self.installation.starts_with("https://") =>
            {
                format!("https://{name}")
            }
            Some((_, name)) => format!("http://{name}"),
            None => format!("{}/status-page/{id}", self.installation),
        }
    }
}

/// The address of each of the status pages `ids`, in their order; none on a server that does not
/// know its own.
async fn addresses_of(read: Reader<'_>, ids: &[String]) -> Result<Vec<String>, ToolError> {
    let Some(addresses) = read.status_pages.filter(|_| !ids.is_empty()) else {
        return Ok(Vec::new());
    };
    let domains = read
        .records_as_oneuptime(
            "StatusPageDomain",
            json!({ "statusPageId": any_of(ids) }),
            json!({
                "statusPageId": true, "fullDomain": true, "isSslProvisioned": true,
                "isCustomCertificate": true, "isCnameVerified": true,
            }),
            json!({ "createdAt": "ASC" }),
            Page::first(MAX_BEHIND),
        )
        .await?;
    Ok(ids
        .iter()
        .map(|id| {
            let own: Vec<&PgRow> = domains
                .iter()
                .filter(|domain| text(domain, "statusPageId").as_ref() == Some(id))
                .collect();
            addresses.address_of(id, &own)
        })
        .collect())
}

/// Who may open a page.
fn visibility(page: &PgRow) -> &'static str {
    match value_of(page, "isPublicStatusPage") == Value::Bool(false) {
        true => "Private",
        false => "Public",
    }
}

/// What stands behind a resource of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behind {
    Monitor,
    MonitorGroup,
}

/// A resource as its page names it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Resource {
    name: String,
    /// The monitor or the monitor group behind it, when that goes by another name.
    behind: Option<(Behind, String)>,
    /// What the page draws it as while no check stands behind its status.
    state: Option<&'static str>,
}

impl Resource {
    /// `resource`, which `monitors` are behind; none for one that has no name.
    fn of(resource: &PgRow, monitors: &[&PgRow]) -> Option<Self> {
        let monitor = related(resource, "monitor", "name").map(|name| (Behind::Monitor, name));
        let group = || related(resource, "monitorGroup", "name");
        let behind = monitor.or_else(|| group().map(|name| (Behind::MonitorGroup, name)));
        let name = text(resource, "displayName")
            .or_else(|| behind.as_ref().map(|(_, name)| name.clone()))?;
        Some(Self {
            behind: behind.filter(|(_, behind)| *behind != name),
            state: unmonitored(monitors),
            name,
        })
    }

    /// As the model is told of it.
    fn in_text(&self) -> String {
        let named = match &self.behind {
            Some((Behind::Monitor, monitor)) => format!("{} (monitor: {monitor})", self.name),
            Some((Behind::MonitorGroup, group)) => {
                format!("{} (monitor group: {group})", self.name)
            }
            None => self.name.clone(),
        };
        match self.state {
            Some(state) => format!("{named} - {state}"),
            None => named,
        }
    }

    /// As the page's card lists it (`statusPageResource`).
    fn in_words(&self) -> Sentence {
        let name = ("name", said(self.name.as_str()));
        let named = match &self.behind {
            Some((Behind::Monitor, monitor)) => Sentence::of(
                "{{name}} (monitor: {{monitor}})",
                vec![name, ("monitor", said(monitor.as_str()))],
            ),
            Some((Behind::MonitorGroup, group)) => Sentence::of(
                "{{name}} (monitor group: {{group}})",
                vec![name, ("group", said(group.as_str()))],
            ),
            None => Sentence::of("{{name}}", vec![name]),
        };
        match self.state {
            Some(NOT_MONITORED) => Sentence::of(
                "{{resource}} - not monitored",
                vec![("resource", list(vec![named]))],
            ),
            _ => named,
        }
    }
}

/// What a page draws a resource as whose monitoring is turned off.
const NOT_MONITORED: &str = "not monitored";

/// What a page draws a resource as while none of the `monitors` behind it has a status any check
/// stands behind (`FrozenMonitorResources`): it stays on the page, and says nothing of what is up
/// now. An archived monitor counts for nothing.
fn unmonitored(monitors: &[&PgRow]) -> Option<&'static str> {
    let mut kept = monitors
        .iter()
        .copied()
        .filter(|monitor| !is_set(monitor, "isArchived"))
        .peekable();
    kept.peek()?;
    let (mut is_any_off, mut is_any_live) = (false, false);
    for monitor in kept {
        is_any_off |= is_off(monitor);
        is_any_live |= !is_off(monitor) && !is_not_checked_yet(monitor);
    }
    match (is_any_live, is_any_off) {
        (true, _) => None,
        (false, true) => Some(NOT_MONITORED),
        (false, false) => Some("not monitored yet"),
    }
}

/// The monitors behind a page's resources.
#[derive(Debug, Default)]
struct MonitorsBehind {
    /// The monitors of each monitor group, by its id.
    groups: HashMap<String, Vec<String>>,
    monitors: HashMap<String, PgRow>,
}

impl MonitorsBehind {
    /// Those of `resources`, read as OneUptime: the page draws a resource by its monitor whoever
    /// reads it.
    async fn of(read: Reader<'_>, resources: &[PgRow]) -> Result<Self, ToolError> {
        let ids = |key: &str| -> Vec<String> {
            resources
                .iter()
                .filter_map(|resource| text(resource, key))
                .collect()
        };
        let mut behind = Self::default();
        let (mut monitors, groups) = (ids("monitorId"), ids("monitorGroupId"));
        if !groups.is_empty() {
            let members = read
                .records_as_oneuptime(
                    "MonitorGroupResource",
                    json!({ "monitorGroupId": any_of(&groups) }),
                    json!({ "monitorGroupId": true, "monitorId": true }),
                    json!({}),
                    Page::first(MAX_BEHIND),
                )
                .await?;
            for member in &members {
                if let (Some(group), Some(monitor)) =
                    (text(member, "monitorGroupId"), text(member, "monitorId"))
                {
                    monitors.push(monitor.clone());
                    behind.groups.entry(group).or_default().push(monitor);
                }
            }
        }
        if !monitors.is_empty() {
            monitors.sort_unstable();
            monitors.dedup();
            let found = read
                .records_as_oneuptime(
                    "Monitor",
                    json!({ "_id": any_of(&monitors) }),
                    json!({
                        "_id": true, "isArchived": true, "disableActiveMonitoring": true,
                        "firstMeasuredAt": true, "monitorType": true,
                        "currentMonitorStatus": {
                            "isOperationalState": true, "isOfflineState": true,
                        },
                    }),
                    json!({}),
                    Page::first(MAX_BEHIND),
                )
                .await?;
            behind.monitors = found
                .into_iter()
                .filter_map(|monitor| Some((text(&monitor, "_id")?, monitor)))
                .collect();
        }
        Ok(behind)
    }

    /// The monitor behind `resource`, or those of its monitor group.
    fn behind(&self, resource: &PgRow) -> Vec<&PgRow> {
        match text(resource, "monitorId") {
            Some(id) => self.monitors.get(&id).into_iter().collect(),
            None => text(resource, "monitorGroupId")
                .and_then(|id| self.groups.get(&id))
                .into_iter()
                .flatten()
                .filter_map(|id| self.monitors.get(id))
                .collect(),
        }
    }
}

/// What is on a page: the first of its resources in their order, and how many there are. One
/// whose monitor is archived is left off the page.
struct OnPage {
    resources: Vec<Resource>,
    count: u64,
}

async fn on_page(read: Reader<'_>, id: &str) -> Result<OnPage, ToolError> {
    let of_page = json!({ "statusPageId": id, "projectId": read.project_id() });
    let placed = read
        .records(
            "StatusPageResource",
            of_page.clone(),
            json!({
                "_id": true, "displayName": true, "monitorId": true, "monitorGroupId": true,
                "monitor": { "name": true }, "monitorGroup": { "name": true },
            }),
            json!({ "order": "ASC" }),
            Page::first(MAX_RESOURCES),
        )
        .await?;
    let behind = MonitorsBehind::of(read, &placed).await?;
    let mut resources = Vec::with_capacity(placed.len());
    let mut archived = 0;
    for resource in &placed {
        let monitors = behind.behind(resource);
        if text(resource, "monitorId").is_some()
            && monitors.iter().any(|monitor| is_set(monitor, "isArchived"))
        {
            archived += 1;
            continue;
        }
        resources.extend(Resource::of(resource, &monitors));
    }
    let count = match placed.len() < MAX_RESOURCES as usize {
        true => placed.len() as u64 - archived,
        // More than were read: those left off the page are counted among all of them.
        false => {
            let all = read.count("StatusPageResource", object(of_page)).await?;
            let left_off = read
                .count_as_oneuptime(
                    "StatusPageResource",
                    json!({ "statusPageId": id, "monitor": { "isArchived": true } }),
                )
                .await?;
            all.saturating_sub(left_off)
        }
    };
    Ok(OnPage { resources, count })
}

/// What an answer calls who may open a page.
const VISIBILITIES: [(&str, &str); 2] = [("Public", "Public"), ("Private", "Private")];

/// A page's card (`getStatusPageCardWords`), of its `row`: who may open it and where it is, what
/// is on it and how many an update reaches, as far as whoever asks may read that.
fn card(name: &str, row: &Row, resources: &[Resource]) -> ReadCard {
    let mut facts: Vec<(Shown, Shown)> = Vec::new();
    let mut fact = |name: &'static str, value: Shown| {
        if value != Shown::Data(Value::Null) {
            facts.push((term(name).into(), value));
        }
    };
    fact("Visibility", named(field(row, "visibility"), &VISIBILITIES));
    if field(row, "archived") == json!(true) {
        fact("Archived", term("Yes - offline, sends nothing").into());
    }
    fact("Public URL", field(row, "publicUrl").into());
    if let Some(count) = field(row, "resourceCount").as_u64() {
        let items: Vec<Sentence> = resources.iter().map(Resource::in_words).collect();
        let shown: Shown = match items.is_empty() {
            true => figure(count).into(),
            false => Sentence::of(
                "{{count}}: {{items}}",
                vec![("count", figure(count)), ("items", list(items))],
            )
            .into(),
        };
        fact("Resources shown", shown);
    }
    if let Some(subscribers) = field(row, "activeSubscriberCount").as_u64() {
        fact("Active subscribers", figure(subscribers).into());
    }
    let description = field(row, "description");
    ReadCard {
        title: format!("Status page: {name}"),
        heading: name.to_owned(),
        kind: "Status page",
        line: match description.as_str().is_some_and(|text| !text.is_empty()) {
            true => vec![description.into()],
            false => Vec::new(),
        },
        facts,
        status_color: None,
    }
}

/// One page: what is on it, its address and how many people an update reaches.
async fn one_page(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let target = CitationTarget::page("StatusPageView").with("statusPageId", id);
    let page = read
        .records(
            "StatusPage",
            json!({ "_id": id }),
            json!({
                "_id": true, "name": true, "description": true, "pageTitle": true,
                "pageDescription": true, "isPublicStatusPage": true, "isArchived": true,
            }),
            json!({}),
            Page::first(1),
        )
        .await?;
    let ids = ids_of(&page);
    let Some(page) = page.first() else {
        let none: [Row; 0] = [];
        return Ok(ToolOutput::of(
            serialize_rows(&none, HIDE_ALL),
            Sentence::of("Status page {{id}}", vec![("id", said(id))]),
            target,
        ));
    };
    // Who is sent an update: whoever confirmed, and has not left since.
    let reached = json!({
        "statusPageId": id, "projectId": read.project_id(), "isUnsubscribed": false,
        "isSubscriptionConfirmed": true,
    });
    let (on_it, subscribers, addresses) = futures::join!(
        on_page(read, id),
        read.count("StatusPageSubscriber", object(reached)),
        addresses_of(read, &ids),
    );
    let mut hidden = Vec::new();
    let on_it = part(on_it.map(Some), "what is on the page", &mut hidden)?;
    let subscribers = part(subscribers.map(Some), "subscribers", &mut hidden)?;
    let address = addresses?.into_iter().next();
    let is_archived = is_set(page, "isArchived");
    let count = on_it.as_ref().map(|on_it| on_it.count);
    let resources = on_it.map(|on_it| on_it.resources).unwrap_or_default();
    let names: Vec<String> = resources.iter().map(Resource::in_text).collect();
    let rows: Vec<Row> = vec![vec![
        ("id", value_of(page, "_id")),
        ("name", value_of(page, "name")),
        ("description", value_of(page, "description")),
        ("pageTitle", value_of(page, "pageTitle")),
        ("pageDescription", value_of(page, "pageDescription")),
        ("visibility", json!(visibility(page))),
        ("publicUrl", json!(address)),
        ("resourcesShown", json!(names.join(", "))),
        ("resourceCount", json!(count)),
        ("activeSubscriberCount", json!(subscribers)),
        ("archived", json!(is_archived.then_some(true))),
    ]];
    let mut result = serialize_rows(&rows, HIDE_ALL);
    let more = count
        .filter(|count| *count > names.len() as u64)
        .map(|count| {
            format!(
                "resourcesShown names the first {} of the {count} resources on this page.",
                names.len()
            )
        });
    let notes = [is_archived.then_some(ARCHIVED_NOTE), more.as_deref()];
    let lines: Vec<&str> = notes
        .into_iter()
        .flatten()
        .chain([result.text.as_str()])
        .collect();
    result.text = saying_what_is_hidden(&hidden, lines.join("\n"));
    let name = text(page, "name").unwrap_or_else(|| id.to_owned());
    let shown = rows.first().map(|row| card(&name, row, &resources).into());
    let label = Sentence::of("Status page \"{{name}}\"", vec![("name", said(name))]);
    Ok(ToolOutput::of(result, label, target).showing(shown))
}

/// `query_status_pages`: the pages that are not archived, by name; or one of them, with what is
/// on it.
pub(super) async fn query_status_pages(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("statusPageId") {
        return one_page(read, id).await;
    }
    let page = Page::asked(&args, 10, 25);
    let query = json!({ "isArchived": false });
    let pages = read
        .records(
            "StatusPage",
            query.clone(),
            json!({ "_id": true, "name": true, "description": true, "isPublicStatusPage": true }),
            json!({ "name": "ASC" }),
            page,
        )
        .await?;
    let total = read.count("StatusPage", object(query)).await?;
    let addresses = addresses_of(read, &ids_of(&pages)).await?;
    let rows: Vec<Row> = pages
        .iter()
        .enumerate()
        .map(|(at, page)| {
            vec![
                ("id", value_of(page, "_id")),
                ("name", value_of(page, "name")),
                ("description", value_of(page, "description")),
                ("visibility", json!(visibility(page))),
                ("publicUrl", json!(addresses.get(at))),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    let count = vec![("count", figure(total))];
    let listed = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("name", "Name"),
            Column::text("description", "Description"),
            Column::text("visibility", "Visibility"),
            Column::text("publicUrl", "Public URL"),
        ];
        let cells = cells_with(&rows, &columns, |key, value| match key {
            "visibility" => named(value, &VISIBILITIES),
            _ => value.into(),
        });
        let title = Sentence::of("Status pages ({{count}})", count.clone());
        ReadWidget::table(&title, &columns, cells)
    });
    let label = Sentence::of("Status pages ({{count}} total)", count);
    Ok(ToolOutput::of(result, label, CitationTarget::page("StatusPages")).showing(listed))
}

/// `query_status_page_announcements`: what was announced in the last days, on every page or on
/// one of them, the latest first.
pub(super) async fn query_announcements(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let days = args.number("withinDays", 30, 1, 365);
    let page = Page::asked(&args, 10, 25);
    let end = args.now();
    let mut query = Map::from_iter([(
        "showAnnouncementAt".to_owned(),
        between(end - Duration::days(days), end),
    )]);
    let target = match args.string("statusPageId") {
        Some(id) => {
            query.insert("statusPages".to_owned(), json!(id));
            query.insert("projectId".to_owned(), json!(read.project_id()));
            CitationTarget::page("StatusPageView").with("statusPageId", id)
        }
        None => CitationTarget::page("StatusPages"),
    };
    let announcements = read
        .records(
            "StatusPageAnnouncement",
            Value::Object(query.clone()),
            json!({
                "_id": true, "title": true, "description": true, "showAnnouncementAt": true,
                "endAnnouncementAt": true, "statusPages": { "_id": true, "name": true },
            }),
            json!({ "showAnnouncementAt": "DESC" }),
            page,
        )
        .await?;
    let total = read.count("StatusPageAnnouncement", query).await?;
    let rows: Vec<Row> = announcements
        .iter()
        .map(|announcement| {
            vec![
                ("id", value_of(announcement, "_id")),
                ("title", value_of(announcement, "title")),
                ("description", value_of(announcement, "description")),
                (
                    "showAnnouncementAt",
                    moment_text(announcement, "showAnnouncementAt"),
                ),
                (
                    "endAnnouncementAt",
                    moment_text(announcement, "endAnnouncementAt"),
                ),
                (
                    "statusPages",
                    json!(related_names(announcement, "statusPages")),
                ),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    let days = ("days", figure(days));
    let listed = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("title", "Title"),
            Column::date("showAnnouncementAt", "Shown at"),
            Column::date("endAnnouncementAt", "Ends at"),
            Column::text("statusPages", "Status pages"),
        ];
        let cells = cells_with(&rows, &columns, |key, value| match key {
            "statusPages" => joined(value),
            _ => value.into(),
        });
        let title = Sentence::of(
            "Status page announcements ({{count}})",
            vec![("count", figure(rows.len()))],
        );
        ReadWidget::table(&title, &columns, cells).saying(&Sentence::of(
            "Shown in the last {{days}}d",
            vec![days.clone()],
        ))
    });
    let label = Sentence::of(
        "Status page announcements, last {{days}}d ({{count}} total)",
        vec![days, ("count", figure(total))],
    );
    Ok(ToolOutput::of(result, label, target).showing(listed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain(name: &str, flags: &[&str]) -> PgRow {
        let mut row = object(json!({ "fullDomain": name }));
        row.extend(flags.iter().map(|flag| ((*flag).to_owned(), json!(true))));
        row
    }

    #[test]
    fn a_page_is_named_by_its_own_domain_once_that_is_served() {
        let plain = domain("status.example.com", &["isCnameVerified"]);
        let uploaded = domain(
            "uploaded.example.com",
            &["isCustomCertificate", "isCnameVerified"],
        );
        let ordered = domain("ordered.example.com", &["isSslProvisioned"]);
        let unverified = domain("new.example.com", &["isCustomCertificate"]);
        let http = StatusPageAddresses::new("http://oneuptime.example.com/", false);
        let https = StatusPageAddresses::new("https://oneuptime.example.com", true);
        for (addresses, domains, wanted) in [
            (&http, vec![], "http://oneuptime.example.com/status-page/p1"),
            (&http, vec![&plain], "http://status.example.com"),
            (
                &http,
                vec![&plain, &uploaded],
                "https://uploaded.example.com",
            ),
            (
                &https,
                vec![&uploaded, &ordered],
                "https://ordered.example.com",
            ),
            // It waits for the certificate the server orders.
            (
                &https,
                vec![&plain, &unverified],
                "https://oneuptime.example.com/status-page/p1",
            ),
        ] {
            assert_eq!(addresses.address_of("p1", &domains), wanted);
        }
    }

    #[test]
    fn a_resource_is_named_as_visitors_read_it_and_by_what_is_behind_it() {
        for (resource, wanted) in [
            (
                json!({ "displayName": "Website", "monitor": { "name": "checkout" } }),
                Some("Website (monitor: checkout)"),
            ),
            (
                json!({ "displayName": "API", "monitor": null, "monitorGroup": { "name": "apis" } }),
                Some("API (monitor group: apis)"),
            ),
            (
                json!({ "monitor": { "name": "checkout" } }),
                Some("checkout"),
            ),
            (
                json!({ "displayName": "checkout", "monitor": { "name": "checkout" } }),
                Some("checkout"),
            ),
            (json!({ "displayName": "" }), None),
        ] {
            let named = Resource::of(&object(resource), &[]);
            let in_text = named.as_ref().map(Resource::in_text);
            assert_eq!(in_text.as_deref(), wanted);
            // Its card says the same in the reader's language.
            let in_words = named.map(|named| named.in_words().english());
            assert_eq!(in_words.as_deref(), wanted);
        }
    }

    #[test]
    fn a_resource_nothing_checks_says_so() {
        let monitor = |more: Value| {
            let mut row = object(json!({
                "monitorType": "Website", "firstMeasuredAt": "2026-01-01T00:00:00Z",
                "currentMonitorStatus": { "isOperationalState": true, "isOfflineState": false },
            }));
            row.extend(object(more));
            row
        };
        let live = monitor(json!({}));
        let off = monitor(json!({ "disableActiveMonitoring": true }));
        let new = monitor(json!({ "firstMeasuredAt": null }));
        let archived = monitor(json!({ "isArchived": true }));
        for (monitors, wanted) in [
            (vec![&live], None),
            (vec![&off], Some("not monitored")),
            (vec![&new], Some("not monitored yet")),
            (vec![&new, &off], Some("not monitored")),
            (vec![&new, &live], None),
            (vec![&archived, &off], Some("not monitored")),
            (vec![&archived], None),
            (vec![], None),
        ] {
            assert_eq!(unmonitored(&monitors), wanted, "{monitors:?}");
        }
    }
}
