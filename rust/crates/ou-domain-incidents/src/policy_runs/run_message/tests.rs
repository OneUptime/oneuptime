use super::reading::{BesideRows, LevelRow, NotificationRow, RecordRow, RunRow, RunRows, StepRow};
use super::run::{OnCallRun, RecordTaken};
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
/// written by running them. Of a run that reached nobody a phone shows who paged too, which Node
/// left out.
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
            beside: BesideRows::default(),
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

/// The case `name` of the recorded runs, with what is on its record beside it.
fn beside(name: &str, beside: BesideRows) -> Result<Says, Box<dyn std::error::Error>> {
    let cases: Vec<Case> = serde_json::from_str(RUNS)?;
    let case = cases.into_iter().find(|case| case.name == name);
    let (_, mut rows, _) = case.ok_or("the case is recorded")?.rows();
    rows.beside = beside;
    let run = rows.to_run(RUN, &dashboard());
    Ok(says(run.ok_or("it pages about a record")?, None).ok_or("nothing is said")?)
}

/// What a chat shows of `markdown`, without where its links lead.
fn shown(markdown: &str) -> String {
    let mut shown = String::new();
    let mut rest = markdown;
    while let Some((before, (_, after))) = rest
        .split_once("](")
        .and_then(|(before, link)| Some((before, link.split_once(')')?)))
    {
        shown.push_str(before);
        rest = after;
    }
    (shown + rest).replace(['[', '*'], "")
}

/// The run of `pager` about the same record, in `status`, with its steps.
fn another(
    pager: &Value,
    status: &str,
    steps: &Value,
) -> Result<(RunRow, Vec<StepRow>), serde_json::Error> {
    let mut run = json!({ "status": status, "statusMessage": "" });
    if let (Some(run), Some(pager)) = (run.as_object_mut(), pager.as_object()) {
        run.extend(pager.clone());
    }
    Ok((
        serde_json::from_value(run)?,
        serde_json::from_value(steps.clone())?,
    ))
}

/// A run says what it did itself. While somebody has the record, or another run pages somebody
/// about it, a run that leaves nobody on it names them, and asks nobody to take it or to page.
#[test]
fn a_run_that_leaves_nobody_on_the_record_names_who_else_is_on_it() -> TestResult {
    let database = json!({ "onCallDutyPolicyId": RUN, "policyName": "Database" });
    let sent = |number: u128, name: &str, status: &str| {
        let user = Uuid::from_u128(number);
        json!({ "status": status, "alertSentToUserId": user, "alertSentToName": name })
    };
    // Cho has escalated it, and Dee has the page of another run.
    let steps = json!([
        sent(1, "Ben", "Notification Sent"),
        sent(2, "Cho", "Passed On"),
        sent(3, "Dee", "Already Paged"),
        sent(4, "Eli", "Started"),
    ]);
    let paging = || another(&database, "Executing", &steps);
    let starting = || another(&database, "Scheduled", &json!([]));
    let observers = json!({ "policyName": "Watchers", "isObserverPage": true });
    let watched = json!([sent(5, "Fay", "Notification Sent")]);
    let gus = json!({ "triggeredByUserId": RUN, "triggeredByName": "Gus" });
    let answered_by_ben = || BesideRows {
        taken: Some(RecordTaken::Acknowledged {
            by: Some("Ben".to_owned()),
        }),
        // Whoever has it comes before who is paged about it.
        runs: paging().into_iter().collect(),
        has_paged_somebody: true,
    };
    let while_others = |runs: Vec<(RunRow, Vec<StepRow>)>| BesideRows {
        taken: None,
        runs,
        has_paged_somebody: true,
    };
    let taken = |taken: RecordTaken| BesideRows {
        taken: Some(taken),
        ..BesideRows::default()
    };
    let away = "(Ana: could not be paged (No phone number); Ben: away until {{DATE(2027-01-04T08:00:00Z, SHORT)}} at {{TIME(2027-01-04T08:00:00Z)}}; Cho: not paged; nobody was on call in schedule Primary; team SRE has no members)";
    let by_gus = format!("⚠️ Gus could not reach anyone for Incident INC-8 {away}.");
    let by_gus = by_gus.as_str();
    let by_primary =
        "⚠️ Primary paged nobody for Incident INC-8: none of its escalation rules reached anyone.";
    let archived = "⏹️ Primary stopped paging for Incident INC-8 because the policy was archived.";
    let policy = "no level had anybody to page";
    let person = "a person's page reached nobody";

    // The case, what is beside it, the alarm, and what is said after it, there and on a phone.
    let cases = [
        (
            policy,
            answered_by_ben(),
            by_primary,
            "Ben acknowledged the incident already.",
            "Primary could not reach anyone for Incident INC-8.",
        ),
        (
            person,
            answered_by_ben(),
            by_gus,
            "Ben acknowledged the incident already.",
            "Gus could not reach anyone for Incident INC-8.",
        ),
        (
            person,
            taken(RecordTaken::Acknowledged { by: None }),
            by_gus,
            "The incident is acknowledged already.",
            "Gus could not reach anyone for Incident INC-8.",
        ),
        (
            person,
            taken(RecordTaken::Resolved),
            by_gus,
            "The incident is resolved already.",
            "Gus could not reach anyone for Incident INC-8.",
        ),
        (
            policy,
            while_others(vec![paging()?]),
            by_primary,
            "Database is paging Ben and Eli.",
            "Primary could not reach anyone for Incident INC-8.",
        ),
        (
            policy,
            while_others(vec![
                starting()?,
                another(&gus, "Executing", &watched)?,
                another(&observers, "Executing", &watched)?,
            ]),
            by_primary,
            "Database is still paging. Gus is paging Fay.",
            "Primary could not reach anyone for Incident INC-8.",
        ),
        (
            "the policy was archived",
            while_others(vec![paging()?]),
            archived,
            "Database is paging Ben and Eli.",
            "Primary stopped paging for Incident INC-8: the policy was archived.",
        ),
        (
            "it failed part way",
            while_others(vec![paging()?]),
            "❌ Primary stopped paging for Incident INC-8 before anyone acknowledged: The database is down.",
            "Database is paging Ben and Eli.",
            "Primary stopped paging for Incident INC-8 before anyone acknowledged.",
        ),
        (
            "everybody escalated it",
            answered_by_ben(),
            "⚠️ Everybody paged by Primary for Incident INC-8 escalated it (Ana and Ben).",
            "Ben acknowledged the incident already.",
            "Everybody paged by Primary for Incident INC-8 escalated it.",
        ),
    ];
    for (name, rows, alarm, other, on_a_phone) in cases {
        let told = beside(name, rows)?;
        let ending = told.alarms.last().ok_or("it is no alarm")?;
        assert_eq!(
            shown(&ending.markdown),
            format!("{alarm} {other}"),
            "{name}"
        );
        assert_eq!(ending.text, format!("{on_a_phone} {other}"), "{name}");
        let message = shown(&told.markdown);
        assert!(!message.contains("Nobody could take"), "{name}: {message}");
        // The message of somebody's own page ends with what an alarm of it says.
        assert_eq!(message.contains(other), name == person, "{name}: {message}");
        assert!(
            !message.contains("page someone yourself"),
            "{name}: {message}"
        );
    }
    Ok(())
}

/// Nobody else is on the record: the messages ask for somebody as ever. That nobody was paged for
/// it is said only as long as no other run paged anybody, and that nobody will be only while none
/// waits to page.
#[test]
fn a_run_that_leaves_nobody_on_the_record_asks_for_somebody() -> TestResult {
    let to_do = "Check who is on call, or page someone yourself.";
    let policy = "no level had anybody to page";
    let ended = || BesideRows {
        has_paged_somebody: true,
        ..BesideRows::default()
    };
    let waiting = || {
        let pager = json!({ "onCallDutyPolicyId": RUN, "policyName": "Database" });
        another(&pager, "Waiting", &json!([])).map(|run| BesideRows {
            runs: vec![run],
            ..BesideRows::default()
        })
    };
    let alone = "Nobody was paged for Incident INC-8";
    let of_policy = format!("⚠️ {alone}: no escalation rule of Primary reached anyone. {to_do}");
    let on_a_phone = format!("{alone}: Primary could not reach anyone");
    let archived = "⏹️ Primary stopped paging for Incident INC-8 because the policy was archived.";
    for (name, rows, alarm, text) in [
        (policy, BesideRows::default(), of_policy.clone(), on_a_phone.as_str()),
        (policy, waiting()?, of_policy, on_a_phone.as_str()),
        (
            policy,
            ended(),
            format!("⚠️ Primary paged nobody for Incident INC-8: none of its escalation rules reached anyone. {to_do}"),
            "Primary could not reach anyone for Incident INC-8",
        ),
        (
            "the policy was archived",
            ended(),
            format!("{archived} Nobody else will be paged: someone needs to take it."),
            "Primary stopped paging for Incident INC-8: the policy was archived",
        ),
        (
            "the policy was archived",
            waiting()?,
            format!("{archived} Nobody else is being paged now: someone needs to take it."),
            "Primary stopped paging for Incident INC-8: the policy was archived",
        ),
    ] {
        let told = beside(name, rows)?;
        let ending = told.alarms.last().ok_or("it is no alarm")?;
        assert_eq!(shown(&ending.markdown), alarm, "{name}");
        assert_eq!(ending.text, text, "{name}");
    }
    Ok(())
}
