//! What a question is sent, by its words, its page and what was said before it, and how an
//! answer reaches the rest.

use super::*;
use crate::toolbox::{
    build_full_toolbox_definitions, ALL_AI_READ_TOOL_NAMES, ALL_AI_WRITE_TOOL_NAMES,
};

/// A question of each area, with a tool its answer needs: several ask in words of their own.
const QUESTIONS: [(&str, &str); 34] = [
    ("Which monitors are down?", "query_monitors"),
    (
        "Tell me when example.com stops answering",
        "set_up_website_monitoring",
    ),
    (
        "Watch the SSL certificate on api.example.com",
        "set_up_monitor",
    ),
    ("What happened in INC-42?", "get_incident_timeline"),
    (
        "Declare an incident: checkout is down for all customers",
        "create_incident",
    ),
    (
        "Raise an alert that the disk of web-01 is nearly full",
        "create_alert",
    ),
    ("Which alerts are firing?", "query_alerts"),
    ("Who is on call tonight?", "get_on_call_status"),
    (
        "Page the payments on-call for the checkout incident",
        "page_on_call_policy",
    ),
    (
        "Text me, then call me after five minutes",
        "set_how_to_reach_me",
    ),
    (
        "Which announcements did we post last month?",
        "query_status_page_announcements",
    ),
    (
        "Publish a status page for checkout and the API",
        "publish_status_page",
    ),
    (
        "Is any maintenance planned this week?",
        "query_scheduled_maintenance",
    ),
    ("How much error budget is left?", "query_slos"),
    ("Create a 99.9% SLO for checkout", "set_up_slo"),
    (
        "When did the error logs of checkout start?",
        "log_histogram",
    ),
    ("What was the CPU of web-01 yesterday?", "query_metrics"),
    ("Is this latency unusual for a Monday?", "baseline_anomaly"),
    ("Which requests to checkout were slow?", "query_traces"),
    (
        "Did the new-checkout feature flag make things slower?",
        "query_feature_flag_impact",
    ),
    (
        "Which function uses the most CPU in checkout?",
        "get_profile_hotspots",
    ),
    (
        "Which line of code throws this exception?",
        "find_code_for_exception",
    ),
    ("Which containers on web-01 restarted?", "query_containers"),
    ("What was deployed today?", "recent_changes"),
    ("What are our web vitals?", "query_rum_web_vitals"),
    ("What feeds the orders table?", "get_data_table_lineage"),
    (
        "Is 203.0.113.7 known to be malicious?",
        "lookup_threat_intel",
    ),
    ("Which security cases are open?", "query_security_cases"),
    ("Which buckets are public?", "query_data_security_issues"),
    (
        "Scrub every email in checkout's logs",
        "scrub_data_security_finding",
    ),
    (
        "Open a pull request that fixes this bug",
        "open_code_pull_request",
    ),
    (
        "Post every new incident to our webhook automatically",
        "create_workflow",
    ),
    ("Run the runbook that restarts checkout", "run_runbook"),
    ("Which insights need action?", "query_ai_insights"),
];

/// Every tool a person with every permission is offered.
fn toolbox() -> Vec<LLMToolDefinition> {
    build_full_toolbox_definitions(true, false)
}

fn conversation(messages: Vec<LLMMessage>) -> Vec<LLMMessage> {
    [LLMMessage::system("You answer questions.")]
        .into_iter()
        .chain(messages)
        .collect()
}

fn names(tools: &[LLMToolDefinition]) -> Vec<&str> {
    tools.iter().map(|tool| tool.name.as_str()).collect()
}

/// What `question` is sent, asked first, on no page.
fn sent_for(question: &str) -> Vec<LLMToolDefinition> {
    let messages = conversation(vec![LLMMessage::user(question)]);
    QuestionTools::default().choose(&messages, &toolbox())
}

fn page(kind: &str, address: &str) -> QuestionTools {
    let page = PageContext {
        kind: kind.to_string(),
        entity_id: None,
        entity_title: None,
        resource_type: None,
        subresource: None,
        page: Some(address.to_string()),
    };
    QuestionTools::new(Some(page), HashSet::new())
}

fn call(name: &str, arguments: Value) -> LLMToolCall {
    LLMToolCall {
        id: format!("call-{name}"),
        name: name.to_string(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        arguments_parse_error: None,
    }
}

/// The names `get_more_tools` lists, when it is among `tools`.
fn left_out(tools: &[LLMToolDefinition]) -> Option<Vec<&str>> {
    let more = tools.iter().find(|tool| tool.name == GET_MORE_TOOLS)?;
    let listed = more.input_schema["properties"]["names"]["items"]["enum"].as_array()?;
    Some(listed.iter().filter_map(Value::as_str).collect())
}

#[test]
fn every_tool_has_an_area_and_every_pattern_is_one() {
    let offered = toolbox();
    let offered = names(&offered);
    for name in ALL_AI_READ_TOOL_NAMES.iter().chain(ALL_AI_WRITE_TOOL_NAMES) {
        assert!(is_known(name), "{name} belongs to no area");
    }
    let named = AREAS.iter().flat_map(|area| area.tools);
    for name in CORE.iter().chain(&TRIAGE).chain(&HOW_TO).chain(named) {
        assert!(offered.contains(name), "{name} is no tool");
    }
    let patterns = patterns();
    assert_eq!(patterns.areas.len(), AREAS.len());
    assert!(patterns.whole_project.is_some() && patterns.asks_how.is_some());
}

#[test]
fn a_question_is_sent_the_tools_of_what_it_is_about() {
    for (question, needed) in QUESTIONS {
        let sent = sent_for(question);
        let sent = names(&sent);
        assert!(sent.contains(&needed), "{question}: {sent:?}");
        assert!(
            CORE.iter().all(|name| sent.contains(name)),
            "{question}: {sent:?}"
        );
        assert_eq!(sent.last(), Some(&GET_MORE_TOOLS), "{question}");
        assert!(sent.len() <= MAX_TOOLS + 1, "{question}: {}", sent.len());
    }
}

#[test]
fn a_tool_the_person_may_not_use_is_sent_as_to_an_owner_and_takes_no_place_of_theirs() {
    let offered = toolbox();
    let kept_when = |is_kept: &dyn Fn(&str) -> bool| -> HashSet<&'static str> {
        ALL_AI_READ_TOOL_NAMES
            .iter()
            .chain(ALL_AI_WRITE_TOOL_NAMES)
            .copied()
            .filter(|name| is_kept(name))
            .collect()
    };
    let few = ["query_monitors", "query_probes", "who_is_told"];
    let most = kept_when(&|name| !few.contains(&name));
    let of_security = kept_when(&|name| {
        name.contains("security") || name.contains("data_store") || name == "lookup_threat_intel"
    });
    for (kept, always) in [(most, &few[..]), (of_security, &CORE[..])] {
        let chooser = QuestionTools::new(None, kept.clone());
        for (question, needed) in QUESTIONS {
            let messages = conversation(vec![LLMMessage::user(question)]);
            let sent = chooser.choose(&messages, &offered);
            let sent = names(&sent);
            // The tool the question is about is there to say why it was not used.
            assert!(sent.contains(&needed), "{question}: {sent:?}");
            let to_an_owner = sent_for(question);
            assert!(
                names(&to_an_owner).iter().all(|name| sent.contains(name)),
                "{question}: {sent:?}"
            );
            assert!(
                always.iter().all(|name| sent.contains(name)),
                "{question}: {sent:?}"
            );
            let theirs = sent.iter().filter(|name| !kept.contains(**name)).count();
            assert!(theirs <= MAX_TOOLS + 1, "{question}: {sent:?}");
        }
    }
}

#[test]
fn a_question_that_names_no_area_is_sent_the_general_reads() {
    let sent = sent_for("What needs attention right now?");
    let sent = names(&sent);
    assert!(TRIAGE.iter().all(|name| sent.contains(name)), "{sent:?}");
    assert_eq!(sent.len(), CORE.len() + TRIAGE.len() + 1);

    // How something is done is in the docs.
    let sent = sent_for("Where do I add a custom domain?");
    let sent = names(&sent);
    assert_eq!(sent.len(), CORE.len() + HOW_TO.len() + 1, "{sent:?}");
    assert!(!sent.contains(&"scrub_data_security_finding") && !sent.contains(&"create_workflow"));
}

#[test]
fn a_question_about_everything_or_four_areas_is_sent_every_tool() {
    let offered = toolbox();
    for question in [
        "Give me a complete overview of the project",
        "Run a full audit across everything in my project",
        "Check incidents, error logs, p95 traces, SLO burn rate, security cases, and workflows",
    ] {
        assert_eq!(sent_for(question), offered, "{question}");
    }
}

#[test]
fn what_was_left_out_is_named_and_sent_once_the_model_asks_for_it() {
    // In words no area knows, and in another language.
    for question in [
        "Is the weekend upgrade still on?",
        "Ist am Wochenende eine Wartung geplant?",
    ] {
        let offered = toolbox();
        let chooser = QuestionTools::default();
        let mut messages = conversation(vec![LLMMessage::user(question)]);
        let first = chooser.choose(&messages, &offered);
        assert!(!names(&first).contains(&"query_scheduled_maintenance"));
        let listed = left_out(&first).unwrap_or_default();
        assert!(listed.contains(&"query_scheduled_maintenance"));
        // Every tool is either sent or named.
        assert_eq!(first.len() - 1 + listed.len(), offered.len());

        let asks = call(
            GET_MORE_TOOLS,
            json!({"names": ["query_scheduled_maintenance", "query_tides"]}),
        );
        let told = chooser.answer(&asks, &offered).unwrap_or_default();
        assert_eq!(
            told,
            "You have query_scheduled_maintenance from now on. There is no tool here called query_tides."
        );
        messages.push(LLMMessage::assistant("", Some(vec![asks.clone()])));
        messages.push(LLMMessage::tool(asks.id, told));
        let then = chooser.choose(&messages, &offered);
        // It has the tool beside all it had before.
        let had: Vec<&str> = names(&first);
        let has: Vec<&str> = names(&then);
        assert!(has.contains(&"query_scheduled_maintenance"), "{has:?}");
        assert!(had.iter().all(|name| has.contains(name)), "{has:?}");
        assert_eq!(has.len(), had.len() + 1);
        assert!(!left_out(&then)
            .unwrap_or_default()
            .contains(&"query_scheduled_maintenance"));
    }
}

#[test]
fn only_its_own_tool_is_answered_by_the_choice() {
    let chooser = QuestionTools::default();
    let offered = toolbox();
    assert_eq!(
        chooser.answer(&call("query_incidents", json!({})), &offered),
        None
    );
    assert_eq!(
        chooser.answer(&call(GET_MORE_TOOLS, json!({})), &offered),
        Some("Say in \"names\" which tools you need.".to_string())
    );
    // One name, without the list it belongs in.
    assert_eq!(
        chooser.answer(
            &call(GET_MORE_TOOLS, json!({"names": "query_runbooks"})),
            &offered
        ),
        Some("You have query_runbooks from now on.".to_string())
    );
}

#[test]
fn the_page_says_what_a_question_is_about() {
    let offered = toolbox();
    let messages = conversation(vec![LLMMessage::user("Is it fixed?")]);
    for (kind, address, needed) in [
        (
            "Incident",
            "/dashboard/:projectId/incidents/:modelId",
            "get_incident_timeline",
        ),
        (
            "SecurityCase",
            "/dashboard/:projectId/security/cases/:modelId",
            "query_security_cases",
        ),
        // The page's type does not say it: its address does.
        (
            "Home",
            "/dashboard/:projectId/home/setup-health",
            "apply_setup_health_fix",
        ),
        (
            "CreateForm",
            "/dashboard/:projectId/alerts/create",
            "create_alert",
        ),
    ] {
        let sent = page(kind, address).choose(&messages, &offered);
        assert!(names(&sent).contains(&needed), "{kind}: {:?}", names(&sent));
    }
}

#[test]
fn a_follow_up_is_about_what_was_said_before_it() {
    let messages = conversation(vec![
        LLMMessage::user("Which maintenance windows are planned?"),
        LLMMessage::assistant("The database upgrade, on Sunday.", None),
        LLMMessage::user("And the one before it?"),
    ]);
    let sent = QuestionTools::default().choose(&messages, &toolbox());
    assert!(names(&sent).contains(&"query_scheduled_maintenance"));
}

#[test]
fn only_what_the_person_wrote_is_the_question() {
    let offered = toolbox();
    let chooser = QuestionTools::default();
    // Who asked it in a shared thread is no part of it.
    let shared = conversation(vec![LLMMessage::user(
        "[Page Host asks]\nWhat needs attention right now?",
    )]);
    let alone = conversation(vec![LLMMessage::user("What needs attention right now?")]);
    assert_eq!(
        chooser.choose(&shared, &offered),
        chooser.choose(&alone, &offered)
    );

    // Nor is what the loop says once tools were called; what they were stays.
    let mut messages = alone.clone();
    let reads = call("query_runbooks", json!({}));
    messages.push(LLMMessage::assistant("", Some(vec![reads.clone()])));
    messages.push(LLMMessage::tool(reads.id, "No runbooks."));
    messages.push(LLMMessage::user(
        "You asked for the same logs, traces, alerts and incidents again. Answer now.",
    ));
    let sent = chooser.choose(&messages, &offered);
    let first = chooser.choose(&alone, &offered);
    assert_eq!(sent.len(), first.len() + 1);
    assert!(names(&sent).contains(&"query_runbooks"));
}

#[test]
fn what_no_area_knows_is_always_sent_and_few_tools_are_all_sent() {
    let command = LLMToolDefinition {
        name: "run_kubectl".to_string(),
        description: "Runs a command.".to_string(),
        input_schema: json!({"type": "object", "properties": {}}),
    };
    let offered: Vec<LLMToolDefinition> = toolbox().into_iter().chain([command]).collect();
    let messages = conversation(vec![LLMMessage::user("Which monitors are down?")]);
    let chooser = QuestionTools::default();
    let sent = chooser.choose(&messages, &offered);
    assert!(names(&sent).contains(&"run_kubectl"));
    assert!(!left_out(&sent).unwrap_or_default().contains(&"run_kubectl"));
    // In the order they are offered in, so that each call of an answer starts with the same.
    let place = |name: &str| offered.iter().position(|tool| tool.name == name);
    let places: Vec<Option<usize>> = sent.iter().map(|tool| place(&tool.name)).collect();
    assert!(places[..places.len() - 1].is_sorted(), "{places:?}");

    let few: Vec<LLMToolDefinition> = toolbox().into_iter().take(MAX_TOOLS).collect();
    assert_eq!(chooser.choose(&messages, &few), few);
    assert_eq!(instructions(names(&few).into_iter()), None);
    let told = instructions(names(&offered).into_iter()).unwrap_or_default();
    assert!(told.contains(GET_MORE_TOOLS), "{told}");
}
