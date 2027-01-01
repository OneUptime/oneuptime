//! `search_docs` and `read_docs` search and read this server's docs through the reader the app
//! hands the backend, without credentials, and answer in Node's words (`DocsTools.ts`): what
//! the reader is asked is checked here, and that the answer is made of what it found. A server
//! with no docs says so, as an error, and asks its reader nothing. The real docs are searched
//! and read through `/mcp` in ou-app's tests (`mcp_docs`).

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_mcp::docs_tools::NO_DOCS_SUGGESTION;
use ou_mcp::*;
use ou_runtime::app_metrics::automation::{MCP_TOOL_CALL_COUNT, MCP_TOOL_CALL_DURATION};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Docs of two pages, which write down what they are asked.
#[derive(Debug, Default)]
struct RecordingDocs {
    searches: Mutex<Vec<(String, String, usize)>>,
    reads: Mutex<Vec<(String, String)>>,
    broken: bool,
}

#[async_trait]
impl McpDocsReader for RecordingDocs {
    async fn search(
        &self,
        query: &str,
        language: &str,
        limit: usize,
    ) -> Result<Vec<McpDocsHit>, String> {
        self.searches
            .lock()
            .push((query.to_owned(), language.to_owned(), limit));
        if self.broken {
            return Err("The docs index could not be built.".to_owned());
        }
        let hits = vec![
            McpDocsHit {
                page: "on-call/schedules".to_owned(),
                title: "On-Call Schedules".to_owned(),
                group: "On-Call".to_owned(),
                summary: "Who is on call, and when.".to_owned(),
                section: Some(McpDocsSection {
                    title: "Rotations".to_owned(),
                    anchor: "rotations".to_owned(),
                }),
            },
            McpDocsHit {
                page: "on-call/index".to_owned(),
                title: "On-Call Overview".to_owned(),
                group: "On-Call".to_owned(),
                summary: "Paging the right person.".to_owned(),
                section: None,
            },
        ];
        Ok(hits.into_iter().take(limit).collect())
    }

    async fn read_page(&self, page: &str, language: &str) -> Result<Option<McpDocsPage>, String> {
        self.reads
            .lock()
            .push((page.to_owned(), language.to_owned()));
        if self.broken {
            return Err("The docs page could not be read.".to_owned());
        }
        Ok((page == "ai/mcp-server").then(|| McpDocsPage {
            page: page.to_owned(),
            title: "MCP-Server".to_owned(),
            group: "KI".to_owned(),
            language: "de".to_owned(),
            markdown: "Der MCP-Server von OneUptime.\n\n## Werkzeuge\n".to_owned(),
            sections: vec![McpDocsSection {
                title: "Werkzeuge".to_owned(),
                anchor: "werkzeuge".to_owned(),
            }],
        }))
    }
}

/// The MCP endpoint over the backend the app runs (`PgMcpBackend`, on a database it never
/// reaches: the docs tools read none), with `docs` as its docs.
fn endpoint(docs: Option<Arc<RecordingDocs>>) -> Result<Router, Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let mut backend = PgMcpBackend::new(service);
    if let Some(docs) = docs {
        backend = backend.with_docs_reader(docs);
    }
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    Ok(build_router(Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(backend),
        Arc::new(InMemoryApiKeyVerifier::new()),
    ))))
}

/// Sends `method` with `params` to `uri` with no credential: the JSON-RPC result.
async fn rpc_at(
    app: &Router,
    uri: &str,
    method: &str,
    params: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await?.to_bytes();
    let answer: Value = serde_json::from_slice(&bytes)?;
    Ok(answer["result"].clone())
}

/// Sends `method` with `params` to `/mcp` with no credential: the JSON-RPC result.
async fn rpc(
    app: &Router,
    method: &str,
    params: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    rpc_at(app, "/mcp", method, params).await
}

/// Calls `tool` with `arguments`, with no credential: whether it failed, and what it said - as
/// `structuredContent`, after checking the text says the same.
async fn call(
    app: &Router,
    tool: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    let result = rpc(
        app,
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    )
    .await?;
    let text = result["content"][0]["text"].as_str().ok_or("no text")?;
    let structured = result["structuredContent"].clone();
    assert_eq!(serde_json::from_str::<Value>(text)?, structured);
    Ok((result["isError"].as_bool().unwrap_or(false), structured))
}

#[tokio::test]
async fn the_docs_tools_are_listed_to_anyone_as_node_described_them() -> TestResult {
    let app = endpoint(Some(Arc::default()))?;
    // In the default listing, in every toolset, and in a domain's, as Node's helpers are.
    for uri in ["/mcp", "/mcp?toolsets=all", "/mcp?toolsets=incidents"] {
        let listed = rpc_at(&app, uri, "tools/list", json!({})).await?;
        let tools = listed["tools"].as_array().ok_or("no tools")?;
        let find = |name: &str| tools.iter().find(|tool| tool["name"] == name).cloned();
        let search = find("search_docs").ok_or("search_docs is not listed")?;
        let read = find("read_docs").ok_or("read_docs is not listed")?;
        assert_eq!(search["title"], "Search Docs");
        assert_eq!(
            search["description"],
            "Search OneUptime's built-in documentation. Returns matching pages, summaries and section links. No authentication required. Follow up with read_docs using a result's page path."
        );
        assert_eq!(
            search["inputSchema"],
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query, e.g. \"how to set up on-call rotation\" or \"OpenTelemetry logs\".",
                    },
                    "limit": {
                        "type": "number",
                        "description": "Maximum results to return (default 5, max 10).",
                        "minimum": 1,
                        "maximum": 10,
                    },
                    "language": {
                        "type": "string",
                        "description": "Optional docs language code (default \"en\").",
                    },
                },
                "required": ["query"],
                "additionalProperties": false,
            })
        );
        assert_eq!(read["title"], "Read Docs Page");
        assert_eq!(
            read["description"],
            "Read a OneUptime documentation page in full Markdown. Pass the page path from search_docs, such as \"introduction/which-one\" or \"ai/mcp-server\". No authentication required."
        );
        assert_eq!(read["inputSchema"]["required"], json!(["page"]));
        assert_eq!(read["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            read["inputSchema"]["properties"]["page"]["description"],
            "Docs page path without leading /docs/, e.g. \"introduction/which-one\" or \"monitor/website-monitor\"."
        );
        for tool in [&search, &read] {
            // readOnlyToolAnnotations(): read-only, nothing destroyed, nothing outside reached.
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
            assert_eq!(tool["annotations"]["destructiveHint"], false);
            assert_eq!(tool["annotations"]["openWorldHint"], false);
            assert_eq!(tool["annotations"]["title"], tool["title"]);
        }
    }
    // A read-only server offers them too, and nothing says they are not offered.
    let catalog = McpCatalog::build_from_schema_ir();
    let read_only = WritePolicy {
        read_only: true,
        allow_destructive: false,
    };
    for name in [SEARCH_DOCS_TOOL_NAME, READ_DOCS_TOOL_NAME] {
        assert!(catalog.not_offered_yet(name).is_none(), "{name}");
        assert!(catalog.resolve_callable_tool(name, None, read_only).is_ok());
        assert!(!RETIRED_LEGACY_TOOL_ALIASES.contains(&name));
    }
    Ok(())
}

#[tokio::test]
async fn search_docs_asks_the_docs_and_answers_with_what_they_found() -> TestResult {
    let docs = Arc::new(RecordingDocs::default());
    let app = endpoint(Some(Arc::clone(&docs)))?;

    let (failed, answer) = call(
        &app,
        "search_docs",
        json!({ "query": "  how do I set up an on-call rotation?\n" }),
    )
    .await?;
    assert!(!failed, "{answer}");
    assert_eq!(
        answer,
        json!({
            "success": true,
            "query": "how do I set up an on-call rotation?",
            "language": "en",
            "count": 2,
            "results": [
                {
                    "page": "on-call/schedules",
                    "url": "/docs/on-call/schedules#rotations",
                    "title": "On-Call Schedules",
                    "group": "On-Call",
                    "summary": "Who is on call, and when.",
                    "section": { "title": "Rotations", "anchor": "rotations" },
                },
                {
                    "page": "on-call/index",
                    "url": "/docs/on-call/index",
                    "title": "On-Call Overview",
                    "group": "On-Call",
                    "summary": "Paging the right person.",
                },
            ],
        })
    );

    // The limit is a number rounded down, from 1 to 10, and 5 otherwise; the language is the
    // one asked for, trimmed, or English.
    for (arguments, limit, language) in [
        (
            json!({ "query": "a", "limit": 1.7, "language": " de " }),
            1,
            "de",
        ),
        (json!({ "query": "a", "limit": 0 }), 1, "en"),
        (
            json!({ "query": "a", "limit": 50, "language": "" }),
            10,
            "en",
        ),
        (
            json!({ "query": "a", "limit": "3", "language": 7 }),
            5,
            "en",
        ),
        (json!({ "query": "a", "language": "xx" }), 5, "xx"),
    ] {
        docs.searches.lock().clear();
        let (failed, answer) = call(&app, "search_docs", arguments.clone()).await?;
        assert!(!failed, "{answer}");
        assert_eq!(
            *docs.searches.lock(),
            vec![("a".to_owned(), language.to_owned(), limit)],
            "{arguments}"
        );
        assert_eq!(answer["language"], language);
        assert_eq!(answer["count"], limit.min(2));
    }

    // Of a long query its first 300 characters are searched for, and the answer says so.
    docs.searches.lock().clear();
    let long = "incident ".repeat(1_000);
    let (failed, answer) = call(&app, "search_docs", json!({ "query": long })).await?;
    assert!(!failed, "{answer}");
    assert_eq!(answer["query"], long[..300]);
    assert_eq!(
        *docs.searches.lock(),
        vec![(long[..300].to_owned(), "en".to_owned(), 5)]
    );

    // No query: the tool says so, as Node's did, and searches nothing.
    docs.searches.lock().clear();
    for arguments in [
        json!({}),
        json!({ "query": " \t " }),
        json!({ "query": 42 }),
    ] {
        let (failed, answer) = call(&app, "search_docs", arguments).await?;
        assert!(!failed);
        assert_eq!(
            answer,
            json!({ "success": false, "error": "A non-empty query string is required." })
        );
    }
    assert!(docs.searches.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn read_docs_reads_the_page_however_it_is_named() -> TestResult {
    let docs = Arc::new(RecordingDocs::default());
    let app = endpoint(Some(Arc::clone(&docs)))?;

    for page in [
        "ai/mcp-server",
        " /docs/ai/mcp-server.md ",
        "//DOCS/ai/mcp-server#werkzeuge",
    ] {
        docs.reads.lock().clear();
        let (failed, answer) =
            call(&app, "read_docs", json!({ "page": page, "language": "de" })).await?;
        assert!(!failed, "{answer}");
        assert_eq!(
            *docs.reads.lock(),
            vec![("ai/mcp-server".to_owned(), "de".to_owned())],
            "{page}"
        );
        assert_eq!(
            answer,
            json!({
                "success": true,
                "page": "ai/mcp-server",
                "url": "/docs/ai/mcp-server",
                "title": "MCP-Server",
                "group": "KI",
                "language": "de",
                "sections": [{ "title": "Werkzeuge", "anchor": "werkzeuge" }],
                "markdown": "Der MCP-Server von OneUptime.\n\n## Werkzeuge\n",
            })
        );
    }

    // A page the docs do not have is named in the answer, as Node named it.
    let (failed, answer) = call(
        &app,
        "read_docs",
        json!({ "page": "/docs/no/such-page.md" }),
    )
    .await?;
    assert!(!failed);
    assert_eq!(
        answer,
        json!({
            "success": false,
            "error": "Documentation page \"no/such-page\" was not found. Use search_docs to find valid page paths.",
        })
    );
    assert_eq!(
        docs.reads.lock().last().cloned(),
        Some(("no/such-page".to_owned(), "en".to_owned()))
    );

    // No page: the tool says how to name one, and reads nothing.
    docs.reads.lock().clear();
    for arguments in [json!({}), json!({ "page": "   " })] {
        let (failed, answer) = call(&app, "read_docs", arguments).await?;
        assert!(!failed);
        assert_eq!(
            answer,
            json!({
                "success": false,
                "error": "A docs page path is required, e.g. \"introduction/which-one\". Use search_docs to find page paths.",
            })
        );
    }
    assert!(docs.reads.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_server_without_docs_says_so_and_never_answers_a_success() -> TestResult {
    let app = endpoint(None)?;
    for (tool, arguments, done) in [
        (
            "search_docs",
            json!({ "query": "on-call" }),
            "Nothing was searched.",
        ),
        (
            "read_docs",
            json!({ "page": "ai/mcp-server" }),
            "Nothing was read.",
        ),
    ] {
        let (failed, answer) = call(&app, tool, arguments).await?;
        assert!(failed, "{tool}: {answer}");
        assert_eq!(answer["success"], false);
        assert_eq!(answer["tool"], tool);
        assert_eq!(
            answer["error"],
            format!("This OneUptime server has no docs to read: its docs were not found when it started. {done}")
        );
        assert_eq!(answer["suggestion"], NO_DOCS_SUGGESTION);
    }

    // Nor does the in-memory backend, which has none unless it is given them.
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog.find_tool("search_docs").ok_or("search_docs")?;
    let arguments = json!({ "query": "on-call" })
        .as_object()
        .cloned()
        .ok_or("object")?;
    let error = InMemoryMcpBackend::new()
        .execute_tool(tool, &arguments, &ToolExecutionContext::default())
        .await
        .err()
        .ok_or("a backend without docs answered a success")?;
    assert!(error.contains("no docs to read"));
    let docs = Arc::new(RecordingDocs::default());
    let found = InMemoryMcpBackend::new()
        .with_docs_reader(docs.clone())
        .execute_tool(tool, &arguments, &ToolExecutionContext::default())
        .await?;
    assert_eq!(found["count"], 2);
    assert_eq!(docs.searches.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn docs_that_cannot_be_read_fail_the_call() -> TestResult {
    let docs = Arc::new(RecordingDocs {
        broken: true,
        ..RecordingDocs::default()
    });
    let app = endpoint(Some(Arc::clone(&docs)))?;
    let (failed, answer) = call(&app, "search_docs", json!({ "query": "on-call" })).await?;
    assert!(failed);
    assert_eq!(answer["error"], "The docs index could not be built.");
    assert_eq!(answer["suggestion"], NO_DOCS_SUGGESTION);
    let (failed, answer) = call(&app, "read_docs", json!({ "page": "ai/mcp-server" })).await?;
    assert!(failed);
    assert_eq!(answer["error"], "The docs page could not be read.");
    Ok(())
}

/// Each tool call is counted in OneUptime's own metrics, as Node's tool handler counted it: by
/// the tool's name (`unknown` for a name no tool has) and outcome (`success`, `refused` for an
/// error result the agent reads, `error` for a call that failed). The counters are this
/// process's, and nextest runs each test in a process of its own.
#[tokio::test]
async fn each_tool_call_is_counted_by_its_tool_and_outcome() -> TestResult {
    let counted = |tool: &str, outcome: &str| {
        MCP_TOOL_CALL_COUNT.sum_of(&[("mcp.tool.name", tool), ("outcome", outcome)])
    };
    let answered = endpoint(Some(Arc::default()))?;
    let (failed, _) = call(&answered, "search_docs", json!({ "query": "on-call" })).await?;
    assert!(!failed);
    assert_eq!(counted("search_docs", "success"), 1.0);
    assert_eq!(
        MCP_TOOL_CALL_DURATION
            .count_of(&[("mcp.tool.name", "search_docs"), ("outcome", "success")]),
        1
    );
    let unread = endpoint(None)?;
    let (failed, _) = call(&unread, "read_docs", json!({ "page": "ai/mcp-server" })).await?;
    assert!(failed);
    assert_eq!(counted("read_docs", "refused"), 1.0);
    // A name no tool has: no tool to name.
    rpc(
        &unread,
        "tools/call",
        json!({ "name": "no_such_tool_at_all", "arguments": {} }),
    )
    .await?;
    assert_eq!(counted("unknown", "error"), 1.0);
    assert_eq!(counted("no_such_tool_at_all", "error"), 0.0);
    Ok(())
}
