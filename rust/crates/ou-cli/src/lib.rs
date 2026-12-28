//! Native Rust OneUptime CLI (`ou-cli`, Phase 2.7 `#13728`, replacing `packages/CLI`).
//!
//! Derives all 400+ dynamic API resource commands directly from `ou-schema-ir`, enforces
//! same-server redirects on all HTTP calls, supports `json`/`yaml`/`table`/`wide`/`-q`
//! output formats, and preserves exact exit codes (`0`/`1`/`2`/`3`).

pub mod client;
pub mod color;
pub mod commander;
pub mod commandline;
pub mod commands;
pub mod completion;
pub mod config;
pub mod doctor;
pub mod dsym;
pub mod error;
pub mod help;
pub mod js_date;
pub mod js_value;
pub mod log_follow;
pub mod output;
pub mod prompt;
pub mod resources;
pub mod spinner;
pub mod telemetry;
pub mod v8_json;

pub use commands::{run_cli, CliOutput, CliRuntime};
pub use error::{CliError, CliExitCode};
