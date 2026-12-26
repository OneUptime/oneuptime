//! The pages against what the Node.js server's own builders answered (`node_answers.json`): each
//! case is a call its tests made, under the name of the test, with the answer that test held to.
//! A page's answer is kept without what it does not say: zeros, empty lists, and days on which
//! nothing happened.

use std::sync::LazyLock;

use serde::de::DeserializeOwned;
use serde_json::json;

use super::answer::{Insight, InsightKind, Tone};
use super::insights::{behind_the_trouble, ranked, Shared};
use super::problems::{parts, problem_key, public_key, time_of_day, without_series};
use super::*;

static NODE: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("node_answers.json")).unwrap_or_default());

/// The recorded calls of one kind, of which there are `count`.
fn cases(kind: &str, count: usize) -> &'static [Value] {
    let cases = NODE[kind].as_array().map(Vec::as_slice).unwrap_or_default();
    assert_eq!(cases.len(), count, "{kind}");
    cases
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

fn texts(value: &Value) -> Vec<String> {
    list(value).filter_map(text).collect()
}

fn time(value: &Value) -> Option<DateTime<Utc>> {
    value.as_str()?.parse().ok()
}

fn number(value: &Value) -> usize {
    let number = value.as_u64().map(usize::try_from);
    number.and_then(Result::ok).unwrap_or_default()
}

fn read<T: DeserializeOwned>(value: &Value) -> Result<Vec<T>, serde_json::Error> {
    list(value).cloned().map(serde_json::from_value).collect()
}

fn names(value: &Value) -> HashMap<String, String> {
    let names = value.as_object().into_iter().flatten();
    names
        .filter_map(|(id, name)| Some((id.clone(), text(name)?)))
        .collect()
}

fn kind(value: &Value) -> SubjectKind {
    serde_json::from_value(value.clone()).unwrap_or(SubjectKind::Incident)
}

fn subject(value: &Value) -> Subject {
    Subject {
        kind: kind(&value["kind"]),
        id: text(&value["id"]).unwrap_or_default(),
        title: text(&value["title"]),
        number: value["number"].as_i64(),
        number_with_prefix: text(&value["numberWithPrefix"]),
        monitor_ids: texts(&value["monitorIds"]),
        service_ids: texts(&value["serviceIds"]),
        series_labels: value["seriesLabels"].as_object().cloned(),
        created_at: time(&value["createdAt"]),
    }
}

fn investigation(value: &Value) -> Investigation {
    Investigation {
        ai_run_id: text(&value["aiRunId"]).unwrap_or_default(),
        status: text(&value["status"]),
        created_at: time(&value["createdAt"]).unwrap_or_default(),
        completed_at: time(&value["completedAt"]),
        tldr: text(&value["tldr"]),
        report_summary: text(&value["reportSummary"]),
        next_step: text(&value["nextStep"]),
        human_verdict: text(&value["humanVerdict"]),
        auto_grade: text(&value["autoGrade"]),
        subject_id: text(&value["subjectId"]),
    }
}

fn fix(value: &Value) -> Fix {
    let verification = value["verificationStatus"].as_str();
    Fix {
        status: value["status"]
            .as_str()
            .and_then(SuggestionStatus::from_value),
        verification_status: verification.and_then(VerificationStatus::from_value),
        created_at: time(&value["createdAt"]).unwrap_or_default(),
        approved_at: time(&value["approvedAt"]),
        approved_from: text(&value["approvedFrom"]),
        subject_id: text(&value["subjectId"]),
        is_first_approved_by_reader: value["isFirstApprovedByReader"] == true,
    }
}

/// The cluster of the tests, by the labels that name it.
fn scope(value: &Value) -> Option<Scope> {
    let usual = [
        "resource.oneuptime.kubernetes.cluster.id",
        "oneuptime.kubernetes.cluster.id",
        "resource.k8s.cluster.name",
        "k8s.cluster.name",
    ];
    let its_keys = |labels: &Value| {
        let labels = texts(labels);
        let keys = usual.into_iter();
        keys.filter(|key| labels.iter().any(|label| label == key))
            .collect()
    };
    match value {
        Value::Null => None,
        Value::Object(scope) => Some(Scope {
            label_keys: its_keys(&scope["labelKeys"]),
            names: texts(&scope["names"]),
        }),
        _ => Some(Scope {
            label_keys: usual.to_vec(),
            names: vec!["oneuptime-test".to_string()],
        }),
    }
}

fn input(value: &Value) -> Result<Input, serde_json::Error> {
    let commands = &value["commands"];
    let count = |of: &str| commands[of].as_i64().unwrap_or_default().max(0);
    Ok(Input {
        now: time(&value["now"]).unwrap_or_default(),
        subjects: list(&value["subjects"])
            .map(subject)
            .map(|subject| (subject.id.clone(), subject))
            .collect(),
        occurrence_ids: texts(&value["occurrenceIds"]),
        investigations: list(&value["investigations"]).map(investigation).collect(),
        fixes: list(&value["fixes"]).map(fix).collect(),
        commands: Commands {
            total: count("total"),
            failed: count("failed"),
            timed_out: count("timedOut"),
            failed_commands: read(&commands["failedCommands"])?,
        },
        preventive_insights: read(&value["preventiveInsights"])?,
        scope: scope(&value["scope"]),
        is_partial: value["isPartial"] == true,
    })
}

/// What an answer says, as the recorded ones say it.
fn brief(value: Value) -> Value {
    let says_nothing = |value: &Value| match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(true) => false,
    };
    match value {
        Value::Array(items) => items.into_iter().map(brief).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| (name, brief(value)))
            .filter(|(_, value)| !says_nothing(value))
            .collect(),
        value => value,
    }
}

/// A page's answer as the recorded ones are kept.
fn page(answer: impl serde::Serialize) -> Result<Value, serde_json::Error> {
    let mut answer = serde_json::to_value(answer)?;
    if let Some(answer) = answer.as_object_mut() {
        for of_every_page in ["windowInDays", "windowStart", "generatedAt"] {
            assert!(answer.remove(of_every_page).is_some(), "{of_every_page}");
        }
    }
    if let Some(days) = answer["trend"].as_array_mut() {
        days.retain(|day| day["investigations"] != 0 || day["fixes"] != 0);
    }
    Ok(brief(answer))
}

#[test]
fn a_cluster_and_a_resource_read_as_nodes_do() -> Result<(), serde_json::Error> {
    for case in cases("pages", 88) {
        let answer = page(build(&input(&case["input"])?))?;
        assert_eq!(answer, case["answer"], "{}", case["test"]);
    }
    Ok(())
}

#[test]
fn a_projects_incidents_and_alerts_read_as_nodes_do() -> Result<(), serde_json::Error> {
    for case in cases("projects", 64) {
        let asked = &case["input"];
        let fix_task = |task: &Value| FixTask {
            status: text(&task["status"]),
            created_at: time(&task["createdAt"]).unwrap_or_default(),
            subject_id: text(&task["subjectId"]).unwrap_or_default(),
        };
        let answer = build_for_project(ProjectInput {
            kind: kind(&asked["kind"]),
            activity: input(&asked["activity"])?,
            are_fixes_hidden: asked["areFixesHidden"] == true,
            fix_tasks: list(&asked["fixTasks"]).map(fix_task).collect(),
            monitor_names: names(&asked["monitorNames"]),
            service_names: names(&asked["serviceNames"]),
            subjects_in_window: number(&asked["subjectsInWindow"]),
            not_investigated: names(&asked["notInvestigated"]),
        });
        assert_eq!(page(answer)?, case["answer"], "{}", case["test"]);
    }
    Ok(())
}

/// A page on which nothing happened says so: with zeros, with empty lists, and with every day of
/// its thirty.
#[test]
fn an_empty_page_counts_every_day() -> Result<(), serde_json::Error> {
    let case = &cases("whole", 1)[0];
    let nothing = json!({ "now": case["now"], "scope": "usual" });
    let answer = serde_json::to_value(build(&input(&nothing)?))?;
    assert_eq!(answer, case["answer"]);
    Ok(())
}

#[test]
fn a_problem_is_told_by_its_monitors_or_its_title() {
    for case in cases("titles", 11) {
        let title = case["title"].as_str().unwrap_or_default();
        let told = without_series(title, case["labels"].as_object());
        assert_eq!(told, case["answer"], "{}", case["test"]);
    }
    for case in cases("problemKeys", 12) {
        let key = problem_key(&subject(&case["subject"]));
        assert_eq!(key, case["answer"], "{}", case["test"]);
    }
    for case in cases("publicKeys", 5) {
        let key = case["key"].as_str().unwrap_or_default();
        assert_eq!(public_key(key), case["answer"], "{key}");
    }
}

#[test]
fn the_parts_of_a_cluster_are_what_its_labels_name() {
    for case in cases("parts", 8) {
        let scope = scope(&case["scope"]);
        let parts = parts(case["labels"].as_object(), scope.as_ref());
        assert_eq!(json!(parts), case["answer"], "{}", case["test"]);
    }
}

#[test]
fn what_came_up_is_grouped_into_problems() -> Result<(), serde_json::Error> {
    for case in cases("occurrences", 7) {
        let input = input(&case["input"])?;
        let window = Window::of(&input);
        let came_up = window.occurrences.iter().map(|one| {
            let at = crate::daily_limits::to_iso_string(one.at);
            json!([one.subject.id, at, one.problem_key])
        });
        let came_up: Value = came_up.collect();
        assert_eq!(came_up, case["answer"], "{}", case["test"]);
    }
    for case in cases("groups", 4) {
        let input = input(&case["input"])?;
        let window = Window::of(&input);
        let grouped = window.groups().into_iter().map(|group| {
            let runs = group.runs.iter().map(|(run, _)| run.ai_run_id.as_str());
            json!([group.key, runs.collect::<Vec<_>>()])
        });
        let grouped: Value = grouped.collect();
        assert_eq!(grouped, case["answer"], "{}", case["test"]);
    }
    for case in cases("runsNeedingReport", 7) {
        let runs = runs_needing_report(&input(&case["input"])?);
        assert_eq!(json!(runs), case["answer"], "{}", case["test"]);
    }
    Ok(())
}

#[test]
fn a_time_of_day_is_told_when_a_problem_keeps_to_one() {
    for case in cases("timesOfDay", 9) {
        let times: Vec<DateTime<Utc>> = list(&case["times"]).filter_map(time).collect();
        assert_eq!(
            json!(time_of_day(&times)),
            case["answer"],
            "{}",
            case["test"]
        );
    }
}

struct Seen {
    occurrences: usize,
    problems: usize,
}

impl Shared for Seen {
    fn occurrence_count(&self) -> usize {
        self.occurrences
    }

    fn problem_count(&self) -> usize {
        self.problems
    }
}

#[test]
fn one_thing_stands_out_of_several_problems() {
    for case in cases("behindTheTrouble", 11) {
        let seen = |one: &Value| Seen {
            occurrences: number(&one[0]),
            problems: number(&one[1]),
        };
        let shared: Vec<Seen> = list(&case["shared"]).map(seen).collect();
        let found = behind_the_trouble(&shared, number(&case["occurrences"]));
        let place = found.and_then(|found| shared.iter().position(|one| std::ptr::eq(one, found)));
        assert_eq!(json!(place), case["answer"], "{}", case["test"]);
    }
}

#[test]
fn the_most_important_insight_comes_first() -> Result<(), serde_json::Error> {
    for case in cases("ranked", 6) {
        let mut insights = Vec::new();
        for (place, one) in list(&case["insights"]).enumerate() {
            let (tone, kind, count): (Tone, InsightKind, usize) =
                serde_json::from_value(one.clone())?;
            insights.push(Insight {
                kind,
                tone,
                count,
                title: Some(place.to_string()),
                ..Insight::default()
            });
        }
        let places = ranked(insights).into_iter();
        let places = places.filter_map(|insight| insight.title?.parse::<usize>().ok());
        let places: Vec<usize> = places.collect();
        assert_eq!(json!(places), case["answer"], "{}", case["test"]);
    }
    Ok(())
}
