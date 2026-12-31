//! The pages of the API reference's resources (#16979): the fields each one lists, its operations
//! with a request and what the server answers, and who may do what.

use crate::lib_api_reference_suite::reference;
use ou_frontend_host::api_reference::{
    ApiReferenceEngine, ReferenceExample, ReferenceField, ReferenceResource,
};
use serde_json::Value;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Whom a field is open to: those who may read it, send it in a create or in an update.
type WhoMay = fn(&ReferenceField) -> &Vec<&'static str>;

const ORIGIN: &str = "https://oneuptime.test";

fn resource<'a>(engine: &'a ApiReferenceEngine, path: &str) -> TestResult<&'a ReferenceResource> {
    let found = engine.catalog.find_resource(path);
    Ok(found.ok_or_else(|| format!("no resource at {path}"))?)
}

async fn page(engine: &ApiReferenceEngine, lang: &str, path: &str) -> TestResult<String> {
    let page = engine.render_page_html(lang, path, None).await;
    Ok(page.ok_or_else(|| format!("no page {path} in {lang}"))?)
}

/// `text` as a page writes it.
fn written(text: &str) -> String {
    let escapes = [
        ('&', "&amp;"),
        ('<', "&lt;"),
        ('>', "&gt;"),
        ('"', "&#34;"),
        ('\'', "&#39;"),
    ];
    let escapes = escapes.iter();
    escapes.fold(text.to_string(), |text, (mark, written)| {
        text.replace(*mark, written)
    })
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, after) = text.split_once(start)?;
    Some(after.split_once(end)?.0)
}

/// The row of `field` in a page's list of fields.
fn row<'a>(page: &'a str, field: &str) -> TestResult<&'a str> {
    let name = format!(r#"<code class="model-inline-code">{field}</code>"#);
    let mut rows = page.split("data-schema-row\n").skip(1);
    let row = rows.find(|row| row.contains(&name));
    let row = row.ok_or_else(|| format!("no row for {field}"))?;
    Ok(row.split_once("</li>").map_or(row, |(row, _)| row))
}

/// The section of the operation `id`.
fn section<'a>(page: &'a str, id: &str) -> TestResult<&'a str> {
    let start = format!(r#"aria-labelledby="{id}">"#);
    Ok(between(page, &start, "</section>").ok_or_else(|| format!("no section {id}"))?)
}

fn names(examples: &[ReferenceExample]) -> Vec<&str> {
    examples.iter().map(|example| example.operation).collect()
}

fn example<'a>(examples: &'a [ReferenceExample], name: &str) -> TestResult<&'a ReferenceExample> {
    let found = examples.iter().find(|example| example.operation == name);
    Ok(found.ok_or_else(|| format!("no example of {name}"))?)
}

/// The keys of the object `field` of `of`.
fn keys<'a>(of: Option<&'a Value>, field: &str) -> Vec<&'a str> {
    let fields = of.and_then(|of| of[field].as_object());
    let fields = fields.into_iter().flatten();
    fields.map(|(name, _)| name.as_str()).collect()
}

#[test]
fn a_resource_shows_the_operations_the_server_has_for_it() -> TestResult {
    let engine = reference(false);
    let of_records = [
        "list",
        "get-item-by-id",
        "count",
        "count-by-group",
        "create",
        "update",
        "delete",
    ];
    let of_logs = [
        "list",
        "get-item-by-id",
        "count",
        "aggregate",
        "create",
        "delete",
    ];
    let and = |more: &[&'static str]| [&of_records[..], more].concat();
    for (path, operations) in [
        ("monitor", and(&[])),
        // A list its project keeps in order.
        ("incident-state", and(&["move"])),
        (
            "on-call-duty-policy-schedule",
            and(&["read-layers", "save-layers"]),
        ),
        ("on-call-duty-policy-user-override", and(&["end-now"])),
        ("logs", of_logs.to_vec()),
        // What OneUptime alone writes.
        (
            "audit-log",
            vec!["list", "get-item-by-id", "count", "aggregate"],
        ),
    ] {
        let shown = resource(&engine, path)?.examples();
        assert_eq!(names(&shown), operations, "{path}");
    }
    Ok(())
}

/// Every operation of a page is in its overview, and its section has a request in each client's
/// words, with "Try it" beside it, and what is answered.
#[tokio::test]
async fn a_page_shows_each_operation_with_its_request_and_its_answers() -> TestResult {
    let engine = reference(false);
    for path in [
        "monitor",
        "logs",
        "incident-state",
        "on-call-duty-policy-schedule",
        "on-call-duty-policy-user-override",
    ] {
        let page = page(&engine, "en", path).await?;
        let examples = resource(&engine, path)?.examples();
        assert_eq!(
            page.matches("<section class=\"ref-endpoint\"").count(),
            examples.len()
        );
        for example in examples {
            let id = match example.operation {
                "list" => format!("list-all-{path}"),
                other => other.to_string(),
            };
            assert!(page.contains(&format!("<a href=\"#{id}\"")), "{path}: {id}");
            let section = section(&page, &id)?;
            let method = example.method;
            for shown in [
                format!(r#"<h2 id="{id}" data-http-method="{method}""#),
                format!("curl -X {method} "),
                written(&format!("{ORIGIN}{}", example.path)),
                "data-try-it-open".to_string(),
                r#"<option value="python""#.to_string(),
                r#"data-response-status="200""#.to_string(),
            ] {
                assert!(section.contains(&shown), "{path}, {id}: {shown}");
            }
            let sent = between(section, "data-copy-body>", "</code>");
            let sent = sent.map(|sent| sent.replace("&#34;", "\"").replace("&#39;", "'"));
            let sent: Option<Value> = sent.as_deref().map(serde_json::from_str).transpose()?;
            assert_eq!(sent, example.body, "{path}, {id}");
            for (status, body) in example.refusals {
                let tab = format!(r#"<div data-response-panel="{status}" hidden dir="ltr">"#);
                let tab = between(section, &tab, "</div>").ok_or(format!("{id}: no {status}"))?;
                let words = body["error"].as_str().or(body["message"].as_str());
                let words = Value::from(words.ok_or("a refusal says why")?).to_string();
                assert!(tab.contains(&written(&words)), "{path}, {id}: {words}");
            }
        }
    }
    Ok(())
}

/// Nobody can use an example that leaves out what a create needs, sends what only OneUptime
/// writes, puts the record in the archive, or selects what no read answers.
#[test]
fn the_examples_send_and_select_what_the_server_takes() {
    let engine = reference(false);
    let mut wrong = Vec::new();
    for resource in &engine.catalog.resources {
        let fields = resource.fields();
        let is_open = |name: &str, who: WhoMay| {
            let field = fields.iter().find(|field| field.name == name);
            field.is_some_and(|field| !who(field).is_empty())
        };
        let mut say = |what: String| wrong.push(format!("{}: {what}", resource.path));
        for example in resource.examples() {
            let body = example.body.as_ref();
            for name in keys(body, "select").into_iter().chain(keys(body, "query")) {
                if name != "_id" && !is_open(name, |field| &field.read) {
                    say(format!("{} selects {name}", example.operation));
                }
            }
            let data = keys(body, "data");
            let who: WhoMay = match example.operation {
                "create" => |field| &field.create,
                "update" => |field| &field.update,
                _ => continue,
            };
            if data.is_empty() {
                say(format!("the {} is empty", example.operation));
            }
            for name in &data {
                if !is_open(name, who) || name.starts_with("archived") || *name == "isArchived" {
                    say(format!("{} sends {name}", example.operation));
                }
            }
            if example.operation == "create" {
                let required = fields.iter().filter(|field| field.is_required);
                for left_out in required.filter(|field| !data.contains(&field.name)) {
                    say(format!("the create leaves out {}", left_out.name));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The example of a monitor is one: its values are a monitor's, and each answer is in the form
/// the server gives it.
#[test]
fn the_examples_of_a_monitor_fit_a_monitor() -> TestResult {
    let engine = reference(false);
    let examples = resource(&engine, "monitor")?.examples();
    let create = example(&examples, "create")?;
    let sent = create.body.as_ref().ok_or("a create has a body")?;
    assert_eq!(sent["data"]["name"], "Production API Server");
    assert_eq!(sent["data"]["monitorType"], "API");
    let id = create.answer["_id"]
        .as_str()
        .ok_or("the answer has an ID")?;
    assert_eq!(create.answer["createdAt"]["_type"], "DateTime");
    let get = example(&examples, "get-item-by-id")?;
    assert_eq!(get.path, format!("/api/monitor/{id}/get-item"));
    assert_eq!(get.answer, create.answer);
    let list = example(&examples, "list")?;
    assert_eq!(list.path, "/api/monitor/get-list?skip=0&limit=10");
    assert_eq!(list.answer["count"], 3);
    assert_eq!(list.answer["data"].as_array().map(Vec::len), Some(3));
    let refused: Vec<u16> = list.refusals.iter().map(|(status, _)| *status).collect();
    assert_eq!(refused, [400, 401, 422]);
    Ok(())
}

/// A page lists what the API names of a record, and nothing it keeps to itself: a relation by the
/// kind of record it leads to, and what a create has to send before the rest.
#[tokio::test]
async fn a_page_lists_the_fields_the_api_has() -> TestResult {
    let engine = reference(false);
    let monitor = page(&engine, "en", "monitor").await?;
    for hidden in [
        "probeMonitorSteps",
        "incomingEmailSecretKeyHash",
        "deletedAt",
        "version",
    ] {
        assert!(row(&monitor, hidden).is_err(), "{hidden}");
    }
    let to = |path: &str, name: &str| {
        let classes = "font-medium text-accent hover:text-accent-strong hover:underline";
        format!(r#"<a href="/reference/en/{path}" class="{classes}">{name}</a>"#)
    };
    for (field, kind) in [
        (
            "labels",
            format!("Array&lt;{}&gt;</span>", to("label", "Label")),
        ),
        (
            "currentMonitorStatus",
            to("monitor-status", "Monitor Status"),
        ),
        ("monitorSteps", to("monitor-steps", "Monitor Steps")),
        ("createdAt", to("date-time", "Date")),
        ("name", "<span dir=\"ltr\">Text</span>".to_string()),
    ] {
        let row = row(&monitor, field)?;
        assert!(row.contains(&kind), "{field}: {row}");
    }
    let is_badged = |row: &str, badge: &str| row.contains(&format!("\">{badge}</span>"));
    for (field, required, read_only) in [
        ("name", true, false),
        ("monitorType", true, false),
        ("description", false, false),
        ("createdAt", false, true),
    ] {
        let row = row(&monitor, field)?;
        assert_eq!(is_badged(row, "Required"), required, "{field}");
        assert_eq!(is_badged(row, "Read only"), read_only, "{field}");
    }
    let place = |field: &str| monitor.find(&format!("model-inline-code\">{field}</code>"));
    assert!(place("monitorType") < place("description"));
    assert!(place("description") < place("createdAt"));
    let fields = resource(&engine, "monitor")?.fields().len();
    assert!(monitor.contains(&format!("Show all properties ({fields})")));
    // A default is said, where a create may leave the field out.
    let rules = page(&engine, "en", "detection-rule").await?;
    let enabled = row(&rules, "isEnabled")?;
    assert!(!is_badged(enabled, "Required"));
    assert!(enabled.contains("Default <code class=\"font-mono text-ink\">true</code>"));
    Ok(())
}

/// Which fields a create has to send (#14646): a list of other records and a secret too, and no
/// field whose value the database gives.
#[test]
fn a_required_field_is_one_a_create_has_to_send() -> TestResult {
    let engine = reference(false);
    for (path, required, left_out) in [
        ("detection-rule", &["name"][..], &["isEnabled"][..]),
        (
            "monitor",
            &["name", "monitorType"],
            &[
                "_id",
                "projectId",
                "slug",
                "isArchived",
                "currentMonitorStatusId",
            ],
        ),
        ("log-drop-filter", &["action"], &[]),
        ("log-saved-view", &["name"], &["columns", "query"]),
        ("workspace-user-group", &["onCallDutyPolicySchedules"], &[]),
        (
            "network-device-link-rule",
            &["childDeviceLabels", "parentDeviceLabels"],
            &[],
        ),
        ("status-page-s-c-i-m", &["bearerToken"], &[]),
        (
            "logs",
            &["time", "timeUnixNano"],
            &["projectId", "attributes", "_id"],
        ),
    ] {
        let fields = resource(&engine, path)?.fields();
        let is_required = |name: &&&str| {
            let field = fields.iter().find(|field| field.name == **name);
            field.is_some_and(|field| field.is_required)
        };
        let missing: Vec<_> = required.iter().filter(|name| !is_required(name)).collect();
        assert!(missing.is_empty(), "{path}: {missing:?}");
        let extra: Vec<_> = left_out.iter().filter(is_required).collect();
        assert!(extra.is_empty(), "{path}: {extra:?}");
    }
    // A secret is sent, and never read.
    let examples = resource(&engine, "status-page-s-c-i-m")?.examples();
    let token = "bearerToken";
    assert!(keys(example(&examples, "create")?.body.as_ref(), "data").contains(&token));
    assert!(!keys(example(&examples, "list")?.body.as_ref(), "select").contains(&token));
    Ok(())
}

/// Telemetry has words of its own: each column says what it holds and who may send it, a query
/// sums it up, and nothing of it can be changed.
#[tokio::test]
async fn a_telemetry_page_says_what_its_columns_hold_and_how_to_sum_them_up() -> TestResult {
    let engine = reference(false);
    let logs = page(&engine, "en", "logs").await?;
    let time = row(&logs, "time")?;
    assert!(time.contains("When was the log created?"));
    assert!(time.contains(">CreateTelemetryServiceLog</span>"));
    let aggregate = section(&logs, "aggregate")?;
    for shown in [
        "/api/logs/aggregate",
        "aggregationTimestampColumnName",
        "| P75 |",
    ] {
        assert!(aggregate.contains(shown), "{shown}");
    }
    assert!(!logs.contains("/update-item") && !logs.contains("/delete-item"));
    assert!(logs.contains("This resource cannot be updated via the API"));
    let monitor = page(&engine, "en", "monitor").await?;
    assert!(section(&monitor, "update")?.contains("/api/monitor/:id/update-item"));
    assert!(section(&monitor, "delete")?.contains("/api/monitor/:id/delete-item"));
    Ok(())
}

/// Who may do what, each permission with its title and what it allows; a master admin's resource
/// says that it takes a master key.
#[tokio::test]
async fn a_page_says_who_may_do_what() -> TestResult {
    let engine = reference(false);
    let monitor = page(&engine, "en", "monitor").await?;
    let cards = monitor
        .split_once("id=\"permissions\"")
        .ok_or("no cards")?
        .1;
    for (heading, permission, title) in [
        ("Read Permissions", "ReadProjectMonitor", "Read Monitor"),
        (
            "Create Permissions",
            "CreateProjectMonitor",
            "Create Monitor",
        ),
        ("Update Permissions", "EditProjectMonitor", "Edit Monitor"),
        (
            "Delete Permissions",
            "DeleteProjectMonitor",
            "Delete Monitor",
        ),
    ] {
        let card = between(cards, heading, "</ul>").ok_or(heading)?;
        let one = format!("<code class=\"inline-code text-xs\">{permission}</code>");
        let one = between(card, &one, "</dl>").ok_or(permission)?;
        assert!(one.contains(&format!(">{title}</dd>")), "{one}");
        let words = between(one, "<bdi>", "</bdi>").ok_or(permission)?;
        assert!(!words.trim().is_empty(), "{permission}");
    }
    let subscriber = page(&engine, "en", "status-page-subscriber").await?;
    assert!(!subscriber.contains("<bdi>Anybody, signed in or not.</bdi>"));
    let file = page(&engine, "en", "file").await?;
    assert!(file.contains("<bdi>Anybody who is signed in, for what is their own.</bdi>"));
    assert!(file.contains("<bdi>Any request of somebody signed in.</bdi>"));
    let user = page(&engine, "en", "user").await?;
    assert!(user.contains("Master Admin API Only"));
    assert!(!user.contains("Read Permissions"));
    Ok(())
}

/// What is not a resource's own name or words is in the reader's language.
#[tokio::test]
async fn a_page_is_in_its_readers_language() -> TestResult {
    let engine = reference(false);
    let german = page(&engine, "de", "monitor").await?;
    for shown in [
        "Monitor erstellen",
        "Endpunkt",
        "Erforderlich",
        "/reference/de/data-types#queries",
        "/reference/de/label",
    ] {
        assert!(german.contains(shown), "{shown}");
    }
    assert!(!german.contains("Optional Request Body"));
    Ok(())
}
