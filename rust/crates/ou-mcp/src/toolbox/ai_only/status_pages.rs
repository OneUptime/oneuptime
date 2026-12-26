//! Status pages: what is on one, where it is and who is told of an update; and what was announced
//! on them (`Common/Server/Utils/AI/Toolbox/StatusPageTools.ts`).

use std::collections::HashMap;

use chrono::Duration;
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

/// How a page names a resource, with the monitor or the monitor group behind it when that goes by
/// another name; none for one that has no name.
fn name_of(resource: &PgRow) -> Option<String> {
    let monitor = related(resource, "monitor", "name");
    let kind = match monitor {
        Some(_) => "monitor",
        None => "monitor group",
    };
    let behind = monitor.or_else(|| related(resource, "monitorGroup", "name"));
    let shown = text(resource, "displayName").or_else(|| behind.clone())?;
    Some(match behind {
        Some(behind) if behind != shown => format!("{shown} ({kind}: {behind})"),
        _ => shown,
    })
}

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
        (false, true) => Some("not monitored"),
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

/// What a page shows: the first of its resources in their order, and how many there are. One
/// whose monitor is archived is left off the page.
struct Shown {
    names: Vec<String>,
    count: u64,
}

async fn shown_on(read: Reader<'_>, id: &str) -> Result<Shown, ToolError> {
    let of_page = json!({ "statusPageId": id, "projectId": read.project_id() });
    let resources = read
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
    let behind = MonitorsBehind::of(read, &resources).await?;
    let mut names = Vec::with_capacity(resources.len());
    let mut archived = 0;
    for resource in &resources {
        let monitors = behind.behind(resource);
        if text(resource, "monitorId").is_some()
            && monitors.iter().any(|monitor| is_set(monitor, "isArchived"))
        {
            archived += 1;
            continue;
        }
        names.extend(name_of(resource).map(|name| match unmonitored(&monitors) {
            Some(state) => format!("{name} - {state}"),
            None => name,
        }));
    }
    let count = match resources.len() < MAX_RESOURCES as usize {
        true => resources.len() as u64 - archived,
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
    Ok(Shown { names, count })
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
            format!("Status page {id}"),
            target,
        ));
    };
    // Who is sent an update: whoever confirmed, and has not left since.
    let reached = json!({
        "statusPageId": id, "projectId": read.project_id(), "isUnsubscribed": false,
        "isSubscriptionConfirmed": true,
    });
    let (shown, subscribers, addresses) = futures::join!(
        shown_on(read, id),
        read.count("StatusPageSubscriber", object(reached)),
        addresses_of(read, &ids),
    );
    let mut hidden = Vec::new();
    let shown = part(shown.map(Some), "what is on the page", &mut hidden)?;
    let subscribers = part(subscribers.map(Some), "subscribers", &mut hidden)?;
    let address = addresses?.into_iter().next();
    let is_archived = is_set(page, "isArchived");
    let count = shown.as_ref().map(|shown| shown.count);
    let names = shown.map(|shown| shown.names).unwrap_or_default();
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
    Ok(ToolOutput::of(
        result,
        format!("Status page \"{name}\""),
        target,
    ))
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
    Ok(ToolOutput::of(
        result,
        format!("Status pages ({total} total)"),
        CitationTarget::page("StatusPages"),
    ))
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
    Ok(ToolOutput::of(
        result,
        format!("Status page announcements, last {days}d ({total} total)"),
        target,
    ))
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
            assert_eq!(name_of(&object(resource)).as_deref(), wanted);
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
