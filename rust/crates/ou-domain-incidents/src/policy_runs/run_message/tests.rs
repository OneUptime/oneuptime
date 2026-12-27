use super::reading::{LevelRow, NotificationRow, RecordRow, RunRow, RunRows, StepRow};
use super::run::OnCallRun;
use crate::policy_runs::page_endings::page_answered_message;
use ou_db_pg::workspace_messaging::OnCallRunEnding;
use ou_model_hooks::DashboardUrl;
use ou_notifications::{set_installation_brand, InstallationBrand};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::{uuid, Uuid};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Runs, and what Node's `OnCallPolicyRunMessage` and `OnCallPolicyRunMessageView` said of each:
/// written by running them.
const RUNS: &str = include_str!("../../../tests/fixtures/on_call_runs.json");

const RUN: Uuid = uuid!("00000000-0000-4000-8000-000000000002");

fn dashboard() -> DashboardUrl {
    DashboardUrl::new(true, "oneuptime.example.com")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    run: RunRow,
    levels: Vec<LevelRow>,
    steps: Vec<StepRow>,
    notifications: Vec<NotificationRow>,
    record: RecordRow,
    is_somebody_on_it: bool,
    /// Nothing while the run has paged nobody.
    says: Option<Says>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Says {
    ending: Option<Ending>,
    markdown: String,
    text: String,
    markdown_where_paged: String,
    text_where_paged: String,
    alarms: Vec<Alarm>,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Ending {
    outcome: String,
    detail: Option<String>,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Alarm {
    key: String,
    markdown: String,
    text: String,
}

fn says(mut run: OnCallRun, told_as: Option<&OnCallRunEnding>) -> Option<Says> {
    if !run.has_started {
        return None;
    }
    let ending = run
        .keep_ending(told_as)
        .map(|OnCallRunEnding { outcome, detail }| Ending { outcome, detail });
    let alarms = run.alarms();
    Some(Says {
        ending,
        markdown: run.markdown(false),
        text: run.plain_text(false),
        markdown_where_paged: run.markdown(true),
        text_where_paged: run.plain_text(true),
        alarms: alarms
            .into_iter()
            .map(|alarm| Alarm {
                key: alarm.key,
                markdown: alarm.markdown,
                text: alarm.text,
            })
            .collect(),
    })
}

impl Case {
    fn rows(self) -> (String, RunRows, Option<Says>) {
        let rows = RunRows {
            run: self.run,
            levels: self.levels,
            steps: self.steps,
            notifications: self.notifications,
            record: self.record,
            is_somebody_on_it: self.is_somebody_on_it,
        };
        (self.name, rows, self.says)
    }

    fn read(self) -> (String, Option<OnCallRun>, Option<Says>) {
        let (name, rows, says) = self.rows();
        (name, rows.to_run(RUN, &dashboard()), says)
    }
}

fn are_told_as_node_told_them(cases: Vec<Case>) -> TestResult {
    assert!(cases.len() > 60, "{}", cases.len());
    for case in cases {
        let (name, run, node_says) = case.read();
        let run = run.ok_or_else(|| format!("{name}: it pages about a record"))?;
        assert_eq!(says(run, None), node_says, "{name}");
    }
    Ok(())
}

#[test]
fn a_run_is_told_as_node_told_it() -> TestResult {
    are_told_as_node_told_them(serde_json::from_str(RUNS)?)
}

/// An older version of this server wrote place 0 for a run that had begun no level.
#[test]
fn a_run_at_place_0_has_begun_no_level() -> TestResult {
    let mut cases: Vec<Value> = serde_json::from_str(RUNS)?;
    let mut begun_none = 0;
    for run in cases.iter_mut().filter_map(|case| case.get_mut("run")) {
        let level = [
            "lastExecutedEscalationRuleId",
            "lastExecutedEscalationRuleOrder",
        ];
        if level.iter().all(|column| run[*column].is_null()) {
            run["lastExecutedEscalationRuleOrder"] = json!(0);
            begun_none += 1;
        }
    }
    assert!(begun_none > 30, "{begun_none}");
    are_told_as_node_told_them(serde_json::from_value(Value::Array(cases))?)
}

/// An installation that goes by a name of its own is named by it: as who paged, and where every
/// step is read.
#[test]
fn a_run_is_told_in_the_installations_name() -> TestResult {
    set_installation_brand(Arc::new(|| InstallationBrand {
        product_name: Some("Acme Ops".to_owned()),
        ..InstallationBrand::default()
    }));
    let cases: Vec<Case> = serde_json::from_str(RUNS)?;
    let mut paged_by_itself = 0;
    for case in cases {
        let (name, run, node_says) = case.read();
        let run = run.ok_or_else(|| format!("{name}: it pages about a record"))?;
        let told = says(run, None).map(|says| (says.markdown, says.text));
        let expected = node_says.map(|says| {
            let named = |said: String| said.replace("OneUptime", "Acme Ops");
            (named(says.markdown), named(says.text))
        });
        assert_eq!(told, expected, "{name}");
        paged_by_itself +=
            usize::from(told.is_some_and(|(_, text)| text.starts_with("Acme Ops is paging")));
    }
    assert_eq!(paged_by_itself, 1);
    Ok(())
}

/// Somebody resolves a record that a policy stopped paging about as it was acknowledged: a page
/// whose delivery ends late draws the message again, which goes on to say what it said.
#[test]
fn a_run_that_is_over_is_told_as_it_was_first() -> TestResult {
    let cases: Vec<Case> = serde_json::from_str(RUNS)?;
    let case = cases
        .into_iter()
        .find(|case| case.name == "the record was acknowledged another way")
        .ok_or("the case is recorded")?;
    let (_, run, node_says) = case.read();
    let mut run = run.ok_or("it pages about a record")?;
    let first = node_says
        .as_ref()
        .and_then(|says| says.ending.as_ref())
        .map(|Ending { outcome, detail }| OnCallRunEnding {
            outcome: outcome.clone(),
            detail: detail.clone(),
        })
        .ok_or("it is over")?;
    run.outcome_detail = Some("Resolved".to_owned());
    assert_ne!(says(run.clone(), None), node_says);
    assert_eq!(says(run, Some(&first)), node_says);
    Ok(())
}

/// Whoever answered a page about a record that somebody else acknowledged before is not said to
/// have acknowledged the record.
#[test]
fn a_run_whose_page_was_answered_says_no_more_than_that() -> TestResult {
    let mut cases: Vec<Value> = serde_json::from_str(RUNS)?;
    let case = cases
        .iter_mut()
        .find(|case| case["name"] == "somebody it paged acknowledged")
        .ok_or("the case is recorded")?;
    case["run"]["statusMessage"] = json!(page_answered_message("Ana (ana@example.com)"));
    let (_, run, acknowledged) = serde_json::from_value::<Case>(case.take())?.read();
    let run = run.ok_or("it pages about a record")?;
    let expected = acknowledged.map(|says| {
        let page_only = |said: String| {
            said.replace("** acknowledged **", "** acknowledged the page for **")
                .replace("Ana acknowledged ", "Ana acknowledged the page for ")
        };
        Says {
            ending: Some(Ending {
                outcome: "PageAnswered".to_owned(),
                detail: None,
            }),
            markdown: page_only(says.markdown),
            text: page_only(says.text),
            markdown_where_paged: page_only(says.markdown_where_paged),
            text_where_paged: page_only(says.text_where_paged),
            alarms: says.alarms,
        }
    });
    let told = says(run, None);
    assert_eq!(told, expected);
    let text = told.ok_or("it has paged somebody")?.text;
    assert!(
        text.starts_with("Ana acknowledged the page for Incident INC-8"),
        "{text}"
    );
    Ok(())
}

/// The message of a run whose record is deleted says so. It links to no page that is gone with the
/// record and says of nobody that they are being paged now. Nobody has to take the record any more,
/// so nothing it says is an alarm.
#[test]
fn a_run_says_that_its_record_was_deleted() -> TestResult {
    let primary_stopped = "Incident INC-8 was deleted, so Primary stopped paging";
    let primary_paged_nobody = "Incident INC-8 was deleted, so Primary did not page anyone";
    let mut left: Vec<(&str, &str)> = vec![
        ("the first level is paged", primary_stopped),
        ("an earlier level reached nobody", primary_stopped),
        ("the only level paged nobody", primary_paged_nobody),
        ("it waits for OneUptime AI", primary_paged_nobody),
        (
            "a person pages a team",
            "Alert ALR-12 was deleted, so paging stopped",
        ),
        (
            "a team of observers is paged",
            "Incident Episode IE-3 was deleted, so paging stopped: Heads up",
        ),
        (
            "a workflow pages",
            "Incident INC-8 was deleted, so workflow Page *SRE* stopped paging",
        ),
    ];
    let cases: Vec<Case> = serde_json::from_str(RUNS)?;
    for case in cases {
        let (name, rows, _) = case.rows();
        let Some(place) = left.iter().position(|(told, _)| *told == name) else {
            continue;
        };
        let (_, text) = left.remove(place);
        let run = rows
            .into_run_of_deleted(RUN, &dashboard())
            .ok_or("no run")?;
        let told = says(run, None).ok_or("nothing is said")?;
        assert_eq!(told.text, text, "{name}");
        let record = text.split(" was deleted").next().unwrap_or_default();
        let start = format!("🗑️ **{record}** was deleted, so ");
        assert!(told.markdown.starts_with(&start), "{name}: {told:?}");
        for gone in ["execution-logs", "See every step", "being paged now"] {
            assert!(!told.markdown.contains(gone), "{name}: {told:?}");
        }
        assert_eq!(told.alarms, [], "{name}");
        let ending = Ending {
            outcome: "RecordDeleted".to_owned(),
            detail: None,
        };
        assert_eq!(told.ending, Some(ending), "{name}");
    }
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}
