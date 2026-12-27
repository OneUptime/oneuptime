//! `publish_status_page` (Node's `PublishStatusPageTool`, #6829): a public status page that
//! shows monitors, as the status page guided setup publishes it - the page, then each monitor
//! on it with its status, uptime and history - asked for in a sentence, shown on a card in
//! every mode and made as the person once they approve it.

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{ActionCard, CardFact, FactValue, LinePart};
use super::monitor_records::{parse_website_address, utf16_prefix, RecordWords};
use super::plan_limits::{read_status_page_plan_refusal, status_page_plan_refused};
use super::reads::{read_as_person, read_setup_records_language, row_id, LIMIT_PER_PROJECT};
use super::slo::read_names;
use super::website::{find_monitor_checking_address, SET_UP_WEBSITE_MONITORING};
use super::words::{json_text, list, CardWords, Sentence};
use super::{
    arg_string, create_permissions, ActionFailure, ActionResult, PlannedCall, Prepared,
    SetupAction, SetupActionContext, SetupRefusal, ToolRefusal,
};
use crate::tool_serialize::{serialize_rows, HIDE_ALL};

/// The tool's name (`PUBLISH_STATUS_PAGE_TOOL_NAME`).
pub const PUBLISH_STATUS_PAGE: &str = "publish_status_page";

/// The tool's name (`ADD_MONITORS_TO_STATUS_PAGE_TOOL_NAME`).
pub const ADD_MONITORS_TO_STATUS_PAGE: &str = "add_monitors_to_status_page";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.statusPage`): after the monitors it shows.
const PLAN_ORDER: u32 = 30;
/// Where adding monitors to an existing page runs (`SETUP_PLAN_ORDER.statusPageMonitors`).
const ADD_MONITORS_PLAN_ORDER: u32 = 40;

/// Create Status Page's own rule: a name of at least two letters (`STATUS_PAGE_NAME_MIN_LENGTH`).
const STATUS_PAGE_NAME_MIN_LENGTH: usize = 2;
/// Longest status page name `StatusPage.name` (`varchar(100)`) holds.
const STATUS_PAGE_NAME_MAX_LENGTH: usize = 100;

/// What the model is told it does.
const DESCRIPTION: &str = "Publish a status page that shows monitors, as the status page guided setup does: the page is created together with the monitors it shows - each with its status, uptime and history - and is public at its link from that moment. Name the monitors by their names (query_monitors), or by the address of one set_up_website_monitoring sets up in the same answer. The name defaults to '<project name> Status', in the language the person reads the Dashboard in. Use it for 'publish a status page', 'show our uptime to customers'. It always shows the person an approval card, in every mode.";

/// The card's title (`AI_ACTION_TITLES.publishStatusPage`).
const TITLE: &str = "Publish status page {{name}}";
/// `AI_ACTION_LINES.statusPageIsPublic`.
const STATUS_PAGE_IS_PUBLIC: &str = "It is public as soon as it is created: anyone with its link sees the status of the monitors it shows.";
/// `AI_ACTION_LINES.statusPageShows`.
const STATUS_PAGE_SHOWS: &str = "It shows {{monitors}}.";
/// `AI_ACTION_LINES.monitorsNotFound`.
const MONITORS_NOT_FOUND: &str = "Not in this project, so not shown: {{names}}.";
/// A monitor the same plan sets up, in a card's list (`AI_ACTION_NEW_MONITOR`).
const NEW_MONITOR: &str = "{{name}} (new)";
/// A name in a card's list (`AI_ACTION_NAME`).
const NAME: &str = "{{name}}";
/// The chip under the answer (`AI_TOOL_CITATIONS.publishedStatusPage`).
const PUBLISHED_STATUS_PAGE_CITATION: &str = "Published status page \"{{name}}\"";
/// The name a page starts with (`getDefaultStatusPageName`).
const DEFAULT_STATUS_PAGE_NAME: &str = "{{project}} Status";

/// What the model is told when no monitor it named can be shown (`NO_MONITORS_TO_SHOW`).
fn no_monitors_to_show(not_found: &[String]) -> String {
    let named = if not_found.is_empty() {
        "no monitor was named".to_string()
    } else {
        format!(
            "none of the ones named ({}) is a monitor of this project the person can see",
            not_found.join(", ")
        )
    };
    format!("Nothing proposed: a status page shows monitors, and {named}. Find the project's monitors with query_monitors and name them by their names, or propose set_up_website_monitoring for a new one in the same answer.")
}

/// A monitor of the project, as a status page action names it (`SetupMonitor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupMonitor {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
}

/// The project's monitors a call names (`FoundMonitors`): in the order named, each once, and
/// the names that are none of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundMonitors {
    /// Found.
    pub found: Vec<SetupMonitor>,
    /// Named, and not among the project's monitors the person may read.
    pub not_found: Vec<String>,
}

/// The project's monitors with these names, without case, read as the person; the first of a
/// name stands.
async fn read_monitors_named(
    ctx: &SetupActionContext,
    names: &[String],
) -> Result<Vec<(String, SetupMonitor)>, DbError> {
    let mut by_name: Vec<(String, SetupMonitor)> = Vec::new();
    for name in names {
        let wanted = name.trim().to_lowercase();
        if wanted.is_empty() {
            continue;
        }
        let mut query = Map::new();
        query.insert(
            "name".to_string(),
            json!({ "_type": "Search", "value": name.trim() }),
        );
        let rows = read_as_person(
            ctx,
            "Monitor",
            query,
            &["_id", "name"],
            Some(("name", "ASC")),
            LIMIT_PER_PROJECT,
        )
        .await?;
        for row in rows {
            let Some(found) = row.get("name").and_then(Value::as_str) else {
                continue;
            };
            let key = found.trim().to_lowercase();
            if found.to_lowercase() != wanted || by_name.iter().any(|(seen, _)| *seen == key) {
                continue;
            }
            if let Some(id) = row_id(&row, "_id") {
                by_name.push((
                    key,
                    SetupMonitor {
                        id,
                        name: found.to_string(),
                    },
                ));
            }
        }
    }
    Ok(by_name)
}

/// `monitor` added to `found` unless it is there already.
fn add_once(found: &mut Vec<SetupMonitor>, monitor: SetupMonitor) {
    if !found.iter().any(|each| each.id == monitor.id) {
        found.push(monitor);
    }
}

/// The project's monitors a call names, read as the person (`findMonitorsByName`): by the name
/// each has, without case; else, for an address, by the name the website setup gives it; else
/// by the monitor that checks the address. Each monitor once.
pub async fn find_monitors_by_name(
    ctx: &SetupActionContext,
    names: &[String],
) -> Result<FoundMonitors, DbError> {
    let mut result = FoundMonitors::default();
    if names.is_empty() {
        return Ok(result);
    }
    let mut candidates: Vec<String> = Vec::new();
    for name in names {
        candidates.push(name.clone());
        if let Some(address) = parse_website_address(name) {
            candidates.push(address.monitor_name);
        }
    }
    let by_name = read_monitors_named(ctx, &candidates).await?;
    let find = |key: &str| {
        by_name
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, monitor)| monitor.clone())
    };
    for name in names {
        let address = parse_website_address(name);
        let named = find(&name.trim().to_lowercase()).or_else(|| {
            address
                .as_ref()
                .and_then(|address| find(&address.monitor_name.to_lowercase()))
        });
        if let Some(monitor) = named {
            add_once(&mut result.found, monitor);
            continue;
        }
        if let Some(address) = &address {
            // A read that fails finds none, as Node's did.
            if let Ok(Some(checking)) = find_monitor_checking_address(ctx, address).await {
                add_once(
                    &mut result.found,
                    SetupMonitor {
                        id: checking.id,
                        name: checking.name,
                    },
                );
                continue;
            }
        }
        result.not_found.push(name.clone());
    }
    Ok(result)
}

/// The monitors the same plan sets up, by the names they will have (`getMonitorNamesSetUpInPlan`).
fn monitor_names_set_up_in_plan(planned: &[PlannedCall]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for call in planned
        .iter()
        .filter(|call| call.name == SET_UP_WEBSITE_MONITORING)
    {
        if let Some(address) =
            parse_website_address(arg_string(&call.arguments, "address").unwrap_or_default())
        {
            if !names.contains(&address.monitor_name) {
                names.push(address.monitor_name);
            }
        }
    }
    names
}

/// What a status page shows, before it is approved (`MonitorsToShow`): the project's monitors,
/// the ones the same plan sets up first, and the names that are neither.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorsToShow {
    /// The project's.
    pub existing: Vec<SetupMonitor>,
    /// The plan's, by the names they will have.
    pub set_up_in_plan: Vec<String>,
    /// Neither.
    pub not_found: Vec<String>,
}

/// The monitors a page shows, read as the person (`readMonitorsToShow`).
async fn read_monitors_to_show(
    ctx: &SetupActionContext,
    names: &[String],
) -> Result<MonitorsToShow, DbError> {
    let found = find_monitors_by_name(ctx, names).await?;
    let planned = monitor_names_set_up_in_plan(&ctx.planned);
    let mut shown = MonitorsToShow {
        existing: found.found,
        ..MonitorsToShow::default()
    };
    for name in found.not_found {
        let address = parse_website_address(&name);
        let planned_name = planned.iter().find(|each| {
            each.to_lowercase() == name.trim().to_lowercase()
                || address.as_ref().is_some_and(|address| {
                    each.to_lowercase() == address.monitor_name.to_lowercase()
                })
        });
        match planned_name {
            Some(planned_name) => {
                if !shown.set_up_in_plan.contains(planned_name) {
                    shown.set_up_in_plan.push(planned_name.clone());
                }
            }
            None => shown.not_found.push(name),
        }
    }
    Ok(shown)
}

/// A name in a card's list, in quotes (`quotedName`).
fn quoted_name(name: &str) -> Sentence {
    Sentence::of(NAME, vec![("name", json_text(name))])
}

/// The monitors a card says a page shows: the project's, then the new (`describeMonitorsToShow`).
fn describe_monitors_to_show(monitors: &MonitorsToShow) -> Vec<Sentence> {
    monitors
        .existing
        .iter()
        .map(|monitor| quoted_name(&monitor.name))
        .chain(
            monitors
                .set_up_in_plan
                .iter()
                .map(|name| Sentence::of(NEW_MONITOR, vec![("name", json_text(name))])),
        )
        .collect()
}

/// The name a page is published under (`readStatusPageName`): the call's, else the project's
/// and "Status", in the language the person reads the Dashboard in, else "Status". The project
/// is read as OneUptime: a person whose role reads the project may not read its name.
fn clip_status_page_name(name: &str) -> String {
    utf16_prefix(name.trim(), STATUS_PAGE_NAME_MAX_LENGTH)
        .trim_end()
        .to_string()
}

fn format_default_status_page_name(language: Option<&str>, project: &str) -> String {
    let words = RecordWords::for_language(language);
    let around = words
        .of_template(DEFAULT_STATUS_PAGE_NAME, &[("project", "")])
        .encode_utf16()
        .count();
    let room = STATUS_PAGE_NAME_MAX_LENGTH.saturating_sub(around);
    let clipped_project = utf16_prefix(project.trim(), room);
    let formatted = words.of_template(
        DEFAULT_STATUS_PAGE_NAME,
        &[("project", clipped_project.trim_end())],
    );
    clip_status_page_name(&formatted)
}

async fn read_status_page_name(args: &Map<String, Value>, ctx: &SetupActionContext) -> String {
    if let Some(named) = arg_string(args, "name") {
        return clip_status_page_name(named);
    }
    let project: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_optional(&ctx.pool)
    .await
    .ok()
    .flatten();
    let Some(project) = project
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
    else {
        return "Status".to_string();
    };
    let language = read_setup_records_language(ctx).await;
    format_default_status_page_name(language.as_deref(), &project)
}

/// The monitors put on a page (`AddedMonitors`): put on, on it already, and refused, with why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AddedMonitors {
    added: Vec<SetupMonitor>,
    already_shown: Vec<SetupMonitor>,
    failed: Vec<(SetupMonitor, String)>,
}

/// Puts monitors on a page as Add Multiple Monitors puts them (`addMonitorsToPage`): one after
/// another, as the person, each with its status, uptime and history, skipping those it shows;
/// one refused is named with why, and the rest go on.
async fn add_monitors_to_page(
    ctx: &SetupActionContext,
    status_page_id: Uuid,
    monitors: &[SetupMonitor],
) -> Result<AddedMonitors, ActionFailure> {
    let mut query = Map::new();
    query.insert(
        "statusPageId".to_string(),
        json!(status_page_id.to_string()),
    );
    let existing = read_as_person(
        ctx,
        "StatusPageResource",
        query,
        &["_id", "monitorId"],
        None,
        LIMIT_PER_PROJECT,
    )
    .await?;
    let mut shown: Vec<Uuid> = existing
        .iter()
        .filter_map(|resource| row_id(resource, "monitorId"))
        .collect();
    let table = find_table("StatusPageResource").ok_or_else(|| {
        ActionFailure::Failed("the StatusPageResource table is not known".to_string())
    })?;
    let mut props = ctx.props.clone();
    props.tenant_id = Some(ctx.project_id.to_string());
    let mut result = AddedMonitors::default();
    for monitor in monitors {
        if shown.contains(&monitor.id) {
            result.already_shown.push(monitor.clone());
            continue;
        }
        // The guided setup's resource (`buildGuidedStatusPageMonitor`).
        let mut resource = Map::new();
        resource.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        resource.insert(
            "statusPageId".to_string(),
            json!(status_page_id.to_string()),
        );
        resource.insert("displayName".to_string(), json!(monitor.name));
        resource.insert("showCurrentStatus".to_string(), json!(true));
        resource.insert("showUptimePercent".to_string(), json!(true));
        resource.insert("showStatusHistoryChart".to_string(), json!(true));
        resource.insert("monitorId".to_string(), json!(monitor.id.to_string()));
        match ctx
            .service
            .create_with(table, CreateBy::new(resource, props.clone()))
            .await
        {
            Ok(_) => {
                shown.push(monitor.id);
                result.added.push(monitor.clone());
            }
            Err(error) => result.failed.push((monitor.clone(), error.to_string())),
        }
    }
    Ok(result)
}

/// `publish_status_page`.
#[derive(Debug, Clone, Copy)]
pub struct PublishStatusPage;

#[async_trait]
impl SetupAction for PublishStatusPage {
    fn name(&self) -> &'static str {
        PUBLISH_STATUS_PAGE
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The status page's name, at least two characters. Defaults to the project's name and 'Status'."
                },
                "monitors": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "The monitors it shows, by name, in the order to show them (at least one)."
                }
            },
            "required": ["monitors"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![
            create_permissions("StatusPage"),
            create_permissions("StatusPageResource"),
        ]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::StatusPages]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        Sentence::of(
            TITLE,
            vec![(
                "name",
                json_text(arg_string(args, "name").unwrap_or("Status")),
            )],
        )
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let name = read_status_page_name(&args, ctx).await;
        let mut description = vec![Sentence::plain(STATUS_PAGE_IS_PUBLIC)];
        // Unreadable now: running it says why.
        if let Ok(monitors) = read_monitors_to_show(ctx, &read_names(&args, "monitors")).await {
            if !monitors.existing.is_empty() || !monitors.set_up_in_plan.is_empty() {
                description.push(Sentence::of(
                    STATUS_PAGE_SHOWS,
                    vec![("monitors", list(describe_monitors_to_show(&monitors)))],
                ));
            }
            if !monitors.not_found.is_empty() {
                description.push(Sentence::of(
                    MONITORS_NOT_FOUND,
                    vec![(
                        "names",
                        list(
                            monitors
                                .not_found
                                .iter()
                                .map(|name| quoted_name(name))
                                .collect(),
                        ),
                    )],
                ));
            }
        }
        let mut arguments = args;
        arguments.insert("name".to_string(), json!(name));
        Prepared {
            arguments,
            words: CardWords {
                title: Some(Sentence::of(TITLE, vec![("name", json_text(&name))])),
                description,
                named_arguments: vec!["name".to_string()],
                described_arguments: vec!["monitors".to_string()],
                ..CardWords::default()
            },
            not_run_without_approval: None,
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        let name = clip_status_page_name(arg_string(args, "name").unwrap_or_default());
        if name.encode_utf16().count() < STATUS_PAGE_NAME_MIN_LENGTH {
            return Some(SetupRefusal::told(
                "Nothing proposed: a status page's name needs at least two characters. Ask the person what to call it.",
            ));
        }
        // The project's plan, asked before the card (#7250): on OneUptime Cloud's Free plan a
        // project has its few status pages, and an unpaid subscription adds none.
        if let Ok(Some(refusal)) = read_status_page_plan_refusal(ctx).await {
            return Some(SetupRefusal {
                told_model: status_page_plan_refused(&refusal),
                refusal: Some(ToolRefusal::Plan),
            });
        }
        // Unreadable now: running it says why.
        match read_monitors_to_show(ctx, &read_names(args, "monitors")).await {
            Ok(monitors) if monitors.existing.is_empty() && monitors.set_up_in_plan.is_empty() => {
                Some(SetupRefusal::told(no_monitors_to_show(&monitors.not_found)))
            }
            _ => None,
        }
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let name = clip_status_page_name(arg_string(args, "name").unwrap_or_default());
        if name.encode_utf16().count() < STATUS_PAGE_NAME_MIN_LENGTH {
            return Err(ActionFailure::BadData(
                "A status page's name needs at least two characters.".to_string(),
            ));
        }
        // Read again now: a monitor its plan set up exists by now, or was skipped. Never an
        // empty page: nothing to show makes nothing.
        let monitors = find_monitors_by_name(ctx, &read_names(args, "monitors")).await?;
        if monitors.found.is_empty() {
            return Err(ActionFailure::BadData(no_monitors_to_show(
                &monitors.not_found,
            )));
        }
        // The guided setup's page (`buildGuidedStatusPage`): its name and project, everything
        // else the server's defaults.
        let table = find_table("StatusPage").ok_or_else(|| {
            ActionFailure::Failed("the StatusPage table is not known".to_string())
        })?;
        let mut page = Map::new();
        page.insert("name".to_string(), json!(name));
        page.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        let mut props = ctx.props.clone();
        props.tenant_id = Some(ctx.project_id.to_string());
        let created = ctx
            .service
            .create_with(table, CreateBy::new(page, props))
            .await
            .map_err(ActionFailure::from)?;
        let status_page_id = row_id(&created.record, "_id")
            .ok_or_else(|| ActionFailure::Failed("the new status page has no id".to_string()))?;
        let result = add_monitors_to_page(ctx, status_page_id, &monitors.found).await?;
        let public_url = ctx
            .public_origin
            .as_deref()
            .map(|origin| format!("{origin}/status-page/{status_page_id}"));
        let shown: Vec<&SetupMonitor> = result
            .added
            .iter()
            .chain(result.already_shown.iter())
            .collect();
        let sees = if shown.is_empty() {
            "nothing yet".to_string()
        } else {
            format!(
                "the status, uptime and history of {}",
                shown
                    .iter()
                    .map(|monitor| format!("\"{}\"", monitor.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let not_added = if result.failed.is_empty() {
            String::new()
        } else {
            format!(
                " Not added: {}.",
                result
                    .failed
                    .iter()
                    .map(|(monitor, reason)| format!("\"{}\" ({reason})", monitor.name))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        };
        let not_found = if monitors.not_found.is_empty() {
            String::new()
        } else {
            format!(
                " Not found, so not shown: {}.",
                monitors.not_found.join(", ")
            )
        };
        let mut row = vec![
            format!("id={status_page_id}"),
            format!("name={name}"),
            "isPublic=true".to_string(),
        ];
        if let Some(url) = &public_url {
            row.push(format!("publicLink={url}"));
        }
        row.push(format!(
            "shows={}",
            shown
                .iter()
                .map(|monitor| monitor.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        if !result.failed.is_empty() {
            row.push(format!(
                "notAdded={}",
                result
                    .failed
                    .iter()
                    .map(|(monitor, reason)| format!("{} ({reason})", monitor.name))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        if !monitors.not_found.is_empty() {
            row.push(format!("notFound={}", monitors.not_found.join(", ")));
        }
        Ok(ActionResult {
            text_for_llm: format!(
                "Published the status page \"{name}\"{}. It is public: anyone with its link sees {sees}.{not_added}{not_found} An incident on these monitors appears on it by itself, and subscribers are emailed; alerts never do.\n- {}",
                public_url
                    .as_ref()
                    .map(|url| format!(" at {url}"))
                    .unwrap_or_default(),
                row.join(" | ")
            ),
            row_count: 1,
            citation: Sentence::of(
                PUBLISHED_STATUS_PAGE_CITATION,
                vec![("name", super::words::text(&name))],
            ),
            citation_target: Some(json!({
                "type": "StatusPageView",
                "params": { "statusPageId": status_page_id.to_string() }
            })),
            card: Some(status_page_card(
                &name,
                status_page_id,
                public_url.as_deref(),
                &shown.iter().map(|monitor| monitor.name.as_str()).collect::<Vec<_>>(),
                &result
                    .failed
                    .iter()
                    .map(|(monitor, _)| monitor.name.as_str())
                    .collect::<Vec<_>>(),
            )),
            record_seen: None,
        })
    }
}

/// A status page's card (`AI_ACTION_CARD_KINDS.statusPage`, `AI_ACTION_CARD_LINES`,
/// `AI_ACTION_CARD_FACTS`).
const STATUS_PAGE_PUBLISHED_TITLE: &str = "Status page published";
const STATUS_PAGE_KIND: &str = "Status page";
const STATUS_PAGE_PUBLISHED_LINE: &str = "Published, public at its link";
const PUBLIC_LINK_FACT: &str = "Public link";
const SHOWS_FACT: &str = "It shows";
const NOT_ADDED_FACT: &str = "Not added";

/// The card a status page leaves once it is published (Node's `WidgetBuilder.actionCard` of
/// `publish_status_page`): that it is public, its link, the monitors it shows, and those it
/// could not add.
fn status_page_card(
    name: &str,
    status_page_id: Uuid,
    public_url: Option<&str>,
    shown: &[&str],
    not_added: &[&str],
) -> ActionCard {
    let mut facts = Vec::new();
    if let Some(url) = public_url {
        facts.push(CardFact::text(PUBLIC_LINK_FACT, url));
    }
    let names = |monitors: &[&str]| -> Vec<Sentence> {
        monitors
            .iter()
            .map(|monitor| quoted_name(monitor))
            .collect()
    };
    if !shown.is_empty() {
        facts.push(CardFact {
            label: SHOWS_FACT,
            value: FactValue::List(names(shown)),
        });
    }
    if !not_added.is_empty() {
        facts.push(CardFact {
            label: NOT_ADDED_FACT,
            value: FactValue::List(names(not_added)),
        });
    }
    ActionCard {
        title: STATUS_PAGE_PUBLISHED_TITLE,
        heading: name.to_string(),
        kind: STATUS_PAGE_KIND,
        line: vec![LinePart::Sentence(Sentence::plain(
            STATUS_PAGE_PUBLISHED_LINE,
        ))],
        facts: Some(facts),
        link: Some(json!({
            "type": "StatusPageView",
            "params": { "statusPageId": status_page_id.to_string() }
        })),
        test_page: None,
    }
}

// ============================================================================
// add_monitors_to_status_page
// ============================================================================

const ADD_MONITORS_DESCRIPTION: &str = "Add monitors to an existing status page, as Add Multiple Monitors does: each with its status, uptime and history, after the ones it shows; monitors it shows already are left as they are. Name the page by its name (query_status_pages) and the monitors by their names (query_monitors), or by the address of one set_up_website_monitoring sets up in the same answer. It always shows the person an approval card, in every mode.";
const ADD_MONITORS_TITLE: &str = "Add monitors to status page {{statusPage}}";
const ADD_MONITORS_TITLE_UNNAMED: &str = "Add monitors to a status page";
const ADDS_LINE: &str = "Adds {{resources}}.";
const ALREADY_ON_STATUS_PAGE_LINE: &str = "Already on it: {{monitors}}.";
const ADDED_MONITORS_TO_STATUS_PAGE_CITATION: &str = "Added monitors to status page \"{{name}}\"";
const MONITORS_ADDED_CARD_TITLE: &str = "Monitors added to the status page";
const MONITORS_ADDED_CARD_LINE: &str = "Added {{monitors}}";

/// A status page of the project, found as the person reads it (`findStatusPage`).
struct FoundStatusPage {
    id: Uuid,
    name: String,
}

async fn find_status_page(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<Option<FoundStatusPage>, DbError> {
    let by_id = |id: Uuid| {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(id.to_string()));
        query
    };
    if let Some(id) = arg_string(args, "statusPageId").and_then(|s| Uuid::parse_str(s).ok()) {
        let rows = read_as_person(ctx, "StatusPage", by_id(id), &["_id", "name"], None, 1).await?;
        return Ok(rows.into_iter().next().and_then(|row| {
            Some(FoundStatusPage {
                id: row_id(&row, "_id")?,
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        }));
    }
    let Some(named) = arg_string(args, "statusPage") else {
        return Ok(None);
    };
    if let Ok(id) = Uuid::parse_str(named) {
        let rows = read_as_person(ctx, "StatusPage", by_id(id), &["_id", "name"], None, 1).await?;
        return Ok(rows.into_iter().next().and_then(|row| {
            Some(FoundStatusPage {
                id: row_id(&row, "_id")?,
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        }));
    }
    let mut query = Map::new();
    query.insert(
        "name".to_string(),
        json!({ "_type": "Search", "value": named }),
    );
    let wanted = named.to_lowercase();
    let rows = read_as_person(
        ctx,
        "StatusPage",
        query,
        &["_id", "name"],
        None,
        LIMIT_PER_PROJECT,
    )
    .await?;
    Ok(rows.into_iter().find_map(|row| {
        let name = row.get("name").and_then(Value::as_str)?;
        if name.trim().to_lowercase() != wanted {
            return None;
        }
        Some(FoundStatusPage {
            id: row_id(&row, "_id")?,
            name: name.to_string(),
        })
    }))
}

fn no_such_status_page(named: &str) -> String {
    let what = if named.is_empty() {
        "no status page was named".to_string()
    } else {
        format!("\"{named}\" is no status page of this project")
    };
    format!(
        "Nothing proposed: {what}. Find it with query_status_pages, or propose publish_status_page to make one."
    )
}

/// `add_monitors_to_status_page` (Node's `AddMonitorsToStatusPageTool`, #6829).
#[derive(Debug, Clone, Copy)]
pub struct AddMonitorsToStatusPage;

#[async_trait]
impl SetupAction for AddMonitorsToStatusPage {
    fn name(&self) -> &'static str {
        ADD_MONITORS_TO_STATUS_PAGE
    }

    fn description(&self) -> &'static str {
        ADD_MONITORS_DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "statusPage": {
                    "type": "string",
                    "description": "The status page, by its name."
                },
                "monitors": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "The monitors to add, by name (at least one)."
                }
            },
            "required": ["statusPage", "monitors"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![create_permissions("StatusPageResource")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::StatusPages]
    }

    fn plan_order(&self) -> u32 {
        ADD_MONITORS_PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        match arg_string(args, "statusPage").filter(|named| Uuid::parse_str(named).is_err()) {
            Some(named) => Sentence::of(ADD_MONITORS_TITLE, vec![("statusPage", json_text(named))]),
            None => Sentence::plain(ADD_MONITORS_TITLE_UNNAMED),
        }
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let Ok(Some(status_page)) = find_status_page(&args, ctx).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let mut description = Vec::new();
        if let Ok(monitors) = read_monitors_to_show(ctx, &read_names(&args, "monitors")).await {
            let mut query = Map::new();
            query.insert(
                "statusPageId".to_string(),
                json!(status_page.id.to_string()),
            );
            if let Ok(existing) = read_as_person(
                ctx,
                "StatusPageResource",
                query,
                &["_id", "monitorId"],
                None,
                LIMIT_PER_PROJECT,
            )
            .await
            {
                let shown_ids: Vec<Uuid> = existing
                    .iter()
                    .filter_map(|resource| row_id(resource, "monitorId"))
                    .collect();
                let to_add = MonitorsToShow {
                    existing: monitors
                        .existing
                        .iter()
                        .filter(|monitor| !shown_ids.contains(&monitor.id))
                        .cloned()
                        .collect(),
                    set_up_in_plan: monitors.set_up_in_plan.clone(),
                    not_found: Vec::new(),
                };
                let already_shown: Vec<&SetupMonitor> = monitors
                    .existing
                    .iter()
                    .filter(|monitor| shown_ids.contains(&monitor.id))
                    .collect();
                if !to_add.existing.is_empty() || !to_add.set_up_in_plan.is_empty() {
                    description.push(Sentence::of(
                        ADDS_LINE,
                        vec![("resources", list(describe_monitors_to_show(&to_add)))],
                    ));
                }
                if !already_shown.is_empty() {
                    description.push(Sentence::of(
                        ALREADY_ON_STATUS_PAGE_LINE,
                        vec![(
                            "monitors",
                            list(
                                already_shown
                                    .iter()
                                    .map(|monitor| quoted_name(&monitor.name))
                                    .collect(),
                            ),
                        )],
                    ));
                }
                if !monitors.not_found.is_empty() {
                    description.push(Sentence::of(
                        MONITORS_NOT_FOUND,
                        vec![(
                            "names",
                            list(
                                monitors
                                    .not_found
                                    .iter()
                                    .map(|name| quoted_name(name))
                                    .collect(),
                            ),
                        )],
                    ));
                }
            }
        }
        let mut arguments = args;
        arguments.insert(
            "statusPageId".to_string(),
            json!(status_page.id.to_string()),
        );
        let (title, named_arguments) = if !status_page.name.is_empty() {
            (
                Some(Sentence::of(
                    ADD_MONITORS_TITLE,
                    vec![("statusPage", json_text(&status_page.name))],
                )),
                vec!["statusPage".to_string(), "statusPageId".to_string()],
            )
        } else {
            (None, Vec::new())
        };
        Prepared {
            arguments,
            words: CardWords {
                title,
                description,
                named_arguments,
                described_arguments: vec!["monitors".to_string()],
                ..CardWords::default()
            },
            not_run_without_approval: None,
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        let status_page = match find_status_page(args, ctx).await {
            Ok(Some(page)) => page,
            Ok(None) => {
                return Some(SetupRefusal::told(no_such_status_page(
                    arg_string(args, "statusPage").unwrap_or_default(),
                )));
            }
            Err(_) => return None,
        };
        let _ = status_page;
        match read_monitors_to_show(ctx, &read_names(args, "monitors")).await {
            Ok(monitors) if monitors.existing.is_empty() && monitors.set_up_in_plan.is_empty() => {
                Some(SetupRefusal::told(no_monitors_to_show(&monitors.not_found)))
            }
            _ => None,
        }
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let Some(status_page) = find_status_page(args, ctx).await? else {
            return Err(ActionFailure::BadData(no_such_status_page(
                arg_string(args, "statusPage").unwrap_or_default(),
            )));
        };
        let monitors = find_monitors_by_name(ctx, &read_names(args, "monitors")).await?;
        if monitors.found.is_empty() {
            return Err(ActionFailure::BadData(no_monitors_to_show(
                &monitors.not_found,
            )));
        }
        let result = add_monitors_to_page(ctx, status_page.id, &monitors.found).await?;
        if result.added.is_empty() && result.already_shown.is_empty() {
            return Err(ActionFailure::BadData(format!(
                "No monitor was added to \"{}\": {}.",
                status_page.name,
                result
                    .failed
                    .iter()
                    .map(|(monitor, reason)| format!("\"{}\" ({reason})", monitor.name))
                    .collect::<Vec<_>>()
                    .join("; ")
            )));
        }
        let quoted = |items: &[SetupMonitor]| -> String {
            items
                .iter()
                .map(|monitor| format!("\"{}\"", monitor.name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let name = status_page.name.clone();
        let failed = result.failed.iter();
        let failed = failed.map(|(monitor, reason)| format!("{} ({reason})", monitor.name));
        let row = vec![
            ("id", json!(status_page.id)),
            ("name", json!(name)),
            ("added", json!(quoted(&result.added))),
            ("alreadyShown", json!(quoted(&result.already_shown))),
            ("notAdded", json!(failed.collect::<Vec<_>>().join("; "))),
        ];
        let headline = if result.added.is_empty() {
            format!("Nothing was added to the status page \"{name}\".")
        } else {
            format!(
                "Added {} to the status page \"{name}\".",
                quoted(&result.added)
            )
        };
        let already = if result.already_shown.is_empty() {
            String::new()
        } else {
            format!(" It already showed {}.", quoted(&result.already_shown))
        };
        let not_added = if result.failed.is_empty() {
            String::new()
        } else {
            format!(
                " Not added: {}.",
                result
                    .failed
                    .iter()
                    .map(|(monitor, reason)| format!("\"{}\" ({reason})", monitor.name))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        };
        let not_found = if monitors.not_found.is_empty() {
            String::new()
        } else {
            format!(
                " Not found, so not added: {}.",
                monitors.not_found.join(", ")
            )
        };
        let card_line = if result.added.is_empty() {
            Vec::new()
        } else {
            vec![LinePart::Sentence(Sentence::of(
                MONITORS_ADDED_CARD_LINE,
                vec![(
                    "monitors",
                    list(
                        result
                            .added
                            .iter()
                            .map(|monitor| quoted_name(&monitor.name))
                            .collect(),
                    ),
                )],
            ))]
        };
        let card_facts = if result.failed.is_empty() {
            Vec::new()
        } else {
            vec![CardFact {
                label: NOT_ADDED_FACT,
                value: FactValue::List(
                    result
                        .failed
                        .iter()
                        .map(|(monitor, _)| quoted_name(&monitor.name))
                        .collect(),
                ),
            }]
        };
        Ok(ActionResult {
            text_for_llm: format!(
                "{headline}{already}{not_added}{not_found}\n{}",
                serialize_rows(&[row], HIDE_ALL).text
            ),
            row_count: 1,
            citation: Sentence::of(
                ADDED_MONITORS_TO_STATUS_PAGE_CITATION,
                vec![("name", super::words::text(&name))],
            ),
            citation_target: Some(json!({
                "type": "StatusPageView",
                "params": { "statusPageId": status_page.id.to_string() }
            })),
            card: Some(ActionCard {
                title: MONITORS_ADDED_CARD_TITLE,
                heading: name,
                kind: STATUS_PAGE_KIND,
                line: card_line,
                facts: Some(card_facts),
                link: Some(json!({
                    "type": "StatusPageView",
                    "params": { "statusPageId": status_page.id.to_string() }
                })),
                test_page: None,
            }),
            record_seen: None,
        })
    }
}

#[cfg(test)]
#[path = "status_page_tests.rs"]
mod coverage_tests;
