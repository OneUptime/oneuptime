//! `find_dashboard_page`: the page of the project, or of one record, where a thing is done
//! (Node's `DocsTools.ts`, #6828, #7065).
//!
//! It tells the model the pages and where the menus have them, never an address: an address the
//! model wrote could lead anywhere. The citation of its answer opens the first page. A record's
//! page is offered only to somebody who may open the record, and no page of a product that is
//! switched off on the server is.

use super::executor::{arg_str, json_outcome, PgClickHouseToolExecutor};
use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::ask_ai::page_context::utf16_prefix;
use crate::dashboard_record_pages::{
    first_off_product, products_of_dashboard_page, record_kind, record_kinds,
};
use crate::docs_tool_reads::{find_dashboard_pages, DashboardPage};
use crate::setup_actions::words::{text as said, MenuPath, Sentence, SentenceValue};
use ou_db_pg::server_products::{product_off_message, OffProduct, ServerProductsOff};
use ou_schema_ir::PgTableDescriptor;
use ou_workflow::run_records::{format_record_number, run_record_columns};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// How many pages an answer names.
const PAGE_LIMIT: usize = 5;
/// The most of a record's name a citation carries.
const MAX_CITED_RECORD_TITLE_CHARS: usize = 200;

/// What the model is told when there is no page to offer.
fn no_page(query: &str, text: impl Into<String>) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        success: true,
        text: text.into(),
        row_count: Some(0),
        error_message: None,
        details: Some(ReadDetails::of(
            Sentence::of("Dashboard page: {{query}}", vec![("query", said(query))]),
            None,
        )),
    }
}

/// The button of an answer (`DashboardPageCitations.ts`): where the menus have the page, and its
/// route from this server's own catalog, which the Dashboard checks before it opens it.
fn button(menu_path: MenuPath, params: Value) -> Option<ReadDetails> {
    let label = Sentence::of(
        "Page: {{path}}",
        vec![("path", SentenceValue::MenuPath(menu_path))],
    );
    let target = json!({ "type": "DashboardPage", "params": params });
    Some(ReadDetails::of(label, Some(target)))
}

/// Where the menus have a page of the project.
fn menu_path_of(page: &DashboardPage) -> MenuPath {
    let mut names: Vec<&str> = page.where_path.iter().map(String::as_str).collect();
    names.push(&page.title);
    let mut path = MenuPath::of(&names);
    // The key the Dashboard has for its name, where that is not the name in English.
    if let (Some(key), Some(name)) = (&page.title_key, path.names.last_mut()) {
        name.clone_from(key);
        path.values = page.title_values.clone().unwrap_or_default();
    }
    path
}

/// What opens a page of the project: its route and title, and the key its button is drawn by
/// where that is not the title.
fn page_params(page: &DashboardPage) -> Value {
    let mut params = json!({ "path": page.path, "title": page.title });
    if let Some(key) = &page.title_key {
        params["titleKey"] = json!(key);
        if let Some(values) = &page.title_values {
            params["titleValues"] = json!(json!(values).to_string());
        }
    }
    params
}

/// What the model is told of a page it may not offer, its product being off.
fn product_off_text(page: &str, off: OffProduct) -> String {
    format!(
        "\"{page}\" is a page of a product this server has switched off: {} Say so plainly, and end the answer without a page: do not send the person to it another way.",
        product_off_message(off)
    )
}

/// The table that keeps the records of a kind `find_dashboard_page` knows.
fn table_of_kind(kind: &str) -> Option<&'static PgTableDescriptor> {
    ou_db_pg::find_table(match kind {
        "status-pages" => "StatusPage",
        "monitors" => "Monitor",
        "incidents" => "Incident",
        "alerts" => "Alert",
        "on-call-policies" => "OnCallDutyPolicy",
        "on-call-schedules" => "OnCallDutyPolicySchedule",
        "incoming-call-policies" => "IncomingCallPolicy",
        "scheduled-maintenance" => "ScheduledMaintenance",
        "services" => "Service",
        "teams" => "Team",
        "workflows" => "Workflow",
        "dashboards" => "Dashboard",
        "runbooks" => "Runbook",
        "slos" => "ServiceLevelObjective",
        "forms" => "Form",
        _ => return None,
    })
}

impl PgClickHouseToolExecutor {
    /// Names the pages that fit `query`, best first; with `recordType` and `recordId`, that
    /// record's own pages.
    pub(super) async fn find_dashboard_page(&self, args: &Value) -> ToolExecutionOutcome {
        let query = utf16_prefix(arg_str(args, "query").unwrap_or_default(), 200);
        let place = arg_str(args, "place").map(|place| utf16_prefix(place, 200));
        let place = place.as_deref();
        let record_type = arg_str(args, "recordType");
        let record_id = arg_str(args, "recordId");
        if record_type.is_some() || record_id.is_some() {
            return self
                .find_record_page(&query, place, record_type, record_id)
                .await;
        }
        // More than are named, so the pages of a product that is off can be left out.
        let found =
            find_dashboard_pages(&query, place, PAGE_LIMIT * 2, self.offers_billing_pages());
        let Some(first) = found.first() else {
            let text = match place {
                Some(place) => format!("No page of the Dashboard named like \"{query}\" is in \"{place}\". Call again without place to see where the pages of that name are."),
                None => format!("No page of the Dashboard is named like \"{query}\". Try the name the docs give the page, once; otherwise end the answer without a page."),
            };
            return no_page(&query, text);
        };
        let opens = format!("{} > {}", first.where_path.join(" > "), first.title);
        let off = self.products_off().await;
        if let Some(product) = first_off_product(products_of_dashboard_page(&first.path), &off) {
            return no_page(&query, product_off_text(&opens, product));
        }
        let pages: Vec<Value> = found
            .iter()
            .filter(|page| {
                first_off_product(products_of_dashboard_page(&page.path), &off).is_none()
            })
            .take(PAGE_LIMIT)
            .map(|page| {
                json!({
                    "title": page.title,
                    "where": page.where_path.join(" > "),
                    "kind": page.kind,
                })
            })
            .collect();
        let count = pages.len();
        let mut answer = json!({ "pages": pages, "citationOpens": opens });
        if count > 1 {
            answer["toCiteAnother"] =
                json!("Call again with its title as query and its where as place.");
        }
        ToolExecutionOutcome {
            details: button(menu_path_of(first), page_params(first)),
            ..json_outcome(answer, count)
        }
    }

    /// One record's own page: "how do I put this status page on my own domain?" ends with that
    /// status page's Custom Domains.
    async fn find_record_page(
        &self,
        query: &str,
        place: Option<&str>,
        record_type: Option<&str>,
        record_id: Option<&str>,
    ) -> ToolExecutionOutcome {
        let Some(kind) = record_type.and_then(record_kind) else {
            let kinds: Vec<&str> = record_kinds()
                .iter()
                .map(|kind| kind.kind.as_str())
                .collect();
            return no_page(query, format!(
                "Error: recordType must be one of {}, with recordId. Adjust the arguments and try again, or call without them for the project's pages.",
                kinds.join(", ")
            ));
        };
        let Some(id) = record_id.and_then(|id| Uuid::parse_str(id).ok()) else {
            return no_page(query, "Error: recordId must be the record's ID, as the page context or a tool that read the record gave it. Never guess one: call without recordType and recordId for the project's pages.");
        };
        let one = kind.record_name.to_lowercase();
        let Some(name) = self.record_name(&kind.kind, id).await else {
            return no_page(query, format!("The person cannot open a {one} with that ID. End the answer without a page of it, and say nothing of whether it exists. To send them to a page of the project instead, call again without recordType and recordId."));
        };
        let found = kind.find(query, place, PAGE_LIMIT);
        let Some(best) = found.first() else {
            let text = match place {
                Some(place) => format!("No page of a {one} named like \"{query}\" is in \"{place}\". Call again without place to see where the pages of that name are."),
                None => format!("No page of a {one} is named like \"{query}\". Try the name its menu gives the page, once; otherwise end the answer without a page."),
            };
            return no_page(query, text);
        };
        let record = if name.is_empty() {
            kind.record_name.clone()
        } else {
            format!("{} \"{name}\"", kind.record_name)
        };
        let off = self.products_off().await;
        if let Some(product) = first_off_product(&best.products, &off) {
            let page = format!("{record} > {}", best.title);
            return no_page(query, product_off_text(&page, product));
        }
        let pages: Vec<Value> = found
            .iter()
            .filter(|page| first_off_product(&page.products, &off).is_none())
            .map(|page| json!({ "title": page.title, "section": page.section }))
            .collect();
        let count = pages.len();
        let menu_path = kind.menu_path(best);
        let mut opens = vec![record.as_str()];
        opens.extend(menu_path.iter().skip(1));
        let mut answer = json!({
            "record": { "kind": kind.kind },
            "pages": pages,
            "citationOpens": opens.join(" > "),
        });
        if !name.is_empty() {
            answer["record"]["name"] = json!(name);
        }
        if count > 1 {
            answer["toCiteAnother"] = json!("Call again with its title as query and its section as place, with the same recordType and recordId.");
        }
        let mut params = json!({
            "path": best.path,
            "title": best.title,
            "recordId": id.to_string(),
        });
        if !name.is_empty() {
            params["recordTitle"] = json!(utf16_prefix(&name, MAX_CITED_RECORD_TITLE_CHARS));
        }
        ToolExecutionOutcome {
            details: button(MenuPath::of(&menu_path), params),
            ..json_outcome(answer, count)
        }
    }

    /// What the person who asks calls a record, as its own page heads it: an incident by its
    /// number and title. Read with their own permissions; none when they may not open it, it is
    /// not there or it could not be read, so nothing is said of it, not even whether it exists.
    async fn record_name(&self, kind: &str, id: Uuid) -> Option<String> {
        let (service, props) = self.viewer_resource_access.as_ref()?;
        // Only for somebody: a read with no person behind it opens no page.
        if props.is_root || props.user_id.is_none() || props.tenant_id.is_none() {
            return None;
        }
        let table = table_of_kind(kind)?;
        let columns = run_record_columns(table);
        let numbered = columns.number;
        let select: Map<String, Value> = ["_id"]
            .into_iter()
            .chain(columns.name_column)
            .chain(numbered.map(|number| number.number_column))
            .chain(numbered.map(|number| number.number_with_prefix_column))
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let row = service
            .find_one_by_id(table, id, Some(&select), props)
            .await
            .map_err(|error| {
                tracing::debug!(%error, kind, "a record whose page was asked for was not read");
            })
            .ok()??;
        let name = columns
            .name_column
            .and_then(|column| row.get(column))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let number = numbered.and_then(|number| {
            format_record_number(
                row.get(number.number_column),
                row.get(number.number_with_prefix_column),
            )
        });
        Some(match number {
            Some(number) if name.is_empty() => number,
            Some(number) => format!("{number} {name}"),
            None => name.to_string(),
        })
    }

    /// Whether pages about paying for OneUptime can be opened: only where it is billed.
    fn offers_billing_pages(&self) -> bool {
        self.billing_enabled
            || self
                .viewer_resource_access
                .as_ref()
                .is_some_and(|(service, _)| service.rbac().is_billing_enabled)
    }

    /// What is switched off on this server; nothing where that is not known.
    async fn products_off(&self) -> ServerProductsOff {
        let of_the_service = || {
            self.viewer_resource_access
                .as_ref()
                .and_then(|(service, _)| service.server_products())
        };
        match self.products.as_ref().or_else(of_the_service) {
            Some(products) => products.off().await,
            None => ServerProductsOff::new(),
        }
    }
}
