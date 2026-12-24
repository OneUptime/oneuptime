use std::sync::Arc;

use async_trait::async_trait;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{PgService, PgServiceConfig, ReadAudience, SqlxPgExecutor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use super::super::{
    prepare_tool, CodeAgentScope, CodeAgentTelemetryToolOutput, ScopedService, TelemetryToolStores,
};
use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::shared_tool_reads::{install_shared_tool_reader, SharedRead, SharedToolReader};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x1111);
const CART: Uuid = Uuid::from_u128(0xaaaa);

/// What a tool was asked, and by whom.
#[derive(Debug, PartialEq)]
struct Asked {
    tool: String,
    arguments: Value,
    project_id: Uuid,
    audience: Option<ReadAudience>,
    reads_company_ai_chats: bool,
}

/// Ask AI's tools, keeping what they were asked. One asked for no lines fails.
#[derive(Debug, Default)]
struct Tools(Mutex<Vec<Asked>>);

#[async_trait]
impl SharedToolReader for Tools {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        self.0.lock().push(Asked {
            tool: read.tool_name.to_owned(),
            arguments: Value::Object(read.arguments.clone()),
            project_id: read.project_id,
            audience: read.props.read_audience.as_deref().cloned(),
            reads_company_ai_chats: read.reads_company_ai_chats,
        });
        if read.arguments.get("limit") == Some(&json!(0)) {
            return Err("no lines asked for".to_owned());
        }
        Ok(ToolExecutionOutcome {
            success: true,
            text: "Logs of an hour\n- body=boom".to_owned(),
            row_count: Some(1),
            error_message: None,
            details: Some(ReadDetails {
                label: "Logs of an hour".to_owned(),
                target: None,
                redaction_count: 0,
                is_truncated: true,
            }),
        })
    }
}

fn scope(read_audience: Option<ReadAudience>) -> CodeAgentScope {
    CodeAgentScope {
        project_id: PROJECT,
        ai_run_id: Uuid::from_u128(0x2222),
        task_type: CodeFixTaskType::FixException,
        code_repository_id: Uuid::from_u128(0x3333),
        repository_full_name: "acme/checkout".to_owned(),
        services: vec![ScopedService {
            id: CART,
            name: "cart-api".to_owned(),
            method: "stack-trace",
            evidence: "Matched".to_owned(),
            path_in_repository: None,
        }],
        read_audience,
    }
}

/// What the code agent is answered for `tool`, called with `arguments`.
async fn answer(
    tool: &str,
    arguments: Value,
    scope: &CodeAgentScope,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    // Nothing is read in it here.
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .map_err(|error| error.to_string())?;
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let stores = TelemetryToolStores {
        pool: Some(pool),
        db: Some(Arc::new(db)),
        clickhouse: None,
    };
    let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
    prepare_tool(tool, &arguments, scope)?(stores).await
}

#[tokio::test]
async fn the_code_agent_reads_with_ask_ai_s_tools_one_service_of_its_repository() -> TestResult {
    let tools = Arc::new(Tools::default());
    install_shared_tool_reader(tools.clone());
    let audience = ReadAudience {
        labelled_permissions: vec!["ReadTelemetryServiceLog".into()],
        ..ReadAudience::of_project(PROJECT)
    };
    let narrowed = scope(Some(audience.clone()));
    let service = CART.to_string();

    // Its own arguments, and none that it was not told of; the service is the scope's.
    for (tool, asked, reaches_the_tool) in [
        (
            "query_traces",
            json!({ "metric": "count", "rootOnly": true, "endTime": null, "primaryEntityId": "other" }),
            json!({ "metric": "count", "rootOnly": true, "serviceId": service }),
        ),
        (
            "search_logs",
            json!({ "serviceId": "Cart-API", "severityTexts": ["Error"], "attributes": { "a": "b" } }),
            json!({ "serviceId": service, "severityTexts": ["Error"] }),
        ),
        (
            "query_metrics",
            json!({ "metricName": "cpu", "groupBy": ["host"], "entityId": "other", "nameSearch": "c" }),
            json!({ "metricName": "cpu", "groupBy": ["host"], "entityId": service }),
        ),
    ] {
        let read = answer(tool, asked, &narrowed).await?;
        assert_eq!(
            read,
            CodeAgentTelemetryToolOutput {
                text: format!("Service \"cart-api\" ({service}):\nLogs of an hour\n- body=boom"),
                row_count: 1,
                citation_label: "Logs of an hour \u{b7} cart-api".to_owned(),
                is_truncated: true,
            }
        );
        let expected = Asked {
            tool: tool.to_owned(),
            arguments: reaches_the_tool,
            project_id: PROJECT,
            audience: Some(audience.clone()),
            reads_company_ai_chats: false,
        };
        assert_eq!(std::mem::take(&mut *tools.0.lock()), [expected]);
    }

    // One that failed says why, and that it can be asked in another way.
    let failed = answer("search_logs", json!({ "limit": 0 }), &scope(None)).await?;
    assert_eq!(
        failed,
        CodeAgentTelemetryToolOutput {
            text: format!("Service \"cart-api\" ({service}):\nError executing search_logs: no lines asked for. Adjust the arguments and try again, or answer with the data you already have."),
            row_count: 0,
            citation_label: "search_logs \u{b7} cart-api".to_owned(),
            is_truncated: false,
        }
    );
    tools.0.lock().clear();

    // Another service is refused before anything is read.
    for tool in ["query_traces", "search_logs", "query_metrics"] {
        let other = json!({ "serviceId": "payments", "metricName": "cpu" });
        let refused = answer(tool, other, &narrowed).await.err();
        assert!(
            refused.as_deref().is_some_and(|why| why
                .starts_with("\"payments\" is not one of the services this repository serves")),
            "{tool}: {refused:?}"
        );
    }
    assert!(tools.0.lock().is_empty());
    Ok(())
}
