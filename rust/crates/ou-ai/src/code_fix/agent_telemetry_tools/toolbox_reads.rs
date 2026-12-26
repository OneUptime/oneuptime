//! The reads of the code agent that are Ask AI's own tools (Node's `runToolboxToolForService`):
//! `query_traces`, `search_logs` and the values of `query_metrics`, each held to one service the
//! run's repository serves.

use ou_db_pg::read_audience::ReadAudience;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};

use super::super::telemetry_scope::{CodeAgentScope, ScopedService};
use super::{
    json_quoted, pick_scoped_service, require_pool, CodeAgentTelemetryToolOutput,
    PreparedTelemetryRead, TelemetryToolStores,
};
use crate::shared_tool_reads::{self, SharedRead};
use crate::toolbox::ClickHouseQueryClient;

/// One of Ask AI's tools, as the code agent reads with it.
#[derive(Debug, Clone, Copy)]
pub(super) struct ToolboxRead {
    name: &'static str,
    /// What of the model's arguments reaches the tool.
    arguments: &'static [&'static str],
    /// The tool's argument that names the service.
    service_argument: &'static str,
}

pub(super) const QUERY_TRACES: ToolboxRead = ToolboxRead {
    name: "query_traces",
    arguments: &[
        "startTime",
        "endTime",
        "groupBy",
        "metric",
        "nameSearchText",
        "hasException",
        "rootOnly",
        "limit",
    ],
    service_argument: "serviceId",
};

pub(super) const SEARCH_LOGS: ToolboxRead = ToolboxRead {
    name: "search_logs",
    arguments: &[
        "startTime",
        "endTime",
        "severityTexts",
        "bodySearchText",
        "traceId",
        "limit",
    ],
    service_argument: "serviceId",
};

pub(super) const QUERY_METRICS: ToolboxRead = ToolboxRead {
    name: "query_metrics",
    arguments: &[
        "startTime",
        "endTime",
        "metricName",
        "aggregationType",
        "attributes",
        "groupBy",
    ],
    service_argument: "entityId",
};

impl ToolboxRead {
    /// The read `args` asks for. The service is one the repository serves, whatever the model
    /// named: another is refused here, before anything is read.
    pub(super) fn prepare(
        self,
        args: &Map<String, Value>,
        scope: &CodeAgentScope,
    ) -> Result<PreparedTelemetryRead, String> {
        let service = pick_scoped_service(args, scope)?;
        let mut arguments: Map<String, Value> = self
            .arguments
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), args.get(*name)?.clone())))
            .filter(|(_, value)| !value.is_null())
            .collect();
        arguments.insert(self.service_argument.to_owned(), json!(service.id));
        let scope = scope.clone();
        Ok(Box::new(move |stores| {
            Box::pin(async move { self.run(&stores, &scope, &service, &arguments).await })
        }))
    }

    async fn run(
        self,
        stores: &TelemetryToolStores,
        scope: &CodeAgentScope,
        service: &ScopedService,
        arguments: &Map<String, Value>,
    ) -> Result<CodeAgentTelemetryToolOutput, String> {
        let Some(db) = &stores.db else {
            return Err("PostgreSQL is not configured for telemetry tool execution.".to_owned());
        };
        // What the agent finds lands in a pull request, which is read outside the project's roles.
        let props = scope
            .read_audience
            .as_ref()
            .map_or_else(InteractionProps::root, ReadAudience::read_props);
        let read = shared_tool_reads::run(SharedRead {
            service: db,
            pool: require_pool(stores)?,
            clickhouse: stores
                .clickhouse
                .as_deref()
                .and_then(ClickHouseQueryClient::native_client),
            code_commits: None,
            project_id: scope.project_id,
            props: &props,
            reads_company_ai_chats: false,
            tool_name: self.name,
            arguments,
        })
        .await;
        let (text, row_count, details) = match read {
            Ok(read) => (read.text, read.row_count.unwrap_or(0), read.details),
            Err(message) => (
                format!("Error executing {}: {message}. Adjust the arguments and try again, or answer with the data you already have.", self.name),
                0,
                None,
            ),
        };
        let label = details
            .as_ref()
            .map_or(self.name, |read| read.label.as_str());
        Ok(CodeAgentTelemetryToolOutput {
            text: format!(
                "Service {} ({}):\n{text}",
                json_quoted(&service.name),
                service.id
            ),
            row_count,
            citation_label: format!("{label} \u{b7} {}", service.name),
            is_truncated: details.is_some_and(|read| read.is_truncated),
        })
    }
}

#[cfg(test)]
#[path = "toolbox_reads_tests.rs"]
mod tests;
