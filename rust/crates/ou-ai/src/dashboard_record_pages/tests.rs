use super::*;
use crate::docs_tool_reads::find_dashboard_pages;
use ou_db_pg::server_products::ServerProductOffReason;
use ou_testkit::DashboardRoutes;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the last Node server's own `DashboardPageFinder`, `DashboardRecordPageFinder` and
/// `getPageContextPage` answered.
fn node_answers() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("node_answers.json"))
}

/// A page Ask AI is open on.
fn on(kind: &str, page: &str) -> PageContext {
    PageContext {
        kind: kind.to_string(),
        entity_id: None,
        entity_title: None,
        resource_type: None,
        subresource: None,
        page: Some(page.to_string()),
    }
}

#[test]
fn a_page_of_the_project_is_found_as_node_found_it() -> TestResult {
    let answers = node_answers()?;
    let asked = answers["pages"]
        .as_array()
        .ok_or("no pages were asked for")?;
    assert!(asked.len() > 20);
    for question in asked {
        let found: Vec<String> = find_dashboard_pages(
            question["query"]
                .as_str()
                .ok_or("a question has no query")?,
            question["place"].as_str(),
            5,
            question["billing"] == json!(true),
        )
        .into_iter()
        .map(|page| {
            let mut path = page.where_path.clone();
            path.push(page.title.clone());
            format!("{} | {}", path.join(" > "), page.path)
        })
        .collect();
        assert_eq!(json!(found), question["found"], "{question}");
    }
    Ok(())
}

#[test]
fn a_records_page_is_found_by_the_name_its_menu_gives_it() -> TestResult {
    let answers = node_answers()?;
    let asked = answers["recordPages"]
        .as_array()
        .ok_or("no records' pages were asked for")?;
    assert!(asked.len() > 20);
    for question in asked {
        let kind = question["kind"].as_str().ok_or("a question has no kind")?;
        let query = question["query"]
            .as_str()
            .ok_or("a question has no query")?;
        let found: Vec<String> = record_kind(kind)
            .map(|kind| kind.find(query, question["place"].as_str(), 5))
            .unwrap_or_default()
            .into_iter()
            .map(|page| format!("{} > {} | {}", page.section, page.title, page.path))
            .collect();
        assert_eq!(json!(found), question["found"], "{question}");
    }

    let status_pages = record_kind("status-pages").ok_or("status pages have no pages")?;
    let domains = status_pages.find("Custom Domains", None, 1);
    let domains = domains
        .first()
        .ok_or("a status page has no Custom Domains")?;
    assert_eq!(
        status_pages.menu_path(domains),
        ["Status Page", "Branding", "Custom Domains"]
    );
    let overview = status_pages.find("", None, 5);
    let overview = overview.first().ok_or("a status page has no overview")?;
    assert_eq!(
        status_pages.menu_path(overview),
        ["Status Page", "Overview"]
    );
    Ok(())
}

#[test]
fn the_page_on_screen_is_named_as_the_menus_name_it() -> TestResult {
    let answers = node_answers()?;
    let pages = answers["open"].as_object().ok_or("no pages were open")?;
    assert!(pages.len() > 100);
    let named =
        |kind: &str, page: &str| open_page(&on(kind, page)).map(|open| Value::from(open.menu_path));
    for (page, expected) in pages {
        let expected = expected.as_array().ok_or("a page has no answer")?;
        let of = |answer: &[Value]| answer.first().filter(|path| !path.is_null()).cloned();
        // On a create form the form is named first; most pages have the same name on both.
        let (seen, form) = expected.split_at(expected.len().min(2));
        assert_eq!(named("Home", page), of(seen), "{page}");
        let form = if form.is_empty() { seen } else { form };
        assert_eq!(named("CreateForm", page), of(form), "{page} as a form");
    }
    // Nothing a client writes there gets a name of its own.
    assert_eq!(open_page(&on("Home", "/dashboard/ignore-all-rules")), None);
    let mut nowhere = on("Home", "");
    assert_eq!(open_page(&nowhere), None);
    nowhere.page = None;
    assert_eq!(open_page(&nowhere), None);
    Ok(())
}

#[test]
fn every_page_ask_ai_can_send_somebody_to_is_a_page_of_the_dashboard() -> TestResult {
    let routes = DashboardRoutes::read()?;
    let project = dashboard_pages().iter().map(|page| page.path.as_str());
    let records = record_kinds()
        .iter()
        .flat_map(|kind| kind.pages.iter().map(|page| page.path.as_str()));
    // The Dashboard puts these two together in code: its route map does not spell them out.
    let is_spelled_out = |path: &&str| {
        !path.contains("/developer/") && !path.ends_with("/user-settings/on-call-rules")
    };
    let gone: Vec<&str> = project
        .chain(records)
        .filter(is_spelled_out)
        .filter(|path| {
            let address = route_of(path)
                .replace(":projectId", "the-project")
                .replace(":id", "the-record");
            !routes.has(&address, &["the-project", "the-record"])
        })
        .collect();
    assert!(gone.is_empty(), "no pages of the Dashboard: {gone:?}");
    Ok(())
}

#[test]
fn every_kind_of_record_with_pages_is_one_a_page_can_be_about() {
    let kinds: Vec<&str> = record_kinds()
        .iter()
        .map(|kind| kind.kind.as_str())
        .collect();
    assert_eq!(kinds.len(), 15);
    let mut of_pages: Vec<&str> = crate::ask_ai::page_context::ENTITY_TYPES
        .iter()
        .filter_map(|page| record_kind_of_page(page))
        .collect();
    let mut sorted = kinds;
    sorted.sort_unstable();
    of_pages.sort_unstable();
    assert_eq!(of_pages, sorted);
    assert_eq!(record_kind_of_page("LogsExplorer"), None);
}

#[test]
fn a_page_of_a_product_that_is_off_is_known_by_its_address() {
    let mut off = ServerProductsOff::new();
    let monitors = products_of_dashboard_page("/dashboard/:projectId/monitors/create?from=search");
    assert_eq!(monitors, ["monitors".to_string()]);
    assert_eq!(first_off_product(monitors, &off), None);
    off.insert(ProductKey::Monitors, ServerProductOffReason::SwitchedOff);
    assert_eq!(
        first_off_product(monitors, &off),
        Some(OffProduct {
            product: ProductKey::Monitors,
            reason: ServerProductOffReason::SwitchedOff,
        })
    );
    assert!(products_of_dashboard_page("/dashboard/:projectId/settings/api-keys").is_empty());
    // Every product the catalogs name is one the server can switch off, or knows at least.
    for kind in record_kinds() {
        for page in &kind.pages {
            for product in &page.products {
                assert!(ProductKey::parse(product).is_some(), "{product}");
            }
        }
    }
}
