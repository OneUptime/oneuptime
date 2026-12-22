//! A company AI tool's turns kept as AI calls (Node's `LlmConnectionPullRunner.importTurns` and
//! `findExistingSpanIds`, and the App's `importLlmChatSpans`).
//!
//! The turns not imported before go, as OTLP/JSON ([`super::chat_spans`]), through the same
//! trace ingest as any app's spans ([`OtlpChatImporter`]): the project's drop filters, its
//! fail-closed scrub rules, its trace pipelines and its retention apply to them exactly as to
//! any AI call. A project whose scrub rules cannot be read imports nothing: the read fails and
//! is tried again. A turn already stored under the connection's service is recognized by its
//! span id, which is derived from the connection and the tool's own id, and skipped.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
};
use ou_telemetry::otlp_codec::decode_traces_json;
use ou_telemetry::OtlpIngestService;
use serde_json::Value;
use uuid::Uuid;

use super::chat_spans::{build, span_id_of, SpanPayloadInput};
use super::chats::{ChatTurn, LLM_CHAT_IMPORT_BATCH_SIZE};

/// The span table the turns are kept in.
const SPAN_TABLE: &str = "SpanItemV3";
/// The most span ids one look-up asks for.
const SPAN_ID_LOOKUP_BATCH: usize = 1000;

/// Where a company AI tool's chats go: the trace ingest of the project (Node's
/// `LlmChatSpanImporter`, `OtelTracesIngestService.processTracesFromQueue`).
#[async_trait]
pub trait ChatSpanImporter: Send + Sync {
    /// Keeps one OTLP/JSON trace export of `project_id`, read through `connection_id`. Answers
    /// once its spans are written.
    ///
    /// # Errors
    ///
    /// Why they were not kept: the read fails, and its cursor stays for the next one.
    async fn import_spans(
        &self,
        project_id: Uuid,
        connection_id: Uuid,
        payload: &Value,
    ) -> Result<(), String>;
}

/// The server's own trace ingest ([`OtlpIngestService`]), handed the export as the project's
/// own OTLP request, as Node's App handed its `OtelTracesIngestService`.
pub struct OtlpChatImporter {
    otlp: Arc<OtlpIngestService>,
    drain_to: Option<ClickHouseClient>,
}

impl std::fmt::Debug for OtlpChatImporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtlpChatImporter")
            .field("drains_each_import", &self.drain_to.is_some())
            .finish_non_exhaustive()
    }
}

impl OtlpChatImporter {
    /// The ingest this process runs Telemetry with: its own flusher delivers what is written.
    pub fn shared(otlp: Arc<OtlpIngestService>) -> Self {
        Self {
            otlp,
            drain_to: None,
        }
    }

    /// An ingest of its own, for a process that runs no Telemetry: each import is delivered to
    /// `clickhouse` before it answers, as Node's ingest wrote a batch before it returned.
    pub fn draining(otlp: Arc<OtlpIngestService>, clickhouse: ClickHouseClient) -> Self {
        Self {
            otlp,
            drain_to: Some(clickhouse),
        }
    }
}

#[async_trait]
impl ChatSpanImporter for OtlpChatImporter {
    async fn import_spans(
        &self,
        project_id: Uuid,
        connection_id: Uuid,
        payload: &Value,
    ) -> Result<(), String> {
        let bytes = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
        let request = decode_traces_json(&bytes).map_err(|error| error.to_string())?;
        // The project's own request, as a job sends it: no key, no budget of a key; the batch
        // is filed under the connection.
        let authorized = AuthorizedIngest {
            policy: TelemetryIngestionKeyPolicy {
                project_id: project_id.to_string(),
                ingestion_key_id: connection_id.to_string(),
                key_type: TelemetryIngestionKeyType::Server,
                is_enabled: true,
                expires_at: None,
                allowed_origins: Vec::new(),
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
            resolved_client_origin: None,
            counted: BatchCount {
                bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX).max(1),
                charge: None,
            },
        };
        self.otlp
            .ingest_typed_traces(&authorized, &request, None)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(clickhouse) = &self.drain_to {
            self.otlp
                .wal_writer
                .flush_and_drain(clickhouse)
                .await
                .map_err(|error| format!("the conversations could not be written: {error}"))?;
        }
        Ok(())
    }
}

/// The span ids, of the given ones, the connection's service already has between `from` and
/// `to`: the turns a read imported before (`findExistingSpanIds`). Asked a thousand at a time,
/// every value a parameter.
///
/// # Errors
///
/// When the span table cannot be read.
pub async fn find_existing_span_ids(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    span_ids: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<HashSet<String>, String> {
    let settings = QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let mut existing = HashSet::new();
    for batch in span_ids.chunks(SPAN_ID_LOOKUP_BATCH) {
        let mut statement = Statement::new();
        statement.push_sql(&format!(
            "SELECT spanId FROM {SPAN_TABLE} WHERE projectId = "
        ));
        statement.push_param(ChParamType::String, project_id.to_string());
        statement.push_sql(" AND primaryEntityId = ");
        statement.push_param(ChParamType::String, service_id.to_string());
        statement.push_sql(" AND startTime >= ");
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(from));
        statement.push_sql(" AND startTime <= ");
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(to));
        statement.push_sql(" AND spanId IN ");
        statement.push_text_array_param(batch, ParamOptions::default());
        let rows = clickhouse
            .query_statement_json_values(&statement, &settings)
            .await
            .map_err(|error| {
                format!("the conversations already imported could not be read: {error}")
            })?;
        existing.extend(rows.iter().filter_map(|row| {
            row.get("spanId")
                .and_then(Value::as_str)
                .map(str::to_lowercase)
        }));
    }
    Ok(existing)
}

/// Where a connection's turns are kept.
#[derive(Debug, Clone, Copy)]
pub struct ImportTarget<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// Its name, or its provider's title.
    pub connection_name: &'a str,
    /// Its telemetry service.
    pub service_id: Uuid,
    /// ...by name.
    pub service_name: &'a str,
    /// `gen_ai.provider.name` of the tool.
    pub gen_ai_provider_name: &'a str,
    /// Whether what was written is kept ("Keep what was written", `storeConversationText`).
    pub keep_text: bool,
}

/// What an import kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Imported {
    /// The turns not imported before.
    pub turns: usize,
    /// The conversations they belong to.
    pub conversations: usize,
}

/// The turns not imported before - not stored already, and not twice in this read - through the
/// trace ingest in batches of [`LLM_CHAT_IMPORT_BATCH_SIZE`] (`importTurns`).
///
/// # Errors
///
/// When the stored turns cannot be read, or a batch is not kept.
pub async fn import_turns(
    clickhouse: &ClickHouseClient,
    importer: &dyn ChatSpanImporter,
    target: &ImportTarget<'_>,
    turns: &[ChatTurn],
) -> Result<Imported, String> {
    let (Some(earliest), Some(latest)) = (
        turns.iter().map(|turn| turn.started_at).min(),
        turns.iter().map(|turn| turn.started_at).max(),
    ) else {
        return Ok(Imported::default());
    };
    let connection_id = target.connection_id.to_string();
    let span_ids: Vec<String> = turns
        .iter()
        .map(|turn| span_id_of(&connection_id, &turn.turn_id))
        .collect();
    let existing = find_existing_span_ids(
        clickhouse,
        target.project_id,
        target.service_id,
        &span_ids,
        earliest - Duration::hours(24),
        latest + Duration::hours(24),
    )
    .await?;
    let mut seen = HashSet::new();
    let fresh: Vec<ChatTurn> = turns
        .iter()
        .zip(&span_ids)
        .filter(|(_, span_id)| !existing.contains(*span_id) && seen.insert((*span_id).clone()))
        .map(|(turn, _)| turn.clone())
        .collect();
    for batch in fresh.chunks(LLM_CHAT_IMPORT_BATCH_SIZE) {
        let payload = build(&SpanPayloadInput {
            turns: batch,
            connection_id: &connection_id,
            connection_name: target.connection_name,
            service_name: target.service_name,
            gen_ai_provider_name: target.gen_ai_provider_name,
            keep_text: target.keep_text,
        });
        importer
            .import_spans(target.project_id, target.connection_id, &payload)
            .await?;
    }
    let conversations: HashSet<&str> = fresh
        .iter()
        .map(|turn| turn.conversation_id.as_str())
        .collect();
    Ok(Imported {
        turns: fresh.len(),
        conversations: conversations.len(),
    })
}
