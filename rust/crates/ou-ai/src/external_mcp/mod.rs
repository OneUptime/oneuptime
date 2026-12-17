//! A project's own MCP servers (Node's `Utils/AI/Mcp` and `Types/AI/ExternalMcpServer`): the
//! client OneUptime reaches them with - Streamable HTTP, or legacy HTTP+SSE, signed in with a
//! bearer token, headers or OAuth client credentials, behind the egress check, or through one
//! of the project's Runners - Test connection, and the rules their settings are saved by.

pub mod access;
pub mod check;
pub mod client;
pub mod egress;
pub mod error;
pub(crate) mod js_json;
pub mod limits;
pub mod runner_proxy;
pub mod settings;
pub(crate) mod sign_in;
pub(crate) mod sse;
pub mod store;
pub mod tool;
pub mod toolkit;

use sha2::{Digest, Sha256};

/// The SHA-256 of `text`'s UTF-8, in lower-case hex (`crypto.createHash("sha256")`).
pub(crate) fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}
