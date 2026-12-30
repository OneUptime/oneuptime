//! Command dispatcher implementing every OneUptime CLI command:
//! `login`, `context`, `version`, `whoami`, `resources`, `doctor`, `logs`, `completion`,
//! `deploy`, `dbt`, `dsym`, `data-checks`, `cloud-cost`, and dynamic schema-IR CRUD/action
//! subcommands (`#13728`).

mod account_and_ops;
mod integrations;
mod resources;
mod spec;
#[cfg(test)]
mod tests;

pub use account_and_ops::DEFAULT_INSTANCE_URL;

use account_and_ops::*;
use integrations::*;
use resources::*;
use spec::*;

use crate::client::{
    holds_list, AdminDoctorHealthResponse, ApiClient, ConnectionSettings, CLI_VERSION,
};
use crate::color::color_enabled;
use crate::commander::{
    read_command, read_group, split_operands, ArgSpec, CommandSpec, Given, GroupReading,
    OptionSpec, Parsed, Reading,
};
use crate::commandline::read_root_options;
use crate::completion::{
    completion_script, CompletionMetadata, STANDARD_RESOURCE_SUBCOMMANDS, SUPPORTED_SHELLS,
};
use crate::config::{
    mask_api_key, validate_instance_url, CliContext, ConfigManager, CredentialFlags,
};
use crate::dsym::{
    build_dsym_uploads, describe_dsym_upload, describe_dsym_upload_refusal, describe_left_out,
    read_dsym_files, DSYM_UPLOAD_LIMITS,
};
use crate::error::{is_json_requested, CliError, CliExitCode, ErrorContext};
use crate::help::{self, HelpCommand};
use crate::js_value::{js, js_number_text, JsObject, JsValue, ToJs};
use crate::log_follow::{
    next_follow_cursor, next_follow_interval_seconds, parse_retry_after_seconds, parse_row_time,
    parse_server_date, LogFollowDeduper, FOLLOW_MAX_IDLE_INTERVAL_SECONDS, FOLLOW_SEEN_LIMIT,
};
use crate::output::{
    box_table, cyan, format_json, format_value, shorten, DisplayOptions, OutputFormat,
};
use crate::prompt::SharedPrompter;
use crate::resources::{
    build_custom_role_delete_choices, build_explicit_select, build_resource_catalog,
    default_select_for, describe_fields, field_flag_options_for, find_person_id_by_email,
    friendly_id_query, groupable_columns_pg, is_valid_uuid, left_out_fields_warning,
    normalize_person_email, parse_dynamic_field_flags_for, parse_group_by_flag, person_fields,
    read_with_auto_strip, with_indefinite_article, ActionSpecKind, DescribedField,
    FieldFlagOperation, FriendlyIdColumns, ResourceDescriptor, ResourceModelType,
    COUNT_BY_GROUP_MAX_COLUMNS, COUNT_BY_GROUP_MAX_GROUPS,
};
use crate::spinner::Spinner;
use crate::telemetry::{
    build_change_event, describe_recorded, dsym_upload_retry_wait_seconds, normalize_log_severity,
    parse_key_value_attributes, parse_since, trim_dbt_manifest, trim_dbt_run_results,
    ChangeEventInput, DSYM_UPLOAD_MAX_ATTEMPTS,
};
use crate::v8_json::json_parse_error;
use chrono::{DateTime, Utc};
use clap::{Args, Parser, Subcommand};
use ou_config::EnvSource;
use ou_wire::fields_left_out_note;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where a line for standard error goes the moment it is known, rather than with the
/// command's output at its end: a warning printed before a wait, as `packages/CLI` prints
/// it. The process's standard error, unless the lines are kept.
#[derive(Debug, Clone, Default)]
pub struct LiveStderr {
    /// The lines, in order, when they are kept rather than printed.
    kept: Option<Arc<Mutex<Vec<String>>>>,
}

impl LiveStderr {
    /// A `LiveStderr` that keeps its lines rather than printing them, and the lines it keeps.
    #[cfg(any(test, feature = "testkit"))]
    pub fn kept() -> (Self, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = Some(Arc::clone(&lines));
        (Self { kept }, lines)
    }

    /// Writes `text` on standard error now, with no line end, or keeps it: what a spinner
    /// shows.
    pub fn write(&self, text: &str) {
        match &self.kept {
            Some(lines) => lines
                .lock()
                .map(|mut lines| lines.push(text.to_string()))
                .unwrap_or_default(),
            None => {
                let mut err = std::io::stderr().lock();
                let _ = write!(err, "{text}").and_then(|()| err.flush());
            }
        }
    }

    /// Prints `line` on standard error now, or keeps it.
    pub fn print(&self, line: &str) {
        match &self.kept {
            Some(lines) => lines
                .lock()
                .map(|mut lines| lines.push(line.to_string()))
                .unwrap_or_default(),
            None => {
                // A closed standard error loses the line, as Node's did, without a panic.
                let mut err = std::io::stderr().lock();
                let _ = writeln!(err, "{line}").and_then(|()| err.flush());
            }
        }
    }
}

/// Where streamed stdout lines (e.g. `oneuptime logs --follow`) go immediately.
#[derive(Debug, Clone, Default)]
pub struct LiveStdout {
    /// When true, write each line straight to process stdout and flush immediately.
    stream_to_process: bool,
    /// Optional buffer collecting emitted lines for tests.
    kept: Option<Arc<Mutex<Vec<String>>>>,
    /// Whether whatever read standard output has gone (`logs --follow | head`).
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl LiveStdout {
    /// Streams lines directly to process stdout as they arrive.
    pub fn streaming() -> Self {
        Self {
            stream_to_process: true,
            kept: None,
            closed: Arc::default(),
        }
    }

    /// Collects streamed lines into an injectable buffer for tests.
    #[cfg(any(test, feature = "testkit"))]
    pub fn kept() -> (Self, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                stream_to_process: false,
                kept: Some(Arc::clone(&lines)),
                closed: Arc::default(),
            },
            lines,
        )
    }

    /// Whether lines are written directly to process stdout (suppressing final duplicate print).
    pub fn is_streaming(&self) -> bool {
        self.stream_to_process
    }

    /// Emits `line` immediately when streaming or capturing.
    pub fn print(&self, line: &str) {
        self.emit(line, "\n");
    }

    /// Writes `text`, a command's whole output, as it is, without the line break that ends every
    /// other output, and gives back what is left to print: nothing when streaming, else `text`.
    pub fn write_file_text(&self, text: &str) -> String {
        if !self.stream_to_process {
            return text.to_string();
        }
        self.emit(text, "");
        String::new()
    }

    fn emit(&self, text: &str, end: &str) {
        if let Some(lines) = &self.kept {
            if let Ok(mut guard) = lines.lock() {
                guard.push(text.to_string());
            }
        }
        if self.stream_to_process {
            let mut out = std::io::stdout().lock();
            if let Err(error) = write!(out, "{text}{end}").and_then(|()| out.flush()) {
                if error.kind() == std::io::ErrorKind::BrokenPipe {
                    self.closed
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
    }

    /// Whether whatever read standard output has gone, so nothing more is worth printing.
    pub fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Shareable `ou_ops::runner::Runner` handle for deterministic doctor testing.
#[derive(Clone)]
pub struct SharedOpsRunner(pub Arc<dyn ou_ops::runner::Runner + Send + Sync>);

impl std::fmt::Debug for SharedOpsRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedOpsRunner(..)")
    }
}

/// Injectable runtime environment for deterministic unit & integration testing.
#[derive(Debug, Clone)]
pub struct CliRuntime {
    /// Environment variables (`ONEUPTIME_API_KEY`, `ONEUPTIME_URL`, `NO_COLOR`, `HOME`, ...).
    pub env: EnvSource,
    /// Config manager pointing to `~/.oneuptime/config.json`.
    pub config: ConfigManager,
    /// Whether stdout is an interactive TTY.
    pub stdout_is_tty: bool,
    /// Whether stderr is an interactive TTY (`process.stderr.isTTY`).
    pub stderr_is_tty: bool,
    /// How many columns wide standard output's terminal is (`process.stdout.columns`), when
    /// it is one: what help is wrapped to.
    pub stdout_columns: Option<usize>,
    /// How many columns wide standard error's terminal is, when it is one.
    pub stderr_columns: Option<usize>,
    /// Whether stdin is an interactive TTY: a command asks a question only when stdin and
    /// stdout both are (`isInteractiveTerminal`).
    pub stdin_is_tty: bool,
    /// Optional piped stdin text (for `--api-key-stdin`).
    pub stdin_data: Option<String>,
    /// Who answers a question the command asks: the person at the terminal.
    pub prompter: SharedPrompter,
    /// CLI version string (defaults to workspace package version).
    pub cli_version: String,
    /// How long one second of a retry wait lasts: one second, except in tests.
    pub retry_wait_unit: Duration,
    /// Where warnings printed while a command runs go: the process's standard error.
    pub live_stderr: LiveStderr,
    /// Where streaming output (such as `logs --follow`) is written as it arrives.
    pub live_stdout: LiveStdout,
    /// What stands in for Ctrl-C and SIGTERM in a test of `logs --follow`, which ends at `true`.
    pub follow_stop: Option<tokio::sync::watch::Receiver<bool>>,
    /// Optional poll limit for `logs --follow` tests (`None` = run until Ctrl-C).
    pub follow_max_polls: Option<usize>,
    /// Optional `ou-ops` command runner override (for deterministic compose/k8s doctor tests).
    pub ops_runner: Option<SharedOpsRunner>,
}

impl CliRuntime {
    /// A client of the instance at `api_url` with `api_key`, trusting and waiting as this
    /// runtime's environment says (`NODE_EXTRA_CA_CERTS`, `NODE_TLS_REJECT_UNAUTHORIZED`).
    pub fn api_client(&self, api_url: &str, api_key: &str) -> Result<ApiClient, CliError> {
        let (settings, _) = ConnectionSettings::from_env(&self.env);
        ApiClient::with_settings(api_url, api_key, &settings)
    }

    /// `isInteractiveTerminal`: whether a command may ask the person at the terminal.
    pub fn is_interactive(&self) -> bool {
        self.stdin_is_tty && self.stdout_is_tty
    }

    /// Constructs a runtime backed by the real process environment.
    pub fn from_process(env: EnvSource, stdout_is_tty: bool) -> Self {
        let config = ConfigManager::from_env(&env);
        Self {
            env,
            config,
            stdout_is_tty,
            stderr_is_tty: false,
            stdout_columns: None,
            stderr_columns: None,
            stdin_is_tty: false,
            stdin_data: None,
            prompter: SharedPrompter::default(),
            cli_version: CLI_VERSION.to_string(),
            retry_wait_unit: Duration::from_secs(1),
            live_stderr: LiveStderr::default(),
            live_stdout: LiveStdout::default(),
            follow_stop: None,
            follow_max_polls: None,
            ops_runner: None,
        }
    }
}

/// Result of executing one CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutput {
    /// Captured stdout text.
    pub stdout: String,
    /// Captured stderr text (warnings, hints, or formatted errors).
    pub stderr: String,
    /// Process exit code (`0`, `1`, `2`, `3`).
    pub exit_code: CliExitCode,
}

/// Top-level `oneuptime` CLI parser matching `packages/CLI/Program.ts`.
#[derive(Debug, Parser)]
#[command(
    name = "oneuptime",
    version,
    about = "OneUptime CLI - Manage your OneUptime resources from the command line"
)]
pub struct RootCli {
    /// API key (overrides config/env).
    #[arg(long, global = true)]
    pub api_key: Option<String>,
    /// OneUptime instance URL (overrides config/env).
    #[arg(long, global = true)]
    pub url: Option<String>,
    /// Use a specific saved context.
    #[arg(long, global = true)]
    pub context: Option<String>,
    /// Output format (`json`, `table`, `wide`, `yaml`).
    #[arg(short = 'o', long = "output", global = true)]
    pub output: Option<String>,
    /// Print JSON (same as `-o json`; wins over `-o`).
    #[arg(long, global = true)]
    pub json: bool,
    /// Print only resource IDs (one per line).
    #[arg(short = 'q', long = "quiet", global = true)]
    pub quiet: bool,
    /// Disable ANSI color output.
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: RootSubcommand,
}

/// Built-in commands + external dynamic resource commands.
#[derive(Debug, Subcommand)]
pub enum RootSubcommand {
    /// Authenticate with a OneUptime instance and save a context.
    Login(LoginArgs),
    /// Manage saved OneUptime contexts.
    Context {
        /// Context action.
        #[command(subcommand)]
        action: ContextSubcommand,
    },
    /// Print CLI version.
    Version,
    /// Print active credentials and optionally verify against the server.
    Whoami {
        /// Verify credentials and compare CLI/server versions.
        #[arg(long)]
        check: bool,
    },
    /// List available OneUptime API resources.
    Resources {
        /// Filter by model type (`database` or `analytics`).
        #[arg(long = "type")]
        model_type: Option<String>,
        /// Substring filter across command name, singular/plural name, and API path.
        #[arg(long)]
        search: Option<String>,
    },
    /// Run connectivity, auth, and server health diagnostics.
    Doctor(DoctorArgs),
    /// Query or stream logs from OneUptime.
    Logs(LogsArgs),
    /// Generate shell completion script (`bash`, `zsh`, `fish`, `powershell`).
    Completion {
        /// Target shell name.
        shell: String,
    },
    /// Record a deployment or change event.
    Deploy(DeployArgs),
    /// Upload dbt artifacts.
    Dbt {
        /// dbt action.
        #[command(subcommand)]
        action: DbtSubcommand,
    },
    /// Upload Apple dSYM debug symbols.
    Dsym {
        /// dSYM action.
        #[command(subcommand)]
        action: DsymSubcommand,
    },
    /// Apply declarative data observability checks.
    #[command(name = "data-checks")]
    DataChecks {
        /// data-checks action.
        #[command(subcommand)]
        action: DataChecksSubcommand,
    },
    /// Inspect or export cloud costs (FOCUS 1.2).
    #[command(name = "cloud-cost")]
    CloudCost {
        /// cloud-cost action.
        #[command(subcommand)]
        action: CloudCostSubcommand,
    },
    /// Print CLI version and configured endpoint (Phase 0 compatibility alias).
    Info,
}

/// Arguments for `oneuptime login`.
#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Optional positional API key.
    pub positional_api_key: Option<String>,
    /// Optional positional instance URL.
    pub positional_url: Option<String>,
    /// Context name to save under.
    #[arg(long = "context-name", default_value = "default")]
    pub context_name: String,
    /// Read API key from stdin.
    #[arg(long = "api-key-stdin")]
    pub api_key_stdin: bool,
    /// Skip live API key verification.
    #[arg(long = "skip-verify")]
    pub skip_verify: bool,
}

/// Subcommands under `oneuptime context`.
#[derive(Debug, Subcommand)]
pub enum ContextSubcommand {
    /// List saved contexts.
    List,
    /// Switch active context.
    Use {
        /// Context name.
        name: String,
    },
    /// Show the current active context.
    Current,
    /// Delete a saved context.
    Delete {
        /// Context name.
        name: String,
    },
}

/// Arguments for `oneuptime doctor`.
#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Run Docker Compose installation doctor.
    #[arg(long)]
    pub compose: Option<Option<String>>,
    /// Run Kubernetes installation doctor.
    #[arg(long)]
    pub kubernetes: bool,
    /// Kubernetes namespace.
    #[arg(short = 'n', long)]
    pub namespace: Option<String>,
    /// Helm release name.
    #[arg(short = 'r', long)]
    pub release: Option<String>,
    /// Kubeconfig context.
    #[arg(long = "kube-context")]
    pub kube_context: Option<String>,
    /// Limit checks to one component.
    #[arg(long)]
    pub component: Option<String>,
    /// Run all checks.
    #[arg(long)]
    pub all: bool,
    /// Include logs.
    #[arg(long)]
    pub logs: bool,
    /// Time window for logs.
    #[arg(long)]
    pub since: Option<String>,
    /// Reference identifier.
    #[arg(long)]
    pub reference: Option<String>,
    /// Apply automated fixes.
    #[arg(long)]
    pub fix: bool,
    /// Auto-confirm prompts.
    #[arg(long)]
    pub yes: bool,
    /// Create diagnostic support bundle.
    #[arg(long)]
    pub bundle: bool,
}

/// Arguments for `oneuptime logs`.
#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Service name or UUID.
    #[arg(long)]
    pub service: Option<String>,
    /// Log severity filter.
    #[arg(long)]
    pub severity: Option<String>,
    /// Start window (`15m`, `1h`, `7d`, or ISO-8601).
    #[arg(long, default_value = "1h")]
    pub since: String,
    /// Substring search on log body.
    #[arg(long)]
    pub search: Option<String>,
    /// Max records per query.
    #[arg(long, default_value_t = 50)]
    pub limit: u64,
    /// Follow new logs continuously.
    #[arg(short = 'f', long)]
    pub follow: bool,
    /// Poll interval in seconds for `--follow`, such as 2 or 0.5.
    #[arg(long, default_value = "2")]
    pub interval: String,
}

/// Arguments for `oneuptime deploy`.
#[derive(Debug, Args)]
pub struct DeployArgs {
    /// Service name.
    #[arg(long)]
    pub service: Option<String>,
    /// Deployed service version.
    #[arg(long = "service-version")]
    pub service_version: Option<String>,
    /// Previous version.
    #[arg(long = "previous-version")]
    pub previous_version: Option<String>,
    /// Git commit SHA.
    #[arg(long)]
    pub commit: Option<String>,
    /// Repository URL.
    #[arg(long)]
    pub repository: Option<String>,
    /// Git branch.
    #[arg(long)]
    pub branch: Option<String>,
    /// Pull request number.
    #[arg(long = "pull-request")]
    pub pull_request: Option<String>,
    /// Target environment.
    #[arg(long)]
    pub environment: Option<String>,
    /// Event title.
    #[arg(long)]
    pub title: Option<String>,
    /// Event description.
    #[arg(long)]
    pub description: Option<String>,
    /// Event type (default `deployment`).
    #[arg(long = "type", default_value = "deployment")]
    pub event_type: String,
    /// Event timestamp (ISO-8601).
    #[arg(long)]
    pub time: Option<String>,
    /// Custom attributes (`key=value`).
    #[arg(long = "attribute")]
    pub attributes: Vec<String>,
    /// Telemetry ingestion key override.
    #[arg(long = "ingestion-key")]
    pub ingestion_key: Option<String>,
}

/// Subcommands under `oneuptime dbt`.
#[derive(Debug, Subcommand)]
pub enum DbtSubcommand {
    /// Upload `manifest.json` and/or `run_results.json`.
    Upload {
        /// dbt target directory (default `target`).
        #[arg(long = "target-path", default_value = "target")]
        target_path: String,
        /// Explicit path to `manifest.json`.
        #[arg(long)]
        manifest: Option<String>,
        /// Explicit path to `run_results.json`.
        #[arg(long = "run-results")]
        run_results: Option<String>,
        /// Optional dbt project name override.
        #[arg(long)]
        project: Option<String>,
        /// Telemetry ingestion key override.
        #[arg(long = "ingestion-key")]
        ingestion_key: Option<String>,
    },
}

/// Subcommands under `oneuptime dsym`.
#[derive(Debug, Subcommand)]
pub enum DsymSubcommand {
    /// Discover and upload Apple dSYM bundles/binaries.
    Upload {
        /// Paths to `.dSYM` bundles, folders, or Mach-O binaries.
        #[arg(required = true)]
        paths: Vec<String>,
        /// Application name.
        #[arg(long)]
        app: Option<String>,
        /// Telemetry ingestion key override.
        #[arg(long = "ingestion-key")]
        ingestion_key: Option<String>,
    },
}

/// Subcommands under `oneuptime data-checks`.
#[derive(Debug, Subcommand)]
pub enum DataChecksSubcommand {
    /// Apply a declarative data observability checks manifest.
    Apply {
        /// Path to manifest file (YAML or JSON).
        file: PathBuf,
        /// Plan changes without applying them.
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// Remove checks absent from the manifest.
        #[arg(long)]
        prune: bool,
    },
}

/// Subcommands under `oneuptime cloud-cost`.
#[derive(Debug, Subcommand)]
pub enum CloudCostSubcommand {
    /// Break down cloud spend by dimension.
    Breakdown {
        /// Grouping dimension.
        #[arg(long, default_value = "service")]
        by: String,
        /// Tag key when `--by tag`.
        #[arg(long = "tag-key")]
        tag_key: Option<String>,
        /// Saved view ID.
        #[arg(long)]
        view: Option<String>,
        /// Period (`this-month`, `last-month`, `last-week`, `last-30-days`).
        #[arg(long, default_value = "this-month")]
        period: String,
        /// Custom start date.
        #[arg(long = "start-date")]
        start_date: Option<String>,
        /// Custom end date.
        #[arg(long = "end-date")]
        end_date: Option<String>,
        /// Only these cloud accounts' costs, as `--account a b` or `--account a --account b`.
        #[arg(long = "account", num_args = 1..)]
        accounts: Vec<String>,
        /// Currency code.
        #[arg(long)]
        currency: Option<String>,
        /// Cost basis (`billed`, `amortized`, `net`).
        #[arg(long)]
        basis: Option<String>,
        /// Disable comparison period.
        #[arg(long = "no-compare")]
        no_compare: bool,
        /// Output raw CSV.
        #[arg(long)]
        csv: bool,
    },
    /// Export FOCUS 1.2 cloud cost CSV.
    Export {
        /// Period (`last-month`, `this-month`, `last-week`, `last-30-days`).
        #[arg(long, default_value = "last-month")]
        period: String,
        /// Custom start date.
        #[arg(long = "start-date")]
        start_date: Option<String>,
        /// Custom end date.
        #[arg(long = "end-date")]
        end_date: Option<String>,
        /// Only these cloud accounts' costs, as `--account a b` or `--account a --account b`.
        #[arg(long = "account", num_args = 1..)]
        accounts: Vec<String>,
        /// Write CSV output to file instead of stdout.
        #[arg(long)]
        file: Option<PathBuf>,
    },
}

/// Executes a full CLI invocation and returns captured stdout, stderr, and exit code.
pub async fn run_cli(args: &[String], runtime: &CliRuntime) -> CliOutput {
    let raw_json_err = is_json_requested(args);
    // Read from the whole command line, as Node reads `process.argv`: it holds even when the
    // command line itself could not be read.
    let use_color = color_enabled(args, &runtime.env, runtime.stdout_is_tty);
    // The root program's options, wherever they stand: commander refuses a bad one before
    // anything else, in its own words, on standard error alone.
    let line = match read_root_options(args) {
        Ok(line) => line,
        Err(message) => {
            return CliOutput {
                stdout: String::new(),
                stderr: message,
                exit_code: CliExitCode::GeneralError,
            }
        }
    };
    if line.options.version {
        return CliOutput {
            stdout: runtime.cli_version.clone(),
            stderr: String::new(),
            exit_code: CliExitCode::Success,
        };
    }
    let catalog = build_resource_catalog();
    let command = match walk_command_line(&line.rest, &catalog, HelpWidths::of(runtime)) {
        Walked::Printed(text, exit_code) => {
            let (stdout, stderr) = if exit_code == CliExitCode::Success {
                (text, String::new())
            } else {
                (String::new(), text)
            };
            return CliOutput {
                stdout,
                stderr,
                exit_code,
            };
        }
        Walked::Resource(resource, subcommand, parsed) => {
            Command::Resource(resource, subcommand, parsed)
        }
        Walked::Clap(words) => {
            let command_args: Vec<String> = args.iter().take(1).cloned().chain(words).collect();
            match RootCli::try_parse_from(&command_args) {
                Ok(cli) => Command::Own(Box::new(cli.command)),
                Err(e) => {
                    let cli_err = CliError::new(e.to_string().trim().to_string());
                    return CliOutput {
                        stdout: String::new(),
                        stderr: cli_err.format_stderr(raw_json_err, use_color),
                        exit_code: cli_err.exit_code(),
                    };
                }
            }
        }
    };

    // Node printed these as it started: a file of extra certificates it could not read, and
    // certificate checks turned off.
    for warning in ConnectionSettings::from_env(&runtime.env).1 {
        runtime
            .live_stderr
            .print(&crate::color::warning(&warning, use_color));
    }

    let options = line.options;
    let mut display = DisplayOptions::resolve(
        options.output,
        options.json,
        options.quiet,
        use_color,
        runtime.stdout_is_tty,
    );
    // `isSpinnerDisabled`: standard error is no terminal, `NO_COLOR` (even empty) or a
    // `--no-color` anywhere turns colour off, or JSON was asked for.
    display.spinner = runtime.stderr_is_tty
        && runtime.env.get("NO_COLOR").is_none()
        && !args.iter().any(|arg| arg == "--no-color")
        && !raw_json_err;

    let cred_flags = CredentialFlags {
        api_key: options.api_key,
        url: options.url,
        context: options.context,
    };

    let mut stderr_lines: Vec<String> = Vec::new();
    let result = match command {
        Command::Own(command) => {
            dispatch(*command, &cred_flags, display, runtime, &mut stderr_lines).await
        }
        Command::Resource(resource, subcommand, parsed) => {
            cmd_dynamic_resource(
                resource,
                &subcommand,
                &parsed,
                &cred_flags,
                display,
                runtime,
                &mut stderr_lines,
            )
            .await
        }
    };

    match result {
        Ok((stdout, exit_code)) => CliOutput {
            stdout,
            stderr: stderr_lines.join("\n"),
            exit_code,
        },
        Err(err) => {
            stderr_lines.push(err.format_stderr(
                display.is_json_requested() || raw_json_err,
                display.use_color,
            ));
            CliOutput {
                stdout: String::new(),
                stderr: stderr_lines.join("\n"),
                exit_code: err.exit_code(),
            }
        }
    }
}
