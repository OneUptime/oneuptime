//! Why a connection to an MCP server failed (Node's `McpClientError` and
//! `ExternalMcpServerFailureKind`), shared between the server and the Runner.

use std::fmt;

use serde::{Serialize, Serializer};

/// Why a connection failed (`ExternalMcpServerFailureKind`); the names are Node's, and the
/// Dashboard's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// OneUptime may not reach the address (a private or internal address).
    AddressNotAllowed,
    /// No answer at all: a name that does not resolve, a refused connection, TLS.
    Unreachable,
    /// The server refused the sign-in (HTTP 401 or 403).
    SignInRefused,
    /// The OAuth token URL did not hand out a token.
    TokenRequestFailed,
    /// Something answered, but not as an MCP server does.
    NotAnMcpServer,
    /// The server took longer than OneUptime waits.
    TimedOut,
    /// The answer was larger than OneUptime reads.
    TooLarge,
    /// The server answered with an error of its own.
    ServerError,
    /// Anything else.
    Other,
}

impl FailureKind {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 9] = [
        Self::AddressNotAllowed,
        Self::Unreachable,
        Self::SignInRefused,
        Self::TokenRequestFailed,
        Self::NotAnMcpServer,
        Self::TimedOut,
        Self::TooLarge,
        Self::ServerError,
        Self::Other,
    ];

    /// The kind's name, as the Dashboard reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AddressNotAllowed => "AddressNotAllowed",
            Self::Unreachable => "Unreachable",
            Self::SignInRefused => "SignInRefused",
            Self::TokenRequestFailed => "TokenRequestFailed",
            Self::NotAnMcpServer => "NotAnMcpServer",
            Self::TimedOut => "TimedOut",
            Self::TooLarge => "TooLarge",
            Self::ServerError => "ServerError",
            Self::Other => "Other",
        }
    }

    /// The kind `name` names (`isExternalMcpServerFailureKind`), if any.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

impl Serialize for FailureKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// A failed connection, as Node's `McpClientError` describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct McpError {
    /// Why it failed.
    pub kind: FailureKind,
    /// One plain sentence: what happened.
    pub message: String,
    /// The HTTP status the server answered with, when it answered.
    pub status: Option<u16>,
    /// The JSON-RPC error code the server answered with, when it did.
    pub rpc_code: Option<f64>,
}

impl McpError {
    /// A failure of `kind`, said in `message`.
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status: None,
            rpc_code: None,
        }
    }

    /// The failure, with the HTTP status the server answered with.
    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpError {}

/// The JSON-RPC code of a method the server does not know (`JSON_RPC_METHOD_NOT_FOUND`).
pub const JSON_RPC_METHOD_NOT_FOUND: f64 = -32601.0;

/// `Math.round(bytes / 1024)`: a cap in kilobytes, as Node words it.
pub fn kilobytes(bytes: usize) -> u64 {
    (bytes as f64 / 1024.0).round() as u64
}
