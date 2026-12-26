//! The reads OneUptime AI shares with the MCP server, which the server's app installs when it
//! starts.

use std::sync::Arc;

use ou_ai::shared_tool_reads::install_shared_tool_reader;
use ou_mcp::SharedToolReads;

/// Installs them for this test's process, on a server with every product on.
pub(crate) fn install() {
    install_shared_tool_reader(Arc::new(SharedToolReads::default()));
}
