//! The tools a question is sent (`#16992`): those it needs, and the way to all the others.

use super::*;

fn sent_with(call: &AiLogRequest) -> Vec<&str> {
    let tools = call.tools.iter().flatten();
    tools.map(|tool| tool.name.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_is_sent_the_tools_it_needs_and_reaches_the_others() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let script = vec![
        Reply::Call(
            "get_more_tools",
            r#"{"names":["query_scheduled_maintenance"]}"#,
        ),
        Reply::Call("query_scheduled_maintenance", "{}"),
        // A tool it was never sent is called by its name.
        Reply::Call("query_runbooks", "{}"),
        Reply::Answer("It is planned for Sunday [C1], and its runbook is ready [C2]."),
    ];
    let f = fixture(pool, ScriptedProjectLlm::new(script), None).await?;
    let asked = f
        .ask(json!({
            "content": "Is the weekend upgrade still on?",
            "permissionMode": "AskForApproval"
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");

    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    assert_eq!(calls.len(), 4);
    let first = sent_with(&calls[0]);
    assert!(first.len() <= 26, "{first:?}");
    for name in ["search_docs", "query_incidents", "get_more_tools"] {
        assert!(first.contains(&name), "{name} is not in {first:?}");
    }
    assert!(!first.contains(&"query_scheduled_maintenance"), "{first:?}");
    assert!(
        calls[0].messages[0].content.contains("# More tools\n"),
        "{}",
        calls[0].messages[0].content
    );
    // What it asked for is there in the next step, beside all it had.
    assert_eq!(
        told_for(&f.llm, "call-get_more_tools"),
        "You have query_scheduled_maintenance from now on."
    );
    let second = sent_with(&calls[1]);
    assert!(
        second.contains(&"query_scheduled_maintenance"),
        "{second:?}"
    );
    assert!(first.iter().all(|name| second.contains(name)), "{second:?}");

    // Only the reads are steps and sources of the answer.
    let read = |name: &str| (f.project.to_string(), name.to_string());
    assert_eq!(
        f.tools.seen.lock().clone(),
        [read("query_scheduled_maintenance"), read("query_runbooks")]
    );
    let (status, _, citations) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(status, "Completed");
    let cited: Vec<&Value> = citations
        .as_array()
        .into_iter()
        .flatten()
        .map(|citation| &citation["toolName"])
        .collect();
    assert_eq!(cited, ["query_scheduled_maintenance", "query_runbooks"]);
    let steps = f.events_once(asked.run, "RunCompleted").await?;
    let tool_calls = steps.iter().filter(|(_, kind)| kind == "ToolCallStarted");
    assert_eq!(tool_calls.count(), 2, "{steps:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_that_spans_many_areas_is_sent_every_tool() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // With the models' own hooks, as on a server: without them nothing is offered that changes.
    let f = fixture_with(pool, ScriptedProjectLlm::new(Vec::new()), None, true).await?;
    let asked = f
        .ask(json!({
            "content": "Check incidents, error logs, p95 traces, SLO burn rate, security cases, and workflows",
            "permissionMode": "AskForApproval"
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let sent = sent_with(calls.first().ok_or("the model was asked")?);
    for name in [
        "query_incidents",
        "query_runbooks",
        "query_data_stores",
        "create_workflow",
    ] {
        assert!(sent.contains(&name), "{name} is not in {sent:?}");
    }
    assert!(!sent.contains(&"get_more_tools"), "{sent:?}");
    Ok(())
}
