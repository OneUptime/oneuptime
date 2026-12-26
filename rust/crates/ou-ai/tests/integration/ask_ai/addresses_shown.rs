//! The addresses Ask AI is shown: those in OneUptime's own docs and in the project's security
//! records, which are what such a question is about, and none of those in its other records.

use ou_ai::docs_tool_reads::{install_docs_tool_reader, DocsPage, DocsSearchHit, DocsToolReader};

use super::*;

const PAGE: &str = "configuration/ip-addresses";

/// The docs of this server: the page of OneUptime's own addresses.
#[derive(Debug)]
struct AddressesToAllow;

#[async_trait]
impl DocsToolReader for AddressesToAllow {
    async fn search(&self, _query: &str, language: &str, _limit: usize) -> Vec<DocsSearchHit> {
        vec![DocsSearchHit {
            page: PAGE.to_string(),
            title: "IP Addresses".to_string(),
            group: "Configuration".to_string(),
            section: None,
            summary: "Allow 198.51.100.4 in your firewall.".to_string(),
            language: language.to_string(),
        }]
    }

    async fn read_page(&self, page: &str, language: &str) -> Option<DocsPage> {
        (page == PAGE).then(|| DocsPage {
            page: page.to_string(),
            title: "IP Addresses".to_string(),
            group: "Configuration".to_string(),
            language: language.to_string(),
            sections: Vec::new(),
            markdown: "Allow 198.51.100.4, or write to ops@acme.io.".to_string(),
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_docs_and_a_security_case_are_read_with_their_addresses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    install_docs_tool_reader(Arc::new(AddressesToAllow));
    crate::shared_reads::install();
    let script = vec![
        Reply::Call("search_docs", r#"{"query":"IP addresses to allow"}"#),
        Reply::Call("read_docs", r#"{"page":"configuration/ip-addresses"}"#),
        Reply::Call("query_security_cases", "{}"),
        Reply::Call("query_runbooks", "{}"),
        Reply::Answer("Allow 198.51.100.4 [C2]."),
    ];
    // Nothing here reads telemetry, so nothing asks this server for any.
    let telemetry: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        "http://127.0.0.1:9",
        "reader",
        "",
        "none",
    )?);
    let f = fixture_reading(pool, ScriptedProjectLlm::new(script), telemetry).await?;
    let mut levels = Vec::new();
    for sql in [
        r#"INSERT INTO "SecurityCaseStatus" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Open', 'open', '#ef4444', 1) RETURNING "_id""#,
        r#"INSERT INTO "SecurityCasePriority" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', 'high', '#ef4444', 1) RETURNING "_id""#,
    ] {
        let id: Uuid = sqlx::query_scalar(sql)
            .bind(f.project)
            .fetch_one(&f.pool)
            .await?;
        levels.push(id);
    }
    sqlx::query(
        r#"INSERT INTO "SecurityCase"
               (version, "projectId", title, description, "securityCaseStatusId", "securityCasePriorityId")
           VALUES (1, $1, 'ana@acme.io signed in from 203.0.113.7', 'It used password=hunter22.', $2, $3)"#,
    )
    .bind(f.project)
    .bind(levels[0])
    .bind(levels[1])
    .execute(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
           VALUES (1, $1, 'Restart 203.0.113.9', 'restart', TRUE, '[]'::jsonb)"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;

    let asked = f
        .ask(json!({
            "content": "Which IP addresses do I have to allow, and who signed in from elsewhere?",
            "permissionMode": "ReadOnly"
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");

    let found = told_for(&f.llm, "call-search_docs");
    assert!(found.contains("198.51.100.4"), "{found}");
    let page = told_for(&f.llm, "call-read_docs");
    assert!(
        page.contains("Allow 198.51.100.4, or write to ops@acme.io."),
        "{page}"
    );
    let case = told_for(&f.llm, "call-query_security_cases");
    assert!(
        case.contains("ana@acme.io signed in from 203.0.113.7"),
        "{case}"
    );
    assert!(!case.contains("hunter22"), "{case}");
    let runbook = told_for(&f.llm, "call-query_runbooks");
    assert!(runbook.contains("Restart [redacted-ip]"), "{runbook}");
    Ok(())
}
