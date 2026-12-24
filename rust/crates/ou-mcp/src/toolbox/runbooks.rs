//! Runbooks: what each step does, and how the latest runs went
//! (`Common/Server/Utils/AI/Toolbox/RunbookTools.ts`).

use ou_ai::read_widgets::{Column, ReadCard, ReadWidget, Shown};
use ou_ai::setup_actions::words::{
    number as plain_number, term, text as said, PluralTemplate, Sentence,
};
use ou_sandbox::js::value::string_to_number;
use serde_json::{json, Map, Value};

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{moment_text, natural_names, object, plain, related, text, Page, Reader};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::shown::{cells_with, figure, named, yes_or_no};
use super::ToolOutput;
use crate::caller::js_trim;

/// The most runs shown beside a runbook's steps.
const MAX_RUNS: u32 = 5;

/// What a step written with a runbook credential does now: credentials are gone.
const REMOVED_CREDENTIAL_NOTE: &str = "This step was written with a runbook credential, and runbook credentials were removed: a run that reaches it fails until someone turns it into a script step on the runbook's Steps page.";

const MANUAL: &str = "Manual";

type Step = Map<String, Value>;

fn word<'a>(fields: &'a Step, key: &str) -> &'a str {
    fields.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn is_set(step: &Step, key: &str) -> bool {
    step.get(key) == Some(&Value::Bool(true))
}

/// A step's place in the run: its `order`, or 0 for one written without.
fn order_of(step: &Step) -> f64 {
    match step.get("order") {
        Some(Value::Number(order)) => order.as_f64().unwrap_or(0.0),
        Some(Value::String(order)) => {
            let order = string_to_number(order);
            if order.is_finite() {
                order
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

/// Whether a step can ask for approval: any but a Manual one, where the run stops by itself.
fn may_ask_approval(step: &Step) -> bool {
    !matches!(word(step, "type"), "" | MANUAL)
}

/// The steps as a run takes them (`parseSteps`): in their order, and an approval an older client
/// wrote after a step as the one before the next, or a Manual step at the end.
fn steps_of(steps: Option<&Value>) -> Vec<Step> {
    let mut steps: Vec<Step> = steps
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .cloned()
        .collect();
    steps.sort_by(|a, b| order_of(a).total_cmp(&order_of(b)));
    let asks_after: Vec<bool> = steps
        .iter()
        .map(|step| may_ask_approval(step) && is_set(step, "requireApproval"))
        .collect();
    for (step, asked) in steps.iter_mut().skip(1).zip(&asks_after) {
        if *asked && may_ask_approval(step) {
            step.insert("requireApprovalBeforeRunning".to_owned(), json!(true));
        }
    }
    if asks_after.last() == Some(&true) {
        steps.push(object(json!({
            "type": MANUAL,
            "title": "Approve the result",
            "description": "Check what the steps above did, then mark this step complete to finish the run.",
        })));
    }
    steps
}

/// Whether a step was written the way steps were before scripts: it names a credential.
fn names_a_credential(config: &Step) -> bool {
    let has = |key: &str| !js_trim(word(config, key)).is_empty();
    has("credentialId") && !has("script")
}

/// What a step does: its script, command, request or prompt (`describeStepInstructionWords`). The
/// configuration as it is, for a kind of step this server does not know.
fn instructions(step: &Step) -> Shown {
    let nothing = Step::new();
    let config = step
        .get("config")
        .and_then(Value::as_object)
        .unwrap_or(&nothing);
    let of = |key: &'static str| (key, said(word(config, key)));
    let words = match word(step, "type") {
        MANUAL => Sentence::plain(
            "Manual step — a responder performs this by hand (see the step title/description).",
        ),
        "JavaScript" => Sentence::of(
            "Runs JavaScript on a runner: {{script}}",
            vec![of("script")],
        ),
        "Bash" => Sentence::of("Runs bash on a runner: {{script}}", vec![of("script")]),
        "HttpRequest" if word(config, "body").is_empty() => {
            Sentence::of("HTTP {{method}} {{url}}", vec![of("method"), of("url")])
        }
        "HttpRequest" => Sentence::of(
            "HTTP {{method}} {{url}} with body: {{body}}",
            vec![of("method"), of("url"), of("body")],
        ),
        "AI" => Sentence::of("AI step with prompt: {{prompt}}", vec![of("prompt")]),
        "SSH" if names_a_credential(config) => {
            Sentence::of("Runs over SSH: {{command}}", vec![of("command")])
        }
        "SSH" => {
            let host = word(config, "host");
            let target = match word(config, "username") {
                "" => host.to_owned(),
                user => format!("{user}@{host}"),
            };
            Sentence::of(
                "Runs a bash script over SSH on {{target}}: {{script}}",
                vec![("target", said(target)), of("script")],
            )
        }
        "Kubernetes" if names_a_credential(config) => {
            let mut values = vec![
                of("action"),
                of("workloadKind"),
                of("namespace"),
                of("workloadName"),
            ];
            match config.get("replicas").and_then(Value::as_f64) {
                Some(replicas) => {
                    values.push(("replicas", plain_number(replicas)));
                    Sentence::of(
                        "Kubernetes {{action}} on {{workloadKind}} {{namespace}}/{{workloadName}} (replicas: {{replicas}})",
                        values,
                    )
                }
                None => Sentence::of(
                    "Kubernetes {{action}} on {{workloadKind}} {{namespace}}/{{workloadName}}",
                    values,
                ),
            }
        }
        "Kubernetes" => Sentence::of(
            "Runs kubectl commands on a runner: {{script}}",
            vec![of("script")],
        ),
        _ => return json!(Value::Object(config.clone()).to_string()).into(),
    };
    words.into()
}

/// A step's type, as the runbook's Steps page names it (`AI_READ_RUNBOOK_STEP_TYPES`).
const STEP_TYPES: [(&str, &str); 10] = [
    (MANUAL, "Manual checklist step"),
    ("JavaScript", "JavaScript"),
    ("HttpRequest", "HTTP request"),
    ("Bash", "Bash script"),
    ("AI", "AI step"),
    ("SSH", "SSH script"),
    ("Kubernetes", "kubectl script"),
    ("Kubectl", "kubectl command"),
    ("ResourceCommand", "Resource command"),
    ("McpProxy", "External MCP Server"),
];

/// What a runbook leaves under an answer: its steps, or its card when it has none.
fn shown(name: &str, description: Option<String>, is_enabled: bool, steps: &[Step]) -> ReadWidget {
    if steps.is_empty() {
        let state = match is_enabled {
            true => "Enabled",
            false => "Disabled",
        };
        let description = description.unwrap_or_else(|| "—".to_owned());
        return ReadCard {
            title: "Runbook".to_owned(),
            heading: match name {
                "" => "Runbook".to_owned(),
                name => name.to_owned(),
            },
            kind: "Runbook",
            line: vec![Sentence::plain(state).into()],
            facts: vec![
                (term("Description").into(), json!(description).into()),
                (term("Steps").into(), figure(0).into()),
            ],
            status_color: None,
        }
        .into();
    }
    let cells = steps
        .iter()
        .zip(1..)
        .map(|(step, number)| {
            let of = |key: &str| step.get(key).cloned().unwrap_or(Value::Null);
            vec![
                json!(number).into(),
                of("title").into(),
                named(of("type"), &STEP_TYPES),
                instructions(step),
            ]
        })
        .collect();
    let columns = [
        Column::number("stepNumber", "#"),
        Column::text("title", "Step"),
        Column::text("type", "Type"),
        Column::text("instructions", "Instructions"),
    ];
    let title = Sentence::of("Runbook: {{name}}", vec![("name", said(name))]);
    ReadWidget::table(&title, &columns, cells).noting(description)
}

/// `query_runbooks`: the project's runbooks, the newest first, or one with its steps and its
/// latest runs.
pub(super) async fn query_runbooks(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("runbookId") {
        return one_runbook(read, id).await;
    }
    let page = Page {
        limit: u32::try_from(args.number("limit", 10, 1, 25)).unwrap_or(10),
        skip: u32::try_from(args.number("skip", 0, 0, 500)).unwrap_or(0),
    };
    let runbooks = read
        .records(
            "Runbook",
            json!({}),
            json!({
                "_id": true, "name": true, "description": true, "isEnabled": true, "steps": true,
                "createdAt": true,
            }),
            json!({ "createdAt": "DESC" }),
            page,
        )
        .await?;
    let total = read.count("Runbook", Map::new()).await?;
    let rows: Vec<Row> = runbooks
        .iter()
        .map(|runbook| {
            let value = |key: &str| plain(runbook, key).cloned().unwrap_or(Value::Null);
            vec![
                ("id", value("_id")),
                ("name", value("name")),
                ("description", value("description")),
                ("stepCount", json!(steps_of(runbook.get("steps")).len())),
                ("enabled", json!(value("isEnabled") != json!(false))),
                ("createdAt", moment_text(runbook, "createdAt")),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    let is_paged = !rows.is_empty() && total > rows.len() as u64;
    let count = ("count", figure(rows.len()));
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("name", "Name"),
            Column::number("stepCount", "Steps"),
            Column::text("enabled", "Enabled"),
            Column::text("description", "Description"),
        ];
        let cells = cells_with(&rows, &columns, |key, value| match key {
            "enabled" => yes_or_no(value == json!(true)),
            _ => value.into(),
        });
        let title = Sentence::of("Runbooks ({{count}})", vec![count.clone()]);
        let table = ReadWidget::table(&title, &columns, cells);
        match is_paged {
            true => table.saying(&Sentence::of(
                "Showing {{shown}} of {{total}} runbooks",
                vec![("shown", figure(rows.len())), ("total", figure(total))],
            )),
            false => table,
        }
    });
    let label = match is_paged {
        true => {
            result.text = format!(
                "Showing rows {}\u{2013}{} of {total} total. Pass skip to page further.\n{}",
                page.skip + 1,
                page.skip as usize + rows.len(),
                result.text
            );
            Sentence::of(
                "Runbooks ({{count}} of {{total}})",
                vec![count, ("total", figure(total))],
            )
        }
        false => Sentence::of("Runbooks ({{count}} found)", vec![count]),
    };
    Ok(ToolOutput::of(result, label, CitationTarget::page("Runbooks")).showing(table))
}

async fn one_runbook(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let target = CitationTarget::page("RunbookView").with("runbookId", id);
    let runbook = read
        .records(
            "Runbook",
            json!({ "_id": id }),
            json!({
                "_id": true, "name": true, "description": true, "isEnabled": true, "steps": true,
                "createdAt": true, "labels": { "name": true },
            }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next();
    let Some(runbook) = runbook else {
        let nothing: [Row; 0] = [];
        return Ok(ToolOutput::of(
            serialize_rows(&nothing, HIDE_ALL),
            Sentence::of("Runbook {{id}}", vec![("id", said(id))]),
            target,
        ));
    };
    let steps = steps_of(runbook.get("steps"));
    // Its runs have a permission of their own: whoever reads the runbook alone still gets its
    // steps, which is what this is for.
    let runs = read
        .records(
            "RunbookExecution",
            json!({ "runbookId": id, "projectId": read.project_id() }),
            json!({
                "_id": true, "status": true, "createdAt": true, "startedAt": true,
                "completedAt": true, "failureReason": true, "triggeredByUser": { "name": true },
            }),
            json!({ "createdAt": "DESC" }),
            Page::first(MAX_RUNS),
        )
        .await
        .unwrap_or_else(|error| {
            tracing::debug!(error = %error.message, "a runbook's runs were not read");
            Vec::new()
        });

    let value = |key: &str| plain(&runbook, key).cloned().unwrap_or(Value::Null);
    let name = text(&runbook, "name").unwrap_or_default();
    let mut rows: Vec<Row> = vec![vec![
        ("section", json!("runbook")),
        ("id", value("_id")),
        ("name", value("name")),
        ("description", value("description")),
        ("enabled", json!(value("isEnabled") != json!(false))),
        ("stepCount", json!(steps.len())),
        ("labels", json!(natural_names(&runbook, "labels"))),
        ("createdAt", moment_text(&runbook, "createdAt")),
    ]];
    rows.extend(steps.iter().zip(1..).map(|(step, number)| {
        let of = |key: &str| step.get(key).cloned().unwrap_or(Value::Null);
        let no_longer_runs = matches!(word(step, "type"), "SSH" | "Kubernetes")
            && step
                .get("config")
                .and_then(Value::as_object)
                .is_some_and(names_a_credential);
        let asks_first = may_ask_approval(step) && is_set(step, "requireApprovalBeforeRunning");
        vec![
            ("section", json!("step")),
            ("stepNumber", json!(number)),
            ("title", of("title")),
            ("type", of("type")),
            ("description", of("description")),
            ("instructions", instructions(step).english()),
            (
                "noLongerRuns",
                json!(no_longer_runs.then_some(REMOVED_CREDENTIAL_NOTE)),
            ),
            (
                "requireApprovalBeforeRunning",
                json!(asks_first.then_some(true)),
            ),
            (
                "continueOnFailure",
                json!(is_set(step, "continueOnFailure").then_some(true)),
            ),
        ]
    }));
    rows.extend(runs.iter().map(|run| {
        let value = |key: &str| plain(run, key).cloned().unwrap_or(Value::Null);
        vec![
            ("section", json!("recent_execution")),
            ("executionId", value("_id")),
            ("status", value("status")),
            (
                "triggeredBy",
                json!(related(run, "triggeredByUser", "name")
                    .unwrap_or_else(|| "Automation".to_owned())),
            ),
            ("createdAt", moment_text(run, "createdAt")),
            ("startedAt", moment_text(run, "startedAt")),
            ("completedAt", moment_text(run, "completedAt")),
            ("failureReason", value("failureReason")),
        ]
    }));
    let label = Sentence::counting(
        PluralTemplate {
            one: "Runbook \"{{name}}\" ({{count}} step)",
            other: "Runbook \"{{name}}\" ({{count}} steps)",
        },
        i64::try_from(steps.len()).unwrap_or(i64::MAX),
        vec![("name", said(name.as_str()))],
    );
    let is_enabled = value("isEnabled") != json!(false);
    let shown = shown(&name, text(&runbook, "description"), is_enabled, &steps);
    Ok(ToolOutput::of(serialize_rows(&rows, HIDE_ALL), label, target).showing(Some(shown)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_read_as_a_run_takes_them() {
        let steps = steps_of(Some(&json!([
            { "title": "Restart", "type": "Bash", "order": "2", "requireApproval": true },
            { "title": "Look", "type": "AI", "order": 1, "requireApproval": true },
            "not a step",
            { "title": "Watch", "type": "Manual" },
        ])));
        let read: Vec<(&str, bool)> = steps
            .iter()
            .map(|step| {
                (
                    word(step, "title"),
                    is_set(step, "requireApprovalBeforeRunning"),
                )
            })
            .collect();
        // The approval after Look is the one before Restart, and the last is a step of its own.
        assert_eq!(
            read,
            [
                ("Watch", false),
                ("Look", false),
                ("Restart", true),
                ("Approve the result", false)
            ]
        );
        assert!(steps_of(Some(&json!({ "a": 1 }))).is_empty());
        assert!(steps_of(None).is_empty());
    }

    #[test]
    fn a_step_says_what_it_does() {
        for (step, wanted) in [
            (
                json!({ "type": "HttpRequest", "config": { "method": "POST", "url": "https://a.test", "body": "{}" } }),
                "HTTP POST https://a.test with body: {}",
            ),
            (
                json!({ "type": "SSH", "config": { "host": "web-1", "username": "ops", "script": "uptime" } }),
                "Runs a bash script over SSH on ops@web-1: uptime",
            ),
            (
                json!({ "type": "SSH", "config": { "credentialId": "c1", "command": "uptime" } }),
                "Runs over SSH: uptime",
            ),
            (
                json!({ "type": "Kubernetes", "config": { "credentialId": "c1", "action": "scale", "workloadKind": "Deployment", "namespace": "shop", "workloadName": "web", "replicas": 3 } }),
                "Kubernetes scale on Deployment shop/web (replicas: 3)",
            ),
            (
                json!({ "type": "Quantum", "config": { "qubits": 3 } }),
                "{\"qubits\":3}",
            ),
            (json!({ "type": "Bash" }), "Runs bash on a runner: "),
        ] {
            assert_eq!(instructions(&object(step)).english(), wanted);
        }
    }
}
