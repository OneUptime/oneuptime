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
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::agentic::ToolExecutionOutcome;

/// What a server that installed no reader answers.
pub const NOT_READ_HERE: &str =
    "This server does not read this for OneUptime AI, so nothing was read.";

/// One read: which, of what project, and as whom.
#[derive(Debug, Clone, Copy)]
pub struct SharedRead<'a> {
    /// What the records are read with.
    pub service: &'a PgService,
    /// The project the read is held to, whoever reads.
    pub project_id: Uuid,
    /// The person who asks, or OneUptime in a run of its own.
    pub props: &'a InteractionProps,
    /// The tool the model called.
    pub tool_name: &'a str,
    /// What it called it with.
    pub arguments: &'a Map<String, Value>,
}

/// What answers the shared reads.
#[async_trait]
pub trait SharedToolReader: Send + Sync + std::fmt::Debug {
    /// What the read answers. One the reader may not have, or whose product is switched off, is
    /// an answer that says so to the model; an `Err` is what went wrong.
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String>;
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
