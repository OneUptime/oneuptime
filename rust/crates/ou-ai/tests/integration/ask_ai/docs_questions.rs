//! A question about how OneUptime works (`#16992`): the instructions send the model to the docs
//! this server has, which it reads with their tools, cites, and ends at the project's page.

use ou_ai::docs_tool_reads::{
    install_docs_tool_reader, DocsPage, DocsSearchHit, DocsSection, DocsToolReader,
};

use super::*;

/// The docs of this server: one page.
#[derive(Debug)]
struct OnePageOfDocs;

fn a_section() -> DocsSection {
    DocsSection {
        title: "Text messages".to_string(),
        anchor: "text-messages".to_string(),
    }
}

#[async_trait]
impl DocsToolReader for OnePageOfDocs {
    async fn search(&self, _query: &str, language: &str, _limit: usize) -> Vec<DocsSearchHit> {
        vec![DocsSearchHit {
            page: "on-call/notification-methods".to_string(),
            title: "Notification Methods".to_string(),
            group: "On-Call".to_string(),
            section: Some(a_section()),
            summary: "How pages reach you.".to_string(),
            language: language.to_string(),
        }]
    }

    async fn read_page(&self, page: &str, language: &str) -> Option<DocsPage> {
        (page == "on-call/notification-methods").then(|| DocsPage {
            page: page.to_string(),
            title: "Notification Methods".to_string(),
            group: "On-Call".to_string(),
            language: language.to_string(),
            sections: vec![a_section()],
            markdown: "## Text messages\n\nAdd your number under **Phone Numbers for SMS Notifications** and type in the code we send.".to_string(),
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_how_do_i_is_answered_from_the_docs_and_ends_at_its_page() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    install_docs_tool_reader(Arc::new(OnePageOfDocs));
    let answer = "1. Add your number under Phone Numbers for SMS Notifications and type in the code [C2].\n\nOpen Notification Methods [C3]";
    let script = vec![
        Reply::Call("search_docs", r#"{"query":"text me when my site is down"}"#),
        Reply::Call(
            "read_docs",
            r#"{"page":"on-call/notification-methods","section":"Text messages"}"#,
        ),
        Reply::Call("find_dashboard_page", r#"{"query":"Notification Methods"}"#),
        Reply::Answer(answer),
    ];
    // Nothing here reads telemetry, so nothing asks this server for any.
    let telemetry: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        "http://127.0.0.1:9",
        "reader",
        "",
        "none",
    )?);
    let f = fixture_reading(pool, ScriptedProjectLlm::new(script), telemetry).await?;
    let asked = f
        .ask(json!({
            "content": "How do I get a text when my site is down?",
            "permissionMode": "AskForApproval",
            "language": "de"
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");

    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    assert_eq!(calls.len(), 4);
    let offered: Vec<&str> = calls[0]
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.as_str())
        .collect();
    for tool in ["search_docs", "read_docs", "find_dashboard_page"] {
        assert!(
            offered.contains(&tool),
            "{tool} is not offered: {offered:?}"
        );
    }
    let told = &calls[0].messages[0].content;
    for part in [
        "A question about how OneUptime itself works is answered from the docs tools' results the same way (see \"Questions about OneUptime itself\"), never from memory.",
        "\"how do I get a text when my site is down?\"",
        "Find the pages with search_docs, then read the one that fits with read_docs",
        "Cite the read_docs result [C#] after every claim taken from it",
        "End a \"how do I…?\" with the page of this project where it is done: call find_dashboard_page",
        "in these exact words: \"Die Dokumentation deckt das nicht ab.\"",
    ] {
        assert!(told.contains(part), "no {part:?} in {told}");
    }
    for denied in [
        "No tool here reads",
        "say so rather than answer it from memory",
    ] {
        assert!(!told.contains(denied), "{denied:?} is in {told}");
    }

    // What each tool showed the model, and the answer that cites it.
    assert!(told_for(&f.llm, "call-search_docs").contains("on-call/notification-methods"));
    assert!(told_for(&f.llm, "call-read_docs").contains("type in the code we send"));
    let page = told_for(&f.llm, "call-find_dashboard_page");
    assert!(page.contains("User Settings"), "{page}");
    assert!(!page.contains("/dashboard/"), "{page}");
    let (status, _, citations) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(status, "Completed");
    // Each source by its name; the page that was read, and the project's page, are opened by it.
    let sources = || citations.as_array().into_iter().flatten();
    let cited: Vec<(&Value, &Value)> = sources()
        .map(|citation| (&citation["label"], &citation["target"]))
        .collect();
    assert_eq!(
        cited,
        [
            (
                &json!("Docs search: text me when my site is down"),
                &Value::Null
            ),
            (
                &json!("Docs: Notification Methods > Text messages"),
                &json!({
                    "type": "DocsPage",
                    "params": {
                        "page": "on-call/notification-methods",
                        "language": "en",
                        "anchor": "text-messages",
                    },
                })
            ),
            (
                &json!("Page: User Settings > Alerts & Notifications > Notification Methods"),
                &json!({
                    "type": "DashboardPage",
                    "params": {
                        "path": "/dashboard/:projectId/user-settings/notification-methods",
                        "title": "Notification Methods",
                    },
                })
            ),
        ]
    );
    // And as the Dashboard says it in the reader's language.
    let words: Vec<&Value> = sources().map(|citation| &citation["words"]).collect();
    assert_eq!(
        words,
        [
            &json!({
                "template": "Docs search: {{query}}",
                "values": { "query": "text me when my site is down" },
            }),
            &json!({
                "template": "Docs: {{page}} > {{section}}",
                "values": { "page": "Notification Methods", "section": "Text messages" },
            }),
            &json!({
                "template": "Page: {{path}}",
                "values": { "path": { "menuPath": [
                    "User Settings", "Alerts & Notifications", "Notification Methods",
                ] } },
            }),
        ]
    );
    assert_eq!(
        f.text(
            r#"SELECT "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
            asked.assistant_message
        )
        .await?
        .as_deref(),
        Some(answer)
    );
    Ok(())
}
