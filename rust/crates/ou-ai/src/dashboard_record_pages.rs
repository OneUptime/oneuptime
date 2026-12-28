//! One record's own pages in the Dashboard, the products a page needs on, and the page Ask AI is
//! open on in the menus' words (Node's `DashboardRecordPageFinder`,
//! `DashboardPageProductCatalog` and `PageContextPage`).
//!
//! The catalogs are the ones the Dashboard's Search is made from, so a page has the name its
//! menu gives it. No word a client sent reaches a prompt from here: a route neither catalog
//! holds has no name.

use std::collections::HashMap;
use std::sync::OnceLock;

use ou_db_pg::server_products::{OffProduct, ProductKey, ServerProductsOff};
use serde::Deserialize;

use crate::ask_ai::page_context::PageContext;
use crate::docs_tool_reads::{
    dashboard_pages, page_score, tokenize_page_name, DashboardPage, DashboardPageKind,
};

/// A page of one record, as the record's menu has it (`AskAiRecordPage`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RecordPage {
    /// Its English title, as the menu names it: "Custom Domains".
    pub title: String,
    /// The section of the menu it is in: "Branding".
    pub section: String,
    /// What people call it besides.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Its route, waiting for the record's id: `/dashboard/:projectId/status-pages/:id/domains`.
    pub path: String,
    /// The products it needs on, by their keys.
    #[serde(default)]
    pub products: Vec<String>,
}

/// One kind of record, with its pages (`AskAiRecordKindPages`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordKindPages {
    /// The kind, as `find_dashboard_page` takes it: `status-pages`.
    pub kind: String,
    /// What one such record is called: "Status Page".
    pub record_name: String,
    /// Its pages, in the order of its menu.
    pub pages: Vec<RecordPage>,
}

impl RecordKindPages {
    /// Where `page` is, as the menus say it - "Status Page > Branding > Custom Domains" -
    /// leaving out a section that only repeats the title.
    pub fn menu_path<'a>(&'a self, page: &'a RecordPage) -> Vec<&'a str> {
        if page.section == page.title {
            vec![&self.record_name, &page.title]
        } else {
            vec![&self.record_name, &page.section, &page.title]
        }
    }

    /// The pages of such a record that fit `query` best, best first; with `place`, only those in
    /// that section of its menu. An empty query is the record's first page, its overview.
    pub fn find(&self, query: &str, place: Option<&str>, limit: usize) -> Vec<&RecordPage> {
        let place = place.map(tokenize_page_name);
        let pages = self.pages.iter().filter(|page| {
            place
                .as_ref()
                .is_none_or(|place| tokenize_page_name(&page.section) == *place)
        });
        let query = tokenize_page_name(query);
        if query.is_empty() {
            return pages.take(1).collect();
        }
        // The kind's own name is where every page of it is: "status page sso".
        let record = tokenize_page_name(&self.record_name);
        let mut scored: Vec<(f64, &RecordPage)> = pages
            .enumerate()
            .filter_map(|(position, page)| {
                let mut place = tokenize_page_name(&page.section);
                place.extend(record.iter().cloned());
                let score = page_score(
                    &query,
                    &tokenize_page_name(&page.title),
                    &tokenize_page_name(&page.keywords.join(" ")),
                    &place,
                )?;
                Some((score - (position as f64) / 1_000_000.0, page))
            })
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored
            .into_iter()
            .take(limit.max(1))
            .map(|(_, page)| page)
            .collect()
    }
}

/// Every kind of record whose own pages can be opened, with them.
pub fn record_kinds() -> &'static [RecordKindPages] {
    static KINDS: OnceLock<Vec<RecordKindPages>> = OnceLock::new();
    KINDS.get_or_init(|| {
        serde_json::from_str(include_str!("../data/dashboard_record_pages.json"))
            .unwrap_or_default()
    })
}

/// The kind `find_dashboard_page` was given as `recordType`, or none it knows.
pub fn record_kind(kind: &str) -> Option<&'static RecordKindPages> {
    record_kinds()
        .iter()
        .find(|candidate| candidate.kind == kind)
}

/// The kind of record whose own pages the record of a page Ask AI is open on has
/// (`RECORD_KIND_OF_PAGE_CONTEXT`), or none for a page about something without such pages.
pub fn record_kind_of_page(page_type: &str) -> Option<&'static str> {
    Some(match page_type {
        "Incident" => "incidents",
        "Alert" => "alerts",
        "Monitor" => "monitors",
        "ScheduledMaintenanceEvent" => "scheduled-maintenance",
        "TelemetryService" => "services",
        "Workflow" => "workflows",
        "StatusPage" => "status-pages",
        "OnCallPolicy" => "on-call-policies",
        "OnCallSchedule" => "on-call-schedules",
        "Team" => "teams",
        "Dashboard" => "dashboards",
        "Runbook" => "runbooks",
        "Slo" => "slos",
        "IncomingCallPolicy" => "incoming-call-policies",
        "Form" => "forms",
        _ => return None,
    })
}

/// The page Ask AI is open on, in the menus' words (`PageContextPage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPage {
    /// Its name: "API Keys".
    pub title: String,
    /// Where it is and its name: "Project Settings > Advanced > API Keys".
    pub menu_path: String,
}

/// The route of a page's address: its path without a query string or an anchor.
fn route_of(path: &str) -> &str {
    path.split(['?', '#']).next().unwrap_or_default()
}

/// The page `context` says is on screen, named from the catalogs, or none when it says none or
/// one they do not hold.
pub fn open_page(context: &PageContext) -> Option<OpenPage> {
    let route = context
        .page
        .as_deref()
        .map(route_of)
        .filter(|r| !r.is_empty())?;
    let of_a_record = record_kinds().iter().find_map(|kind| {
        let page = kind
            .pages
            .iter()
            .find(|page| route_of(&page.path) == route)?;
        Some(OpenPage {
            title: page.title.clone(),
            menu_path: kind.menu_path(page).join(" > "),
        })
    });
    of_a_record.or_else(|| {
        let page = project_page(route, context.kind == "CreateForm")?;
        let mut menu_path = page.where_path.clone();
        menu_path.push(page.title.clone());
        Some(OpenPage {
            title: page.title.clone(),
            menu_path: menu_path.join(" > "),
        })
    })
}

/// The page of the project at `route`. Of those that share an address it is the page itself,
/// then a form on it, then a setting on it; on a create form the form comes first: a list's
/// Create Status Page opens on the list's own address.
fn project_page(route: &str, is_create_form: bool) -> Option<&'static DashboardPage> {
    let order = |kind: DashboardPageKind| match kind {
        DashboardPageKind::Page => u8::from(is_create_form),
        DashboardPageKind::Action => u8::from(!is_create_form),
        DashboardPageKind::Setting => 2,
    };
    dashboard_pages()
        .iter()
        .filter(|page| route_of(&page.path) == route)
        .min_by_key(|page| (order(page.kind), page.path != route))
}

/// The products a page of the project needs on, by the route of its address
/// (`getProductsOfDashboardPage`).
pub fn products_of_dashboard_page(path: &str) -> &'static [String] {
    static PRODUCTS: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();
    PRODUCTS
        .get_or_init(|| {
            serde_json::from_str(include_str!("../data/dashboard_page_products.json"))
                .unwrap_or_default()
        })
        .get(route_of(path))
        .map_or(&[], Vec::as_slice)
}

/// The first of `products` that is switched off on the server, with why, or none when all are on
/// (`getFirstOffProduct`).
pub fn first_off_product(products: &[String], off: &ServerProductsOff) -> Option<OffProduct> {
    products.iter().find_map(|key| {
        let product = ProductKey::parse(key)?;
        let reason = *off.get(&product)?;
        Some(OffProduct { product, reason })
    })
}

#[cfg(test)]
mod tests;
