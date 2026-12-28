//! The reads that Ask AI, the chat, an investigation, a repair and a runbook's AI step share with
//! the MCP server, so that a question is answered alike wherever it is asked.
//!
//! The reading is `ou-mcp`'s toolbox, which this crate does not depend on: the app installs it at
//! boot ([`install_shared_tool_reader`]). A server that installed none says so and reads nothing.
//!
//! Who reads is in the props alone. Ask AI and the chat read as the person asking. A run of
//! OneUptime's own reads as OneUptime in its project, and leaves out what not everyone who may
//! read its writing may open ([`ou_db_pg::ReadAudience::read_props`]).

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::agentic::ToolExecutionOutcome;
use crate::code_host_commits::CodeHostCommits;

/// What a server that installed no reader answers.
pub const NOT_READ_HERE: &str =
    "This server does not read this for OneUptime AI, so nothing was read.";

/// One read: which, of what project, and as whom.
#[derive(Debug, Clone, Copy)]
pub struct SharedRead<'a> {
    /// What the records are read with.
    pub service: &'a PgService,
    /// The stores the telemetry is read in, and who may read it looked up in, by a reader that
    /// has no routes of a server's to read it through.
    pub pool: &'a PgPool,
    /// The telemetry's own store; none where none is configured.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// What a change's commits are read through; none on a server that reads no repository.
    pub code_commits: Option<&'a CodeHostCommits>,
    /// The project the read is held to, whoever reads.
    pub project_id: Uuid,
    /// The person who asks, or OneUptime in a run of its own.
    pub props: &'a InteractionProps,
    /// Whether OneUptime, or a server admin, reads what a company's people wrote to its AI tools
    /// too: never in a run whose findings others read. For anybody else their permissions say.
    pub reads_company_ai_chats: bool,
    /// The tool the model called.
    pub tool_name: &'a str,
    /// What it called it with.
    pub arguments: &'a Map<String, Value>,
}

/// The answer of a read that was refused: what the model is told, and why.
pub fn refused(text: String, why: String) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        success: false,
        text,
        row_count: None,
        error_message: Some(why),
        details: None,
    }
}

/// The answer of a tool of a product that is switched off on this server, `message` saying which
/// it is and who can switch it on (Node's `AIToolbox.executeTool`).
pub fn product_is_off(message: String) -> ToolExecutionOutcome {
    refused(
        format!("Not done: {message} Do not retry it, and do not offer to set it up another way. Tell the user plainly that it was not done, and who can switch it on."),
        message,
    )
}

/// The answer of a tool whose reader may not have what it was asked for, `message` saying why.
pub fn not_allowed(tool_name: &str, message: String) -> ToolExecutionOutcome {
    refused(
        format!("Refused: {tool_name} was not allowed for the current user. {message} Do not retry it. Tell the user plainly that it was not done, and why."),
        message,
    )
}

/// What answers the shared reads.
#[async_trait]
pub trait SharedToolReader: Send + Sync + std::fmt::Debug {
    /// What the read answers. One the reader may not have, or whose product is switched off, is
    /// an answer that says so to the model; an `Err` is what went wrong.
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String>;
}

/// What the platform's own crate answers some of these reads with, as it answers the Dashboard's
/// pages: the app hands it to its [`SharedToolReader`].
#[async_trait]
pub trait PlatformAnswers: Send + Sync + std::fmt::Debug {
    /// Which of `values`, trimmed and in lower case, a threat feed of the project lists now: each
    /// by the listing its feeds are surest of, an address by a range that holds it too.
    async fn listed_by_threat_feeds(
        &self,
        clickhouse: &ClickHouseClient,
        project_id: Uuid,
        values: &[String],
        now: DateTime<Utc>,
    ) -> Result<Vec<ThreatListing>, String>;

    /// Whether each of the tables asked about is fresh.
    async fn table_freshness(&self, asked: TablesAsked<'_>) -> Result<Vec<TableAnswer>, DbError>;

    /// What each of them is built from and what is built from it, as many steps each way as
    /// `depth` says.
    async fn table_lineage(
        &self,
        asked: TablesAsked<'_>,
        depth: Option<&Value>,
    ) -> Result<Vec<TableAnswer>, DbError>;
}

/// A value that a threat feed lists as known bad.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreatListing {
    /// The value, as it was looked up.
    pub value: String,
    /// The feed.
    pub feed: String,
    /// What the feed calls it, or what kind of value it is.
    pub indicator: String,
    /// How sure the feed is, 0 to 100.
    pub confidence: f64,
    /// The range an address is listed by, when it is not listed itself.
    pub range: Option<String>,
}

/// The tables Data Observability watches that somebody asks about by one name.
#[derive(Debug, Clone, Copy)]
pub struct TablesAsked<'a> {
    /// What the records are read with.
    pub service: &'a PgService,
    /// The database they are in.
    pub pool: &'a PgPool,
    /// The project.
    pub project_id: Uuid,
    /// The person who asks, or OneUptime in a run of its own.
    pub props: &'a InteractionProps,
    /// How they are named: a `schema.table` key, a name alone, or an id.
    pub reference: &'a str,
    /// When it is asked.
    pub now: DateTime<Utc>,
}

/// What is known of one table, told in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableAnswer {
    /// The table.
    pub data_asset_id: String,
    /// Its `schema.table` key.
    pub table: String,
    /// The answer.
    pub answer: String,
}

static READER: OnceLock<Arc<dyn SharedToolReader>> = OnceLock::new();

/// Installs the server's reader (once, at boot): `false` when one already was.
pub fn install_shared_tool_reader(reader: Arc<dyn SharedToolReader>) -> bool {
    READER.set(reader).is_ok()
}

/// The server's reader, when it installed one.
pub fn installed_shared_tool_reader() -> Option<Arc<dyn SharedToolReader>> {
    READER.get().cloned()
}

/// What the server's reader answers `read`.
pub(crate) async fn run(read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
    match installed_shared_tool_reader() {
        Some(reader) => reader.read(read).await,
        None => Err(NOT_READ_HERE.to_string()),
    }
}
