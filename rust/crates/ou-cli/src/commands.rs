//! Command dispatcher implementing every OneUptime CLI command:
//! `login`, `context`, `version`, `whoami`, `resources`, `doctor`, `logs`, `completion`,
//! `deploy`, `dbt`, `dsym`, `data-checks`, `cloud-cost`, and dynamic schema-IR CRUD/action
//! subcommands (`#13728`).

use crate::client::{AdminDoctorHealthResponse, ApiClient, ConnectionSettings};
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
    default_select_for, describe_fields, field_flag_options_for, fields_left_out_note,
    find_person_id_by_email, friendly_id_query, groupable_columns_pg, is_valid_uuid,
    left_out_fields_warning, normalize_person_email, parse_dynamic_field_flags_for,
    parse_group_by_flag, person_fields, read_with_auto_strip, with_indefinite_article,
    ActionSpecKind, DescribedField, FieldFlagOperation, FriendlyIdColumns, ResourceDescriptor,
    ResourceModelType, COUNT_BY_GROUP_MAX_COLUMNS, COUNT_BY_GROUP_MAX_GROUPS,
};
use crate::spinner::Spinner;
use crate::telemetry::{
    build_change_event, describe_recorded, dsym_upload_retry_wait_seconds, normalize_log_severity,
    parse_key_value_attributes, parse_since, trim_dbt_manifest, trim_dbt_run_results,
    DSYM_UPLOAD_MAX_ATTEMPTS,
};
use crate::v8_json::json_parse_error;
use chrono::Utc;
use clap::{Args, Parser, Subcommand};
use ou_config::EnvSource;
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
        if let Some(lines) = &self.kept {
            if let Ok(mut guard) = lines.lock() {
                guard.push(line.to_string());
            }
        }
        if self.stream_to_process {
            let mut out = std::io::stdout().lock();
            if let Err(error) = writeln!(out, "{line}").and_then(|()| out.flush()) {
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
    /// Optional cancellation channel replacing Ctrl-C/SIGTERM in `logs --follow` tests.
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
            cli_version: option_env!("ONEUPTIME_CLI_VERSION")
                .filter(|v| !v.is_empty())
                .unwrap_or(env!("CARGO_PKG_VERSION"))
                .to_string(),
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

/// The root program's long flags, which commander offers as guesses at an unknown option at
/// every level.
const ROOT_LONG_FLAGS: &[&str] = &[
    "--version",
    "--api-key",
    "--url",
    "--context",
    "--output",
    "--json",
    "--quiet",
    "--no-color",
    "--help",
];

/// An option, with what its help says it does.
fn opt(flags: &str, description: &str) -> OptionSpec {
    OptionSpec::new(flags).describe(description)
}

/// An argument, with what its help says it is.
fn arg(spec: &str, description: &str) -> ArgSpec {
    ArgSpec::new(spec).describe(description)
}

/// `createOutputOption` and `createJsonOption`, which every command that prints takes.
fn output_options() -> [OptionSpec; 2] {
    [
        opt(
            "-o, --output <format>",
            "Output format; defaults to table on a terminal, json when piped",
        )
        .choices(&["json", "table", "wide", "yaml"]),
        opt("--json", "Print JSON, the same as -o json"),
    ]
}

/// A command that runs, with its arguments and options, then those every printing command
/// has, last.
fn runs(description: &str, args: Vec<ArgSpec>, options: Vec<OptionSpec>) -> CommandSpec {
    let mut options = options;
    options.extend(output_options());
    CommandSpec::described(description, args, options)
}

/// `--ingestion-key <key>`, which the commands that send telemetry take.
fn ingestion_key_option() -> OptionSpec {
    opt("--ingestion-key <key>", "A telemetry ingestion key")
        .default_shown("ONEUPTIME_TELEMETRY_INGESTION_KEY")
}

/// One of the Node CLI's own commands, as `Program.ts` and its commands register it: one that
/// runs, or one of subcommands, with what it does.
enum CommandTree {
    Runs(CommandSpec),
    Of(&'static str, Vec<(&'static str, CommandSpec)>),
}

/// The root program's options, as `Program.ts` declares them, for its help.
fn root_options() -> Vec<OptionSpec> {
    let mut options = vec![
        opt("-V, --version", "output the version number"),
        opt("--api-key <key>", "API key (overrides config)"),
        opt("--url <url>", "OneUptime instance URL (overrides config)"),
        opt("--context <name>", "Use a specific context"),
    ];
    options.extend(output_options());
    options.extend([
        opt(
            "-q, --quiet",
            "Print only resource IDs, one per line, for Unix piping",
        ),
        opt("--no-color", "Disable colored output"),
    ]);
    options
}

/// What the root program says it is.
const PROGRAM_DESCRIPTION: &str =
    "OneUptime CLI - Manage your OneUptime resources from the command line";

/// The Node CLI's own commands, in the order `Program.ts` registers them, before its
/// resources.
fn own_commands() -> Vec<(&'static str, CommandTree)> {
    vec![
        (
            "login",
            CommandTree::Runs(runs(
                "Authenticate with a OneUptime instance",
                vec![
                    arg(
                        "[api-key]",
                        "API key for authentication (omit to prompt securely or use --api-key-stdin)",
                    ),
                    arg(
                        "[instance-url]",
                        "OneUptime instance URL (e.g. https://oneuptime.com)",
                    ),
                ],
                vec![
                    opt("--context-name <name>", "Name for this context").default_shown("\"default\""),
                    opt("--api-key-stdin", "Read the API key from standard input"),
                    opt(
                        "--skip-verify",
                        "Save credentials without validating them against the server",
                    ),
                ],
            )),
        ),
        (
            "context",
            CommandTree::Of(
                "Manage CLI contexts (environments/projects)",
                vec![
                    ("list", runs("List all configured contexts", vec![], vec![])),
                    (
                        "use",
                        runs(
                            "Switch to a different context",
                            vec![ArgSpec::new("<name>")],
                            vec![],
                        ),
                    ),
                    (
                        "current",
                        runs("Show the current active context", vec![], vec![]),
                    ),
                    (
                        "delete",
                        runs("Delete a context", vec![ArgSpec::new("<name>")], vec![]),
                    ),
                ],
            ),
        ),
        (
            "version",
            CommandTree::Runs(runs("Print CLI version", vec![], vec![])),
        ),
        (
            "whoami",
            CommandTree::Runs(runs(
                "Show current authentication info",
                vec![],
                vec![opt(
                    "--check",
                    "Ask OneUptime whether it takes the key, and show the key's project and OneUptime's version",
                )],
            )),
        ),
        (
            "resources",
            CommandTree::Runs(runs(
                "List all available resource types",
                vec![],
                vec![
                    opt("--type <type>", "Filter by model type: database, analytics"),
                    opt(
                        "--search <term>",
                        "Filter resources matching name or API path",
                    ),
                ],
            )),
        ),
        (
            "doctor",
            // Its output options come first: `doctor` declares them before its own.
            CommandTree::Runs(CommandSpec::described(
                "Diagnose CLI configuration, server reachability, authentication, and installation health; with --compose or --kubernetes, check an installation itself",
                vec![],
                output_options()
                    .into_iter()
                    .chain([
                        opt(
                            "--compose [folder]",
                            "Check the OneUptime installed with Docker Compose in this folder (the current one when not given), with npm run doctor's checks",
                        ),
                        opt(
                            "--kubernetes",
                            "Check the OneUptime Helm release kubectl reaches, with kubectl alone: no bash, jq or curl, on any OS",
                        ),
                        opt(
                            "-n, --namespace <namespace>",
                            "With --kubernetes: the namespace OneUptime runs in (found when not given)",
                        ),
                        opt(
                            "-r, --release <release>",
                            "With --kubernetes: the Helm release (found when not given)",
                        ),
                        opt(
                            "--kube-context <context>",
                            "With --kubernetes: the kubectl context to use instead of the current one (--context names it too)",
                        ),
                        opt(
                            "--component <component>",
                            "With --kubernetes: read the logs of this component only, such as app or nginx",
                        ),
                        opt(
                            "--all",
                            "With --compose or --kubernetes: list the checks that passed too",
                        ),
                        opt(
                            "--logs",
                            "With --compose or --kubernetes: show the errors each component logged in the last hour",
                        ),
                        opt(
                            "--since <duration>",
                            "With --logs: how far back to read the logs, such as 30m, 6h or 2d",
                        ),
                        opt(
                            "--reference <reference>",
                            "With --compose: show the log lines that name the reference an error message gave",
                        ),
                        opt(
                            "--fix",
                            "With --compose: offer each fix it can make, and make it when you answer yes",
                        ),
                        opt(
                            "--yes",
                            "With --fix: make every fix it offers without asking",
                        ),
                        opt(
                            "--bundle",
                            "With --compose: also write one archive of the report, logs and versions to attach to a support request",
                        ),
                    ])
                    .collect(),
            )),
        ),
        (
            "logs",
            CommandTree::Runs(runs(
                "Query and stream application logs",
                vec![],
                vec![
                    opt("--service <name>", "Filter by service name or ID"),
                    opt(
                        "--severity <level>",
                        "Filter by severity: Trace, Debug, Information, Warning, Error, Fatal",
                    ),
                    opt(
                        "--since <duration>",
                        "Show logs since duration (e.g. 15m, 1h, 24h, 7d) or ISO timestamp",
                    )
                    .default_shown("\"1h\""),
                    opt("--search <text>", "Filter logs whose body contains text"),
                    opt("--limit <n>", "Maximum logs per fetch").default_shown("\"50\""),
                    opt("-f, --follow", "Stream new logs continuously"),
                    opt(
                        "--interval <seconds>",
                        "Polling interval in seconds when following; doubles after each poll that finds nothing new, up to 30 seconds",
                    )
                    .default_shown("\"2\""),
                ],
            )),
        ),
        (
            "completion",
            CommandTree::Runs(runs(
                "Generate shell completion script for bash, zsh, fish, or powershell",
                vec![ArgSpec::new("<shell>")],
                vec![],
            )),
        ),
        (
            "deploy",
            CommandTree::Runs(runs(
                "Record a deploy, or another change, on a service's charts and for OneUptime AI's investigations",
                vec![],
                vec![
                    opt(
                        "--service <name>",
                        "The service deployed (none: a project-wide change)",
                    ),
                    opt("--service-version <version>", "The version deployed"),
                    opt("--previous-version <version>", "The version it replaced"),
                    opt("--commit <sha>", "The commit deployed"),
                    opt("--repository <url>", "The repository of the commit"),
                    opt("--branch <name>", "The branch deployed"),
                    opt("--pull-request <number>", "The pull request deployed"),
                    opt("--environment <name>", "The environment deployed to"),
                    opt("--title <title>", "The change's title").default_shown("Deploy <version>"),
                    opt("--description <text>", "Details of the change"),
                    opt("--type <type>", "The kind of change").default_shown("\"deployment\""),
                    opt("--time <time>", "When it happened").default_shown("now"),
                    opt("--attribute <key=value...>", "More attributes, as key=value"),
                    ingestion_key_option(),
                ],
            )),
        ),
        (
            "dbt",
            CommandTree::Of(
                "Send a dbt project's artifacts to Data Observability",
                vec![(
                    "upload",
                    runs(
                        "Upload a dbt project's manifest and run results after a build: its models, lineage, tests and run",
                        vec![],
                        vec![
                            opt("--target-path <dir>", "The folder dbt wrote its artifacts to")
                                .default_shown("\"target\""),
                            opt("--manifest <file>", "The manifest")
                                .default_shown("manifest.json in the target folder"),
                            opt("--run-results <file>", "The run results")
                                .default_shown("run_results.json in the target folder"),
                            opt(
                                "--project <name>",
                                "The dbt project's name, when no manifest is sent",
                            ),
                            ingestion_key_option(),
                        ],
                    ),
                )],
            ),
        ),
        (
            "dsym",
            CommandTree::Of(
                "Send an iOS app's dSYMs, so its crashes and hangs read by function",
                vec![(
                    "upload",
                    runs(
                        "Upload dSYMs after a build: .dSYM bundles, a folder or zip of them, or DWARF files",
                        vec![arg("<paths...>", "The dSYMs to upload")],
                        vec![
                            opt(
                                "--app <name>",
                                "The app they are for, as its service.name, kept beside them",
                            ),
                            ingestion_key_option(),
                        ],
                    ),
                )],
            ),
        ),
        (
            "data-checks",
            CommandTree::Of(
                "Keep Data Observability's checks in a file in your repository",
                vec![(
                    "apply",
                    runs(
                        "Make the project's data checks match a YAML file. Nothing is applied unless all of it can be.",
                        vec![ArgSpec::new("<file>")],
                        vec![
                            opt("--dry-run", "Say what would change, and change nothing"),
                            opt(
                                "--prune",
                                "Delete checks an earlier apply made that the file no longer names",
                            ),
                        ],
                    ),
                )],
            ),
        ),
    ]
}

/// Commander's guesses at an unknown option: the command's long flags, each parent's
/// (`--help`, for a command of subcommands), and the root program's.
fn guesses(mut longs: Vec<String>, parents_of_subcommands: usize) -> Vec<String> {
    longs.extend(std::iter::repeat_n(
        "--help".to_string(),
        parents_of_subcommands,
    ));
    longs.extend(ROOT_LONG_FLAGS.iter().map(|flag| flag.to_string()));
    longs
}

/// What to run, once commander's walk of the command line lets it run.
enum Command<'a> {
    /// One of the CLI's own commands, as clap read it.
    Own(Box<RootSubcommand>),
    /// A resource's command, with what commander read for it.
    Resource(&'a ResourceDescriptor, String, Parsed),
}

/// Where commander's walk of a command line ends.
enum Walked<'a> {
    /// Printed as it is: help asked for, on standard output, exit 0; or commander's
    /// refusal, or the help of a command left without the subcommand it needs, on standard
    /// error, exit 1.
    Printed(String, CliExitCode),
    /// A resource's command, with what commander read for it.
    Resource(&'a ResourceDescriptor, String, Parsed),
    /// One of the CLI's own commands, for clap to read from these words: what commander
    /// read, each option once and with its value joined to it (`--since=-1h`), then `--`
    /// and the arguments the command takes, so that clap takes what commander took.
    Clap(Vec<String>),
}

fn help_on_error(text: String) -> Walked<'static> {
    Walked::Printed(text, CliExitCode::GeneralError)
}

fn help_asked(text: String) -> Walked<'static> {
    Walked::Printed(text, CliExitCode::Success)
}

/// How wide commander lays out help: as wide as the terminal the help is written to, standard
/// output's when asked for and standard error's on an error, or 80 columns when it is no
/// terminal (`helpWidth || DEFAULT_HELP_WIDTH`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HelpWidths {
    out: usize,
    err: usize,
}

impl HelpWidths {
    fn of(runtime: &CliRuntime) -> Self {
        let width = |columns: Option<usize>| {
            columns
                .filter(|columns| *columns > 0)
                .unwrap_or(help::DEFAULT_HELP_WIDTH)
        };
        Self {
            out: width(runtime.stdout_columns),
            err: width(runtime.stderr_columns),
        }
    }
}

/// A command of the CLI's own, as its help and its parent's show it.
fn own_help_command(name: &str, tree: CommandTree) -> HelpCommand {
    match tree {
        CommandTree::Runs(spec) => HelpCommand::runs(name, spec),
        CommandTree::Of(description, subcommands) => HelpCommand::of(
            name,
            description,
            subcommands
                .into_iter()
                .map(|(sub, spec)| HelpCommand::runs(sub, spec))
                .collect(),
        ),
    }
}

/// What a resource's command says it is: `Manage Incidents (database)`.
fn resource_description(resource: &ResourceDescriptor) -> String {
    let model_type = match resource.model_type {
        ResourceModelType::Database => "database",
        ResourceModelType::Analytics => "analytics",
    };
    format!("Manage {} ({model_type})", resource.plural_name)
}

/// The root program's help: its options, its commands in groups, and how many more there are.
fn program_help(catalog: &[ResourceDescriptor], width: usize) -> String {
    let mut subcommands: Vec<HelpCommand> = own_commands()
        .into_iter()
        .map(|(name, tree)| own_help_command(name, tree))
        .collect();
    subcommands.extend(
        catalog.iter().map(|resource| {
            HelpCommand::of(&resource.name, resource_description(resource), vec![])
        }),
    );
    let program = HelpCommand {
        subcommands,
        ..HelpCommand::runs(
            "oneuptime",
            CommandSpec::described(PROGRAM_DESCRIPTION, vec![], root_options()),
        )
    };
    help::format_help(&["oneuptime"], &program, width)
}

/// The help of one of the CLI's own commands, or of its subcommand `sub`.
fn own_command_help(name: &str, tree: CommandTree, sub: Option<&str>, width: usize) -> String {
    let command = own_help_command(name, tree);
    match sub.and_then(|sub| command.subcommands.iter().find(|c| c.name == sub)) {
        Some(subcommand) => {
            help::format_help(&["oneuptime", name, &subcommand.name], subcommand, width)
        }
        None => help::format_help(&["oneuptime", name], &command, width),
    }
}

/// A resource's subcommands, in the order the API's requests go.
fn resource_subcommands(resource: &ResourceDescriptor) -> Vec<String> {
    let mut subcommands = resource.operations.clone();
    subcommands.push("fields".to_string());
    subcommands.extend(resource.actions.clone());
    if resource.name == "cloud-cost" {
        subcommands.extend(["breakdown".to_string(), "export".to_string()]);
    }
    subcommands
}

/// A resource's help: what it is, and its subcommands.
fn resource_help(resource: &ResourceDescriptor, width: usize) -> String {
    let command = HelpCommand::of(
        &resource.name,
        resource_description(resource),
        resource_subcommands(resource)
            .iter()
            .map(|sub| HelpCommand::runs(sub, resource_command(resource, sub)))
            .collect(),
    );
    help::format_help(&["oneuptime", &resource.name], &command, width)
}

/// The help of a resource's subcommand; a custom role's delete says after it what its flags
/// are for, wrapped to standard output's width, wherever the help goes.
fn resource_subcommand_help(
    resource: &ResourceDescriptor,
    sub: &str,
    spec: CommandSpec,
    width: usize,
    widths: HelpWidths,
) -> String {
    let mut command = HelpCommand::runs(sub, spec);
    if sub == "delete" && is_custom_role(resource) {
        command.after = Some(custom_role_delete_help_after(widths.out));
    }
    help::format_help(&["oneuptime", &resource.name, sub], &command, width)
}

/// The command `help <name>` names, after the operands that read as `help`.
fn named_by_help(operands: &[String]) -> Option<&str> {
    operands
        .get(1)
        .filter(|_| operands[0] == "help")
        .map(String::as_str)
}

/// Walks the command line, the root program's options taken out, as commander walks it
/// down its commands: each command of subcommands sends it on, shows its help, or refuses
/// it; the command that runs reads its options and arguments, or refuses them.
fn walk_command_line<'a>(
    rest: &[String],
    catalog: &'a [ResourceDescriptor],
    widths: HelpWidths,
) -> Walked<'a> {
    // `info`, which only this CLI has, is clap's alone.
    if rest.first().is_some_and(|name| name == "info") {
        return Walked::Clap(rest.to_vec());
    }
    let (operands, unknown) = split_operands(rest);
    let mut own = own_commands();
    let names: Vec<String> = own
        .iter()
        .map(|(name, _)| name.to_string())
        .chain(catalog.iter().map(|resource| resource.name.clone()))
        .collect();
    let index = match read_group(&operands, &unknown, &names, &guesses(Vec::new(), 0)) {
        GroupReading::Subcommand(index) => index,
        GroupReading::Help => {
            // `help <command>`: that command's help; for a command there is none of, the
            // program's, on standard error.
            let named = named_by_help(&operands);
            return match named.map(|name| names.iter().position(|known| known == name)) {
                None => help_asked(program_help(catalog, widths.out)),
                Some(None) => help_on_error(program_help(catalog, widths.err)),
                Some(Some(index)) if index < own.len() => {
                    let (name, tree) = own.swap_remove(index);
                    help_asked(own_command_help(name, tree, None, widths.out))
                }
                Some(Some(index)) => {
                    help_asked(resource_help(&catalog[index - own.len()], widths.out))
                }
            };
        }
        GroupReading::HelpOnError => return help_on_error(program_help(catalog, widths.err)),
        GroupReading::Refused(words) => return help_on_error(words),
    };
    let operands = &operands[1..];
    if index < own.len() {
        let (name, tree) = own.swap_remove(index);
        return walk_own_command(name, tree, operands, &unknown, widths);
    }
    let resource = &catalog[index - own.len()];
    let subcommands = resource_subcommands(resource);
    let subcommand = match read_group(operands, &unknown, &subcommands, &guesses(Vec::new(), 1)) {
        GroupReading::Subcommand(index) => subcommands[index].as_str(),
        GroupReading::Help => {
            return match named_by_help(operands) {
                None => help_asked(resource_help(resource, widths.out)),
                Some(sub) if subcommands.iter().any(|known| known == sub) => {
                    help_asked(resource_subcommand_help(
                        resource,
                        sub,
                        resource_command(resource, sub),
                        widths.out,
                        widths,
                    ))
                }
                Some(_) => help_on_error(resource_help(resource, widths.err)),
            }
        }
        GroupReading::HelpOnError => return help_on_error(resource_help(resource, widths.err)),
        GroupReading::Refused(words) => return help_on_error(words),
    };
    let spec = resource_command(resource, subcommand);
    match read_command(
        &operands[1..],
        &unknown,
        &spec,
        &guesses(spec.long_flags(), 1),
    ) {
        Reading::Runs(parsed) if matches!(subcommand, "breakdown" | "export") => {
            Walked::Clap(clap_words(&["cloud-cost", subcommand], &spec, &parsed))
        }
        Reading::Runs(parsed) => Walked::Resource(resource, subcommand.to_string(), parsed),
        Reading::Help => help_asked(resource_subcommand_help(
            resource, subcommand, spec, widths.out, widths,
        )),
        Reading::Refused(words) => help_on_error(words),
    }
}

/// The walk on through one of the CLI's own commands.
fn walk_own_command(
    name: &str,
    tree: CommandTree,
    operands: &[String],
    unknown: &[String],
    widths: HelpWidths,
) -> Walked<'static> {
    let (path, spec, operands, parents) = match tree {
        CommandTree::Runs(spec) => (vec![name], spec, operands, 0),
        CommandTree::Of(description, mut subcommands) => {
            let names: Vec<String> = subcommands
                .iter()
                .map(|(name, _)| name.to_string())
                .collect();
            let index = match read_group(operands, unknown, &names, &guesses(Vec::new(), 1)) {
                GroupReading::Subcommand(index) => index,
                GroupReading::Help => {
                    let named = named_by_help(operands);
                    let known = named.is_none_or(|sub| names.iter().any(|known| known == sub));
                    let tree = CommandTree::Of(description, subcommands);
                    return if known {
                        help_asked(own_command_help(name, tree, named, widths.out))
                    } else {
                        help_on_error(own_command_help(name, tree, None, widths.err))
                    };
                }
                GroupReading::HelpOnError => {
                    return help_on_error(own_command_help(
                        name,
                        CommandTree::Of(description, subcommands),
                        None,
                        widths.err,
                    ))
                }
                GroupReading::Refused(words) => return help_on_error(words),
            };
            let (sub, spec) = subcommands.swap_remove(index);
            (vec![name, sub], spec, &operands[1..], 1)
        }
    };
    match read_command(
        operands,
        unknown,
        &spec,
        &guesses(spec.long_flags(), parents),
    ) {
        Reading::Runs(parsed) => Walked::Clap(clap_words(&path, &spec, &parsed)),
        Reading::Help => {
            let command = HelpCommand::runs(path[path.len() - 1], spec);
            let mut full_path = vec!["oneuptime"];
            full_path.extend(&path);
            help_asked(help::format_help(&full_path, &command, widths.out))
        }
        Reading::Refused(words) => help_on_error(words),
    }
}

/// What commander read, in words clap takes the same way: the command's path; each option
/// given, once, its value joined to its long flag; then `--` and the operands the command
/// has arguments for (commander lets more by, and clap would refuse them).
fn clap_words(path: &[&str], spec: &CommandSpec, parsed: &Parsed) -> Vec<String> {
    let mut words: Vec<String> = path.iter().map(|name| name.to_string()).collect();
    for flags in spec.options.iter().map(|option| option.flags.as_str()) {
        let Some(flag) = flags.split([' ', ',']).find(|part| part.starts_with("--")) else {
            continue;
        };
        match parsed.given(flag) {
            None => {}
            Some(Given::Flag) => words.push(flag.to_string()),
            Some(Given::Text(value)) => words.push(format!("{flag}={value}")),
            Some(Given::Texts(values)) => {
                words.extend(values.iter().map(|value| format!("{flag}={value}")))
            }
        }
    }
    words.push("--".to_string());
    let variadic = spec.args.last().is_some_and(|arg| arg.variadic());
    let taken = if variadic {
        parsed.operands.len()
    } else {
        spec.args.len()
    };
    words.extend(parsed.operands.iter().take(taken).cloned());
    words
}

/// The cloud-cost periods `CloudCostCommands.ts` offers.
const CLOUD_COST_PERIODS: [&str; 4] = ["this-month", "last-month", "last-week", "last-30-days"];

/// `--fields <names>`, which a list and a get take (`FIELDS_OPTION_DESCRIPTION`).
fn fields_option() -> OptionSpec {
    opt(
        "--fields <names>",
        "The fields to return, separated by commas, such as name,createdAt",
    )
    .default_shown("every field the key may read")
}

/// What a state change's command says it does (`registerStateChangeCommand`).
fn state_change_description(resource: &ResourceDescriptor, action: &str) -> String {
    let (verb, change) = match action {
        "acknowledge" => (
            "Acknowledge",
            "moves it to the project's acknowledged state, as the Acknowledge button does",
        ),
        "resolve" => (
            "Resolve",
            "moves it to the project's resolved state, as the Resolve button does",
        ),
        "start" => (
            "Start",
            "moves it to the project's ongoing state, as the Mark Ongoing button does",
        ),
        _ => (
            "End",
            "moves it to the project's ended state, as the End button does",
        ),
    };
    let record = if resource.singular_name == resource.plural_name {
        "it".to_string()
    } else {
        format!("the {}", resource.singular_name)
    };
    format!("{verb} {record}: {change}")
}

/// The flags a custom role's delete takes (`addDeleteChoiceFlags`), and what its help says
/// after them.
fn custom_role_delete_choice_options() -> [OptionSpec; 2] {
    [
        opt(
            "--workflows-run-as <value>",
            "What the workflows that run as this custom role run as once it is deleted: \"Default\", the default permissions, or \"CustomRole\", another custom role you could give a team, named in --workflows-run-as-custom-role-id. Never Project Owner: deleting a role never raises what a workflow can do.",
        ),
        opt(
            "--workflows-run-as-custom-role-id <id>",
            "The ID of the other custom role the workflows run as, when --workflows-run-as is \"CustomRole\": one you could give a team, and not the role being deleted. An ID from `oneuptime custom-role list`.",
        ),
    ]
}

/// What a custom role's delete's help says after its options, wrapped to `width`.
fn custom_role_delete_help_after(width: usize) -> String {
    [
        String::new(),
        help::wrap(
            "OneUptime deletes a custom role that workflows run as only when the delete says what they run as instead, and refuses one that does not, naming the workflows.",
            width,
            0,
        ),
        String::new(),
        "Examples:".to_string(),
        "  oneuptime custom-role delete <id> --workflows-run-as Default".to_string(),
        "  oneuptime custom-role delete <id> --workflows-run-as CustomRole --workflows-run-as-custom-role-id <custom-role-id>".to_string(),
    ]
    .join("\n")
}

fn is_custom_role(resource: &ResourceDescriptor) -> bool {
    resource.pg_table.map(|table| table.table_name) == Some("CustomRole")
}

/// A resource's command, as `ResourceCommands.ts`, `ActionCommands.ts` and
/// `CloudCostCommands.ts` register it: one of the resource's subcommands, its options in the
/// order its help lists them.
fn resource_command(resource: &ResourceDescriptor, name: &str) -> CommandSpec {
    let is_database = resource.model_type == ResourceModelType::Database;
    let singular = resource.singular_name.as_str();
    let plural = resource.plural_name.as_str();
    let query_option = || opt("--query <json>", "Filter query as JSON");
    match name {
        "list" => {
            let mut options = vec![
                query_option(),
                opt("--limit <n>", "Max results to return").default_shown("\"10\""),
                opt("--skip <n>", "Number of results to skip").default_shown("\"0\""),
                opt("--sort <json>", "Sort order as JSON"),
                fields_option(),
            ];
            // Records only: a telemetry table is read a page at a time, filtered by time.
            if is_database {
                options.push(
                    opt(
                        "--all",
                        "Every record that matches, page after page, in place of --limit and --skip",
                    )
                    .conflicts(&["--limit", "--skip"]),
                );
            }
            runs(&format!("List {plural}"), vec![], options)
        }
        "get" => runs(
            &format!("Get a single {singular} by ID"),
            vec![ArgSpec::new("<id>")],
            vec![fields_option()],
        ),
        "create" | "update" => {
            let (description, args, op, data, file) = if name == "update" {
                (
                    format!("Update an existing {singular}"),
                    vec![ArgSpec::new("<id>")],
                    FieldFlagOperation::Update,
                    "Fields to update as JSON",
                    "Read the fields to update from a JSON file",
                )
            } else {
                (
                    format!("Create a new {singular}"),
                    vec![],
                    FieldFlagOperation::Create,
                    "Resource data as JSON",
                    "Read resource data from a JSON file",
                )
            };
            // The field flags after `--data` and `--file`, the output options still last
            // (`keepOutputOptionsLast`).
            let mut options = vec![opt("--data <json>", data), opt("--file <path>", file)];
            options.extend(field_flag_options_for(resource, op));
            runs(&description, args, options)
        }
        "delete" => {
            let mut options = vec![
                opt("--force", "Skip confirmation"),
                opt("-y, --yes", "Skip confirmation (alias for --force)"),
            ];
            if is_custom_role(resource) {
                options.extend(custom_role_delete_choice_options());
            }
            runs(
                &format!("Delete {}", with_indefinite_article(singular)),
                vec![ArgSpec::new("<id>")],
                options,
            )
        }
        "count" => runs(&format!("Count {plural}"), vec![], vec![query_option()]),
        "count-by-group" => {
            let groupable = resource
                .pg_table
                .map(groupable_columns_pg)
                .unwrap_or_default();
            runs(
                &format!(
                    "Count {plural} by the values of one to {COUNT_BY_GROUP_MAX_COLUMNS} fields"
                ),
                vec![],
                vec![
                    opt(
                        "--group-by <fields>",
                        &format!(
                            "The fields to group by, separated by commas, from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} of: {}",
                            groupable.join(", ")
                        ),
                    )
                    .mandatory(),
                    query_option(),
                ],
            )
        }
        "fields" => runs(
            &format!(
                "List the fields of {}: what each is for, and the flag that sets it",
                with_indefinite_article(singular)
            ),
            vec![],
            vec![],
        ),
        "add-note" => {
            let public = resource
                .action_spec
                .is_some_and(ActionSpecKind::supports_public_note);
            let mut options =
                vec![opt("--note <markdown>", "Required. The note, in Markdown").mandatory()];
            let description = if public {
                options.push(opt(
                    "--public",
                    "Post it on the status pages that show it, where its subscribers are told",
                ));
                format!("Add a note to the {singular}: internal, for the people who can see it, or --public, on its status pages")
            } else {
                format!("Add an internal note to the {singular}, for the people who can see it")
            };
            runs(&description, vec![ArgSpec::new("<id>")], options)
        }
        "breakdown" => runs(
            "What the clouds cost in a period by service, Region, account, resource, environment, app, tag or cost group, with the period before",
            vec![],
            vec![
                opt("--by <dimension>", "What to break the spend down by")
                    .choices(&[
                        "service",
                        "region",
                        "account",
                        "resource",
                        "environment",
                        "app",
                        "tag",
                        "group",
                    ])
                    .default_shown("\"service\""),
                opt("--tag-key <key>", "The tag, for --by tag, such as team"),
                opt("--view <id>", "The cost view whose groups --by group is by"),
                opt("--period <period>", "The days to read")
                    .choices(&CLOUD_COST_PERIODS)
                    .default_shown("\"this-month\""),
                opt("--start-date <date>", "The first day, such as 2026-11-01"),
                opt("--end-date <date>", "The last day, such as 2026-11-30"),
                opt("--account <id...>", "Only these cloud accounts' costs"),
                opt("--currency <code>", "The currency, such as USD"),
                opt("--basis <basis>", "The cost basis").choices(&["billed", "amortized", "net"]),
                opt("--no-compare", "Leave out the period before"),
                opt("--csv", "Print the CSV the Costs page's Download CSV gives"),
            ],
        ),
        "export" => runs(
            "Every cost of a period as a FOCUS 1.2 file, for finance tools that read FOCUS",
            vec![],
            vec![
                opt("--period <period>", "The days to export")
                    .choices(&CLOUD_COST_PERIODS)
                    .default_shown("\"last-month\""),
                opt("--start-date <date>", "The first day, such as 2026-11-01"),
                opt("--end-date <date>", "The last day, such as 2026-11-30"),
                opt("--account <id...>", "Only these cloud accounts' costs"),
                opt(
                    "--file <path>",
                    "Write the file here instead of to standard output",
                ),
            ],
        ),
        // acknowledge, resolve, start and end
        action => runs(
            &state_change_description(resource, action),
            vec![ArgSpec::new("<id>")],
            vec![],
        ),
    }
}

async fn dispatch(
    command: RootSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    match command {
        RootSubcommand::Info => {
            let url = runtime
                .env
                .get_non_empty("ONEUPTIME_URL")
                .unwrap_or_else(|| "http://localhost".to_string());
            Ok((
                json!({
                    "binary": "oneuptime-cli",
                    "version": runtime.cli_version,
                    "oneuptimeUrl": url,
                })
                .to_string(),
                CliExitCode::Success,
            ))
        }
        RootSubcommand::Version => {
            if display.is_structured_requested() {
                Ok((
                    format_value(&json!({ "version": runtime.cli_version }), display),
                    CliExitCode::Success,
                ))
            } else {
                Ok((runtime.cli_version.clone(), CliExitCode::Success))
            }
        }
        RootSubcommand::Login(args) => {
            cmd_login(args, cred_flags, display, runtime, stderr_lines).await
        }
        RootSubcommand::Context { action } => cmd_context(action, display, runtime),
        RootSubcommand::Whoami { check } => {
            cmd_whoami(check, cred_flags, display, runtime, stderr_lines).await
        }
        RootSubcommand::Resources { model_type, search } => {
            cmd_resources(model_type.as_deref(), search.as_deref(), display)
        }
        RootSubcommand::Doctor(args) => {
            Box::pin(cmd_doctor(args, cred_flags, display, runtime)).await
        }
        RootSubcommand::Logs(args) => cmd_logs(args, cred_flags, display, runtime).await,
        RootSubcommand::Completion { shell } => cmd_completion(&shell, display),
        RootSubcommand::Deploy(args) => cmd_deploy(args, cred_flags, display, runtime).await,
        RootSubcommand::Dbt { action } => cmd_dbt(action, cred_flags, display, runtime).await,
        RootSubcommand::Dsym { action } => cmd_dsym(action, cred_flags, display, runtime).await,
        RootSubcommand::DataChecks { action } => {
            cmd_data_checks(action, cred_flags, display, runtime).await
        }
        RootSubcommand::CloudCost { action } => {
            cmd_cloud_cost(action, cred_flags, display, runtime).await
        }
    }
}

/// The instance `oneuptime login` offers when it asks for one (`DEFAULT_INSTANCE_URL`).
pub const DEFAULT_INSTANCE_URL: &str = "https://oneuptime.com";

/// `oneuptime login`, as `ConfigCommands.ts` runs it: the instance URL from the argument,
/// `--url` or `ONEUPTIME_URL`, else asked for at a terminal; the key from standard input, the
/// argument, `--api-key` or `ONEUPTIME_API_KEY`, the first one given, trimmed, else asked for,
/// hidden, at a terminal; checked against the instance unless `--skip-verify`; saved and made
/// current.
async fn cmd_login(
    args: LoginArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    // `instanceUrlArg || globalUrl || process.env["ONEUPTIME_URL"] || ""`: an empty one is
    // none, and the one taken is trimmed.
    let resolved_url = [
        args.positional_url.as_deref(),
        cred_flags.url.as_deref(),
        runtime.env.get("ONEUPTIME_URL"),
    ]
    .into_iter()
    .flatten()
    .find(|url| !url.is_empty())
    .map(ou_config::js::trim)
    .unwrap_or_default()
    .to_string();
    // At a terminal, a URL given nowhere is asked for, with oneuptime.com as the default.
    let mut used_interactive_prompt = false;
    let resolved_url = if resolved_url.is_empty() && runtime.is_interactive() {
        used_interactive_prompt = true;
        ou_config::js::trim(
            &runtime
                .prompter
                .0
                .text("OneUptime instance URL", Some(DEFAULT_INSTANCE_URL)),
        )
        .to_string()
    } else {
        resolved_url
    };
    if resolved_url.is_empty() {
        return Err(CliError::new(
            "Instance URL is required. Pass --url <url>, set ONEUPTIME_URL, or run `oneuptime login` interactively.",
        ));
    }
    let api_url = validate_instance_url(&resolved_url).map_err(CliError::new)?;

    // The first key given is taken, trimmed, even when nothing is left of it.
    let (api_key, passed_key_in_argv) = if args.api_key_stdin {
        let stdin = runtime.stdin_data.as_deref().unwrap_or_default();
        (ou_config::js::trim(stdin).to_string(), false)
    } else if let Some(key) = [
        args.positional_api_key.as_deref(),
        cred_flags.api_key.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find(|key| !key.is_empty())
    {
        (ou_config::js::trim(key).to_string(), true)
    } else if let Some(key) = runtime
        .env
        .get("ONEUPTIME_API_KEY")
        .filter(|key| !key.is_empty())
    {
        (ou_config::js::trim(key).to_string(), false)
    } else if runtime.is_interactive() {
        // Asked for hidden, each character shown as `*`.
        used_interactive_prompt = true;
        let key = runtime
            .prompter
            .0
            .secret("API key")
            .map_err(CliError::new)?;
        (ou_config::js::trim(&key).to_string(), false)
    } else {
        (String::new(), false)
    };
    if api_key.is_empty() {
        return Err(CliError::new(
            "API key is required. Run `oneuptime login` interactively, pass --api-key-stdin, or set ONEUPTIME_API_KEY.",
        ));
    }

    if passed_key_in_argv && !display.is_structured_requested() && runtime.stderr_is_tty {
        stderr_lines.push(crate::color::warning(
            "Passing an API key as a command argument can expose it in shell history or process listings. Prefer interactive `oneuptime login`, `--api-key-stdin`, or ONEUPTIME_API_KEY.",
            display.use_color,
        ));
    }

    let mut verified = false;
    let mut project: Option<(String, String)> = None;
    if !args.skip_verify {
        let spinner = Spinner::start(
            &format!("Verifying credentials against {api_url}..."),
            display.spinner && !display.is_structured_requested(),
            &runtime.live_stderr,
        );
        let client = runtime.api_client(&api_url, &api_key)?;
        project = client
            .read_key_project()
            .await?
            .map(|row| key_project(&row));
        spinner.stop();
        verified = true;
    }

    runtime
        .config
        .add_context(CliContext {
            name: args.context_name.clone(),
            api_url: api_url.clone(),
            api_key,
            other: Default::default(),
        })
        .map_err(CliError::new)?;
    runtime
        .config
        .set_current_context(&args.context_name)
        .map_err(CliError::new)?;

    if display.is_structured_requested() {
        let mut payload = json!({
            "name": args.context_name,
            "apiUrl": api_url,
            "isCurrent": true,
            "verified": verified,
        });
        if let Some((id, name)) = &project {
            payload["project"] = json!({ "_id": id, "name": name });
        }
        return Ok((format_value(&payload, display), CliExitCode::Success));
    }
    let mut lines = vec![crate::color::success(
        &format!(
            "Logged in successfully. Context \"{}\" is now active.",
            args.context_name
        ),
        display.use_color,
    )];
    // The details follow a key that was checked: one that read its project, or one asked for.
    if verified && (project.is_some() || used_interactive_prompt) {
        lines.push(format!("Context: {}", args.context_name));
        lines.push(format!("Host:    {api_url}"));
        lines.push(match &project {
            Some((id, name)) if name.is_empty() => format!("Project: {id}"),
            Some((id, name)) => format!("Project: {name} ({id})"),
            None => "Project: API key accepted (limited project read scope)".to_string(),
        });
    }
    Ok((lines.join("\n"), CliExitCode::Success))
}

/// `readKeyProject`'s project from the first row it read: its `_id`, as text or the `value`
/// it wraps, and `String(first.name || "")`.
fn key_project(row: &Value) -> (String, String) {
    let id = match row.get("_id") {
        Some(Value::String(id)) => id.clone(),
        other => js_string_or_empty(other.and_then(|id| id.get("value"))),
    };
    (id, js_string_or_empty(row.get("name")))
}

/// `String(value || "")`: nothing for a missing or falsy value, else `js_string`.
fn js_string_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => String::new(),
        Some(other) => js_string(other),
    }
}

/// `String(value)` for a JSON value: an array's items joined with `,`, a missing one as
/// nothing, and any object as `[object Object]`.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn cmd_context(
    action: ContextSubcommand,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    match action {
        ContextSubcommand::List => {
            let cfg = runtime.config.load();
            if display.quiet {
                let names: Vec<String> = cfg.contexts.keys().cloned().collect();
                return Ok((names.join("\n"), CliExitCode::Success));
            }
            let items: Vec<Value> = cfg
                .contexts
                .values()
                .map(|c| {
                    json!({
                        "name": c.name,
                        "apiUrl": c.api_url,
                        "isCurrent": c.name == cfg.current_context,
                    })
                })
                .collect();
            if matches!(display.format, OutputFormat::Json | OutputFormat::Yaml) {
                return Ok((
                    format_value(&Value::Array(items), display),
                    CliExitCode::Success,
                ));
            }
            if cfg.contexts.is_empty() {
                return Ok((
                    crate::color::info(
                        "No contexts configured. Run `oneuptime login` to create one.",
                        display.use_color,
                    ),
                    CliExitCode::Success,
                ));
            }
            let rows: Vec<Vec<String>> = cfg
                .contexts
                .values()
                .map(|c| {
                    vec![
                        if c.name == cfg.current_context {
                            "*".to_string()
                        } else {
                            String::new()
                        },
                        c.name.clone(),
                        c.api_url.clone(),
                    ]
                })
                .collect();
            let head: Vec<String> = ["", "Name", "URL"]
                .iter()
                .map(|head| cyan(head, display.use_color))
                .collect();
            Ok((box_table(&head, &rows), CliExitCode::Success))
        }
        ContextSubcommand::Use { name } => {
            runtime
                .config
                .set_current_context(&name)
                .map_err(CliError::new)?;
            if display.is_structured_requested() {
                Ok((
                    format_value(&json!({ "name": name, "isCurrent": true }), display),
                    CliExitCode::Success,
                ))
            } else {
                Ok((
                    format!("Switched to context \"{name}\"."),
                    CliExitCode::Success,
                ))
            }
        }
        ContextSubcommand::Current => {
            let cfg = runtime.config.load();
            let current = cfg.contexts.get(&cfg.current_context);
            match current {
                None => {
                    if display.is_structured_requested() {
                        Ok((format_value(&Value::Null, display), CliExitCode::Success))
                    } else {
                        Ok((
                            crate::color::info(
                                "No current context set. Run `oneuptime login` to create one.",
                                display.use_color,
                            ),
                            CliExitCode::Success,
                        ))
                    }
                }
                Some(ctx) if display.quiet => Ok((ctx.name.clone(), CliExitCode::Success)),
                Some(ctx) => {
                    let masked = mask_api_key(&ctx.api_key);
                    if display.is_structured_requested() {
                        Ok((
                            format_value(
                                &json!({
                                    "name": ctx.name,
                                    "apiUrl": ctx.api_url,
                                    "apiKey": masked,
                                }),
                                display,
                            ),
                            CliExitCode::Success,
                        ))
                    } else {
                        Ok((
                            format!(
                                "Context: {}\nURL:     {}\nAPI Key: {masked}",
                                ctx.name, ctx.api_url
                            ),
                            CliExitCode::Success,
                        ))
                    }
                }
            }
        }
        ContextSubcommand::Delete { name } => {
            runtime
                .config
                .remove_context(&name)
                .map_err(CliError::new)?;
            if display.is_structured_requested() {
                Ok((
                    format_value(&json!({ "name": name, "deleted": true }), display),
                    CliExitCode::Success,
                ))
            } else {
                Ok((format!("Context \"{name}\" deleted."), CliExitCode::Success))
            }
        }
    }
}

/// What `whoami --check` says first when OneUptime takes the key (`KEY_TAKEN`).
const KEY_TAKEN: &str = "OneUptime takes this API key.";

/// The version a development build reports: it names no release, so it is never compared.
const DEVELOPMENT_VERSION: &str = "1.0.0";

/// `versionsMatch`: whether the CLI and the OneUptime it talks to are of one release, or
/// nothing when the server did not say, or either is a development build.
fn versions_match(cli_version: &str, server_version: Option<&str>) -> Option<bool> {
    match server_version {
        Some(sv)
            if !sv.is_empty()
                && cli_version != DEVELOPMENT_VERSION
                && sv != DEVELOPMENT_VERSION =>
        {
            Some(cli_version == sv)
        }
        _ => None,
    }
}

/// `getVersionMismatchWarning`: what to install when the CLI is of another release.
fn version_mismatch_warning(cli_version: &str, server_version: &str) -> String {
    format!(
        "This CLI is {cli_version}, and the OneUptime it talks to is {server_version}. Install the CLI of your OneUptime's version, so its commands match the resources your server has: npm install -g @oneuptime/cli@{server_version}"
    )
}

async fn cmd_whoami(
    check: bool,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let creds = match runtime.config.resolve_credentials(cred_flags, &runtime.env) {
        Ok(c) => c,
        // Asked to check, a missing key is the answer: it exits with 2.
        Err(msg) if check => return Err(CliError::new(msg)),
        Err(_) if display.is_structured_requested() => {
            return Ok((
                format_value(&json!({ "authenticated": false }), display),
                CliExitCode::Success,
            ));
        }
        Err(_) => {
            return Ok((
                crate::color::info(
                    "Not authenticated. Run `oneuptime login` to authenticate.",
                    display.use_color,
                ),
                CliExitCode::Success,
            ));
        }
    };

    let masked = mask_api_key(&creds.api_key);
    let cli_version = runtime.cli_version.as_str();
    let mut payload = json!({
        "authenticated": true,
        "url": creds.api_url,
        "apiKey": masked,
        "context": creds.context_name,
        "cliVersion": cli_version,
    });
    let mut warning = None;
    let mut project = None;
    let mut server_version = None;

    if check {
        let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
        project = client
            .read_key_project()
            .await?
            .map(|row| key_project(&row));
        server_version = client.get_server_version().await.ok().flatten();
        let matched = versions_match(cli_version, server_version.as_deref());
        payload["project"] = project
            .as_ref()
            .map_or(Value::Null, |(id, name)| json!({ "_id": id, "name": name }));
        payload["serverVersion"] = server_version.clone().map_or(Value::Null, Value::String);
        payload["versionsMatch"] = matched.map_or(Value::Null, Value::Bool);
        if let (Some(false), Some(sv)) = (matched, server_version.as_deref()) {
            warning = Some(version_mismatch_warning(cli_version, sv));
        }
    }

    let out = if display.is_structured_requested() {
        format_value(&payload, display)
    } else {
        // A key OneUptime refused never gets here: it exits with 2.
        let mut lines = Vec::new();
        if check {
            lines.push(crate::color::success(KEY_TAKEN, display.use_color));
        }
        lines.push(format!("URL:     {}", creds.api_url));
        lines.push(format!("API Key: {masked}"));
        if let Some(ref ctx) = creds.context_name {
            lines.push(format!("Context: {ctx}"));
        }
        if check {
            lines.push(match &project {
                Some((id, name)) => format!("Project: {name} ({id})"),
                None => "Project: this key may not read its project".to_string(),
            });
            lines.push(format!(
                "Server:  {}",
                server_version
                    .as_deref()
                    .unwrap_or("did not say its version")
            ));
            lines.push(format!("CLI:     {cli_version}"));
        }
        lines.join("\n")
    };
    if let Some(warning) = warning {
        stderr_lines.push(crate::color::warning(&warning, display.use_color));
    }
    Ok((out, CliExitCode::Success))
}

fn cmd_resources(
    model_type: Option<&str>,
    search: Option<&str>,
    display: DisplayOptions,
) -> Result<(String, CliExitCode), CliError> {
    let type_filter = match model_type.map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some("database") => Some(ResourceModelType::Database),
        Some("analytics") => Some(ResourceModelType::Analytics),
        Some(other) => {
            return Err(CliError::new(format!(
                "Invalid --type \"{other}\". Valid types: database, analytics."
            )));
        }
    };
    let needle = search.map(|s| s.trim().to_ascii_lowercase());
    let filtered: Vec<ResourceDescriptor> = build_resource_catalog()
        .into_iter()
        .filter(|r| type_filter.is_none_or(|t| r.model_type == t))
        .filter(|r| {
            needle.as_ref().is_none_or(|q| {
                r.name.contains(q)
                    || r.singular_name.to_ascii_lowercase().contains(q)
                    || r.plural_name.to_ascii_lowercase().contains(q)
                    || r.api_path.to_ascii_lowercase().contains(q)
            })
        })
        .collect();

    if display.quiet {
        let names: Vec<String> = filtered.into_iter().map(|r| r.name).collect();
        return Ok((names.join("\n"), CliExitCode::Success));
    }
    if matches!(display.format, OutputFormat::Json | OutputFormat::Yaml) {
        return Ok((
            format_value(&json!(filtered), display),
            CliExitCode::Success,
        ));
    }
    if filtered.is_empty() {
        return Ok(("No resources found.".to_string(), CliExitCode::Success));
    }
    let rows: Vec<Vec<String>> = filtered
        .iter()
        .map(|r| {
            vec![
                r.name.clone(),
                r.singular_name.clone(),
                r.plural_name.clone(),
                match r.model_type {
                    ResourceModelType::Database => "database".to_string(),
                    ResourceModelType::Analytics => "analytics".to_string(),
                },
                r.api_path.clone(),
            ]
        })
        .collect();
    let head: Vec<String> = ["Command", "Singular", "Plural", "Type", "API Path"]
        .iter()
        .map(|head| cyan(head, display.use_color))
        .collect();
    let table = box_table(&head, &rows);
    Ok((
        format!("{table}\n\nTotal: {} resources", filtered.len()),
        CliExitCode::Success,
    ))
}

async fn cmd_doctor(
    args: DoctorArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    // The installation to check: Docker Compose's, the Helm release's, or the server the key reaches.
    if args.compose.is_some() && args.kubernetes {
        return Err(CliError::new(
            "--compose and --kubernetes check different installations: give one of them.",
        ));
    }
    let options =
        crate::doctor::InstallationOptions::of(&args, display.is_json_requested(), display.quiet);
    if let Some(folder) = &args.compose {
        let argv = crate::doctor::doctor_argv_of(&options);
        return Ok(crate::doctor::compose_doctor(
            folder.as_deref(),
            &argv,
            runtime,
        ));
    }
    if args.kubernetes {
        return Ok(Box::pin(crate::doctor::kubernetes_doctor(
            &options,
            cred_flags.context.as_deref(),
            runtime,
        ))
        .await);
    }
    if let Some(flag) = crate::doctor::installation_flag_of(&args) {
        return Err(CliError::new(format!(
            "{flag} is for checking an installation: give --compose (Docker Compose) or --kubernetes with it."
        )));
    }

    // The server the key reaches: its credentials, reachability, the key, and its own health.
    let mut checks: Vec<Value> = Vec::new();
    let mut exit_code = CliExitCode::Success;
    let cli_version = runtime.cli_version.as_str();

    let creds = match runtime.config.resolve_credentials(cred_flags, &runtime.env) {
        Ok(c) => {
            let masked = mask_api_key(&c.api_key);
            checks.push(json!({
                "name": "credentials",
                "status": "pass",
                "detail": match &c.context_name {
                    Some(name) => format!("Using context \"{name}\" ({}, key {masked})", c.api_url),
                    None => format!("Using {} (key {masked})", c.api_url),
                },
            }));
            Some(c)
        }
        Err(msg) => {
            checks.push(json!({ "name": "credentials", "status": "fail", "detail": msg }));
            exit_code = CliExitCode::AuthError;
            None
        }
    };

    if let Some(creds) = creds {
        let spinner = Spinner::start(
            &format!("Checking server reachability at {}...", creds.api_url),
            display.spinner && !display.is_structured_requested(),
            &runtime.live_stderr,
        );
        let client = runtime.api_client(&creds.api_url, &creds.api_key)?;

        // 1. Reachability, and whether the CLI is of the server's release.
        match client.get_server_version().await {
            Ok(server_version) => {
                match (
                    versions_match(cli_version, server_version.as_deref()),
                    server_version.as_deref(),
                ) {
                    (Some(false), Some(sv)) => checks.push(json!({
                        "name": "version",
                        "status": "warn",
                        "detail": version_mismatch_warning(cli_version, sv),
                    })),
                    (_, Some(sv)) => checks.push(json!({
                        "name": "reachability",
                        "status": "pass",
                        "detail": format!(
                            "Reachable at {} (server {sv}, CLI {cli_version})",
                            creds.api_url
                        ),
                    })),
                    (_, None) => checks.push(json!({
                        "name": "reachability",
                        "status": "pass",
                        "detail": format!("Reachable at {} (CLI {cli_version})", creds.api_url),
                    })),
                }
            }
            Err(e) => {
                checks.push(json!({
                    "name": "reachability",
                    "status": "fail",
                    "detail": format!("Could not reach {}: {}", creds.api_url, e.message),
                }));
                exit_code = CliExitCode::GeneralError;
            }
        }

        // 2. Whether OneUptime takes the key.
        spinner.update("Checking authentication...");
        match client.read_key_project().await {
            Ok(project) => {
                let detail = match project.map(|row| key_project(&row)) {
                    Some((id, name)) => format!("Authenticated for project \"{name}\" ({id})"),
                    None => "API key accepted by server (limited project read scope)".to_string(),
                };
                checks
                    .push(json!({ "name": "authentication", "status": "pass", "detail": detail }));
            }
            Err(e) => {
                checks.push(json!({
                    "name": "authentication",
                    "status": "fail",
                    "detail": e.message,
                }));
                if exit_code == CliExitCode::Success {
                    exit_code = CliExitCode::AuthError;
                }
            }
        }

        // 3. What the server's own checks found, which only a master admin may read.
        spinner.update("Checking installation health...");
        match client.get_admin_doctor_health().await {
            Ok(AdminDoctorHealthResponse::Ok(report)) => {
                // What OneUptime Health lists: fail on a finding to fix (#12810).
                checks
                    .push(crate::doctor::server_health_verdict_of(&report, &creds.api_url).check());
            }
            Ok(AdminDoctorHealthResponse::Skipped(_)) => {
                checks.push(json!({
                    "name": "server-health",
                    "status": "skip",
                    "detail": "Skipped /api/admin/health/doctor (master admin access required)",
                }));
            }
            Ok(AdminDoctorHealthResponse::Error { status, message }) => {
                checks.push(json!({
                    "name": "server-health",
                    "status": "warn",
                    "detail": format!("Admin doctor returned HTTP {status}: {message}"),
                }));
            }
            Err(e) => {
                checks.push(json!({
                    "name": "server-health",
                    "status": "skip",
                    "detail": format!("Skipped /api/admin/health/doctor: {}", e.message),
                }));
            }
        }

        spinner.stop();
    }

    // It passes when no check failed; one that failed exits with its code, else 1.
    let ok = !checks
        .iter()
        .any(|check| check.get("status").and_then(Value::as_str) == Some("fail"));
    let code = match (ok, exit_code) {
        (true, _) => CliExitCode::Success,
        (false, CliExitCode::Success) => CliExitCode::GeneralError,
        (false, code) => code,
    };
    Ok((
        format_doctor_output(ok, cli_version, &checks, display),
        code,
    ))
}

/// Renders the doctor report: `{ ok, cliVersion, checks }` when structured output was
/// requested, otherwise one `[STATUS] name: detail` line per check.
fn format_doctor_output(
    ok: bool,
    cli_version: &str,
    checks: &[Value],
    display: DisplayOptions,
) -> String {
    if display.is_structured_requested() {
        return format_value(
            &json!({ "ok": ok, "cliVersion": cli_version, "checks": checks }),
            display,
        );
    }
    checks
        .iter()
        .map(|c| {
            let status = c.get("status").and_then(Value::as_str).unwrap_or("skip");
            let name = c.get("name").and_then(Value::as_str).unwrap_or("check");
            let detail = c.get("detail").and_then(Value::as_str).unwrap_or("");
            let label = doctor_status_label(status, display.use_color);
            // Under server-health, each of the server's findings and its fix.
            std::iter::once(format!("{label} {name}: {detail}"))
                .chain(crate::doctor::server_health_lines_of(c))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `formatDoctorStatus`: `[PASS]`, `[WARN]`, `[FAIL]` or `[SKIP]`, its word painted green,
/// yellow, red or gray when output is painted.
fn doctor_status_label(status: &str, use_color: bool) -> String {
    let label = format!("{:<4}", status.to_uppercase());
    if !use_color {
        return format!("[{label}]");
    }
    let open = match status {
        "pass" => crate::error::GREEN,
        "warn" => crate::error::YELLOW,
        "fail" => crate::error::RED,
        _ => GRAY,
    };
    format!("[{}]", crate::error::chalk_foreground(open, &label))
}

async fn cmd_logs(
    args: LogsArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    // In Node's order: the credentials, `--since`, `--interval`, then `--severity`.
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let since_dt = parse_since(&args.since, Utc::now())?;
    let interval_sec = follow_interval_seconds(&args.interval)?;
    let severity_text = match args.severity.as_deref() {
        Some(raw) => Some(normalize_log_severity(raw)?),
        None => None,
    };
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;

    // `resolveServiceFilter`: an ID as it is, else the service of that name, in any case.
    let service = match args.service.as_deref() {
        None => None,
        Some(svc) if uuid::Uuid::parse_str(svc.trim()).is_ok() => {
            Some((svc.trim().to_string(), svc.trim().to_string()))
        }
        Some(svc_name) => {
            let trimmed = ou_config::js::trim(svc_name);
            let resp = client
                .list(
                    "/service",
                    json!({}),
                    json!({ "_id": true, "name": true }),
                    0,
                    200,
                    json!({}),
                )
                .await?;
            let rows = resp
                .body
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let exact = rows
                .iter()
                .find(|row| {
                    read_string_field(row, "name").to_lowercase() == trimmed.to_lowercase()
                })
                .ok_or_else(|| {
                    CliError::new(format!(
                        "Service \"{svc_name}\" not found. Run `oneuptime service list` to see available services."
                    ))
                })?;
            let name = read_string_field(exact, "name");
            Some((
                read_string_field(exact, "_id"),
                if name.is_empty() {
                    trimmed.to_string()
                } else {
                    name
                },
            ))
        }
    };
    let primary_entity_id = service.as_ref().map(|(id, _)| id.clone());
    let service_names: BTreeMap<String, String> = service.into_iter().collect();

    let mut query = Map::new();
    query.insert(
        "time".to_string(),
        json!({ "_type": "GreaterThanOrEqual", "value": since_dt.to_rfc3339() }),
    );
    if let Some(ref eid) = primary_entity_id {
        query.insert("primaryEntityId".to_string(), Value::String(eid.clone()));
    }
    if let Some(sev) = severity_text {
        query.insert("severityText".to_string(), Value::String(sev.to_string()));
    }
    if let Some(ref search) = args.search {
        query.insert(
            "body".to_string(),
            json!({ "_type": "Search", "value": search }),
        );
    }

    let select = json!({
        "time": true,
        "timeUnixNano": true,
        "severityText": true,
        "primaryEntityId": true,
        "body": true,
        "traceId": true,
        "spanId": true,
    });

    if !args.follow {
        let resp = client
            .list(
                "/logs",
                Value::Object(query),
                select,
                0,
                args.limit,
                json!({ "time": "DESC" }),
            )
            .await?;

        let mut rows = resp
            .body
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        rows.reverse();

        if display.format == OutputFormat::Json || display.format == OutputFormat::Yaml {
            return Ok((
                format_value(&Value::Array(rows), display),
                CliExitCode::Success,
            ));
        }

        if rows.is_empty() {
            return Ok((
                crate::color::info("No logs found matching the filter.", display.use_color),
                CliExitCode::Success,
            ));
        }

        let lines: Vec<String> = rows
            .iter()
            .map(|row| format_log_line(row, &service_names, display.use_color))
            .collect();
        return Ok((lines.join("\n"), CliExitCode::Success));
    }

    // Streaming `--follow` loop with bounded FIFO deduplication, server-clock cursor
    // advancement (30s overlap), idle backoff, HTTP 429 Retry-After handling, and
    // clean Ctrl-C / SIGTERM exit.
    let mut wait_seconds = interval_sec;
    let mut cursor = since_dt;
    let mut deduper = LogFollowDeduper::new(FOLLOW_SEEN_LIMIT);
    let mut collected: Vec<String> = Vec::new();
    let mut stop_rx = runtime.follow_stop.clone();
    let mut polls_done = 0usize;

    loop {
        if stop_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            break;
        }
        let mut poll_query = query.clone();
        poll_query.insert(
            "time".to_string(),
            json!({ "_type": "GreaterThanOrEqual", "value": cursor.to_rfc3339() }),
        );
        polls_done += 1;
        match client
            .list(
                "/logs",
                Value::Object(poll_query),
                select.clone(),
                0,
                args.limit,
                json!({ "time": "DESC" }),
            )
            .await
        {
            Ok(resp) => {
                let mut rows = resp
                    .body
                    .get("data")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                rows.reverse();

                let mut printed = 0usize;
                let mut newest_line_time = None;
                for row in &rows {
                    if !deduper.insert_row(row) {
                        continue;
                    }
                    if let Some(ts) = parse_row_time(row) {
                        if newest_line_time.is_none_or(|prev| ts > prev) {
                            newest_line_time = Some(ts);
                        }
                    }
                    let formatted = format_follow_log_row(row, &service_names, display);
                    runtime.live_stdout.print(&formatted);
                    if !runtime.live_stdout.is_streaming() {
                        collected.push(formatted);
                    }
                    printed += 1;
                }

                let answered_at = parse_server_date(resp.server_date.as_deref());
                cursor = next_follow_cursor(cursor, newest_line_time, answered_at);
                wait_seconds = next_follow_interval_seconds(wait_seconds, interval_sec, printed);
            }
            Err(err) if err.resolved_status() == Some(429) => {
                let retry_wait = parse_retry_after_seconds(err.retry_after.as_deref(), Utc::now())
                    .unwrap_or(FOLLOW_MAX_IDLE_INTERVAL_SECONDS);
                wait_seconds = interval_sec.max(retry_wait as f64);
            }
            Err(err) => return Err(err),
        }

        if runtime.live_stdout.is_closed()
            || runtime
                .follow_max_polls
                .is_some_and(|max_polls| polls_done >= max_polls)
        {
            break;
        }

        // `Math.round(waitSeconds * 1000)` milliseconds, of the runtime's unit of a second.
        let sleep_dur = runtime
            .retry_wait_unit
            .mul_f64(((wait_seconds * 1000.0).round() / 1000.0).min(f64::from(u32::MAX)));
        if wait_for_follow_interval_or_stop(sleep_dur, &mut stop_rx).await {
            break;
        }
    }

    if runtime.live_stdout.is_streaming() {
        Ok((String::new(), CliExitCode::Success))
    } else {
        Ok((collected.join("\n"), CliExitCode::Success))
    }
}

/// `readStringField`: a field as text, the `value` of a `{ _type, value }` object, and nothing
/// for a missing or null one.
fn read_string_field(row: &Value, key: &str) -> String {
    match row.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::Object(object)) if object.contains_key("value") => match object.get("value") {
            None | Some(Value::Null) => String::new(),
            Some(value) => js_to_string(value),
        },
        Some(value) => js_to_string(value),
    }
}

/// chalk's gray and cyan, which `formatLogLine` paints a log line's time and service in.
const GRAY: &str = "\x1b[90m";
const CYAN: &str = "\x1b[36m";

/// `formatLogLine`: the time, the severity, the service (its name when `--service` named it)
/// and the body; painted, the severity in red, yellow, gray or blue by how severe it is.
fn format_log_line(
    row: &Value,
    service_names: &BTreeMap<String, String>,
    use_color: bool,
) -> String {
    let time = read_string_field(row, "time");
    let severity = match read_string_field(row, "severityText") {
        text if text.is_empty() => "INFO".to_string(),
        text => text.to_uppercase(),
    };
    let service_id = read_string_field(row, "primaryEntityId");
    let service_label = match service_names.get(&service_id) {
        Some(name) if !service_id.is_empty() && !name.is_empty() => name.clone(),
        _ if !service_id.is_empty() => service_id,
        _ => "-".to_string(),
    };
    let body = read_string_field(row, "body");
    if !use_color {
        return format!("{time} [{severity}] [{service_label}] {body}");
    }
    let severity_color = match severity.as_str() {
        "ERROR" | "FATAL" => crate::error::RED,
        "WARNING" | "WARN" => crate::error::YELLOW,
        "DEBUG" | "TRACE" => GRAY,
        _ => crate::error::BLUE,
    };
    format!(
        "{} [{}] [{}] {body}",
        crate::error::chalk_foreground(GRAY, &time),
        crate::error::chalk_foreground(severity_color, &severity),
        crate::error::chalk_foreground(CYAN, &service_label),
    )
}

fn format_follow_log_row(
    row: &Value,
    service_names: &BTreeMap<String, String>,
    display: DisplayOptions,
) -> String {
    match display.format {
        OutputFormat::Json => serde_json::to_string(row).unwrap_or_default(),
        OutputFormat::Yaml => format_value(row, display),
        _ => format_log_line(row, service_names, display.use_color),
    }
}

/// Sleeps for `duration` or returns `true` immediately when stopped by Ctrl-C /
/// SIGTERM / test stop channel.
async fn wait_for_follow_interval_or_stop(
    duration: Duration,
    stop_rx: &mut Option<tokio::sync::watch::Receiver<bool>>,
) -> bool {
    if let Some(rx) = stop_rx.as_mut() {
        if *rx.borrow() {
            return true;
        }
        tokio::select! {
            _ = tokio::time::sleep(duration) => *rx.borrow(),
            changed = rx.changed() => changed.is_err() || *rx.borrow(),
        }
    } else {
        #[cfg(unix)]
        {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::time::sleep(duration) => false,
                _ = tokio::signal::ctrl_c() => true,
                _ = async {
                    if let Some(ref mut sig) = sigterm {
                        let _ = sig.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => true,
            }
        }
        #[cfg(not(unix))]
        {
            tokio::select! {
                _ = tokio::time::sleep(duration) => false,
                _ = tokio::signal::ctrl_c() => true,
            }
        }
    }
}

/// What `completion` completes, read from the commands as `collectCompletionMetadata` reads
/// Node's.
fn completion_metadata(catalog: &[ResourceDescriptor]) -> CompletionMetadata {
    let sorted = |flags: Vec<String>| -> Vec<String> {
        flags
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let program_options = root_options();
    let global_flags = sorted(
        program_options
            .iter()
            .filter_map(|option| option.long().map(str::to_string))
            .chain(["--help".to_string(), "--version".to_string()])
            .collect(),
    );

    let mut own_names: Vec<String> = Vec::new();
    let mut built_in_subcommands = Vec::new();
    let mut built_in_flags = Vec::new();
    for (name, tree) in own_commands() {
        own_names.push(name.to_string());
        match tree {
            CommandTree::Runs(spec) => {
                built_in_flags.push((name.to_string(), sorted(spec.long_flags())));
            }
            CommandTree::Of(_, subcommands) => {
                built_in_subcommands.push((
                    name.to_string(),
                    subcommands.iter().map(|(sub, _)| sub.to_string()).collect(),
                ));
                built_in_flags.push((name.to_string(), vec!["--help".to_string()]));
            }
        }
    }
    let top_level_commands = sorted(
        own_names
            .iter()
            .cloned()
            .chain(catalog.iter().map(|resource| resource.name.clone()))
            .collect(),
    );
    let mut built_in_commands = own_names;
    built_in_commands.push("help".to_string());
    let built_in_commands = sorted(built_in_commands);

    let mut resource_subcommands_by_special = Vec::new();
    let mut resource_extra_actions = Vec::new();
    for resource in catalog {
        let subcommands = resource_subcommands(resource);
        let extras: Vec<String> = subcommands
            .iter()
            .filter(|sub| !STANDARD_RESOURCE_SUBCOMMANDS.contains(&sub.as_str()))
            .cloned()
            .collect();
        if !extras.is_empty() {
            resource_subcommands_by_special.push((resource.name.clone(), subcommands));
            resource_extra_actions.push((resource.name.clone(), extras));
        }
    }

    // A resource's subcommands' flags, an incident's as Node read them: without the field
    // flags, which Node gives `create` and `update` only as they run.
    let resource_subcommand_flags = catalog
        .iter()
        .find(|resource| resource.name == "incident")
        .map(|incident| {
            resource_subcommands(incident)
                .into_iter()
                .map(|sub| {
                    let field_flags: Vec<String> = match sub.as_str() {
                        "create" => field_flag_options_for(incident, FieldFlagOperation::Create),
                        "update" => field_flag_options_for(incident, FieldFlagOperation::Update),
                        _ => Vec::new(),
                    }
                    .iter()
                    .filter_map(|option| option.long().map(str::to_string))
                    .collect();
                    let flags = resource_command(incident, &sub)
                        .long_flags()
                        .into_iter()
                        .filter(|flag| !field_flags.contains(flag))
                        .collect();
                    (sub, sorted(flags))
                })
                .collect()
        })
        .unwrap_or_default();

    CompletionMetadata {
        top_level_commands,
        built_in_commands,
        global_flags,
        output_formats: ["json", "table", "wide", "yaml"].map(String::from).to_vec(),
        built_in_subcommands,
        built_in_flags,
        resource_subcommands_by_special,
        resource_extra_actions,
        resource_subcommand_flags,
        program_options: program_options
            .iter()
            .map(|option| {
                (
                    option.short().map(str::to_string),
                    option.long().map(str::to_string),
                )
            })
            .collect(),
    }
}

/// `oneuptime completion <shell>`: the shell's completion script, which reads the saved
/// contexts as it completes.
fn cmd_completion(shell: &str, display: DisplayOptions) -> Result<(String, CliExitCode), CliError> {
    let normalized = ou_config::js::trim(shell).to_lowercase();
    if !SUPPORTED_SHELLS.contains(&normalized.as_str()) {
        return Err(CliError::new(format!(
            "Unsupported shell \"{shell}\". Supported shells: {}.",
            SUPPORTED_SHELLS.join(", ")
        )));
    }
    let script = completion_script(&normalized, &completion_metadata(&build_resource_catalog()));
    if display.is_structured_requested() {
        Ok((
            format_value(&json!({ "shell": normalized, "script": script }), display),
            CliExitCode::Success,
        ))
    } else {
        Ok((script, CliExitCode::Success))
    }
}

async fn cmd_deploy(
    args: DeployArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    // In `DeployCommands.ts`'s order: where to send it, the key, then the event.
    let base_url = runtime
        .config
        .resolve_instance_url(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let key = ConfigManager::resolve_ingestion_key(args.ingestion_key.as_deref(), &runtime.env)
        .map_err(CliError::new)?;
    let attrs = parse_key_value_attributes(&args.attributes)?;
    let event = build_change_event(
        &args.event_type,
        args.title.as_deref(),
        args.service.as_deref(),
        args.service_version.as_deref(),
        args.previous_version.as_deref(),
        args.commit.as_deref(),
        args.repository.as_deref(),
        args.branch.as_deref(),
        args.pull_request.as_deref(),
        args.environment.as_deref(),
        args.description.as_deref(),
        args.time.as_deref(),
        &attrs,
    )?;

    let resp = runtime
        .api_client(&base_url, "")?
        .post_ingest(
            &key,
            "/telemetry/change-events/v1/ingest",
            json!({ "events": [event] }),
        )
        .await?;
    // `Number(result["ingested"] || 0)`.
    let ingested = resp
        .body
        .get("ingested")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if ingested < 1.0 {
        return Err(CliError::new("OneUptime did not record the change."));
    }
    if display.is_json_requested() {
        return Ok((
            format_json(&json!({ "ingested": resp.body.get("ingested"), "event": event })),
            CliExitCode::Success,
        ));
    }
    Ok((
        crate::color::success(&describe_recorded(&event), display.use_color),
        CliExitCode::Success,
    ))
}

/// `oneuptime dbt upload`, as `DbtCommands.ts` runs it: the instance and the ingestion key
/// first, then the artifacts, each read as `readDbtArtifact` reads it, then the upload and the
/// summary of what OneUptime matched and recorded.
async fn cmd_dbt(
    action: DbtSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let DbtSubcommand::Upload {
        target_path,
        manifest,
        run_results,
        project,
        ingestion_key,
    } = action;

    let base_url = runtime
        .config
        .resolve_instance_url(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let key = ConfigManager::resolve_ingestion_key(ingestion_key.as_deref(), &runtime.env)
        .map_err(CliError::new)?;

    // `options.targetPath || "target"`, and a named file only when its name is not empty.
    let target_path = Some(target_path)
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "target".to_string());
    let named = |path: Option<String>| path.filter(|path| !path.is_empty());
    let manifest_val = read_dbt_artifact(&target_path, named(manifest), "manifest.json")?;
    let run_results_val = read_dbt_artifact(&target_path, named(run_results), "run_results.json")?;
    if manifest_val.is_none() && run_results_val.is_none() {
        return Err(CliError::new(format!(
            "There are no dbt artifacts in {target_path}: run dbt build first, or name them with --manifest and --run-results."
        )));
    }

    let mut payload = Map::new();
    if let Some(m) = manifest_val {
        payload.insert("manifest".to_string(), trim_dbt_manifest(&m));
    }
    if let Some(r) = run_results_val {
        payload.insert("run_results".to_string(), trim_dbt_run_results(&r));
    }
    let project = project
        .as_deref()
        .map(ou_config::js::trim)
        .unwrap_or_default();
    if !project.is_empty() {
        payload.insert("project".to_string(), Value::String(project.to_string()));
    }

    let resp = runtime
        .api_client(&base_url, "")?
        .post_ingest(&key, "/telemetry/dbt/v1/artifacts", Value::Object(payload))
        .await?;

    if display.is_json_requested() {
        return Ok((format_json(&resp.body), CliExitCode::Success));
    }
    Ok((
        crate::color::success(&describe_dbt_upload(&resp.body), display.use_color),
        CliExitCode::Success,
    ))
}

/// `readDbtArtifact`: the file named by its flag, else `default_name` in the target folder
/// (`path.join`), which may be missing. What is read must be a JSON object.
fn read_dbt_artifact(
    target_path: &str,
    named: Option<String>,
    default_name: &str,
) -> Result<Option<Value>, CliError> {
    let is_named = named.is_some();
    let file_path = named.unwrap_or_else(|| node_path_join(target_path, default_name));
    if !std::path::Path::new(&file_path).exists() {
        if is_named {
            return Err(CliError::new(format!("There is no file at {file_path}.")));
        }
        return Ok(None);
    }
    fs::read(&file_path)
        .ok()
        .and_then(|bytes| serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)).ok())
        .filter(Value::is_object)
        .map(Some)
        .ok_or_else(|| CliError::new(format!("{file_path} is not a JSON file dbt wrote.")))
}

/// Node's `path.join(dir, file)` on POSIX: the parts joined with `/`, then normalized: empty
/// and `.` segments dropped, `..` taking the segment before it away.
fn node_path_join(dir: &str, file: &str) -> String {
    let joined = format!("{dir}/{file}");
    let absolute = joined.starts_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in joined.split('/') {
        match segment {
            "" | "." => {}
            ".." if segments.last().is_some_and(|last| *last != "..") => {
                segments.pop();
            }
            ".." if absolute => {}
            other => segments.push(other),
        }
    }
    let path = segments.join("/");
    if absolute {
        format!("/{path}")
    } else {
        path
    }
}

/// `describeDbtUpload`: what OneUptime matched and recorded, as its summary says.
fn describe_dbt_upload(summary: &Value) -> String {
    let count = |key: &str| js_number_or_zero(summary.get(key));
    let mut parts = Vec::new();
    if count("tables") > 0.0 {
        parts.push(format!(
            "{} of {} models, seeds, snapshots and sources matched watched tables",
            js_number_text(count("matchedTables")),
            js_number_text(count("tables"))
        ));
    }
    if count("tests") > 0.0 {
        parts.push(format!(
            "{} of {} tests are on them",
            js_number_text(count("matchedTests")),
            js_number_text(count("tests"))
        ));
    }
    if count("testResults") > 0.0 {
        parts.push(format!(
            "{} test results recorded",
            js_number_text(count("testResults"))
        ));
    }
    if let Some(run) = summary.get("run").filter(|run| js_truthy(run)) {
        parts.push(
            if run == "FAIL" {
                "the build is recorded as failed"
            } else {
                "the build is recorded"
            }
            .to_string(),
        );
    }
    let project = match summary.get("projectName").filter(|name| js_truthy(name)) {
        Some(name) => js_string(name),
        None => "the project".to_string(),
    };
    if parts.is_empty() {
        format!("Uploaded dbt project {project}.")
    } else {
        format!("Uploaded dbt project {project}: {}.", parts.join(", "))
    }
}

/// Whether JavaScript reads a JSON value as true: all but `null`, `false`, `0` and `""`.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `Number(value || 0)`: a number as it is, `true` as 1, text (and an array, as its text) as
/// `Number` reads it, and an object as not a number.
fn js_number_or_zero(value: Option<&Value>) -> f64 {
    match value.filter(|value| js_truthy(value)) {
        None => 0.0,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::Bool(_)) => 1.0,
        Some(Value::Object(_)) => f64::NAN,
        Some(text_or_list) => js_text_to_number(&js_string(text_or_list)),
    }
}

/// `Number(text)`: nothing but white space is 0; `0x`, `0o` and `0b` numbers unsigned;
/// `Infinity` and decimal numbers with a sign; anything else not a number.
fn js_text_to_number(text: &str) -> f64 {
    let text = ou_config::js::trim(text);
    if text.is_empty() {
        return 0.0;
    }
    let radixes = [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ];
    if let Some((digits, radix)) = radixes
        .into_iter()
        .find_map(|(prefix, radix)| Some((text.strip_prefix(prefix)?, radix)))
    {
        return match digits
            .chars()
            .map(|ch| ch.to_digit(radix))
            .collect::<Option<Vec<u32>>>()
        {
            Some(values) if !values.is_empty() => values.into_iter().fold(0.0, |number, digit| {
                number * f64::from(radix) + f64::from(digit)
            }),
            _ => f64::NAN,
        };
    }
    match text.strip_prefix(['+', '-']).unwrap_or(text) {
        "Infinity" if text.starts_with('-') => f64::NEG_INFINITY,
        "Infinity" => f64::INFINITY,
        unsigned
            if unsigned
                .bytes()
                .all(|b| b.is_ascii_digit() || b".eE+-".contains(&b)) =>
        {
            text.parse().unwrap_or(f64::NAN)
        }
        _ => f64::NAN,
    }
}

/// A number as JavaScript writes it in a template: whole numbers without a fraction, and
/// `NaN`, `Infinity` and exponents with their sign as JavaScript spells them.
fn js_number_text(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    if number == 0.0 {
        return "0".to_string();
    }
    let magnitude = number.abs();
    if !(1e-6..1e21).contains(&magnitude) {
        let text = format!("{number:e}");
        return match text.split_once('e') {
            Some((mantissa, exponent)) if !exponent.starts_with('-') => {
                format!("{mantissa}e+{exponent}")
            }
            _ => text,
        };
    }
    format!("{number}")
}

async fn cmd_dsym(
    action: DsymSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let DsymSubcommand::Upload {
        paths,
        app,
        ingestion_key,
    } = action;
    // In `DsymCommands.ts`'s order: where to send them, the key, then what to send.
    let base_url = runtime
        .config
        .resolve_instance_url(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let key = ConfigManager::resolve_ingestion_key(ingestion_key.as_deref(), &runtime.env)
        .map_err(CliError::new)?;
    let read = read_dsym_files(&paths)?;
    if !read.without_symbols.is_empty() {
        runtime
            .live_stderr
            .print(&describe_left_out(&read.without_symbols));
    }

    let client = runtime.api_client(&base_url, "")?;
    let mut stored = Vec::new();
    for symbol_files in build_dsym_uploads(&read.files, DSYM_UPLOAD_LIMITS) {
        let mut body = json!({ "symbolFiles": symbol_files });
        if let Some(app_name) = app.as_deref().filter(|name| !name.is_empty()) {
            body["appName"] = Value::String(app_name.to_string());
        }
        let mut waited_seconds = 0;
        for attempt in 1.. {
            let err = match client
                .post_ingest(&key, "/dsyms/v1/upload", body.clone())
                .await
            {
                Ok(resp) => {
                    if let Some(answered) = resp.body.get("dsyms").and_then(Value::as_array) {
                        stored.extend(answered.iter().cloned());
                    }
                    break;
                }
                Err(err) => err,
            };
            // An error the server never answered has no status, and is not sent again.
            let status = err.resolved_status();
            let retry_after = err.retry_after.as_deref();
            let Some(wait) = dsym_upload_retry_wait_seconds(
                status.unwrap_or_default(),
                retry_after,
                attempt,
                Utc::now(),
            ) else {
                // OneUptime refused it after a wait: say how often, and what to do next.
                if attempt == 1 || status.is_none() {
                    return Err(err);
                }
                return Err(err.with_context(ErrorContext {
                    custom_hint: Some(describe_dsym_upload_refusal(
                        attempt,
                        waited_seconds,
                        &stored,
                    )),
                    ..Default::default()
                }));
            };
            // Said before the wait, as `DsymCommands.ts` says it, not after the upload.
            runtime.live_stderr.print(&format!(
                "OneUptime is busy ({}): sending the upload again in {wait} seconds, attempt {} of {DSYM_UPLOAD_MAX_ATTEMPTS}.",
                status.unwrap_or_default(),
                attempt + 1
            ));
            tokio::time::sleep(runtime.retry_wait_unit * wait as u32).await;
            waited_seconds += wait;
        }
    }

    if display.is_json_requested() {
        return Ok((
            format_json(&json!({ "dsyms": stored })),
            CliExitCode::Success,
        ));
    }
    Ok((describe_dsym_upload(&stored), CliExitCode::Success))
}

async fn cmd_data_checks(
    action: DataChecksSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let DataChecksSubcommand::Apply {
        file,
        dry_run,
        prune,
    } = action;
    // In `DataCheckCommands.ts`'s order: the credentials, then the file.
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    if !file.exists() {
        return Err(CliError::new(format!(
            "There is no file at {}.",
            file.display()
        )));
    }
    let manifest = fs::read_to_string(&file)
        .map_err(|e| CliError::new(format!("Failed reading manifest {}: {e}", file.display())))?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    let resp = client
        .post_api(
            "/api/data-observability/checks/apply",
            json!({
                "manifest": manifest,
                "isDryRun": dry_run,
                "shouldPrune": prune,
            }),
            false,
        )
        .await?;

    // `DataObservabilityCheckApplyResult`: each change named, in a list.
    let errors = js_list_len(resp.body.get("errors"));
    if display.is_json_requested() {
        // The result is printed whether it applied or not; then an error exits non-zero.
        let printed = format_json(&resp.body);
        if errors == 0 {
            return Ok((printed, CliExitCode::Success));
        }
        runtime.live_stdout.print(&printed);
    }
    let described = describe_apply_result(&resp.body);
    if errors > 0 {
        return Err(CliError::new(described));
    }
    Ok((
        crate::color::success(&described, display.use_color),
        CliExitCode::Success,
    ))
}

/// The length of a list in an answer, none for anything else.
fn js_list_len(value: Option<&Value>) -> usize {
    value.and_then(Value::as_array).map_or(0, Vec::len)
}

/// `describeApplyResult`: what changed, in one line, then each warning; or nothing applied,
/// and each error on its own line.
fn describe_apply_result(result: &Value) -> String {
    let texts = |key: &str| -> Vec<String> {
        result
            .get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().map(js_string).collect())
            .unwrap_or_default()
    };
    let errors = texts("errors");
    if !errors.is_empty() {
        let listed: Vec<String> = errors.iter().map(|error| format!("  {error}")).collect();
        return format!("Nothing was applied:\n{}", listed.join("\n"));
    }
    let verb = if result.get("isDryRun").is_some_and(js_truthy) {
        "Would apply"
    } else {
        "Applied"
    };
    let count = |key: &str| js_list_len(result.get(key));
    let mut lines = vec![format!(
        "{verb}: {} to create, {} to update, {} to remove, {} unchanged.",
        count("created"),
        count("updated"),
        count("removed"),
        count("unchanged")
    )];
    lines.extend(texts("warnings"));
    lines.join("\n")
}

async fn cmd_cloud_cost(
    action: CloudCostSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    match action {
        CloudCostSubcommand::Breakdown {
            by,
            tag_key,
            view,
            period,
            start_date,
            end_date,
            accounts,
            currency,
            basis,
            no_compare,
            csv,
        } => {
            // `toBreakdownBody`: what was given, and nothing else.
            let mut body = Map::new();
            body.insert(
                "by".to_string(),
                json!(non_empty(Some(by)).unwrap_or_else(|| "service".to_string())),
            );
            body.insert("compareWithPrevious".to_string(), json!(!no_compare));
            if let Some(tag_key) = non_empty(tag_key) {
                body.insert("tagKey".to_string(), json!(tag_key));
            }
            if let Some(view) = non_empty(view) {
                body.insert("cloudCostViewId".to_string(), json!(view));
            }
            insert_cloud_cost_window(&mut body, period, start_date, end_date, "this-month")?;
            if !accounts.is_empty() {
                body.insert("cloudAccountIds".to_string(), json!(accounts));
            }
            if let Some(currency) = non_empty(currency) {
                body.insert("currency".to_string(), json!(currency));
            }
            if let Some(basis) = non_empty(basis) {
                body.insert("basis".to_string(), json!(basis));
            }
            if csv {
                body.insert("format".to_string(), json!("csv"));
            }
            let resp = client
                .post_api("/api/cloud-cost/breakdown", Value::Object(body), csv)
                .await?;
            if csv {
                return Ok((
                    resp.body.as_str().unwrap_or_default().to_string(),
                    CliExitCode::Success,
                ));
            }
            if display.is_json_requested() {
                return Ok((format_json(&resp.body), CliExitCode::Success));
            }
            let rows = cloud_cost_breakdown_rows(&resp.body);
            let total_line = cloud_cost_total_line(&resp.body);
            Ok((
                format!(
                    "{}\n{}",
                    format_value(&Value::Array(rows), display),
                    crate::color::success(&total_line, display.use_color)
                ),
                CliExitCode::Success,
            ))
        }
        CloudCostSubcommand::Export {
            period,
            start_date,
            end_date,
            accounts,
            file,
        } => {
            // `toExportBody`.
            let mut body = Map::new();
            insert_cloud_cost_window(&mut body, period, start_date, end_date, "last-month")?;
            if !accounts.is_empty() {
                body.insert("cloudAccountIds".to_string(), json!(accounts));
            }
            let resp = client
                .post_api("/api/cloud-cost/export", Value::Object(body), true)
                .await?;
            let csv_text = resp.body.as_str().unwrap_or_default();
            if let Some(path) = file {
                fs::write(&path, csv_text).map_err(|e| {
                    CliError::new(format!("Failed writing {}: {e}", path.display()))
                })?;
                if display.is_json_requested() {
                    return Ok((
                        format_json(&json!({
                            "file": path.to_string_lossy(),
                            "focusVersion": "1.2",
                            "bytes": csv_text.len(),
                        })),
                        CliExitCode::Success,
                    ));
                }
                return Ok((
                    crate::color::success(
                        &format!("Wrote the FOCUS 1.2 file to {}.", path.display()),
                        display.use_color,
                    ),
                    CliExitCode::Success,
                ));
            }
            Ok((csv_text.to_string(), CliExitCode::Success))
        }
    }
}

/// `Number.parseFloat(options.interval)`, refused when it is not a number above zero.
fn follow_interval_seconds(raw: &str) -> Result<f64, CliError> {
    let trimmed = ou_config::js::trim(raw);
    // `parseFloat` reads the longest number at the start and ignores the rest.
    let numeric_prefix: String = {
        let mut end = 0;
        let bytes = trimmed.as_bytes();
        let mut seen_dot = false;
        let mut seen_digit = false;
        if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
            end += 1;
        }
        while end < bytes.len() {
            match bytes[end] {
                b'0'..=b'9' => seen_digit = true,
                b'.' if !seen_dot => seen_dot = true,
                _ => break,
            }
            end += 1;
        }
        if seen_digit {
            trimmed[..end].to_string()
        } else {
            String::new()
        }
    };
    match numeric_prefix.parse::<f64>() {
        Ok(seconds) if seconds > 0.0 && seconds.is_finite() => Ok(seconds),
        _ => Err(CliError::new(format!(
            "Invalid --interval value \"{raw}\". Provide a positive number of seconds."
        ))),
    }
}

/// `text`, unless it is missing or empty (what `options.x` is falsy for).
fn non_empty(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// The days a cloud-cost request reads: both dates, else the period (`period`, else
/// `default_period`), as `toBreakdownBody` and `toExportBody` put them.
fn insert_cloud_cost_window(
    body: &mut Map<String, Value>,
    period: String,
    start_date: Option<String>,
    end_date: Option<String>,
    default_period: &str,
) -> Result<(), CliError> {
    match (non_empty(start_date), non_empty(end_date)) {
        (Some(start), Some(end)) => {
            body.insert("startDate".to_string(), json!(start));
            body.insert("endDate".to_string(), json!(end));
        }
        (None, None) => {
            let period = non_empty(Some(period)).unwrap_or_else(|| default_period.to_string());
            body.insert("period".to_string(), json!(period));
        }
        _ => {
            return Err(CliError::new(
                "Give both --start-date and --end-date, such as --start-date 2026-11-01 --end-date 2026-11-30.",
            ))
        }
    }
    Ok(())
}

/// `Math.round(value * 100) / 100`, as a JSON number JavaScript would write.
fn cents(value: f64) -> Value {
    let rounded = (value * 100.0 + 0.5).floor() / 100.0;
    if rounded.fract() == 0.0 && rounded.abs() < 9.0e15 {
        json!(rounded as i64)
    } else {
        json!(rounded)
    }
}

/// `toChangePercent`: a change in percent, or "" with nothing to compare with.
fn change_percent(amount: f64, previous: f64) -> String {
    if !previous.is_finite() || previous.abs() < 0.005 {
        return String::new();
    }
    format!("{:.1}%", (amount - previous) / previous.abs() * 100.0)
}

/// `toBreakdownRows`: each share and the rest, with the period before and the change between
/// them when the answer has it. An answer that lists `items` (each a `key` with its billed
/// cost) gives a row for each.
fn cloud_cost_breakdown_rows(answer: &Value) -> Vec<Value> {
    let has_previous = answer.get("previousTotal").is_some_and(Value::is_number);
    let mut rows = Vec::new();
    let has_shares = ["shares", "rest"]
        .iter()
        .any(|list| answer.get(*list).is_some_and(Value::is_array));
    if !has_shares {
        for item in answer
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let key = item.get("key").map(js_string).unwrap_or_default();
            rows.push(json!({
                "name": key,
                "key": key,
                "amount": cents(js_number_or_zero(item.get("billedCost"))),
            }));
        }
        return rows;
    }
    for list in ["shares", "rest"] {
        for item in answer
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            // `Number(x) || 0`.
            let number = |key: &str| {
                let n = js_number_or_zero(item.get(key));
                if n.is_nan() {
                    0.0
                } else {
                    n
                }
            };
            let (amount, previous) = (number("amount"), number("previousAmount"));
            let text_of = |value: Option<&Value>| match value {
                None | Some(Value::Null) => None,
                Some(value) => Some(js_string(value)),
            };
            let mut row = Map::new();
            row.insert(
                "name".to_string(),
                json!(text_of(item.get("name")).unwrap_or_default()),
            );
            row.insert(
                "key".to_string(),
                json!(text_of(item.get("key"))
                    .or_else(|| text_of(item.get("kind")))
                    .unwrap_or_default()),
            );
            row.insert("amount".to_string(), cents(amount));
            if has_previous {
                row.insert("previousAmount".to_string(), cents(previous));
                row.insert(
                    "change".to_string(),
                    json!(change_percent(amount, previous)),
                );
            }
            rows.push(Value::Object(row));
        }
    }
    rows
}

/// The line after a breakdown's table: its days, its basis and its total, and the period
/// before's. An answer with `totalBilledCost` in place of `total` is billed costs.
fn cloud_cost_total_line(answer: &Value) -> String {
    let text = |key: &str| {
        answer
            .get(key)
            .filter(|value| js_truthy(value))
            .map(js_string)
            .unwrap_or_default()
    };
    let (total, basis) = match answer.get("total").filter(|total| !total.is_null()) {
        Some(total) => (js_string(total), text("basis")),
        None => match answer
            .get("totalBilledCost")
            .filter(|total| !total.is_null())
        {
            Some(total) => (js_string(total), "billed".to_string()),
            None => (String::new(), text("basis")),
        },
    };
    let before = match answer.get("previousTotal") {
        Some(previous) if previous.is_number() => format!(" (before: {})", js_string(previous)),
        _ => String::new(),
    };
    format!(
        "{} to {}, {basis}: {total} {}{before}",
        text("start"),
        text("lastDay"),
        text("currency")
    )
}

/// Runs a resource's command, with what commander read for it.
async fn cmd_dynamic_resource(
    resource: &ResourceDescriptor,
    subcmd: &str,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    // Each operation and action reports its errors as the resource's: `operation` is its
    // name, as Node's `CliOperation` and `CliAction` name them.
    let in_command = |error: CliError| error.in_command(&resource.name, subcmd);
    // The actions: acknowledge, resolve, start, end and add-note.
    let action = resource
        .action_spec
        .filter(|spec| spec.action_names().contains(&subcmd));
    if let Some(spec) = action {
        return cmd_resource_action(resource, spec, subcmd, parsed, cred_flags, display, runtime)
            .await
            .map_err(in_command);
    }
    let result = match subcmd {
        "list" => {
            cmd_resource_list(resource, parsed, cred_flags, display, runtime, stderr_lines).await
        }
        "get" => {
            cmd_resource_get(resource, parsed, cred_flags, display, runtime, stderr_lines).await
        }
        "create" => {
            cmd_resource_create(resource, parsed, cred_flags, display, runtime, stderr_lines).await
        }
        "update" => cmd_resource_update(resource, parsed, cred_flags, display, runtime).await,
        "delete" => cmd_resource_delete(resource, parsed, cred_flags, display, runtime).await,
        "count" => cmd_resource_count(resource, parsed, cred_flags, display, runtime).await,
        "count-by-group" => {
            cmd_resource_count_by_group(
                resource,
                parsed,
                cred_flags,
                display,
                runtime,
                stderr_lines,
            )
            .await
        }
        // `fields`, the one subcommand left.
        _ => return cmd_resource_fields(resource, display),
    };
    result.map_err(in_command)
}

/// Everything `oneuptime <resource> fields` says about a resource (`ResourceDescription` in
/// `ResourceFields.ts`), its keys in Node's order.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceDescription {
    resource: String,
    singular_name: String,
    plural_name: String,
    #[serde(rename = "type")]
    model_type: ResourceModelType,
    api_path: String,
    commands: Vec<String>,
    fields: Vec<DescribedField>,
}

/// "create, update", "create", "update", or "read only" (`describeWrites`).
fn describe_writes(field: &DescribedField) -> &'static str {
    match (field.create, field.update) {
        (true, true) => "create, update",
        (true, false) => "create",
        (false, true) => "update",
        (false, false) => "read only",
    }
}

/// The flag a field is set with: its own, its address's, or `--data` (`describeFlag`).
fn describe_flag(field: &DescribedField) -> String {
    match (&field.flag, &field.email_flag) {
        (Some(flag), Some(email_flag)) => format!("{flag} or {email_flag}"),
        (Some(flag), None) => flag.clone(),
        _ if field.create || field.update => "in --data".to_string(),
        _ => String::new(),
    }
}

/// `oneuptime <resource> fields`: what the resource's fields are, from the models, with no
/// key and no request (`printResourceFields`): JSON for `-o json`, else a table.
fn cmd_resource_fields(
    resource: &ResourceDescriptor,
    display: DisplayOptions,
) -> Result<(String, CliExitCode), CliError> {
    let description = ResourceDescription {
        resource: resource.name.clone(),
        singular_name: resource.singular_name.clone(),
        plural_name: resource.plural_name.clone(),
        model_type: resource.model_type,
        api_path: resource.api_path.clone(),
        commands: resource_subcommands(resource),
        fields: describe_fields(resource),
    };
    if display.format == OutputFormat::Json {
        let text = serde_json::to_string_pretty(&description)
            .map_err(|err| CliError::new(err.to_string()))?;
        return Ok((text, CliExitCode::Success));
    }
    let head: Vec<String> = ["Field", "Flag", "Type", "Required", "Writes", "Description"]
        .iter()
        .map(|head| cyan(head, display.use_color))
        .collect();
    let rows: Vec<Vec<String>> = description
        .fields
        .iter()
        .map(|field| {
            vec![
                field.name.clone(),
                describe_flag(field),
                field.field_type.clone(),
                if field.required { "yes" } else { "" }.to_string(),
                describe_writes(field).to_string(),
                shorten(&field.description, 60),
            ]
        })
        .collect();
    let mut lines = vec![
        format!(
            "{}: oneuptime {} {}",
            description.plural_name,
            description.resource,
            description.commands.join(", ")
        ),
        String::new(),
        box_table(&head, &rows),
    ];
    if description
        .fields
        .iter()
        .any(|field| field.flag.is_none() && (field.create || field.update))
    {
        lines.push(String::new());
        lines.push(
            "A field without a flag is set in --data, such as --data '{\"<field>\": <value>}'."
                .to_string(),
        );
    }
    Ok((lines.join("\n"), CliExitCode::Success))
}

/// `--all`: the page size, and how many records it reads at most (`LIST_ALL_PAGE_SIZE`,
/// `LIST_ALL_MAX_RECORDS`).
const LIST_ALL_PAGE_SIZE: usize = 100;
const LIST_ALL_MAX_RECORDS: usize = 100_000;

async fn cmd_resource_list(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    // In Node's order: the credentials, the select, --query and --sort, and, for a page,
    // --skip and --limit.
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let (select, explicit) = select_for(resource, parsed.text("--fields"))?;
    let query = json_option(parsed, "--query")?;
    let sort = json_option(parsed, "--sort")?;
    let fetch_all = parsed.has("--all");
    let (skip, limit) = if fetch_all {
        (json!(0), json!(0))
    } else {
        (
            parse_count("--skip", parsed.text("--skip").unwrap_or("0"))?,
            parse_count("--limit", parsed.text("--limit").unwrap_or("10"))?,
        )
    };
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;

    if fetch_all {
        let spinner = Spinner::start(
            &format!("Fetching {}...", resource.plural_name),
            display.spinner && !display.is_structured_requested() && !display.quiet,
            &runtime.live_stderr,
        );
        let mut all_rows: Vec<Value> = Vec::new();
        let mut page_skip = 0u64;
        loop {
            let page_client = client.clone();
            let api_path = resource.api_path.clone();
            let q = query.clone();
            let s = sort.clone();
            let (resp_val, stripped) = read_with_auto_strip(select.clone(), explicit, move |sel| {
                let c = page_client.clone();
                let p = api_path.clone();
                let q2 = q.clone();
                let s2 = s.clone();
                async move {
                    c.list(&p, q2, sel, page_skip, LIST_ALL_PAGE_SIZE as u64, s2)
                        .await
                        .map(|r| r.body)
                }
            })
            .await?;
            if let Some(warning) = left_out_fields_warning(&stripped) {
                stderr_lines.push(crate::color::warning(&warning, display.use_color));
            }
            let batch = resp_val
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let batch_len = batch.len();
            all_rows.extend(batch);
            spinner.update(&format!(
                "Fetching {}... ({} fetched)",
                resource.plural_name,
                all_rows.len()
            ));
            // `listAll`: a short page is the last; past the most it reads, it stops and says so.
            if batch_len < LIST_ALL_PAGE_SIZE {
                break;
            }
            if all_rows.len() >= LIST_ALL_MAX_RECORDS {
                stderr_lines.push(crate::color::warning(
                    &format!(
                        "Stopped after {LIST_ALL_MAX_RECORDS} records. Narrow the list with --query, or page with --limit and --skip."
                    ),
                    display.use_color,
                ));
                break;
            }
            page_skip += LIST_ALL_PAGE_SIZE as u64;
        }
        spinner.stop();
        return Ok((
            format_value(&Value::Array(all_rows), display),
            CliExitCode::Success,
        ));
    }

    let api_path = resource.api_path.clone();
    let (resp_val, stripped) = read_with_auto_strip(select, explicit, move |sel| {
        let c = client.clone();
        let p = api_path.clone();
        let q = query.clone();
        let s = sort.clone();
        let (skip, limit) = (skip.clone(), limit.clone());
        async move { c.list(&p, q, sel, skip, limit, s).await.map(|r| r.body) }
    })
    .await?;
    if let Some(warning) = left_out_fields_warning(&stripped) {
        stderr_lines.push(crate::color::warning(&warning, display.use_color));
    }
    let data = resp_val.get("data").cloned().unwrap_or(resp_val);
    Ok((format_value(&data, display), CliExitCode::Success))
}

async fn cmd_resource_get(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let record_id = parsed.operands[0].clone();
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let (select, explicit) = select_for(resource, parsed.text("--fields"))?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    let api_path = resource.api_path.clone();
    let rid = record_id.clone();
    let (val, stripped) = read_with_auto_strip(select, explicit, move |sel| {
        let c = client.clone();
        let p = api_path.clone();
        let r = rid.clone();
        async move {
            c.read(&p, &r, sel).await.map(|x| x.body).map_err(|e| {
                e.with_context(ErrorContext {
                    resource: Some(resource.name.clone()),
                    operation: Some("get".to_string()),
                    custom_hint: None,
                })
            })
        }
    })
    .await?;
    if let Some(warning) = left_out_fields_warning(&stripped) {
        stderr_lines.push(crate::color::warning(&warning, display.use_color));
    }
    Ok((format_value(&val, display), CliExitCode::Success))
}

/// `parseJsonArg`'s refusal of a `--query`, `--sort` or `--data` value that is not JSON: the
/// value itself, which the error handler answers with how to quote JSON in a shell.
fn invalid_json_argument(raw: &str) -> CliError {
    CliError::new(format!("Invalid JSON: {raw}"))
}

async fn cmd_resource_create(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let data = parse_write_payload(resource, FieldFlagOperation::Create, parsed)?;
    if data.is_empty() {
        return Err(CliError::new(format!(
            "Give the new {}'s fields: with their flags (`oneuptime {} create --help` lists them), or as JSON with --data or --file.",
            resource.singular_name, resource.name
        )));
    }
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    let (data, misc) = resolve_people(&client, resource, data).await?;

    let resp = client
        .create(
            &resource.api_path,
            Value::Object(data),
            if misc.is_empty() {
                None
            } else {
                Some(Value::Object(misc))
            },
        )
        .await
        .map_err(|e| {
            e.with_context(ErrorContext {
                resource: Some(resource.name.clone()),
                operation: Some("create".to_string()),
                custom_hint: None,
            })
        })?;
    // What the create left out because only OneUptime writes it (`FieldsLeftOut.getNote`).
    if let Some(note) = resp
        .fields_left_out
        .as_deref()
        .and_then(fields_left_out_note)
    {
        stderr_lines.push(crate::color::warning(&note, display.use_color));
    }
    Ok((format_value(&resp.body, display), CliExitCode::Success))
}

async fn cmd_resource_update(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let id = parsed.operands[0].clone();
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let data = parse_write_payload(resource, FieldFlagOperation::Update, parsed)?;
    if data.is_empty() {
        return Err(CliError::new(format!(
            "Give the fields to change: with their flags (`oneuptime {} update --help` lists them), or as JSON with --data or --file.",
            resource.name
        )));
    }
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    // An update sends no invitation: what it would invite by is left out.
    let (data, _) = resolve_people(&client, resource, data).await?;

    let resp = client
        .update(&resource.api_path, &id, Value::Object(data))
        .await
        .map_err(|e| {
            e.with_context(ErrorContext {
                resource: Some(resource.name.clone()),
                operation: Some("update".to_string()),
                custom_hint: None,
            })
        })?;
    // Node's update says nothing of what OneUptime left out: the note is about a new record.
    let out = format_value(&resp.body, display);
    if display.quiet && out.is_empty() {
        Ok((id, CliExitCode::Success))
    } else {
        Ok((out, CliExitCode::Success))
    }
}

async fn cmd_resource_delete(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let record_id = parsed.operands[0].clone();
    let force = parsed.has("--force") || parsed.has("--yes");
    let workflows_run_as = parsed.text("--workflows-run-as");
    let custom_role_id = parsed.text("--workflows-run-as-custom-role-id");
    let misc = if resource.api_path == "/custom-role" {
        build_custom_role_delete_choices(&record_id, workflows_run_as, custom_role_id)?
    } else {
        None
    };

    // Node resolves the credentials before it asks: without them nothing is asked.
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;

    if !force {
        if !runtime.is_interactive() {
            return Err(CliError::new(format!(
                "Refusing to delete {} {record_id} in non-interactive mode without --force (or --yes).",
                resource.singular_name
            )));
        }
        let confirmed = runtime.prompter.0.confirm(&format!(
            "Delete {} {record_id}? This cannot be undone.",
            resource.singular_name
        ));
        if !confirmed {
            if display.is_structured_requested() {
                return Ok((
                    format_value(
                        &json!({ "_id": record_id, "deleted": false, "cancelled": true }),
                        display,
                    ),
                    CliExitCode::Success,
                ));
            }
            return Ok((
                crate::color::info("Deletion cancelled.", display.use_color),
                CliExitCode::Success,
            ));
        }
    }

    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    client
        .delete(&resource.api_path, &record_id, misc.clone())
        .await
        .map_err(|e| {
            let hint = if resource.api_path == "/custom-role"
                && misc.is_none()
                && e.message.contains("miscDataProps")
            {
                Some(
                    "Pass --workflows-run-as Default or --workflows-run-as CustomRole --workflows-run-as-custom-role-id <id>."
                        .to_string(),
                )
            } else {
                None
            };
            e.with_context(ErrorContext {
                resource: Some(resource.name.clone()),
                operation: Some("delete".to_string()),
                custom_hint: hint,
            })
        })?;

    if display.quiet {
        return Ok((record_id, CliExitCode::Success));
    }
    if display.is_structured_requested() {
        return Ok((
            format_value(&json!({ "_id": record_id, "deleted": true }), display),
            CliExitCode::Success,
        ));
    }
    Ok((
        crate::color::success(
            &format!(
                "{} {record_id} deleted successfully.",
                resource.singular_name
            ),
            display.use_color,
        ),
        CliExitCode::Success,
    ))
}

async fn cmd_resource_count(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let query = json_option(parsed, "--query")?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    let resp = client.count(&resource.api_path, query).await?;
    let val = resp.body.get("count").cloned().unwrap_or(resp.body);
    Ok((format_value(&val, display), CliExitCode::Success))
}

async fn cmd_resource_count_by_group(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let csv = parsed.text("--group-by").unwrap_or_default();
    let groupable_fields = resource
        .pg_table
        .map(groupable_columns_pg)
        .unwrap_or_default();
    let fields = parse_group_by_flag(csv, &resource.name, &groupable_fields)?;

    let group_by = Value::Array(fields.iter().cloned().map(Value::String).collect());

    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let query = json_option(parsed, "--query")?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    let resp = client
        .count_by_group(&resource.api_path, query, group_by)
        .await?;

    if matches!(display.format, OutputFormat::Json | OutputFormat::Yaml) {
        return Ok((format_value(&resp.body, display), CliExitCode::Success));
    }
    let Some(raw_groups) = resp.body.get("groups").and_then(Value::as_array) else {
        return Err(CliError::new(
            "OneUptime's answer to the grouped count held no groups.",
        ));
    };
    let mut rows = Vec::with_capacity(raw_groups.len());
    for group in raw_groups {
        let mut row = Map::new();
        let values = group.get("values").and_then(Value::as_object);
        for field in &fields {
            let val = values
                .and_then(|v| v.get(field))
                .or_else(|| group.get(field))
                .cloned()
                .unwrap_or(Value::Null);
            row.insert(field.clone(), val);
        }
        row.insert(
            "count".to_string(),
            group.get("count").cloned().unwrap_or(Value::Null),
        );
        rows.push(Value::Object(row));
    }
    if resp.body.get("hasMore").and_then(Value::as_bool) == Some(true) {
        stderr_lines.push(format!(
            "Warning: More than {COUNT_BY_GROUP_MAX_GROUPS} groups: these are the largest {COUNT_BY_GROUP_MAX_GROUPS}. Narrow --query, or group by fewer fields."
        ));
    }
    Ok((
        format_value(&Value::Array(rows), display),
        CliExitCode::Success,
    ))
}

async fn cmd_resource_action(
    resource: &ResourceDescriptor,
    spec: ActionSpecKind,
    action: &str,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let raw_id = parsed.operands[0].clone();
    // `add-note`: the note as given, which is more than blanks.
    let parsed_note = match parsed.text("--note") {
        Some(note) if ou_config::js::trim(note).is_empty() => {
            return Err(CliError::new("--note needs the note's text."));
        }
        Some(note) => Some((note.to_string(), parsed.has("--public"))),
        None => None,
    };

    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;

    let record_id =
        resolve_record_id(&client, resource, spec.friendly_id_columns(), &raw_id).await?;
    let (state_path, timeline_path, internal_note_path, public_note_path) =
        spec.related_api_paths();

    if let Some((body_md, wants_public)) = parsed_note {
        // `Boolean(options.public && target.publicNoteModelType)`.
        let (is_public, target_path) = match public_note_path {
            Some(public_path) if wants_public => (true, public_path),
            _ => (false, internal_note_path),
        };
        let created = client
            .create(
                target_path,
                json!({
                    spec.parent_id_field(): record_id,
                    "note": body_md,
                }),
                None,
            )
            .await?;
        let note_id = created
            .body
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let visibility = if is_public { "public" } else { "internal" };
        // `registerAddNoteCommand`: `-q` the note's ID (nothing when the answer had none),
        // JSON or YAML the note, else what became of it.
        if display.quiet {
            return Ok((note_id, CliExitCode::Success));
        }
        if display.is_structured_requested() {
            return Ok((
                format_value(
                    &json!({ "_id": note_id, "recordId": record_id, "visibility": visibility }),
                    display,
                ),
                CliExitCode::Success,
            ));
        }
        let singular = &resource.singular_name;
        let line = if is_public {
            format!("Posted the note on the status pages that show {singular} {raw_id}.")
        } else {
            format!(
                "Added the note to {singular} {raw_id}. Only the people who can see the {singular} can read it."
            )
        };
        return Ok((
            crate::color::success(&line, display.use_color),
            CliExitCode::Success,
        ));
    }

    // State transition: acknowledge / resolve / start / end, as `changeRecordState` in
    // `packages/CLI/Commands/ActionCommands.ts` makes it. `action_names()` admitted the action
    // above and `add-note` returned early, so only the four state changes get here.
    let flag = spec.state_flag(action).ok_or_else(|| {
        CliError::new(format!(
            "{} has no \"{action}\" action.",
            resource.singular_name
        ))
    })?;
    // The first state from the top with the action's flag: where the action moves the record.
    // The select names only the flags the state table has; the server refuses any other.
    let states_resp = client
        .list(
            state_path,
            json!({ flag: true }),
            spec.state_select(),
            0,
            1,
            json!({ "order": "ASC" }),
        )
        .await?;
    let target = rows_of(&states_resp.body).first().cloned();
    let target_id = id_of(target.as_ref().and_then(|t| t.get("_id")));
    let Some(target) = target.filter(|_| !target_id.is_empty()) else {
        let states_name = state_path_plural_name(state_path);
        return Err(CliError::new(format!(
            "This project has no state for \"{action}\" that this key may read. Give the key a permission that reads {states_name}."
        )));
    };
    let target_name = js_string_or_empty(target.get("name"));

    // The record's own state, read through its relation with the same flags.
    let relation = spec.current_state_relation();
    let record = client
        .read(
            &resource.api_path,
            &record_id,
            json!({ "_id": true, relation: spec.state_select() }),
        )
        .await?;
    let current = record
        .body
        .get(relation)
        .filter(|state| state.is_object())
        .cloned();

    if let Some(current) = current.filter(|current| {
        current.get(flag).and_then(Value::as_bool) == Some(true)
            || (action == "acknowledge" && is_state_acknowledged(current, &target))
    }) {
        let result = json!({
            "_id": record_id,
            "action": action,
            "changed": false,
            "state": {
                "_id": id_of(current.get("_id")),
                "name": js_string_or_empty(current.get("name")),
            },
        });
        return Ok(state_change_output(
            &result, resource, &raw_id, action, display,
        ));
    }

    let (_, timeline_state_field) = spec.state_id_field();
    client
        .create(
            timeline_path,
            json!({
                spec.parent_id_field(): record_id,
                timeline_state_field: target_id,
            }),
            None,
        )
        .await?;
    let result = json!({
        "_id": record_id,
        "action": action,
        "changed": true,
        "state": { "_id": target_id, "name": target_name },
    });
    Ok(state_change_output(
        &result, resource, &raw_id, action, display,
    ))
}

/// `DONE` in `ActionCommands.ts`: what a state change did, in the past tense.
fn state_change_done(action: &str) -> &'static str {
    match action {
        "acknowledge" => "acknowledged",
        "resolve" => "resolved",
        "start" => "started",
        _ => "ended",
    }
}

/// The plural name of the states at `state_path` (`new machine.stateModelType().pluralName`):
/// "Incident States", "Alert States", "Scheduled Maintenance States".
fn state_path_plural_name(state_path: &str) -> String {
    build_resource_catalog()
        .iter()
        .find(|resource| resource.api_path == state_path)
        .map(|resource| resource.plural_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "states".to_string())
}

/// `AcknowledgedStateUtil.isStateAcknowledged` with the project's acknowledged state as the
/// only row: a state flagged acknowledged or resolved, or one placed at or after it.
fn is_state_acknowledged(current: &Value, acknowledged: &Value) -> bool {
    let flagged = |flag: &str| current.get(flag).and_then(Value::as_bool) == Some(true);
    if flagged("isAcknowledgedState") || flagged("isResolvedState") {
        return true;
    }
    match (
        current.get("order").and_then(Value::as_f64),
        acknowledged.get("order").and_then(Value::as_f64),
    ) {
        (Some(order), Some(acknowledged_order)) => order >= acknowledged_order,
        _ => false,
    }
}

/// What a state change prints, as `registerStateChangeCommand` prints it: `-q` the record's
/// ID; JSON or YAML the result; else a sentence naming the record as it was given and the
/// state it is in (green when it moved, blue when it was there already).
fn state_change_output(
    result: &Value,
    resource: &ResourceDescriptor,
    given_id: &str,
    action: &str,
    display: DisplayOptions,
) -> (String, CliExitCode) {
    if display.quiet {
        return (id_of(result.get("_id")), CliExitCode::Success);
    }
    if display.is_structured_requested() {
        return (format_value(result, display), CliExitCode::Success);
    }
    let done = state_change_done(action);
    let state_name = result
        .get("state")
        .and_then(|state| state.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let singular = &resource.singular_name;
    let line = if result.get("changed").and_then(Value::as_bool) == Some(true) {
        crate::color::success(
            &format!("{singular} {given_id} {done}: it is in {state_name} now."),
            display.use_color,
        )
    } else {
        crate::color::info(
            &format!(
                "{singular} {given_id} is {done} already: it is in {state_name}. Nothing changed."
            ),
            display.use_color,
        )
    };
    (line, CliExitCode::Success)
}

/// `resolveRecordId` in `packages/CLI/Commands/ActionCommands.ts`: a UUID as it is; a
/// friendly ID (`INC-18`, `#18`, `18`) by the one record it finds; else Node's refusal.
/// Node runs it only for actions, whose resources all have friendly IDs: its refusal of a
/// resource without them (`"x" is not an ID.`) is never given.
async fn resolve_record_id(
    client: &ApiClient,
    resource: &ResourceDescriptor,
    columns: FriendlyIdColumns,
    id: &str,
) -> Result<String, CliError> {
    let trimmed = ou_config::js::trim(id);
    if is_valid_uuid(trimmed) {
        return Ok(trimmed.to_string());
    }
    let name = &resource.name;
    let query = friendly_id_query(columns, trimmed).ok_or_else(|| {
        CliError::new(format!(
            "\"{id}\" is not a valid ID. Pass a UUID (like 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11) or friendly ID (like {}): `oneuptime {name} list` shows them.",
            columns.example
        ))
    })?;
    let found = client
        .list(
            &resource.api_path,
            query,
            json!({ "_id": true }),
            0,
            1,
            json!({}),
        )
        .await?;
    let matched_id = rows_of(&found.body)
        .first()
        .map(|row| id_of(row.get("_id")))
        .unwrap_or_default();
    if matched_id.is_empty() {
        return Err(CliError::new(format!(
            "No {} found with ID \"{trimmed}\". Run `oneuptime {name} list` to see available records.",
            resource.singular_name
        )));
    }
    Ok(matched_id)
}

/// `rowsOf` in `ActionCommands.ts`: a list's rows, whether the answer is them or holds them
/// as `data`.
fn rows_of(answer: &Value) -> &[Value] {
    match answer {
        Value::Array(rows) => rows,
        _ => answer
            .get("data")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
    }
}

/// `idOf` in `ActionCommands.ts`: an ID as text, or the `value` or `_id` text it wraps.
fn id_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(id)) => id.clone(),
        Some(Value::Object(wrapped)) => ["value", "_id"]
            .iter()
            .find_map(|key| wrapped.get(*key).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

fn parse_write_payload(
    resource: &ResourceDescriptor,
    op: FieldFlagOperation,
    parsed: &Parsed,
) -> Result<Map<String, Value>, CliError> {
    let mut base = Map::new();
    let file_arg = parsed.text("--file").map(str::to_string);
    let data_arg = parsed.text("--data").map(str::to_string);

    // `readDataOptions`: --file wins, and --data is then not read; an empty one is none.
    // Whatever `JSON.parse` gives is spread into the fields as JavaScript spreads it.
    let given = match (
        file_arg.filter(|path| !path.is_empty()),
        data_arg.filter(|data| !data.is_empty()),
    ) {
        (Some(path), _) => read_json_file(&path)?,
        (None, Some(raw_data)) => {
            serde_json::from_str(&raw_data).map_err(|_| invalid_json_argument(&raw_data))?
        }
        (None, None) => Value::Null,
    };
    spread_into(&mut base, given);

    let parsed_dyn = parse_dynamic_field_flags_for(resource, op, parsed)?;
    for (k, v) in parsed_dyn.fields {
        base.insert(k, v);
    }
    Ok(base)
}

/// `resolvePeople` in `packages/CLI/Utils/People.ts`: the fields with every person named by
/// address named by ID instead, the companions (`userEmail`, `ownerUserEmails`) taken out;
/// and, for a team member nobody in the project has the address of, the address to invite,
/// as the create's `miscDataProps`.
async fn resolve_people(
    client: &ApiClient,
    resource: &ResourceDescriptor,
    mut data: Map<String, Value>,
) -> Result<(Map<String, Value>, Map<String, Value>), CliError> {
    let mut misc = Map::new();
    for person in person_fields(resource) {
        let Some(given) = data.remove(&person.email_column_name) else {
            continue;
        };
        if data.contains_key(person.column_name) {
            return Err(CliError::new(format!(
                "Give {} or {}, not both: each names the same {}.",
                person.flag,
                person.email_flag,
                if person.is_list { "people" } else { "person" }
            )));
        }
        let given = match given {
            Value::Array(items) => items,
            one => vec![one],
        };
        let emails: Vec<String> = given
            .iter()
            .map(|value| ou_config::js::trim(&js_to_string(value)).to_string())
            .filter(|email| !email.is_empty())
            .collect();
        if !person.is_list {
            let Some(email) = emails.first() else {
                return Err(CliError::new(format!(
                    "{} needs an email address.",
                    person.email_flag
                )));
            };
            match find_person_id_by_email(client, email).await? {
                Some(id) => {
                    data.insert(person.column_name.to_string(), Value::String(id));
                }
                None if person.invites_by_email => {
                    misc.insert(
                        "email".to_string(),
                        Value::String(normalize_person_email(email)),
                    );
                }
                None => return Err(not_in_project_error(email)),
            }
            continue;
        }
        let mut ids = Vec::new();
        for email in &emails {
            let id = find_person_id_by_email(client, email)
                .await?
                .ok_or_else(|| not_in_project_error(email))?;
            ids.push(json!({ "_id": id }));
        }
        data.insert(person.column_name.to_string(), Value::Array(ids));
    }
    Ok((data, misc))
}

/// `notInProjectError` in `People.ts`.
fn not_in_project_error(email: &str) -> CliError {
    CliError::new(format!(
        "No one in this project, or invited to it, has the email address {email}. Invite them with `oneuptime team-member create --team-id <team-id> --user-email {email}`, or, if they changed their address in OneUptime, use the new one."
    ))
}

/// `String(value)`: `null` as `null`, and everything else as `js_string` writes it.
fn js_to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Number(number) => js_number_text(number.as_f64().unwrap_or_default()),
        other => js_string(other),
    }
}

/// `JSON.parse(fs.readFileSync(path, "utf-8"))`, failing as it fails in Node: with the
/// file system's error, or the parser's.
fn read_json_file(path: &str) -> Result<Value, CliError> {
    let bytes = fs::read(path).map_err(|error| CliError::new(node_read_error(path, &error)))?;
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(&text).map_err(|error| {
        // A text V8 reads that serde does not: a string with half a surrogate pair.
        CliError::new(json_parse_error(&text).unwrap_or_else(|| error.to_string()))
    })
}

/// Errors Node's `fs.readFileSync` throws, by the kind of error the system gave: its code,
/// its words, and the call and path when Node names them.
const NODE_READ_ERRORS: &[(std::io::ErrorKind, &str)] = &[
    (
        std::io::ErrorKind::NotFound,
        "ENOENT: no such file or directory, open '{}'",
    ),
    (
        std::io::ErrorKind::PermissionDenied,
        "EACCES: permission denied, open '{}'",
    ),
    (
        std::io::ErrorKind::IsADirectory,
        "EISDIR: illegal operation on a directory, read",
    ),
    (
        std::io::ErrorKind::NotADirectory,
        "ENOTDIR: not a directory, open '{}'",
    ),
    (
        std::io::ErrorKind::InvalidFilename,
        "ENAMETOOLONG: name too long, open '{}'",
    ),
];

/// The message Node's `fs.readFileSync(path)` throws for `error`; the system's own words
/// for an error it seldom meets.
fn node_read_error(path: &str, error: &std::io::Error) -> String {
    NODE_READ_ERRORS
        .iter()
        .find(|(kind, _)| *kind == error.kind())
        .map_or_else(
            || error.to_string(),
            |(_, message)| message.replace("{}", path),
        )
}

/// `{ ...value }` into `fields`: an object's fields, an array's items under their indexes, a
/// text's characters under theirs, and nothing of a number, a boolean or `null`.
fn spread_into(fields: &mut Map<String, Value>, value: Value) {
    match value {
        Value::Object(object) => fields.extend(object),
        Value::Array(items) => fields.extend(
            items
                .into_iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item)),
        ),
        Value::String(text) => fields.extend(
            text.chars()
                .enumerate()
                .map(|(index, ch)| (index.to_string(), Value::String(ch.to_string()))),
        ),
        _ => {}
    }
}

/// `--limit` and `--skip`, as `parseCount` reads them: a whole number, as written (blanks
/// around it aside), sent as `parseInt` gives it.
fn parse_count(flag: &str, raw: &str) -> Result<Value, CliError> {
    let digits = ou_config::js::trim(raw);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CliError::new(format!(
            "{flag} takes a whole number, such as 10, and \"{raw}\" is not one."
        )));
    }
    // Past what a u64 holds, `parseInt`'s double: digits only, so it always reads as one.
    Ok(digits
        .parse::<u64>()
        .map(Value::from)
        .unwrap_or_else(|_| json!(digits.parse::<f64>().unwrap_or_default())))
}

/// `selectFor`: the fields `--fields` names, or, when it names none, the resource's default.
fn select_for(
    resource: &ResourceDescriptor,
    fields: Option<&str>,
) -> Result<(Value, bool), CliError> {
    // `if (fields)`: an empty --fields asks for every field.
    match fields.filter(|csv| !csv.is_empty()) {
        Some(csv) => Ok((build_explicit_select(resource, csv)?, true)),
        None => Ok((default_select_for(resource), false)),
    }
}

/// `--query` or `--sort`, as Node reads and sends one: JSON, when given and not empty, and
/// `{}` in place of none, or of what JavaScript holds false (`0`, `null`, `false`, `""`).
fn json_option(parsed: &Parsed, flag: &str) -> Result<Value, CliError> {
    let given = match parsed.text(flag).filter(|raw| !raw.is_empty()) {
        Some(raw) => serde_json::from_str(raw).map_err(|_| invalid_json_argument(raw))?,
        None => Value::Null,
    };
    Ok(if js_truthy(&given) { given } else { json!({}) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsym::fixtures::{MachO, APP_UUID, FRAMEWORK_UUID};
    use crate::resources::find_resource;
    use crate::telemetry::MAX_DSYM_FILES_PER_UPLOAD;
    use axum::{
        body::Bytes,
        extract::{Path, State},
        http::{HeaderMap, HeaderValue, Method, StatusCode, Uri},
        response::{IntoResponse, Response},
        routing::{delete, get, post, put},
        Json, Router,
    };
    use std::future::IntoFuture;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::net::TcpListener;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    async fn spawn_mock_oneuptime(
    ) -> Result<(String, tokio::task::JoinHandle<std::io::Result<()>>), Box<dyn std::error::Error>>
    {
        let app = Router::new()
            .route(
                "/api/version",
                get(|| async { Json(json!({ "version": "18.7.0" })) }),
            )
            .route(
                "/api/project/get-list",
                post(|| async { Json(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })) }),
            )
            .route(
                "/api/admin/health/doctor",
                get(|| async { Json(json!({ "findings": [], "unchecked": [] })) }),
            )
            .route(
                "/api/service/get-list",
                post(|| async {
                    Json(json!({ "data": [{ "_id": "11111111-1111-4111-8111-111111111111", "name": "api" }] }))
                }),
            )
            .route(
                "/api/logs/get-list",
                post(|| async {
                    Json(json!({
                        "data": [
                            { "time": "2026-12-11T12:00:02Z", "severityText": "Error", "primaryEntityId": "11111111-1111-4111-8111-111111111111", "body": "second" },
                            { "time": "2026-12-11T12:00:01Z", "severityText": "Information", "primaryEntityId": "11111111-1111-4111-8111-111111111111", "body": "first" }
                        ]
                    }))
                }),
            )
            .route(
                "/api/incident/get-list",
                post(|| async {
                    Json(json!({
                        "data": [{ "_id": "inc-uuid-1", "title": "DB outage", "currentIncidentStateId": "st-created" }],
                        "count": 1
                    }))
                }),
            )
            .route(
                "/api/incident/{id}/get-item",
                post(|Path(id): Path<String>| async move {
                    Json(json!({ "_id": id, "title": "DB outage", "currentIncidentStateId": "st-created" }))
                }),
            )
            .route(
                "/api/incident",
                post(|Json(b): Json<Value>| async move {
                    Json(json!({ "_id": "inc-new", "title": b["data"]["title"] }))
                }),
            )
            .route(
                "/api/incident/{id}/",
                put(|Path(id): Path<String>| async move { Json(json!({ "_id": id })) }),
            )
            .route(
                "/api/incident/count",
                post(|| async { Json(json!({ "count": 4 })) }),
            )
            .route(
                "/api/incident/count-by-group",
                post(|| async {
                    Json(json!({ "groups": [{ "values": { "currentIncidentStateId": "DB" }, "count": 2 }], "hasMore": true }))
                }),
            )
            .route(
                "/api/incident-state/get-list",
                post(|| async {
                    Json(json!({
                        "data": [
                            { "_id": "st-created", "name": "Investigating", "order": 1 },
                            { "_id": "st-ack", "name": "Acknowledged", "order": 2, "isAcknowledgedState": true },
                            { "_id": "st-res", "name": "Resolved", "order": 3, "isResolvedState": true }
                        ]
                    }))
                }),
            )
            .route(
                "/api/incident-state-timeline",
                post(|| async { Json(json!({ "_id": "tl-1" })) }),
            )
            .route(
                "/api/incident-public-note",
                post(|| async { Json(json!({ "_id": "note-1" })) }),
            )
            .route(
                "/api/team-member/get-list",
                post(|| async {
                    Json(json!({
                        "data": [{ "_id": "tm-1", "user": { "_id": "22222222-2222-4222-8222-222222222222", "email": "alice@acme.io" } }]
                    }))
                }),
            )
            .route(
                "/api/team-member",
                post(|Json(b): Json<Value>| async move {
                    Json(json!({ "_id": "tm-new", "misc": b.get("miscDataProps") }))
                }),
            )
            .route(
                "/api/custom-role/{id}/",
                delete(|Path(id): Path<String>| async move { Json(json!({ "_id": id })) }),
            )
            .route(
                "/telemetry/change-events/v1/ingest",
                post(|| async { Json(json!({ "ingested": 1 })) }),
            )
            .route(
                "/telemetry/dbt/v1/artifacts",
                post(|| async { Json(json!({ "projectName": "warehouse" })) }),
            )
            .route(
                "/dsyms/v1/upload",
                post(|| async {
                    let stored = json!({ "debugId": APP_UUID, "architecture": "arm64", "binaryName": "App.bin" });
                    (StatusCode::OK, Json(json!({ "dsyms": [stored] })))
                }),
            )
            .route(
                "/api/data-observability/checks/apply",
                post(|| async {
                    Json(json!({ "isDryRun": true, "created": ["a", "b"], "updated": ["c"], "removed": [], "unchanged": ["d", "e", "f"], "warnings": ["minor"], "errors": [] }))
                }),
            )
            .route(
                "/api/cloud-cost/breakdown",
                post(|| async { Json(json!({ "shares": [{ "name": "EC2", "amount": 42.5 }] })) }),
            )
            .route(
                "/api/cloud-cost/export",
                post(|| async { "Cost,Service\n42.5,EC2\n" }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(axum::serve(listener, app).into_future());
        Ok((format!("http://{addr}"), handle))
    }

    #[tokio::test]
    async fn full_cli_command_matrix_integration() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, server) = spawn_mock_oneuptime().await?;
        let dir = tempdir()?;
        let mut rt = CliRuntime {
            env: EnvSource::from_pairs([
                ("HOME", dir.path().to_str().ok_or("utf8")?),
                ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ing-secret"),
            ]),
            config: ConfigManager::from_home(dir.path()),
            stdout_is_tty: false,
            stderr_is_tty: false,
            stdout_columns: None,
            stderr_columns: None,
            stdin_is_tty: false,
            stdin_data: Some("live-api-key-123456\n".into()),
            prompter: SharedPrompter::default(),
            cli_version: "18.7.0".into(),
            retry_wait_unit: Duration::ZERO,
            live_stderr: LiveStderr::default(),
            live_stdout: LiveStdout::default(),
            follow_stop: None,
            follow_max_polls: Some(1),
            ops_runner: None,
        };

        // Version, Info, Resources, Completion
        let v = run_cli(&args(&["oneuptime", "version", "--json"]), &rt).await;
        assert_eq!(v.exit_code, CliExitCode::Success);
        assert!(v.stdout.contains("18.7.0"));

        let info = run_cli(&args(&["oneuptime", "info"]), &rt).await;
        assert_eq!(info.exit_code, CliExitCode::Success);
        assert!(info.stdout.contains("oneuptime-cli"));

        let res = run_cli(
            &args(&[
                "oneuptime",
                "resources",
                "--type",
                "database",
                "--search",
                "incident",
                "-o",
                "table",
            ]),
            &rt,
        )
        .await;
        assert_eq!(res.exit_code, CliExitCode::Success);
        assert!(res.stdout.contains("incident"));

        let comp = run_cli(&args(&["oneuptime", "completion", "bash"]), &rt).await;
        assert_eq!(comp.exit_code, CliExitCode::Success);
        assert!(comp.stdout.contains("_oneuptime_completions"));

        // Whoami before login (offline exit 0, --check exit 2)
        let w0 = run_cli(&args(&["oneuptime", "whoami", "--json"]), &rt).await;
        assert_eq!(w0.exit_code, CliExitCode::Success);
        assert!(w0.stdout.contains("\"authenticated\": false"));
        let w0c = run_cli(&args(&["oneuptime", "whoami", "--check"]), &rt).await;
        assert_eq!(w0c.exit_code, CliExitCode::AuthError);

        // Login with --api-key-stdin
        let login = run_cli(
            &args(&[
                "oneuptime",
                "login",
                "--url",
                &base_url,
                "--api-key-stdin",
                "--json",
            ]),
            &rt,
        )
        .await;
        assert_eq!(login.exit_code, CliExitCode::Success);
        assert!(login.stdout.contains("\"verified\": true"));

        // Context commands
        let clist = run_cli(&args(&["oneuptime", "context", "list", "-o", "table"]), &rt).await;
        assert!(clist.stdout.contains("default"));
        let ccur = run_cli(&args(&["oneuptime", "context", "current"]), &rt).await;
        assert!(ccur.stdout.contains("live****3456"));
        let cuse = run_cli(&args(&["oneuptime", "context", "use", "default"]), &rt).await;
        assert_eq!(cuse.exit_code, CliExitCode::Success);

        // Whoami --check & remote doctor
        let wc = run_cli(&args(&["oneuptime", "whoami", "--check"]), &rt).await;
        assert_eq!(wc.exit_code, CliExitCode::Success);
        assert!(wc.stdout.contains("OneUptime takes this API key."));

        let doc = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
        assert_eq!(doc.exit_code, CliExitCode::Success);
        assert!(doc.stdout.contains("[PASS] authentication"));
        assert!(doc.stdout.contains("[PASS] server-health"));

        // Doctor flag guards
        let doc_bad = run_cli(
            &args(&["oneuptime", "doctor", "--compose", "--kubernetes"]),
            &rt,
        )
        .await;
        assert_eq!(doc_bad.exit_code, CliExitCode::GeneralError);
        let doc_bad2 = run_cli(&args(&["oneuptime", "doctor", "--namespace", "ns"]), &rt).await;
        assert_eq!(doc_bad2.exit_code, CliExitCode::GeneralError);

        // Logs query (resolves service name, reverses oldest-first)
        let logs = run_cli(
            &args(&[
                "oneuptime",
                "logs",
                "--service",
                "api",
                "--severity",
                "err",
                "--since",
                "2h",
                "-o",
                "table",
            ]),
            &rt,
        )
        .await;
        assert_eq!(logs.exit_code, CliExitCode::Success);
        assert!(logs.stdout.find("first") < logs.stdout.find("second"));

        // Dynamic CRUD: fields, list, get, create, update, count, count-by-group, actions, delete
        let flds = run_cli(&args(&["oneuptime", "incident", "fields", "--json"]), &rt).await;
        assert!(flds.stdout.contains("\"/incident\""));

        let list = run_cli(
            &args(&["oneuptime", "incident", "list", "--limit", "5"]),
            &rt,
        )
        .await;
        assert!(list.stdout.contains("DB outage"));

        let list_all = run_cli(
            &args(&["oneuptime", "incident", "list", "--all", "-q"]),
            &rt,
        )
        .await;
        assert_eq!(list_all.stdout, "inc-uuid-1");

        let get_one = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "get",
                "inc-uuid-1",
                "--fields",
                "title",
            ]),
            &rt,
        )
        .await;
        assert!(get_one.stdout.contains("DB outage"));

        let created = run_cli(
            &args(&["oneuptime", "incident", "create", "--title", "Outage 2"]),
            &rt,
        )
        .await;
        assert!(created.stdout.contains("inc-new"));

        let updated = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "update",
                "inc-uuid-1",
                "--title",
                "Fixed",
            ]),
            &rt,
        )
        .await;
        assert!(updated.stdout.contains("inc-uuid-1"));

        let cnt = run_cli(&args(&["oneuptime", "incident", "count"]), &rt).await;
        assert_eq!(cnt.stdout, "4");

        let grp = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "count-by-group",
                "--group-by",
                "currentIncidentStateId",
                "-o",
                "table",
            ]),
            &rt,
        )
        .await;
        assert!(grp.stdout.contains("DB"));
        assert!(grp.stderr.contains("More than 1000 groups"));

        // Incident actions (acknowledge, resolve, start, end, add-note) run against the real
        // API in `tests/real_server/actions.rs`: this fake ignores the select they send.

        // TeamMember email invite fallback
        let invite = run_cli(
            &args(&[
                "oneuptime",
                "team-member",
                "create",
                "--user-email",
                "new@acme.io",
            ]),
            &rt,
        )
        .await;
        assert!(invite.stdout.contains("new@acme.io"));

        // Custom role delete with choice flags & non-TTY confirmation guard
        let del_refused = run_cli(
            &args(&[
                "oneuptime",
                "custom-role",
                "delete",
                "11111111-1111-4111-8111-111111111111",
            ]),
            &rt,
        )
        .await;
        assert_eq!(del_refused.exit_code, CliExitCode::GeneralError);
        let del_ok = run_cli(
            &args(&[
                "oneuptime",
                "custom-role",
                "delete",
                "11111111-1111-4111-8111-111111111111",
                "--force",
                "--workflows-run-as",
                "Default",
            ]),
            &rt,
        )
        .await;
        assert_eq!(del_ok.exit_code, CliExitCode::Success);

        // Deploy, dbt, dsym, data-checks, cloud-cost
        let dep = run_cli(
            &args(&[
                "oneuptime",
                "deploy",
                "--service",
                "api",
                "--service-version",
                "2.0.0",
            ]),
            &rt,
        )
        .await;
        assert_eq!(dep.stdout, "Recorded the deploy of api 2.0.0.");

        let dbt_dir = dir.path().join("target");
        fs::create_dir_all(&dbt_dir)?;
        fs::write(dbt_dir.join("manifest.json"), r#"{"nodes":{}}"#)?;
        let dbt = run_cli(
            &args(&[
                "oneuptime",
                "dbt",
                "upload",
                "--target-path",
                dbt_dir.to_str().ok_or("utf8")?,
            ]),
            &rt,
        )
        .await;
        assert_eq!(dbt.stdout, "Uploaded dbt project warehouse.");

        let dsym_file = dir.path().join("App.bin");
        fs::write(&dsym_file, MachO::app().build())?;
        let dsym = run_cli(
            &args(&[
                "oneuptime",
                "dsym",
                "upload",
                dsym_file.to_str().ok_or("utf8")?,
                "--app",
                "iOS",
            ]),
            &rt,
        )
        .await;
        assert_eq!(
            dsym.stdout,
            format!("Uploaded 1 dSYM: App.bin (arm64, {APP_UUID}).")
        );

        let checks_file = dir.path().join("checks.yaml");
        fs::write(&checks_file, "checks: []\n")?;
        let dc = run_cli(
            &args(&[
                "oneuptime",
                "data-checks",
                "apply",
                checks_file.to_str().ok_or("utf8")?,
                "--dry-run",
            ]),
            &rt,
        )
        .await;
        // `describeApplyResult`: the counts of each list, then each warning on its own line.
        assert_eq!(
            dc.stdout,
            "Would apply: 2 to create, 1 to update, 0 to remove, 3 unchanged.\nminor"
        );

        let ccb = run_cli(
            &args(&["oneuptime", "cloud-cost", "breakdown", "--json"]),
            &rt,
        )
        .await;
        assert!(ccb.stdout.contains("EC2"));

        let csv_out = dir.path().join("costs.csv");
        let cce = run_cli(
            &args(&[
                "oneuptime",
                "cloud-cost",
                "export",
                "--file",
                csv_out.to_str().ok_or("utf8")?,
            ]),
            &rt,
        )
        .await;
        assert_eq!(
            cce.stdout,
            format!("Wrote the FOCUS 1.2 file to {}.", csv_out.display())
        );
        assert!(fs::read_to_string(&csv_out)?.contains("42.5,EC2"));

        // Context delete + TTY delete cancel path
        rt.stdout_is_tty = true;
        rt.stdin_is_tty = true;
        rt.prompter = SharedPrompter(crate::prompt::ScriptedPrompter::new(&["n"]));
        let cancel = run_cli(
            &args(&[
                "oneuptime",
                "custom-role",
                "delete",
                "11111111-1111-4111-8111-111111111111",
            ]),
            &rt,
        )
        .await;
        assert_eq!(cancel.stdout, "Deletion cancelled.");

        let cdel = run_cli(&args(&["oneuptime", "context", "delete", "default"]), &rt).await;
        assert_eq!(cdel.exit_code, CliExitCode::Success);

        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn edge_cases_error_branches_and_alternate_formats(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, server) = spawn_mock_oneuptime().await?;
        let dir = tempdir()?;
        let rt = CliRuntime {
            env: EnvSource::from_pairs([
                ("HOME", dir.path().to_str().ok_or("utf8")?),
                ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ing-secret"),
            ]),
            config: ConfigManager::from_home(dir.path()),
            stdout_is_tty: true,
            stderr_is_tty: false,
            stdout_columns: None,
            stderr_columns: None,
            stdin_is_tty: false,
            stdin_data: Some("y\n".into()),
            prompter: SharedPrompter::default(),
            cli_version: "18.6.0".into(), // intentional mismatch vs 18.7.0 server
            retry_wait_unit: Duration::ZERO,
            live_stderr: LiveStderr::default(),
            live_stdout: LiveStdout::default(),
            follow_stop: None,
            follow_max_polls: Some(1),
            ops_runner: None,
        };

        // Help & version display + invalid output format + clap parse error
        let help = run_cli(&args(&["oneuptime", "--help"]), &rt).await;
        assert_eq!(help.exit_code, CliExitCode::Success);
        let ver_plain = run_cli(&args(&["oneuptime", "version"]), &rt).await;
        assert_eq!(ver_plain.stdout, "18.6.0");
        let bad_fmt = run_cli(&args(&["oneuptime", "-o", "xml", "version"]), &rt).await;
        assert_eq!(bad_fmt.exit_code, CliExitCode::GeneralError);
        // Empty contexts in plain, quiet, json, yaml
        assert_eq!(
            run_cli(&args(&["oneuptime", "context", "list", "-o", "table"]), &rt)
                .await
                .stdout,
            "No contexts configured. Run `oneuptime login` to create one."
        );
        assert_eq!(
            run_cli(&args(&["oneuptime", "context", "current"]), &rt)
                .await
                .stdout,
            "No current context set. Run `oneuptime login` to create one."
        );
        assert_eq!(
            run_cli(&args(&["oneuptime", "context", "current", "--json"]), &rt)
                .await
                .stdout,
            "null"
        );
        assert_eq!(
            run_cli(&args(&["oneuptime", "context", "current", "-q"]), &rt)
                .await
                .stdout,
            "No current context set. Run `oneuptime login` to create one."
        );

        // Whoami unauthenticated plain
        assert!(run_cli(&args(&["oneuptime", "whoami"]), &rt)
            .await
            .stdout
            .contains("Not logged in"));

        // Login with positional argv key on TTY warns on stderr, skip-verify works
        let mut tty_rt = rt.clone();
        tty_rt.stderr_is_tty = true;
        let login_tty = run_cli(
            &args(&[
                "oneuptime",
                "login",
                "pos-key-123456",
                &base_url,
                "--skip-verify",
            ]),
            &tty_rt,
        )
        .await;
        assert_eq!(login_tty.exit_code, CliExitCode::Success);
        assert!(login_tty
            .stderr
            .starts_with("Passing an API key as a command argument"));

        // Login missing key error + empty stdin error
        let mut no_stdin_rt = rt.clone();
        no_stdin_rt.stdin_data = None;
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "login", "--api-key-stdin", "--url", &base_url]),
                &no_stdin_rt
            )
            .await
            .exit_code,
            CliExitCode::AuthError
        );
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "login", "--url", &base_url]),
                &no_stdin_rt
            )
            .await
            .exit_code,
            CliExitCode::AuthError
        );

        // Context list quiet + json, context use json, context current json, context delete json
        assert_eq!(
            run_cli(&args(&["oneuptime", "context", "list", "-q"]), &rt)
                .await
                .stdout,
            "default"
        );
        assert!(
            run_cli(&args(&["oneuptime", "context", "list", "--json"]), &rt)
                .await
                .stdout
                .contains("\"isCurrent\": true")
        );
        assert!(run_cli(
            &args(&["oneuptime", "context", "use", "default", "--json"]),
            &rt
        )
        .await
        .stdout
        .contains("\"isCurrent\": true"));
        assert!(
            run_cli(&args(&["oneuptime", "context", "current", "--json"]), &rt)
                .await
                .stdout
                .contains("pos-****3456")
        );

        // Whoami offline + --check with version mismatch warning
        let w_off = run_cli(&args(&["oneuptime", "whoami"]), &rt).await;
        assert!(w_off.stdout.contains("Context: default"));
        let w_chk = run_cli(&args(&["oneuptime", "whoami", "--check"]), &rt).await;
        assert!(w_chk.stderr.contains("differs from server"));
        assert!(w_chk.stdout.contains("Project: Acme"));
        assert!(w_chk.stdout.contains("Server: 18.7.0"));

        // Doctor with version mismatch, --compose invalid/missing/valid, --kubernetes, missing creds
        let doc_json = run_cli(&args(&["oneuptime", "doctor", "--json"]), &rt).await;
        assert!(doc_json.stdout.contains("\"version\""));
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "doctor", "--compose", "--namespace", "ns"]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::AuthError
        );
        // A folder with no OneUptime in it: nothing could be checked, exit 2
        let missing_cfg = run_cli(
            &args(&[
                "oneuptime",
                "doctor",
                "--compose",
                dir.path().to_str().ok_or("utf8")?,
            ]),
            &rt,
        )
        .await;
        assert_eq!(missing_cfg.exit_code, CliExitCode::AuthError);
        assert!(missing_cfg
            .stdout
            .contains("holds no OneUptime installed with Docker Compose"));
        assert!(missing_cfg
            .stdout
            .ends_with("\n\nNothing could be checked."));
        // ... and with --json, the DoctorReport v1 of that finding
        let missing_cfg_json = run_cli(
            &args(&[
                "oneuptime",
                "doctor",
                "--compose",
                dir.path().to_str().ok_or("utf8")?,
                "--json",
            ]),
            &rt,
        )
        .await;
        assert_eq!(missing_cfg_json.exit_code, CliExitCode::AuthError);
        let compose_rep: Value = serde_json::from_str(&missing_cfg_json.stdout)?;
        assert_eq!(compose_rep["tool"], "oneuptime-doctor");
        assert_eq!(compose_rep["target"]["kind"], "docker-compose");
        assert_eq!(compose_rep["findings"][0]["id"], "compose-folder-missing");
        assert_eq!(compose_rep["exitCode"], 2);
        // Kubernetes doctor rejects compose-only --fix with AuthError (exit 2)
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "doctor", "--kubernetes", "--fix"]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::AuthError
        );

        // Resources filters & errors
        assert_eq!(
            run_cli(&args(&["oneuptime", "resources", "--type", "invalid"]), &rt)
                .await
                .exit_code,
            CliExitCode::GeneralError
        );
        assert!(run_cli(
            &args(&["oneuptime", "resources", "--type", "analytics", "--json"]),
            &rt
        )
        .await
        .stdout
        .contains("\"analytics\""));
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "resources",
                    "--search",
                    "zzz-nonexistent-xyz",
                    "-o",
                    "table"
                ]),
                &rt
            )
            .await
            .stdout,
            "No resources found."
        );
        assert!(!run_cli(&args(&["oneuptime", "resources", "-q"]), &rt)
            .await
            .stdout
            .is_empty());

        // Completion JSON
        assert!(
            run_cli(&args(&["oneuptime", "completion", "zsh", "--json"]), &rt)
                .await
                .stdout
                .contains("#compdef oneuptime")
        );

        // Logs --follow JSON (NDJSON) + UUID service + unknown service 404
        let logs_f = run_cli(
            &args(&[
                "oneuptime",
                "logs",
                "--service",
                "11111111-1111-4111-8111-111111111111",
                "--search",
                "first",
                "--follow",
                "--json",
            ]),
            &rt,
        )
        .await;
        assert_eq!(logs_f.exit_code, CliExitCode::Success);
        assert_eq!(logs_f.stdout.lines().count(), 2);
        let logs_404 = run_cli(
            &args(&["oneuptime", "logs", "--service", "missing-svc"]),
            &rt,
        )
        .await;
        assert_eq!(logs_404.exit_code, CliExitCode::NotFound);

        // Deploy non-deployment change + JSON mode
        let dep_chg = run_cli(
            &args(&[
                "oneuptime",
                "deploy",
                "--type",
                "config",
                "--title",
                "Flip flag",
                "--service",
                "api",
                "--attribute",
                "k=v",
            ]),
            &rt,
        )
        .await;
        assert_eq!(
            dep_chg.stdout,
            "Recorded the config change \"Flip flag\" of api."
        );
        let dep_json = run_cli(&args(&["oneuptime", "deploy", "--json"]), &rt).await;
        assert!(dep_json.stdout.contains("\"ingested\": 1"));

        // dbt missing files & explicit --manifest + --run-results + --json
        let empty_dir = tempdir()?;
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "dbt",
                    "upload",
                    "--target-path",
                    empty_dir.path().to_str().ok_or("utf8")?
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::GeneralError
        );
        let m_path = dir.path().join("m.json");
        let r_path = dir.path().join("r.json");
        fs::write(&m_path, r#"{"nodes":{}}"#)?;
        fs::write(&r_path, r#"{"results":[]}"#)?;
        let dbt_json = run_cli(
            &args(&[
                "oneuptime",
                "dbt",
                "upload",
                "--manifest",
                m_path.to_str().ok_or("utf8")?,
                "--run-results",
                r_path.to_str().ok_or("utf8")?,
                "--project",
                "bi",
                "--json",
            ]),
            &rt,
        )
        .await;
        assert!(dbt_json.stdout.contains("warehouse"));

        // dsym JSON output
        let bin_file = dir.path().join("App2.bin");
        fs::write(&bin_file, MachO::app().build())?;
        let dsym_j = run_cli(
            &args(&[
                "oneuptime",
                "dsym",
                "upload",
                bin_file.to_str().ok_or("utf8")?,
                "--json",
            ]),
            &rt,
        )
        .await;
        assert!(dsym_j.stdout.contains("dsyms"));

        // data-checks --json
        let checks_file = dir.path().join("c.yaml");
        fs::write(&checks_file, "checks: []\n")?;
        assert!(run_cli(
            &args(&[
                "oneuptime",
                "data-checks",
                "apply",
                checks_file.to_str().ok_or("utf8")?,
                "--prune",
                "--json"
            ]),
            &rt
        )
        .await
        .stdout
        .contains("\"created\": [\n    \"a\","));

        // cloud-cost validation, table, csv, stdout export, json export
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "cloud-cost",
                    "breakdown",
                    "--start-date",
                    "2026-01-01"
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::GeneralError
        );
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "cloud-cost",
                    "export",
                    "--end-date",
                    "2026-01-02"
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::GeneralError
        );
        assert!(run_cli(
            &args(&["oneuptime", "cloud-cost", "breakdown", "-o", "table"]),
            &rt
        )
        .await
        .stdout
        .contains("EC2"));
        assert!(run_cli(&args(&["oneuptime", "cloud-cost", "export"]), &rt)
            .await
            .stdout
            .contains("Cost,Service"));
        let csv2 = dir.path().join("costs2.csv");
        assert!(run_cli(
            &args(&[
                "oneuptime",
                "cloud-cost",
                "export",
                "--file",
                csv2.to_str().ok_or("utf8")?,
                "--json"
            ]),
            &rt
        )
        .await
        .stdout
        .contains("\"focusVersion\": \"1.2\""));

        // Dynamic resource edge cases: bare resource summary, unknown resource, unknown subcmd,
        // fields table, list --query/--sort/--skip/conflict, create --data/--file, update -q,
        // count --query, count-by-group errors & json, trailing global flags, TTY confirm y delete,
        // alert add-note --public refusal
        // A resource alone: its help, on standard error, exit 1, as commander shows it.
        let bare = run_cli(&args(&["oneuptime", "incident"]), &rt).await;
        assert_eq!(bare.exit_code, CliExitCode::GeneralError);
        assert!(bare
            .stderr
            .starts_with("Usage: oneuptime incident [options] [command]\n"));
        assert_eq!(
            run_cli(&args(&["oneuptime", "not-a-resource", "list"]), &rt)
                .await
                .exit_code,
            CliExitCode::GeneralError
        );
        assert_eq!(
            run_cli(&args(&["oneuptime", "incident", "bogus"]), &rt)
                .await
                .exit_code,
            CliExitCode::GeneralError
        );
        assert!(run_cli(
            &args(&["oneuptime", "incident", "fields", "-o", "table"]),
            &rt
        )
        .await
        .stdout
        .contains("Field"));
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "incident", "list", "--all", "--limit", "5"]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::GeneralError
        );
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "incident", "list", "--limit", "-1"]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::GeneralError
        );
        let list_qs = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "list",
                "--query",
                "{}",
                "--sort",
                "{}",
                "--skip",
                "0",
                "--fields",
                "title",
                "--url",
                &base_url,
                "--api-key=pos-key-123456",
                "--context=default",
                "--no-color",
                "-ojson",
            ]),
            &rt,
        )
        .await;
        assert_eq!(list_qs.exit_code, CliExitCode::Success);

        let payload_file = dir.path().join("inc.json");
        fs::write(&payload_file, r#"{"title":"FromFile"}"#)?;
        let c_df = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "create",
                "--data",
                r#"{"title":"FromData"}"#,
                "--file",
                payload_file.to_str().ok_or("utf8")?,
            ]),
            &rt,
        )
        .await;
        assert!(c_df.stdout.contains("FromFile"));
        assert_eq!(
            run_cli(&args(&["oneuptime", "incident", "create"]), &rt)
                .await
                .exit_code,
            CliExitCode::GeneralError
        );
        let upd_q = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "update",
                "inc-uuid-1",
                "--title",
                "X",
                "-q",
            ]),
            &rt,
        )
        .await;
        assert_eq!(upd_q.stdout, "inc-uuid-1");
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "incident", "count", "--query", "{}"]),
                &rt
            )
            .await
            .stdout,
            "4"
        );
        assert_eq!(
            run_cli(&args(&["oneuptime", "incident", "count-by-group"]), &rt)
                .await
                .exit_code,
            CliExitCode::GeneralError
        );
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "incident",
                    "count-by-group",
                    "--group-by",
                    "a,a"
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::GeneralError
        );
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "incident",
                    "count-by-group",
                    "--group-by",
                    "a,b,c,d"
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::GeneralError
        );
        assert!(run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "count-by-group",
                "--group-by",
                "currentIncidentStateId",
                "--json"
            ]),
            &rt
        )
        .await
        .stdout
        .contains("\"hasMore\": true"));

        // TTY confirmed delete with "y"
        let mut tty = rt.clone();
        tty.stdin_is_tty = true;
        let asker = crate::prompt::ScriptedPrompter::new(&["y"]);
        tty.prompter = SharedPrompter(asker.clone());
        let del_tty = run_cli(
            &args(&[
                "oneuptime",
                "custom-role",
                "delete",
                "11111111-1111-4111-8111-111111111111",
                "--json",
            ]),
            &tty,
        )
        .await;
        assert!(del_tty.stdout.contains("\"deleted\": true"));
        assert_eq!(
            asker.asked(),
            ["Delete Custom Role 11111111-1111-4111-8111-111111111111? This cannot be undone. [y/N] "]
        );

        // Alert add-note rejects --public
        let alert_pub = run_cli(
            &args(&[
                "oneuptime",
                "alert",
                "add-note",
                "11111111-1111-4111-8111-111111111111",
                "--note",
                "hi",
                "--public",
            ]),
            &rt,
        )
        .await;
        assert_eq!(alert_pub.exit_code, CliExitCode::GeneralError);

        // Context delete --json + doctor without credentials -> exit 2
        let del_ctx = run_cli(
            &args(&["oneuptime", "context", "delete", "default", "--json"]),
            &rt,
        )
        .await;
        assert!(del_ctx.stdout.contains("\"deleted\": true"));
        let doc_no_creds = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
        assert_eq!(doc_no_creds.exit_code, CliExitCode::AuthError);

        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn failure_paths_retries_idempotency_and_hints() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let dsym_attempts = Arc::new(AtomicUsize::new(0));
        let dsym_attempts_cl = Arc::clone(&dsym_attempts);

        let app = Router::new()
            .route(
                "/api/version",
                get(|| async {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": "down" })),
                    )
                }),
            )
            .route(
                "/api/project/get-list",
                post(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "Invalid API key" })),
                    )
                }),
            )
            .route(
                "/api/admin/health/doctor",
                get(|| async {
                    Json(json!({
                        "findings": [{
                            "id": "disk-low",
                            "level": "fix",
                            "title": "Disk",
                            "sentence": "The data disk is almost full."
                        }],
                        "unchecked": []
                    }))
                }),
            )
            .route(
                "/api/logs/get-list",
                post(|| async { Json(json!({ "data": [] })) }),
            )
            .route(
                "/api/incident/{id}/get-item",
                post(|Path(id): Path<String>| async move {
                    Json(json!({ "_id": id, "currentIncidentStateId": "st-ack" }))
                }),
            )
            .route(
                "/api/incident-state/get-list",
                post(|| async {
                    Json(json!({
                        "data": [
                            { "_id": "st-ack", "name": "Acknowledged", "order": 2, "isAcknowledgedState": true },
                            { "_id": "st-res", "name": "Resolved", "order": 3, "isResolvedState": true }
                        ]
                    }))
                }),
            )
            .route(
                "/api/incident-state-timeline",
                post(|| async { Json(json!({ "_id": "tl-2" })) }),
            )
            .route(
                "/api/team-member/get-list",
                post(|| async {
                    Json(json!({
                        "data": [{ "_id": "tm-1", "user": { "_id": "22222222-2222-4222-8222-222222222222", "email": "alice@acme.io" } }]
                    }))
                }),
            )
            .route(
                "/api/team-member/{id}/",
                put(|Path(id): Path<String>| async move { Json(json!({ "_id": id })) }),
            )
            .route(
                "/api/custom-role/{id}/",
                delete(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "Must provide miscDataProps.workflowsRunAs" })),
                    )
                }),
            )
            .route(
                "/telemetry/change-events/v1/ingest",
                post(|| async { Json(json!({ "ingested": 0 })) }),
            )
            .route(
                "/dsyms/v1/upload",
                post(move || {
                    let c = Arc::clone(&dsym_attempts_cl);
                    async move {
                        let n = c.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                Json(json!({ "error": "rate limited" })),
                            )
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({ "dsyms": [{ "binaryName": "App" }] })),
                            )
                        }
                    }
                }),
            )
            .route(
                "/api/data-observability/checks/apply",
                post(|| async { Json(json!({ "errors": ["invalid table"], "warnings": [] })) }),
            )
            .route(
                "/api/cloud-cost/breakdown",
                post(|| async { "Service,Cost\nRDS,12\n" }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(axum::serve(listener, app).into_future());

        let base = format!("http://{addr}");
        let dir = tempdir()?;
        let (live_stderr, live_lines) = LiveStderr::kept();
        let rt = CliRuntime {
            env: EnvSource::from_pairs([
                ("HOME", dir.path().to_str().ok_or("utf8")?),
                ("ONEUPTIME_URL", &base),
                ("ONEUPTIME_API_KEY", "test-key-123456"),
                ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ing-key"),
            ]),
            config: ConfigManager::from_home(dir.path()),
            stdout_is_tty: false,
            stderr_is_tty: false,
            stdout_columns: None,
            stderr_columns: None,
            stdin_is_tty: false,
            stdin_data: None,
            prompter: SharedPrompter::default(),
            cli_version: "18.7.0".into(),
            retry_wait_unit: Duration::ZERO,
            live_stderr,
            live_stdout: LiveStdout::default(),
            follow_stop: None,
            follow_max_polls: None,
            ops_runner: None,
        };

        // Doctor shows reachability fail + authentication fail + server-health fail
        let doc = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
        assert_eq!(doc.exit_code, CliExitCode::GeneralError);
        assert!(doc.stdout.contains("[FAIL] reachability"));
        assert!(doc.stdout.contains("[FAIL] authentication"));
        assert!(doc.stdout.contains("[FAIL] server-health"));

        // Empty logs plain text
        let logs = run_cli(&args(&["oneuptime", "logs", "-o", "table"]), &rt).await;
        assert_eq!(logs.stdout, "No logs found matching the filter.");

        let uid = "11111111-1111-4111-8111-111111111111";

        // An update names a team member's person by address in --data (Node has no
        // --user-email on an update, where userId cannot change): found, given twice, and
        // not found, which on an update invites nobody and so changes nothing.
        for (data, exit_code) in [
            (r#"{"userEmail":"alice@acme.io"}"#, CliExitCode::Success),
            (
                r#"{"userId":"22222222-2222-4222-8222-222222222222","userEmail":"alice@acme.io"}"#,
                CliExitCode::GeneralError,
            ),
            (r#"{"userEmail":"nobody@acme.io"}"#, CliExitCode::Success),
        ] {
            let out = run_cli(
                &args(&["oneuptime", "team-member", "update", uid, "--data", data]),
                &rt,
            )
            .await;
            assert_eq!(out.exit_code, exit_code, "{data}: {}", out.stderr);
        }

        // custom-role delete refusal emits workflows-run-as hint
        let del_hint = run_cli(
            &args(&["oneuptime", "custom-role", "delete", uid, "--force"]),
            &rt,
        )
        .await;
        assert_eq!(del_hint.exit_code, CliExitCode::GeneralError);
        assert!(del_hint.stderr.contains("--workflows-run-as Default"));

        // Deploy ingested=0 error
        assert_eq!(
            run_cli(&args(&["oneuptime", "deploy"]), &rt)
                .await
                .exit_code,
            CliExitCode::GeneralError
        );

        // dSYM 429 retry succeeds on attempt 2
        let bin = dir.path().join("Retry.bin");
        fs::write(&bin, MachO::app().build())?;
        let dsym = run_cli(
            &args(&["oneuptime", "dsym", "upload", bin.to_str().ok_or("utf8")?]),
            &rt,
        )
        .await;
        assert_eq!(dsym.exit_code, CliExitCode::Success);
        assert_eq!(
            kept_lines(&live_lines),
            ["OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of 5."]
        );
        assert_eq!(dsym_attempts.load(Ordering::SeqCst), 2);

        // data-checks errors list fails with "Nothing was applied:"
        let cf = dir.path().join("bad.yaml");
        fs::write(&cf, "bad: true\n")?;
        let dc = run_cli(
            &args(&[
                "oneuptime",
                "data-checks",
                "apply",
                cf.to_str().ok_or("utf8")?,
            ]),
            &rt,
        )
        .await;
        assert_eq!(dc.exit_code, CliExitCode::GeneralError);
        assert!(dc.stderr.contains("Nothing was applied:"));

        // cloud-cost breakdown --csv
        let csv = run_cli(
            &args(&["oneuptime", "cloud-cost", "breakdown", "--csv"]),
            &rt,
        )
        .await;
        assert_eq!(csv.stdout, "Service,Cost\nRDS,12\n");

        // Trailing global flag variants (-o, --api-key, --context)
        let trailing = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "fields",
                "-o",
                "yaml",
                "--api-key",
                "k",
                "--context",
                "default",
            ]),
            &rt,
        )
        .await;
        assert_eq!(trailing.exit_code, CliExitCode::Success);

        server.abort();
        Ok(())
    }

    // ---------------------------------------------------------------------------------
    // Recording fake OneUptime server for focused tests: canned replies per
    // `METHOD /path` and a log of every request it received.
    // ---------------------------------------------------------------------------------

    /// Base URL nothing listens on, for commands that must fail before any request.
    const UNREACHABLE_URL: &str = "http://127.0.0.1:9";

    /// One canned reply of the fake server.
    #[derive(Debug, Clone)]
    struct Reply {
        status: StatusCode,
        body: String,
        header: Option<(&'static str, &'static str)>,
    }

    impl Reply {
        fn ok(body: Value) -> Self {
            Self::status(StatusCode::OK, body)
        }

        fn status(status: StatusCode, body: Value) -> Self {
            Self {
                status,
                body: body.to_string(),
                header: None,
            }
        }

        fn text(body: &str) -> Self {
            Self {
                status: StatusCode::OK,
                body: body.to_string(),
                header: None,
            }
        }

        fn with_header(self, name: &'static str, value: &'static str) -> Self {
            Self {
                header: Some((name, value)),
                ..self
            }
        }
    }

    impl IntoResponse for Reply {
        fn into_response(self) -> Response {
            let mut response = (self.status, self.body).into_response();
            if let Some((name, value)) = self.header {
                response
                    .headers_mut()
                    .insert(name, HeaderValue::from_static(value));
            }
            response
        }
    }

    /// A request the fake received.
    #[derive(Debug)]
    struct Seen {
        method: Method,
        path: String,
        body: Value,
        token: Option<String>,
        at: std::time::Instant,
    }

    /// Routes are matched on method and path; the nth call to a route gets its nth reply,
    /// and every later call its last one. Unrouted requests get a 404.
    #[derive(Debug)]
    struct Fake {
        routes: Vec<(Method, String, Vec<Reply>)>,
        seen: tokio::sync::Mutex<Vec<Seen>>,
    }

    impl Fake {
        /// JSON bodies of the requests received on `method path`, in arrival order.
        async fn bodies(&self, method: Method, path: &str) -> Vec<Value> {
            self.seen
                .lock()
                .await
                .iter()
                .filter(|s| s.method == method && s.path == path)
                .map(|s| s.body.clone())
                .collect()
        }

        /// When the requests on `method path` arrived, in arrival order.
        async fn arrivals(&self, method: Method, path: &str) -> Vec<std::time::Instant> {
            self.seen
                .lock()
                .await
                .iter()
                .filter(|s| s.method == method && s.path == path)
                .map(|s| s.at)
                .collect()
        }

        /// `x-oneuptime-token` header of every request received, in arrival order.
        async fn tokens(&self) -> Vec<Option<String>> {
            self.seen
                .lock()
                .await
                .iter()
                .map(|s| s.token.clone())
                .collect()
        }
    }

    async fn fake_handler(
        State(fake): State<Arc<Fake>>,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Reply {
        let path = uri.path().to_string();
        let mut seen = fake.seen.lock().await;
        let nth = seen
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .count();
        seen.push(Seen {
            method: method.clone(),
            path: path.clone(),
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            token: headers
                .get("x-oneuptime-token")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
            at: std::time::Instant::now(),
        });
        fake.routes
            .iter()
            .find(|(m, p, _)| *m == method && *p == path)
            .and_then(|(_, _, replies)| replies.get(nth).or(replies.last()))
            .cloned()
            .unwrap_or_else(|| {
                Reply::status(
                    StatusCode::NOT_FOUND,
                    json!({ "error": format!("No fake route for {method} {path}.") }),
                )
            })
    }

    /// Starts the fake on an ephemeral local port; returns its base URL and request log.
    async fn spawn_fake(
        routes: Vec<(Method, &str, Vec<Reply>)>,
    ) -> Result<(String, Arc<Fake>), Box<dyn std::error::Error>> {
        let fake = Arc::new(Fake {
            routes: routes
                .into_iter()
                .map(|(method, path, replies)| (method, path.to_string(), replies))
                .collect(),
            seen: tokio::sync::Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .fallback(fake_handler)
            .with_state(Arc::clone(&fake));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok((base_url, fake))
    }

    /// A non-interactive runtime whose environment points the CLI at `base_url` with
    /// API key `test-key-123456` and ingestion key `ingest-key-1`; retry waits take no time.
    fn env_runtime(
        home: &std::path::Path,
        base_url: &str,
    ) -> Result<CliRuntime, Box<dyn std::error::Error>> {
        Ok(CliRuntime {
            env: EnvSource::from_pairs([
                ("HOME", home.to_str().ok_or("temp dir path is not UTF-8")?),
                ("ONEUPTIME_URL", base_url),
                ("ONEUPTIME_API_KEY", "test-key-123456"),
                ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ingest-key-1"),
            ]),
            config: ConfigManager::from_home(home),
            stdout_is_tty: false,
            stderr_is_tty: false,
            stdout_columns: None,
            stderr_columns: None,
            stdin_is_tty: false,
            stdin_data: None,
            prompter: SharedPrompter::default(),
            cli_version: "18.7.0".to_string(),
            retry_wait_unit: Duration::ZERO,
            live_stderr: LiveStderr::default(),
            live_stdout: LiveStdout::default(),
            follow_stop: None,
            follow_max_polls: None,
            ops_runner: None,
        })
    }

    /// Runs `oneuptime <tokens>` and asserts it failed with `exit_code`, printing nothing
    /// on stdout and exactly `stderr`.
    async fn assert_fails(rt: &CliRuntime, tokens: &[&str], exit_code: CliExitCode, stderr: &str) {
        let mut argv = vec!["oneuptime"];
        argv.extend_from_slice(tokens);
        let out = run_cli(&args(&argv), rt).await;
        assert_eq!(
            (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
            (exit_code, "", stderr),
            "oneuptime {}",
            tokens.join(" ")
        );
    }

    #[test]
    fn from_process_reads_config_under_home_and_reports_the_package_version(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let home = dir.path().to_str().ok_or("temp dir path is not UTF-8")?;
        let rt = CliRuntime::from_process(EnvSource::from_pairs([("HOME", home)]), true);
        assert_eq!(
            rt.config.path(),
            dir.path().join(".oneuptime").join("config.json")
        );
        assert!(rt.stdout_is_tty);
        assert_eq!(rt.stdin_data, None);
        assert_eq!(rt.cli_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(rt.retry_wait_unit, Duration::from_secs(1));
        Ok(())
    }

    #[tokio::test]
    async fn malformed_resource_arguments_fail_before_any_request(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        // What Node printed for each (`fixtures/node_commander_errors.json` holds the rest).
        let cases: &[(&[&str], &str)] = &[
            (
                &[
                    "user-override",
                    "create",
                    "--data",
                    "{\"overrideUserId\":\"u0\"}",
                    "--override-user-email",
                    "ada@example.com",
                ],
                "Error: Give --override-user-id or --override-user-email, not both: each names the same person.",
            ),
            (
                &["incident", "update", "i1"],
                "Error: Give the fields to change: with their flags (`oneuptime incident update --help` lists them), or as JSON with --data or --file.",
            ),
        ];
        for (tokens, stderr) in cases {
            assert_fails(&rt, tokens, CliExitCode::GeneralError, stderr).await;
        }
        Ok(())
    }

    /// `fixtures/node_commander_errors.json`: command lines the Node CLI refuses before it
    /// sends anything, each with the exit code and standard error it gave: commander's
    /// refusals, and its commands' own of what they were given. Made by running the Node
    /// CLI's `buildProgram()` over each, with `exitOverride`, `NO_COLOR=1`, and an API key and
    /// instance URL in the environment.
    const NODE_COMMANDER_ERRORS_JSON: &str = include_str!("../fixtures/node_commander_errors.json");

    #[tokio::test]
    async fn command_lines_are_refused_in_the_words_node_refuses_them_with(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let refusals: Vec<Value> = serde_json::from_str(NODE_COMMANDER_ERRORS_JSON)?;
        assert_eq!(refusals.len(), 83);
        for refusal in &refusals {
            let words: Vec<String> = serde_json::from_value(refusal["args"].clone())?;
            let mut argv = vec!["oneuptime".to_string()];
            argv.extend(words.iter().cloned());
            let out = run_cli(&argv, &rt).await;
            assert_eq!(
                (
                    Some(out.exit_code as u64),
                    out.stdout.as_str(),
                    Some(out.stderr.as_str())
                ),
                (refusal["exitCode"].as_u64(), "", refusal["stderr"].as_str()),
                "oneuptime {}",
                words.join(" ")
            );
        }
        Ok(())
    }

    /// What commander lets by, Node's commands take as they find it: operands past a
    /// command's arguments; every word after a `--`, as an operand; an option's last value.
    #[tokio::test]
    async fn command_lines_commander_lets_by_run_as_node_runs_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                "/api/incident/get-list",
                vec![Reply::ok(json!({ "data": [] }))],
            ),
            (
                Method::POST,
                "/api/incident/i1/get-item",
                vec![Reply::ok(json!({ "_id": "i1" }))],
            ),
            (
                Method::POST,
                "/api/cloud-cost/get-list",
                vec![Reply::ok(json!({ "data": [] }))],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        for argv in [
            vec!["incident", "get", "i1", "i2"],
            vec!["incident", "list", "--", "--limit", "5"],
            vec!["--", "incident", "list", "--limit", "5"],
            vec!["incident", "list", "--limit", "99999999999999999999"],
            vec!["incident", "list", "--limit", " 7 ", "--skip=2"],
            vec!["incident", "list", "--limit", "5", "--limit", "7"],
            vec!["incident", "list", "--query", "0", "--sort", "null"],
            vec!["incident", "list", "--query", "", "--fields", ""],
            // Node's cloud-cost is a resource, with `breakdown` and `export` besides.
            vec!["cloud-cost", "list"],
            // An option of the root program's, wherever it stands before a `--`.
            vec!["incident", "list", "--skip", "1", "-q"],
        ] {
            let mut words = vec!["oneuptime"];
            words.extend(argv.iter().copied());
            let out = run_cli(&args(&words), &rt).await;
            assert_eq!(
                (out.exit_code, out.stderr.as_str()),
                (CliExitCode::Success, ""),
                "{argv:?}"
            );
        }
        assert_eq!(
            fake.bodies(Method::POST, "/api/incident/i1/get-item")
                .await
                .len(),
            1
        );
        assert_eq!(
            fake.bodies(Method::POST, "/api/cloud-cost/get-list")
                .await
                .len(),
            1
        );
        let pages: Vec<Value> = fake
            .bodies(Method::POST, "/api/incident/get-list")
            .await
            .iter()
            .map(|body| json!([body["query"], body["sort"], body["skip"], body["limit"]]))
            .collect();
        assert_eq!(
            pages,
            vec![
                json!([{}, {}, 0, 10]),
                json!([{}, {}, 0, 10]),
                json!([{}, {}, 0, 1e20]),
                json!([{}, {}, 2, 7]),
                json!([{}, {}, 0, 7]),
                json!([{}, {}, 0, 10]),
                json!([{}, {}, 0, 10]),
                json!([{}, {}, 1, 10]),
            ]
        );
        Ok(())
    }

    /// Help asked for is printed on standard output, exit 0, before anything is refused; a
    /// command left without the subcommand it needs prints its help on standard error, exit 1.
    #[tokio::test]
    async fn help_is_shown_where_commander_shows_it() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let usage = "Usage: oneuptime incident [options] [command]\n\nManage Incidents (database)";
        for (argv, shows, exit_code) in [
            (vec!["--help"], "Usage: oneuptime", CliExitCode::Success),
            (vec!["help"], "Usage: oneuptime", CliExitCode::Success),
            (
                vec!["help", "context"],
                "Usage: oneuptime context",
                CliExitCode::Success,
            ),
            (vec!["help", "incident"], usage, CliExitCode::Success),
            (vec!["incident", "--help"], usage, CliExitCode::Success),
            (
                vec!["incident", "--bogus", "--help"],
                usage,
                CliExitCode::Success,
            ),
            (vec!["incident", "help"], usage, CliExitCode::Success),
            (
                vec!["incident", "list", "--bogus", "-h"],
                "Usage: oneuptime incident list [options]\n\nList Incidents",
                CliExitCode::Success,
            ),
            // `help` shows the full help of what it names, as Node meant it to (its
            // `help incident` left out the subcommands, its `incident help create` the field
            // flags); the root's `help` reads only its first word.
            (vec!["help", "incident", "create"], usage, CliExitCode::Success),
            (
                vec!["incident", "help", "create"],
                "Usage: oneuptime incident create [options]\n\nCreate a new Incident\n\nOptions:\n  --data <json>",
                CliExitCode::Success,
            ),
            (
                vec!["context", "--help"],
                "Usage: oneuptime context",
                CliExitCode::Success,
            ),
            (
                vec!["context", "use", "--help"],
                "Usage: oneuptime context use",
                CliExitCode::Success,
            ),
            (
                vec!["whoami", "--bogus", "--help"],
                "Usage: oneuptime whoami",
                CliExitCode::Success,
            ),
            (vec![], "Usage: oneuptime", CliExitCode::GeneralError),
            (
                vec!["help", "xyzzy"],
                "Usage: oneuptime",
                CliExitCode::GeneralError,
            ),
            (
                vec!["context"],
                "Usage: oneuptime context",
                CliExitCode::GeneralError,
            ),
            (vec!["incident"], usage, CliExitCode::GeneralError),
        ] {
            let mut words = vec!["oneuptime"];
            words.extend(argv.iter().copied());
            let out = run_cli(&args(&words), &rt).await;
            let shown = if exit_code == CliExitCode::Success {
                (&out.stdout, &out.stderr)
            } else {
                (&out.stderr, &out.stdout)
            };
            assert_eq!(out.exit_code, exit_code, "{argv:?}");
            assert!(shown.0.contains(shows), "{argv:?}: {shown:?}");
            assert_eq!(shown.1, "", "{argv:?}");
        }
        let create_help = run_cli(&args(&["oneuptime", "incident", "help", "create"]), &rt).await;
        assert!(create_help.stdout.contains("\n  --title <text>"));
        let resource_help = run_cli(&args(&["oneuptime", "help", "incident"]), &rt).await;
        assert!(resource_help
            .stdout
            .contains("\n  acknowledge [options] <id>"));
        Ok(())
    }

    /// The CLI's own commands are read by clap from what commander read: each option once,
    /// its value joined to its flag, then `--` and only the operands the command takes.
    #[tokio::test]
    async fn clap_reads_the_cli_own_commands_as_commander_read_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let read = |argv: &[&str], path: &[&str], spec: &CommandSpec| -> Vec<String> {
            let words: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
            let (operands, unknown) = split_operands(&words);
            match read_command(&operands, &unknown, spec, &[]) {
                Reading::Runs(parsed) => clap_words(path, spec, &parsed),
                other => vec![format!("{other:?}")],
            }
        };
        let deploy = CommandSpec::new(&[], &["--attribute <key=value...>", "--since <duration>"]);
        assert_eq!(
            read(
                &[
                    "--attribute",
                    "a=1",
                    "b=2",
                    "--since",
                    "-1h",
                    "--attribute",
                    "c=3"
                ],
                &["deploy"],
                &deploy
            ),
            [
                "deploy",
                "--attribute=a=1",
                "--attribute=b=2",
                "--attribute=c=3",
                "--since=-1h",
                "--"
            ]
        );
        let login = CommandSpec::new(&["[api-key]", "[instance-url]"], &["--skip-verify"]);
        assert_eq!(
            read(&["k", "u", "extra", "--skip-verify"], &["login"], &login),
            ["login", "--skip-verify", "--", "k", "u"]
        );
        let upload = CommandSpec::new(&["<paths...>"], &[]);
        assert_eq!(
            read(&["a", "b", "c"], &["dsym", "upload"], &upload),
            ["dsym", "upload", "--", "a", "b", "c"]
        );
        let short_only = CommandSpec::new(&[], &["-x"]);
        assert_eq!(read(&["-x"], &["x"], &short_only), ["x", "--"]);
        assert_eq!(
            read(&["--bogus"], &["x"], &short_only),
            ["Refused(\"error: unknown option '--bogus'\")"]
        );

        // `version` takes no argument, and lets one by.
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let out = run_cli(&args(&["oneuptime", "version", "extra"]), &rt).await;
        assert_eq!(
            (out.exit_code, out.stdout.as_str()),
            (CliExitCode::Success, "18.7.0")
        );
        // `info`, which only this CLI has, is clap's alone.
        let out = run_cli(&args(&["oneuptime", "info", "extra"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        assert!(
            out.stderr
                .starts_with("Error: error: unexpected argument 'extra' found"),
            "{:?}",
            out.stderr
        );
        Ok(())
    }

    #[tokio::test]
    async fn invalid_json_arguments_fail_with_a_quoting_hint(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        // `parseJsonArg`: the value itself, then how to quote JSON in a shell.
        let quoting =
            "In Bash and zsh, wrap JSON in single quotes. Or put it in a file and use --file.";
        let cases: &[(&[&str], &str)] = &[
            (&["incident", "list", "--query", "{"], "{"),
            (&["incident", "list", "--sort", "asc"], "asc"),
            (&["incident", "count", "--query", "{"], "{"),
            (
                &[
                    "incident",
                    "count-by-group",
                    "--group-by",
                    "currentIncidentStateId",
                    "--query",
                    "{",
                ],
                "{",
            ),
            (
                &["incident", "create", "--data", "{\"title\":"],
                "{\"title\":",
            ),
        ];
        for (tokens, value) in cases {
            assert_fails(
                &rt,
                tokens,
                CliExitCode::GeneralError,
                &format!("Error: Invalid JSON: {value}\n{quoting}"),
            )
            .await;
        }

        // A --file that is not JSON is the file's fault, not the shell's: no quoting hint, as
        // Node passes JSON.parse's own words on. Relative paths resolve against the package
        // root, where tests run.
        let out = run_cli(
            &args(&["oneuptime", "incident", "create", "--file", "Cargo.toml"]),
            &rt,
        )
        .await;
        assert_eq!(
            (out.exit_code, out.stderr.as_str()),
            (
                CliExitCode::GeneralError,
                "Error: Unexpected token 'p', \"[package]\nn\"... is not valid JSON"
            )
        );
        Ok(())
    }

    /// `isColorDisabled` reads --no-color anywhere on the command line, so a command line that
    /// cannot be read is printed without colour when it asks for none.
    #[tokio::test]
    async fn a_command_line_that_cannot_be_read_is_refused_in_commanders_plain_words(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let mut rt = CliRuntime {
            stdout_is_tty: true,
            ..env_runtime(dir.path(), UNREACHABLE_URL)?
        };
        rt.env.set("TERM", "xterm-256color");
        // Commander prints its refusal itself: never in colour, nor as JSON.
        for argv in [
            vec!["oneuptime", "--definitely-unknown"],
            vec!["oneuptime", "--definitely-unknown", "--no-color"],
            vec!["oneuptime", "--definitely-unknown", "--json"],
        ] {
            let out = run_cli(&args(&argv), &rt).await;
            assert_eq!(
                (out.exit_code, out.stderr.as_str()),
                (
                    CliExitCode::GeneralError,
                    "error: unknown option '--definitely-unknown'"
                ),
                "{argv:?}"
            );
        }
        Ok(())
    }

    /// An error is painted as chalk paints it: only when supports-color finds a level above 0
    /// for standard output, from `TERM`, `FORCE_COLOR` and the terminal, and nothing turns
    /// colour off: `NO_COLOR`, or `--no-color`.
    #[tokio::test]
    async fn errors_are_painted_only_when_supports_color_would_paint_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let painted = "\x1b[31mError: Context \"nope\" does not exist.\x1b[39m\n\x1b[33m`oneuptime context list` shows the saved contexts.\x1b[39m";
        let plain = "Error: Context \"nope\" does not exist.\n`oneuptime context list` shows the saved contexts.";
        type Case<'a> = (&'a [(&'a str, &'a str)], bool, &'a [&'a str], &'a str);
        let cases: &[Case] = &[
            // A terminal, but no TERM that says it paints: supports-color gives level 0.
            (&[], true, &[], plain),
            (&[("TERM", "xterm-256color")], true, &[], painted),
            (&[("TERM", "dumb")], true, &[], plain),
            // Not a terminal: painted only when forced.
            (&[("TERM", "xterm-256color")], false, &[], plain),
            (&[("FORCE_COLOR", "1")], false, &[], painted),
            (&[("FORCE_COLOR", "0"), ("TERM", "xterm")], true, &[], plain),
            // NO_COLOR, even empty, and --no-color win over everything else.
            (&[("TERM", "xterm"), ("NO_COLOR", "")], true, &[], plain),
            (&[("FORCE_COLOR", "3")], false, &["--no-color"], plain),
        ];
        for (pairs, is_tty, extra, expected) in cases {
            let mut rt = CliRuntime {
                stdout_is_tty: *is_tty,
                ..env_runtime(dir.path(), UNREACHABLE_URL)?
            };
            for (name, value) in pairs.iter() {
                rt.env.set(*name, *value);
            }
            let mut argv = vec!["oneuptime", "context", "use", "nope"];
            argv.extend_from_slice(extra);
            let out = run_cli(&args(&argv), &rt).await;
            assert_eq!(
                (out.exit_code, out.stderr.as_str()),
                (CliExitCode::GeneralError, *expected),
                "{pairs:?} tty={is_tty} {extra:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn create_and_update_read_file_and_data_as_node_reads_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                "/api/incident",
                vec![Reply::ok(json!({ "_id": "i1" }))],
            ),
            (Method::PUT, "/api/incident/i1/", vec![Reply::ok(json!({}))]),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let file = |name: &str, text: &str| -> Result<String, Box<dyn std::error::Error>> {
            let path = dir.path().join(name);
            fs::write(&path, text)?;
            Ok(path
                .to_str()
                .ok_or("temp dir path is not UTF-8")?
                .to_string())
        };
        let broken = file("broken.json", "{\"title\": x}")?;
        let lone_half = file("half.json", "{\"title\": \"\\ud83d\"}")?;
        let as_file = file("file.json", "{\"title\": \"From the file\"}")?;
        let list = file("list.json", "[{\"title\": \"First\"}, 7]")?;
        let folder = dir
            .path()
            .to_str()
            .ok_or("temp dir path is not UTF-8")?
            .to_string();
        let not_a_folder = format!("{as_file}/x.json");
        let too_long = "n".repeat(300);

        // Node's file system and JSON.parse errors, as Node throws them.
        let cases: Vec<(Vec<&str>, String)> = vec![
            (
                vec!["create", "--file", "no-such-incident.json"],
                "Error: ENOENT: no such file or directory, open 'no-such-incident.json'".into(),
            ),
            (
                vec!["create", "--file", &folder],
                "Error: EISDIR: illegal operation on a directory, read".into(),
            ),
            (
                vec!["update", "i1", "--file", &not_a_folder],
                format!("Error: ENOTDIR: not a directory, open '{not_a_folder}'"),
            ),
            (
                vec!["create", "--file", &too_long],
                format!("Error: ENAMETOOLONG: name too long, open '{too_long}'"),
            ),
            (
                vec!["create", "--file", &broken, "--data", "{\"title\":\"x\"}"],
                "Error: Unexpected token 'x', \"{\"title\": x}\" is not valid JSON".into(),
            ),
            (
                vec!["create", "--file", &lone_half],
                "Error: unexpected end of hex escape at line 1 column 18".into(),
            ),
            // Nothing to send: --data that spreads to nothing, or empty flags.
            (
                vec!["create", "--data", "5"],
                "Error: Give the new Incident's fields: with their flags (`oneuptime incident create --help` lists them), or as JSON with --data or --file.".into(),
            ),
            (
                vec!["update", "i1", "--data", "null", "--file", ""],
                "Error: Give the fields to change: with their flags (`oneuptime incident update --help` lists them), or as JSON with --data or --file.".into(),
            ),
        ];
        for (tokens, stderr) in &cases {
            let mut argv = vec!["incident"];
            argv.extend(tokens.iter().copied());
            assert_fails(&rt, &argv, CliExitCode::GeneralError, stderr).await;
        }

        // --file wins, and --data is not even read; an array or a text is spread by index.
        for (flags, sent) in [
            (
                vec!["--file", as_file.as_str(), "--data", "not json"],
                json!({ "title": "From the file" }),
            ),
            (
                vec!["--file", list.as_str()],
                json!({ "0": { "title": "First" }, "1": 7 }),
            ),
            (
                vec!["--data", "\"ab\"", "--title", "T"],
                json!({ "0": "a", "1": "b", "title": "T" }),
            ),
        ] {
            let mut argv = vec!["oneuptime", "incident", "create"];
            argv.extend(flags.iter().copied());
            let out = run_cli(&args(&argv), &rt).await;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
            let bodies = fake.bodies(Method::POST, "/api/incident").await;
            assert_eq!(bodies.last().map(|body| &body["data"]), Some(&sent));
        }
        assert_eq!(node_read_error("x", &std::io::Error::other("boom")), "boom");
        Ok(())
    }

    /// `selectFor` reads an empty --fields as none: get and list then ask for every field.
    #[tokio::test]
    async fn an_empty_fields_flag_asks_for_every_field() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                "/api/incident/i1/get-item",
                vec![Reply::ok(json!({ "_id": "i1" }))],
            ),
            (
                Method::POST,
                "/api/incident/get-list",
                vec![Reply::ok(json!({ "data": [] }))],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let catalog = build_resource_catalog();
        let incident =
            find_resource(&catalog, "incident").ok_or("the catalog has an incident resource")?;
        for (argv, path) in [
            (
                vec!["incident", "get", "i1", "--fields", ""],
                "/api/incident/i1/get-item",
            ),
            (
                vec!["incident", "list", "--fields", ""],
                "/api/incident/get-list",
            ),
        ] {
            let mut full = vec!["oneuptime"];
            full.extend(argv);
            let out = run_cli(&args(&full), &rt).await;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
            let bodies = fake.bodies(Method::POST, path).await;
            assert_eq!(
                bodies.first().map(|body| &body["select"]),
                Some(&default_select_for(incident))
            );
        }
        assert_fails(
            &rt,
            &["incident", "get", "i1", "--fields", " , "],
            CliExitCode::GeneralError,
            "Error: --fields takes field names separated by commas. `oneuptime incident fields` lists them.",
        )
        .await;
        Ok(())
    }

    /// People named by email address on a create, as Node's `resolvePeople` resolved them
    /// (with its lookups answered the same way): found, invited, given twice, missing, not
    /// in the project, a list, and a lookup the key may not make.
    #[tokio::test]
    async fn people_named_by_email_are_resolved_as_node_resolves_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let found = |id: &str, email: &str| {
            Reply::ok(json!({ "data": [{ "userId": id, "user": { "email": email } }] }))
        };
        let nobody = || Reply::ok(json!({ "data": [] }));
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                "/api/team-member/get-list",
                vec![
                    found("u-ada", "ADA@example.com"),
                    nobody(),
                    nobody(),
                    found("u-a", "a@x.com"),
                    found("u-b", "b@x.com"),
                    nobody(),
                    Reply::status(
                        StatusCode::FORBIDDEN,
                        json!({ "message": "You do not have permission to read TeamMember." }),
                    ),
                    nobody(),
                ],
            ),
            (
                Method::POST,
                "/api/team-member",
                vec![Reply::ok(json!({ "_id": "tm" }))],
            ),
            (
                Method::POST,
                "/api/incident-owner-rule",
                vec![Reply::ok(json!({ "_id": "r" }))],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let team = r#"{"teamId":"T"}"#;
        // A command line, and what it fails with, if it fails.
        type Run<'a> = (Vec<&'a str>, Option<(&'a str, CliExitCode)>);
        let sent: Vec<Run> = vec![
            (vec!["team-member", "create", "--data", team, "--user-email", " Ada@Example.com "], None),
            (vec!["team-member", "create", "--data", team, "--user-email", "Eve@Example.com"], None),
            (
                vec!["team-member", "create", "--data", team, "--user-email", "  "],
                Some(("Error: --user-email needs an email address.\n", CliExitCode::GeneralError)),
            ),
            (
                vec!["team-member", "create", "--data", r#"{"teamId":"T","userEmail":[""," b@x.com"]}"#],
                None,
            ),
            (
                vec!["team-member", "create", "--data", r#"{"teamId":"T","userId":"U"}"#, "--user-email", "a@x.com"],
                Some((
                    "Error: Give --user-id or --user-email, not both: each names the same person.\n",
                    CliExitCode::GeneralError,
                )),
            ),
            (
                vec!["incident-owner-rule", "create", "--data", r#"{"name":"R"}"#, "--owner-user-emails", "a@x.com, B@x.com"],
                None,
            ),
            (
                vec!["incident-owner-rule", "create", "--data", r#"{"name":"R","ownerUserEmails":"c@x.com"}"#],
                Some((
                    "Error: No one in this project, or invited to it, has the email address c@x.com. Invite them with `oneuptime team-member create --team-id <team-id> --user-email c@x.com`, or, if they changed their address in OneUptime, use the new one.\n",
                    CliExitCode::GeneralError,
                )),
            ),
            (
                vec!["incident-owner-rule", "create", "--data", r#"{"name":"R","ownerUserEmails":[]}"#],
                None,
            ),
            (
                vec!["incident-owner-rule", "create", "--data", r#"{"ownerUsers":[],"ownerUserEmails":["a@x.com"]}"#],
                Some((
                    "Error: Give --owner-users or --owner-user-emails, not both: each names the same people.\n",
                    CliExitCode::GeneralError,
                )),
            ),
            (
                vec!["team-member", "create", "--data", team, "--user-email", "ada@example.com"],
                Some((
                    "The CLI finds ada@example.com among this project's members and invitees, and could not: API error (403): You do not have permission to read TeamMember. It reads them as the project's team members, so the key needs a permission that may read those, such as Project Member, Project Admin or Read Teams. Or name the person by user ID instead.\n",
                    CliExitCode::GeneralError,
                )),
            ),
            (vec!["team-member", "create", "--data", r#"{"teamId":"T","userEmail":5}"#], None),
        ];
        for (tokens, refusal) in sent {
            let mut argv = vec!["oneuptime"];
            argv.extend(tokens.iter().copied());
            let out = run_cli(&args(&argv), &rt).await;
            match refusal {
                Some((stderr, exit_code)) => assert_eq!(
                    (out.exit_code, format!("{}\n", out.stderr)),
                    (exit_code, stderr.to_string()),
                    "{tokens:?}"
                ),
                None => assert_eq!(
                    out.exit_code,
                    CliExitCode::Success,
                    "{tokens:?}: {}",
                    out.stderr
                ),
            }
        }

        let lookups: Vec<Value> = fake
            .bodies(Method::POST, "/api/team-member/get-list")
            .await
            .iter()
            .map(|body| body["query"]["user"]["email"].clone())
            .collect();
        assert_eq!(
            lookups,
            [
                "ada@example.com",
                "eve@example.com",
                "b@x.com",
                "a@x.com",
                "b@x.com",
                "c@x.com",
                "ada@example.com",
                "5"
            ]
        );
        assert_eq!(
            fake.bodies(Method::POST, "/api/team-member").await,
            [
                json!({ "data": { "teamId": "T", "userId": "u-ada" } }),
                json!({ "data": { "teamId": "T" }, "miscDataProps": { "email": "eve@example.com" } }),
                json!({ "data": { "teamId": "T" }, "miscDataProps": { "email": "b@x.com" } }),
                json!({ "data": { "teamId": "T" }, "miscDataProps": { "email": "5" } }),
            ]
        );
        assert_eq!(
            fake.bodies(Method::POST, "/api/incident-owner-rule").await,
            [
                json!({ "data": { "name": "R", "ownerUsers": [{ "_id": "u-a" }, { "_id": "u-b" }] } }),
                json!({ "data": { "name": "R", "ownerUsers": [] } }),
            ]
        );
        assert_eq!(js_to_string(&Value::Null), "null");
        assert_eq!(js_to_string(&json!(1e21)), "1e+21");
        Ok(())
    }

    /// `oneuptime login` without a terminal to prompt on, as `ConfigCommands.ts` runs it: its
    /// refusals, the warning about a key on the command line (on a terminal's standard error
    /// alone), and what it prints once the key reads its project, or cannot (422).
    #[tokio::test]
    async fn login_follows_the_node_login_flow() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/project/get-list",
            vec![
                Reply::ok(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })),
                Reply::ok(json!({ "data": [{ "_id": { "_type": "ObjectID", "value": "p2" } }] })),
                Reply::status(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({ "message": "You do not have permission to read Project." }),
                ),
                Reply::ok(json!({ "data": [{ "_id": "p4", "name": "Acme" }] })),
            ],
        )])
        .await?;
        let dir = tempdir()?;
        let mut rt = env_runtime(dir.path(), "")?;
        rt.env = EnvSource::from_pairs([(
            "HOME",
            dir.path().to_str().ok_or("temp dir path is not UTF-8")?,
        )]);
        let key_required = "Authentication error: API key is required. Run `oneuptime login` interactively, pass --api-key-stdin, or set ONEUPTIME_API_KEY.\nFind the key in Project Settings → Advanced → API Keys by how it ends, and check its Expires date there. A key is shown only once: if you no longer have it, reset it there. Then run `oneuptime login` again, or set ONEUPTIME_API_KEY.";
        let cases: &[(&[&str], CliExitCode, &str)] = &[
            (
                &["login", "--skip-verify"],
                CliExitCode::GeneralError,
                "Error: Instance URL is required. Pass --url <url>, set ONEUPTIME_URL, or run `oneuptime login` interactively.",
            ),
            (
                &["login", "key1234567890", "ftp://x", "--skip-verify"],
                CliExitCode::GeneralError,
                "Error: Invalid instance URL \"ftp://x\". Include http:// or https:// (for example, https://oneuptime.com).",
            ),
            (
                &["login", "key1234567890", "https://bad host/x", "--skip-verify"],
                CliExitCode::GeneralError,
                "Error: Hostname bad host is not in valid format.",
            ),
            // A key given is taken, even when trimming leaves nothing of it.
            (
                &["login", "  ", "https://oneuptime.example", "--skip-verify"],
                CliExitCode::AuthError,
                key_required,
            ),
            (
                &["login", "--api-key-stdin", "--url", " https://oneuptime.example "],
                CliExitCode::AuthError,
                key_required,
            ),
        ];
        for (tokens, exit_code, stderr) in cases {
            assert_fails(&rt, tokens, *exit_code, stderr).await;
        }
        let blank_stdin = CliRuntime {
            stdin_is_tty: false,
            stdin_data: Some(" \n".into()),
            prompter: SharedPrompter::default(),
            ..rt.clone()
        };
        assert_fails(
            &blank_stdin,
            &[
                "login",
                "--api-key-stdin",
                "--url",
                "https://oneuptime.example",
            ],
            CliExitCode::AuthError,
            key_required,
        )
        .await;
        assert!(!rt.config.path().exists());

        // On a terminal: the warning in yellow on standard error, the success in green, then
        // what the key read.
        let tty = CliRuntime {
            stdout_is_tty: true,
            stderr_is_tty: true,
            stdout_columns: None,
            stderr_columns: None,
            env: EnvSource::from_pairs([
                (
                    "HOME",
                    dir.path().to_str().ok_or("temp dir path is not UTF-8")?,
                ),
                ("TERM", "xterm-256color"),
            ]),
            ..rt.clone()
        };
        let url = format!("{base_url}//");
        let out = run_cli(&args(&["oneuptime", "login", " key-1 ", &url]), &tty).await;
        assert_eq!(
            (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
            (
                CliExitCode::Success,
                format!("\x1b[32mLogged in successfully. Context \"default\" is now active.\x1b[39m\nContext: default\nHost:    {base_url}\nProject: Acme (p1)").as_str(),
                "\x1b[33mPassing an API key as a command argument can expose it in shell history or process listings. Prefer interactive `oneuptime login`, `--api-key-stdin`, or ONEUPTIME_API_KEY.\x1b[39m",
            )
        );
        let saved = rt.config.load();
        let context = saved.contexts.get("default").ok_or("not saved")?;
        assert_eq!(
            (context.api_url.as_str(), context.api_key.as_str()),
            (base_url.as_str(), "key-1")
        );

        // In a pipe: no warning; a project without a name is its ID.
        let out = run_cli(
            &args(&[
                "oneuptime",
                "login",
                "--api-key",
                "key-2",
                "--url",
                &base_url,
                "--context-name",
                "two",
            ]),
            &rt,
        )
        .await;
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str()),
            (format!("Logged in successfully. Context \"two\" is now active.\nContext: two\nHost:    {base_url}\nProject: p2").as_str(), "")
        );
        // A key that may not read its project still signs in, and says no more.
        let out = run_cli(&args(&["oneuptime", "login", "key-3", &base_url]), &rt).await;
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str()),
            (
                "Logged in successfully. Context \"default\" is now active.",
                ""
            )
        );
        // As JSON, with the project it read, and no warning even on a terminal.
        let out = run_cli(
            &args(&["oneuptime", "login", "key-4", &base_url, "--json"]),
            &tty,
        )
        .await;
        assert_eq!(out.stderr, "");
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({
                "name": "default",
                "apiUrl": base_url,
                "isCurrent": true,
                "verified": true,
                "project": { "_id": "p4", "name": "Acme" },
            })
        );
        assert_eq!(
            fake.bodies(Method::POST, "/api/project/get-list")
                .await
                .len(),
            4
        );
        // Unverified: no project.
        let out = run_cli(
            &args(&[
                "oneuptime",
                "login",
                "key-5",
                &base_url,
                "--skip-verify",
                "--json",
            ]),
            &rt,
        )
        .await;
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({ "name": "default", "apiUrl": base_url, "isCurrent": true, "verified": false })
        );
        Ok(())
    }

    /// `readKeyProject`'s `String(first.name || "")` and `_id` as text or the value it wraps.
    #[test]
    fn key_project_reads_ids_and_names_as_javascript_writes_them() {
        let cases = [
            (json!({ "_id": "a", "name": "Acme" }), ("a", "Acme")),
            (json!({ "_id": { "value": "b" }, "name": 0 }), ("b", "")),
            (json!({ "name": false }), ("", "")),
            (
                json!({ "_id": { "value": 7 }, "name": 12.5 }),
                ("7", "12.5"),
            ),
            (json!({ "_id": null, "name": true }), ("", "true")),
            (
                json!({ "_id": "c", "name": [null, 0, false, "x", { "a": 1 }, [1, 2]] }),
                ("c", ",0,false,x,[object Object],1,2"),
            ),
            (json!({ "_id": "d", "name": {} }), ("d", "[object Object]")),
        ];
        for (row, (id, name)) in cases {
            assert_eq!(
                key_project(&row),
                (id.to_string(), name.to_string()),
                "{row}"
            );
        }
    }

    #[tokio::test]
    async fn login_takes_the_key_from_the_environment_without_a_shell_history_warning(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let mut rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        rt.stdout_is_tty = true;
        let out = run_cli(
            &args(&[
                "oneuptime",
                "login",
                "--skip-verify",
                "--context-name",
                "ci",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            out.stdout,
            "Logged in successfully. Context \"ci\" is now active."
        );
        assert_eq!(out.stderr, "");

        let cfg = rt.config.load();
        assert_eq!(cfg.current_context, "ci");
        let saved = cfg.contexts.get("ci").ok_or("context ci was not saved")?;
        assert_eq!(saved.api_key, "test-key-123456");
        assert_eq!(saved.api_url, "http://127.0.0.1:9");
        Ok(())
    }

    /// Runtime with saved contexts `prod` and `staging`, `staging` being current.
    fn two_context_runtime(
        home: &std::path::Path,
    ) -> Result<CliRuntime, Box<dyn std::error::Error>> {
        let rt = env_runtime(home, UNREACHABLE_URL)?;
        for name in ["prod", "staging"] {
            rt.config.add_context(CliContext {
                name: name.to_string(),
                api_url: format!("https://{name}.example"),
                api_key: format!("{name}-key-123456"),
                other: Default::default(),
            })?;
        }
        rt.config.set_current_context("staging")?;
        Ok(rt)
    }

    #[tokio::test]
    async fn context_list_table_marks_only_the_current_context(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = two_context_runtime(dir.path())?;
        let out = run_cli(&args(&["oneuptime", "context", "list", "-o", "table"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success);
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(
            lines,
            [
                "┌───┬─────────┬─────────────────────────┐",
                "│   │ Name    │ URL                     │",
                "├───┼─────────┼─────────────────────────┤",
                "│   │ prod    │ https://prod.example    │",
                "├───┼─────────┼─────────────────────────┤",
                "│ * │ staging │ https://staging.example │",
                "└───┴─────────┴─────────────────────────┘",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn context_current_quiet_prints_just_the_name() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempdir()?;
        let rt = two_context_runtime(dir.path())?;
        let out = run_cli(&args(&["oneuptime", "context", "current", "-q"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success);
        assert_eq!(out.stdout, "staging");
        Ok(())
    }

    #[tokio::test]
    async fn whoami_without_check_describes_environment_credentials(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;

        let text = run_cli(&args(&["oneuptime", "whoami"]), &rt).await;
        assert_eq!(text.exit_code, CliExitCode::Success);
        // Credentials from the environment belong to no saved context.
        assert_eq!(
            text.stdout,
            "URL: http://127.0.0.1:9\nAPI Key: test****3456\nCLI: 18.7.0"
        );

        let structured = run_cli(&args(&["oneuptime", "whoami", "--json"]), &rt).await;
        assert_eq!(structured.exit_code, CliExitCode::Success);
        assert_eq!(
            serde_json::from_str::<Value>(&structured.stdout)?,
            json!({
                "authenticated": true,
                "url": "http://127.0.0.1:9",
                "apiKey": "test****3456",
                "context": null,
                "cliVersion": "18.7.0",
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn whoami_check_omits_project_and_server_lines_it_could_not_learn(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::GET,
                "/api/version",
                vec![Reply::ok(json!({ "version": "dev-build" }))],
            ),
            (
                Method::POST,
                "/api/project/get-list",
                vec![Reply::status(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({ "error": "No permission to list projects" }),
                )],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "whoami", "--check"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            out.stdout,
            format!("OneUptime takes this API key.\nURL: {base_url}\nAPI Key: test****3456\nCLI: 18.7.0")
        );
        assert_eq!(out.stderr, "");
        assert_eq!(
            fake.bodies(Method::POST, "/api/project/get-list").await,
            [json!({
                "query": {},
                "select": { "_id": true, "name": true },
                "skip": 0,
                "limit": 1,
                "sort": {},
            })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn whoami_check_json_reports_a_version_mismatch() -> Result<(), Box<dyn std::error::Error>>
    {
        let (base_url, _fake) = spawn_fake(vec![
            (
                Method::GET,
                "/api/version",
                vec![Reply::ok(json!({ "version": "18.8.0" }))],
            ),
            (
                Method::POST,
                "/api/project/get-list",
                vec![Reply::ok(
                    json!({ "data": [{ "_id": "p1", "name": "Acme" }] }),
                )],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "whoami", "--check", "--json"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({
                "authenticated": true,
                "url": base_url,
                "apiKey": "test****3456",
                "context": null,
                "cliVersion": "18.7.0",
                "project": { "_id": "p1", "name": "Acme" },
                "serverVersion": "18.8.0",
                "versionsMatch": false,
            })
        );
        assert_eq!(
            out.stderr,
            "Warning: CLI version (18.7.0) differs from server (18.8.0). Run `npm install -g @oneuptime/cli@18.8.0`."
        );
        Ok(())
    }

    #[tokio::test]
    async fn resources_table_filtered_to_analytics_lists_only_analytics_models(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let out = run_cli(
            &args(&[
                "oneuptime",
                "resources",
                "--type",
                "analytics",
                "-o",
                "table",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success);
        let lines: Vec<&str> = out.stdout.lines().collect();
        // The rows under the header, then a blank line and the total.
        let rows: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|line| line.starts_with("│ "))
            .skip(1)
            .collect();
        assert!(
            rows.iter().any(|row| row.starts_with("│ span ")),
            "{rows:?}"
        );
        assert!(
            rows.iter().all(|row| row.contains(" │ analytics │ ")),
            "{rows:?}"
        );
        assert_eq!(
            lines.get(lines.len() - 3..),
            Some(
                [
                    lines[lines.len() - 3],
                    "",
                    format!("Total: {} resources", rows.len()).as_str()
                ]
                .as_slice()
            )
        );
        assert!(lines[lines.len() - 3].starts_with('└'));
        Ok(())
    }

    /// Fake with the three endpoints `oneuptime doctor` probes.
    async fn spawn_doctor_fake(
        version: Reply,
        project: Reply,
        admin: Option<Reply>,
    ) -> Result<(String, Arc<Fake>), Box<dyn std::error::Error>> {
        let mut routes = vec![
            (Method::GET, "/api/version", vec![version]),
            (Method::POST, "/api/project/get-list", vec![project]),
        ];
        routes.extend(admin.map(|reply| (Method::GET, "/api/admin/health/doctor", vec![reply])));
        spawn_fake(routes).await
    }

    #[tokio::test]
    async fn doctor_passes_with_a_scoped_key_on_a_server_without_admin_health(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_doctor_fake(
            Reply::ok(json!({ "version": "nightly" })),
            Reply::status(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "error": "No permission" }),
            ),
            None,
        )
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            out.stdout,
            format!(
                "[PASS] credentials: Using {base_url} (test****3456)\n\
                 [PASS] reachability: Server reachable.\n\
                 [PASS] authentication: API key accepted (scoped permissions).\n\
                 [SKIP] server-health: Admin health endpoint unavailable (HTTP 404)."
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn doctor_fails_auth_when_the_key_is_rejected_and_warns_on_admin_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_doctor_fake(
            Reply::ok(json!({ "version": "18.7.0" })),
            Reply::status(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Invalid API key" }),
            ),
            Some(Reply::status(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "database down" }),
            )),
        )
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::AuthError);
        assert_eq!(
            out.stdout,
            format!(
                "[PASS] credentials: Using {base_url} (test****3456)\n\
                 [PASS] reachability: Server reachable (version 18.7.0).\n\
                 [FAIL] authentication: API error (401): Invalid API key\n\
                 [WARN] server-health: HTTP 500: database down"
            )
        );
        Ok(())
    }

    /// What GET /api/admin/health/doctor answers (`ou-admin`'s `AdminHealthSummary`): a
    /// finding to fix with its Admin Dashboard page, one worth a look with its guide, an
    /// informational one the doctor leaves out, and a check that could not run.
    fn admin_health_answer() -> Value {
        json!({
            "findings": [
                {
                    "id": "disk-low",
                    "level": "fix",
                    "component": "host",
                    "message": "Disk: The data disk is almost full.",
                    "title": "Disk",
                    "sentence": "The data disk is almost full.",
                    "fixSentence": "Free space on the data disk.",
                    "adminPath": "/admin/settings/health",
                    "details": [],
                },
                {
                    "id": "email-not-set-up",
                    "level": "warn",
                    "component": "email",
                    "message": "Email: No SMTP server is set.",
                    "title": "Email",
                    "sentence": "No SMTP server is set.",
                    "guidePath": "/docs/self-hosted/email",
                    "details": [],
                },
                {
                    "id": "telemetry-quiet",
                    "level": "info",
                    "title": "Telemetry",
                    "sentence": "Nothing was ingested today.",
                    "details": [],
                },
                {
                    "id": "unchecked-queue-workers",
                    "level": "warn",
                    "title": "Queue workers",
                    "sentence": "The queue could not be read.",
                    "details": [],
                },
            ],
            "checked": ["postgres", "clickhouse"],
            "unchecked": [
                { "check": "queue-workers", "title": "Queue workers", "sentence": "The queue could not be read." },
                { "check": "valkey", "title": "Valkey", "sentence": "Valkey did not answer." },
            ],
        })
    }

    #[tokio::test]
    async fn doctor_lists_each_server_finding_with_its_fix_and_link(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_doctor_fake(
            Reply::ok(json!({ "version": "18.7.0" })),
            Reply::ok(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })),
            Some(Reply::ok(admin_health_answer())),
        )
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        let origin = base_url.trim_end_matches('/');
        assert_eq!(
            out.stdout.lines().skip(2).collect::<Vec<_>>(),
            [
                "[PASS] authentication: Authenticated for project \"Acme\".".to_string(),
                "[FAIL] server-health: The server reports 1 finding to fix and 2 worth a look; 1 check could not run.".to_string(),
                "    To fix: Disk: The data disk is almost full.".to_string(),
                format!("      Fix: Free space on the data disk. {origin}/admin/settings/health"),
                "    Worth a look: Email: No SMTP server is set.".to_string(),
                "      Fix: https://oneuptime.com/docs/self-hosted/email".to_string(),
                "    Worth a look: Queue workers: The queue could not be read.".to_string(),
                "    Not checked: Valkey: Valkey did not answer.".to_string(),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn doctor_json_gives_each_server_finding_its_id_fix_and_link(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_doctor_fake(
            Reply::ok(json!({ "version": "18.7.0" })),
            Reply::ok(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })),
            Some(Reply::ok(admin_health_answer())),
        )
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "doctor", "--json"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        let report: Value = serde_json::from_str(&out.stdout)?;
        assert_eq!(report["ok"], json!(false));
        let origin = base_url.trim_end_matches('/');
        assert_eq!(
            report["checks"][3],
            json!({
                "name": "server-health",
                "status": "fail",
                "detail": "The server reports 1 finding to fix and 2 worth a look; 1 check could not run.",
                "findings": [
                    {
                        "id": "disk-low",
                        "level": "fix",
                        "title": "Disk",
                        "sentence": "The data disk is almost full.",
                        "fix": "Free space on the data disk.",
                        "link": format!("{origin}/admin/settings/health"),
                    },
                    {
                        "id": "email-not-set-up",
                        "level": "warn",
                        "title": "Email",
                        "sentence": "No SMTP server is set.",
                        "fix": null,
                        "link": "https://oneuptime.com/docs/self-hosted/email",
                    },
                    {
                        "id": "unchecked-queue-workers",
                        "level": "warn",
                        "title": "Queue workers",
                        "sentence": "The queue could not be read.",
                        "fix": null,
                        "link": null,
                    },
                ],
                "unchecked": [
                    { "check": "valkey", "title": "Valkey", "sentence": "Valkey did not answer." },
                ],
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn doctor_warns_on_an_admin_health_answer_without_findings(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_doctor_fake(
            Reply::ok(json!({ "version": "18.7.0" })),
            Reply::ok(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })),
            Some(Reply::ok(json!({}))),
        )
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "doctor", "--json"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success);
        let report: Value = serde_json::from_str(&out.stdout)?;
        assert_eq!(report["ok"], json!(true));
        assert_eq!(report["cliVersion"], json!("18.7.0"));
        assert_eq!(
            report["checks"][3],
            json!({
                "name": "server-health",
                "status": "warn",
                "detail": "The server's answer to /api/admin/health/doctor lists no findings the CLI can read, so it cannot tell how OneUptime is. Open OneUptime Health in the Admin Dashboard.",
                "findings": [],
                "unchecked": [],
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn doctor_warns_when_admin_health_redirects_to_another_server(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_doctor_fake(
            Reply::ok(json!({ "version": "18.7.0" })),
            Reply::ok(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })),
            Some(
                Reply::status(StatusCode::FOUND, json!({}))
                    .with_header("location", "http://elsewhere.invalid/health"),
            ),
        )
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
        // A refused redirect is a warning, not a failure.
        assert_eq!(out.exit_code, CliExitCode::Success);
        let last = out.stdout.lines().last().ok_or("doctor printed nothing")?;
        assert!(
            last.starts_with("[WARN] server-health: Request failed to http://127.0.0.1:")
                && last.contains("Refused redirect to different server: elsewhere.invalid"),
            "{last}"
        );
        assert_eq!(
            fake.bodies(Method::GET, "/api/admin/health/doctor")
                .await
                .len(),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn logs_json_prints_the_page_oldest_first() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/logs/get-list",
            vec![Reply::ok(json!({
                "data": [
                    { "time": "2026-12-12T10:00:02Z", "body": "boom again" },
                    { "time": "2026-12-12T10:00:01Z", "body": "boom" },
                ]
            }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "logs",
                "--json",
                "--search",
                "boom",
                "--limit",
                "2",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!([
                { "time": "2026-12-12T10:00:01Z", "body": "boom" },
                { "time": "2026-12-12T10:00:02Z", "body": "boom again" },
            ])
        );
        let bodies = fake.bodies(Method::POST, "/api/logs/get-list").await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(
            bodies[0]["query"]["body"],
            json!({ "_type": "Search", "value": "boom" })
        );
        assert_eq!(bodies[0]["limit"], json!(2));
        assert_eq!(bodies[0]["sort"], json!({ "time": "DESC" }));
        Ok(())
    }

    #[tokio::test]
    async fn deploy_summaries_leave_out_what_was_not_given(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/telemetry/change-events/v1/ingest",
            vec![Reply::ok(json!({ "ingested": 1 }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let deploy = run_cli(&args(&["oneuptime", "deploy"]), &rt).await;
        assert_eq!(deploy.exit_code, CliExitCode::Success, "{}", deploy.stderr);
        assert_eq!(deploy.stdout, "Recorded the deploy.");

        let change = run_cli(
            &args(&["oneuptime", "deploy", "--type", "config", "--title", "Flip"]),
            &rt,
        )
        .await;
        assert_eq!(change.exit_code, CliExitCode::Success, "{}", change.stderr);
        assert_eq!(change.stdout, "Recorded the config change \"Flip\".");

        assert_eq!(
            fake.bodies(Method::POST, "/telemetry/change-events/v1/ingest")
                .await,
            [
                json!({ "events": [{ "title": "Deploy", "eventType": "deployment" }] }),
                json!({ "events": [{ "title": "Flip", "eventType": "config" }] }),
            ]
        );
        assert_eq!(
            fake.tokens().await,
            [
                Some("ingest-key-1".to_string()),
                Some("ingest-key-1".to_string())
            ]
        );
        Ok(())
    }

    /// REGRESSION (#14472, finding 6): the breakdown sent `startDate` and `endDate` as null,
    /// `accountIds`, `viewId` and `compare` the server does not read, and no `format`; and it
    /// printed only `shares`, never the rest or the total.
    #[tokio::test]
    async fn cloud_cost_breakdown_sends_what_was_given_and_prints_each_share_and_the_total(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/cloud-cost/breakdown",
            vec![
                Reply::ok(json!({
                    "start": "2026-12-01",
                    "lastDay": "2026-12-16",
                    "basis": "billed",
                    "currency": "USD",
                    "total": 120.5,
                    "previousTotal": 100,
                    "shares": [{ "name": "EC2", "key": "AmazonEC2", "amount": 100.456, "previousAmount": 80 }],
                    "rest": [{ "name": "Everything else", "kind": "rest", "amount": 20.044, "previousAmount": 20 }],
                })),
                Reply::ok(json!({
                    "start": "2026-11-01",
                    "lastDay": "2026-11-30",
                    "totalBilledCost": 7,
                    "items": [{ "key": "S3", "billedCost": 7, "effectiveCost": 6 }],
                })),
            ],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let shares = run_cli(&args(&["oneuptime", "cloud-cost", "breakdown"]), &rt).await;
        assert_eq!(shares.exit_code, CliExitCode::Success, "{}", shares.stderr);
        let (table, total) = shares
            .stdout
            .rsplit_once('\n')
            .ok_or("a table and a total")?;
        assert_eq!(
            serde_json::from_str::<Value>(table)?,
            json!([
                { "name": "EC2", "key": "AmazonEC2", "amount": 100.46, "previousAmount": 80, "change": "25.6%" },
                { "name": "Everything else", "key": "rest", "amount": 20.04, "previousAmount": 20, "change": "0.2%" },
            ])
        );
        assert_eq!(
            total,
            "2026-12-01 to 2026-12-16, billed: 120.5 USD (before: 100)"
        );

        let items = run_cli(
            &args(&[
                "oneuptime",
                "cloud-cost",
                "breakdown",
                "--by",
                "account",
                "--start-date",
                "2026-11-01",
                "--end-date",
                "2026-11-30",
                "--account",
                "a1",
                "a2",
                "--currency",
                "EUR",
                "--basis",
                "net",
                "--no-compare",
                "--view",
                "v1",
            ]),
            &rt,
        )
        .await;
        assert_eq!(items.exit_code, CliExitCode::Success, "{}", items.stderr);
        assert!(
            items
                .stdout
                .ends_with("\n2026-11-01 to 2026-11-30, billed: 7 "),
            "{}",
            items.stdout
        );

        assert_eq!(
            fake.bodies(Method::POST, "/api/cloud-cost/breakdown").await,
            [
                json!({ "by": "service", "compareWithPrevious": true, "period": "this-month" }),
                json!({
                    "by": "account",
                    "compareWithPrevious": false,
                    "cloudCostViewId": "v1",
                    "startDate": "2026-11-01",
                    "endDate": "2026-11-30",
                    "cloudAccountIds": ["a1", "a2"],
                    "currency": "EUR",
                    "basis": "net",
                }),
            ]
        );

        let one_date = run_cli(
            &args(&[
                "oneuptime",
                "cloud-cost",
                "export",
                "--start-date",
                "2026-11-01",
            ]),
            &rt,
        )
        .await;
        assert_eq!(one_date.exit_code, CliExitCode::GeneralError);
        assert!(one_date.stderr.starts_with(
            "Error: Give both --start-date and --end-date, such as --start-date 2026-11-01 --end-date 2026-11-30."
        ));
        Ok(())
    }

    #[tokio::test]
    async fn dbt_upload_reports_unreadable_artifacts() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let path_of = |name: &str| -> Result<String, Box<dyn std::error::Error>> {
            Ok(dir
                .path()
                .join(name)
                .to_str()
                .ok_or("temp dir path is not UTF-8")?
                .to_string())
        };
        fs::create_dir_all(dir.path().join("folder").join("manifest.json"))?;
        fs::create_dir_all(dir.path().join("empty"))?;
        fs::write(dir.path().join("broken.json"), "{\"nodes\":")?;
        fs::write(dir.path().join("list.json"), "[]")?;
        let folder = path_of("folder")?;
        let empty = path_of("empty")?;
        let broken = path_of("broken.json")?;
        let list = path_of("list.json")?;
        let folder_dot = format!("{folder}/./");
        let cases: Vec<(Vec<&str>, String)> = vec![
            // A named file that is not there; one that is not a JSON object.
            (
                vec!["--manifest", "no-such-manifest.json"],
                "Error: There is no file at no-such-manifest.json.".to_string(),
            ),
            (
                vec!["--run-results", &broken],
                format!("Error: {broken} is not a JSON file dbt wrote."),
            ),
            (
                vec!["--manifest", &list],
                format!("Error: {list} is not a JSON file dbt wrote."),
            ),
            // A manifest.json in the target folder that cannot be read; the path as
            // `path.join` writes it.
            (
                vec!["--target-path", &folder_dot],
                format!("Error: {folder}/manifest.json is not a JSON file dbt wrote."),
            ),
            // An empty target folder is `target` (here, as in Node's run, none there).
            (
                vec!["--target-path="],
                "Error: There are no dbt artifacts in target: run dbt build first, or name them with --manifest and --run-results.".to_string(),
            ),
            // Neither artifact: an empty name is none.
            (
                vec!["--target-path", &empty, "--manifest", ""],
                format!("Error: There are no dbt artifacts in {empty}: run dbt build first, or name them with --manifest and --run-results."),
            ),
        ];
        for (flags, stderr) in &cases {
            let mut tokens = vec!["dbt", "upload"];
            tokens.extend(flags.iter().copied());
            assert_fails(&rt, &tokens, CliExitCode::GeneralError, stderr).await;
        }

        // The instance and the key come first.
        let no_key = CliRuntime {
            env: EnvSource::from_pairs([("ONEUPTIME_URL", "https://oneuptime.example")]),
            ..rt.clone()
        };
        assert_fails(
            &no_key,
            &["dbt", "upload", "--manifest", "no-such-manifest.json"],
            CliExitCode::GeneralError,
            "Error: No telemetry ingestion key found. Pass --ingestion-key or set ONEUPTIME_TELEMETRY_INGESTION_KEY; create one under Project Settings → Telemetry & APM → Ingestion Keys.",
        )
        .await;
        Ok(())
    }

    /// `describeDbtUpload`'s cases from `DbtCommands.test.ts`, and the summary's numbers and
    /// names as JavaScript reads them.
    #[test]
    fn dbt_upload_summaries_say_what_oneuptime_matched_and_recorded() {
        let cases = [
            (
                json!({
                    "projectName": "jaffle_shop",
                    "tables": 15,
                    "matchedTables": 12,
                    "tests": 34,
                    "matchedTests": 30,
                    "testResults": 30,
                    "run": "FAIL",
                }),
                "Uploaded dbt project jaffle_shop: 12 of 15 models, seeds, snapshots and sources matched watched tables, 30 of 34 tests are on them, 30 test results recorded, the build is recorded as failed.",
            ),
            (
                json!({ "projectName": "jaffle_shop", "tables": 0 }),
                "Uploaded dbt project jaffle_shop.",
            ),
            (
                json!({ "tables": "3", "tests": true, "run": "SUCCESS", "projectName": "" }),
                "Uploaded dbt project the project: 0 of 3 models, seeds, snapshots and sources matched watched tables, 0 of 1 tests are on them, the build is recorded.",
            ),
            (
                json!({ "testResults": 2.5, "run": 0, "projectName": 7 }),
                "Uploaded dbt project 7: 2.5 test results recorded.",
            ),
            (
                json!({ "tables": " -Infinity ", "tests": "Infinity", "matchedTests": "0x1", "testResults": [1] }),
                "Uploaded dbt project the project: 1 of Infinity tests are on them, 1 test results recorded.",
            ),
            (
                json!({ "tables": 1e21, "matchedTables": 1.5e-7, "tests": "+12", "matchedTests": " ", "testResults": "1e3" }),
                "Uploaded dbt project the project: 1.5e-7 of 1e+21 models, seeds, snapshots and sources matched watched tables, 0 of 12 tests are on them, 1000 test results recorded.",
            ),
            (
                json!({ "tests": 2, "matchedTests": "0b11", "testResults": "0o7", "tables": "-0x1" }),
                "Uploaded dbt project the project: 3 of 2 tests are on them, 7 test results recorded.",
            ),
            (
                json!({ "tests": "1_000", "testResults": ".5", "tables": "5." }),
                "Uploaded dbt project the project: 0 of 5 models, seeds, snapshots and sources matched watched tables, 0.5 test results recorded.",
            ),
            (
                json!({ "testResults": [2] }),
                "Uploaded dbt project the project: 2 test results recorded.",
            ),
            (json!({ "testResults": [] }), "Uploaded dbt project the project."),
            (json!({ "projectName": [] }), "Uploaded dbt project ."),
            (json!({ "projectName": ["a", null, 1] }), "Uploaded dbt project a,,1."),
            (json!(null), "Uploaded dbt project the project."),
        ];
        for (summary, sentence) in cases {
            assert_eq!(describe_dbt_upload(&summary), sentence, "{summary}");
        }
        assert_eq!(js_number_text(-2.0), "-2");
        assert_eq!(js_number_text(f64::NAN), "NaN");
        assert_eq!(js_number_text(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(
            js_number_or_zero(Some(&json!({ "a": 1 }))).to_string(),
            "NaN"
        );
        assert_eq!(js_number_or_zero(Some(&json!("1x"))).to_string(), "NaN");
        assert_eq!(js_number_or_zero(Some(&json!("0x"))).to_string(), "NaN");
        assert_eq!(js_number_or_zero(Some(&json!("--1"))).to_string(), "NaN");
        assert_eq!(node_path_join("/a/../../b", "c.json"), "/b/c.json");
        assert_eq!(node_path_join("../x/..//y", "c.json"), "../y/c.json");
        assert_eq!(node_path_join("..", "c.json"), "../c.json");
    }

    #[tokio::test]
    async fn dbt_upload_sends_run_results_alone_when_there_is_no_manifest(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/telemetry/dbt/v1/artifacts",
            vec![Reply::ok(json!({ "projectName": "shop" }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let target = dir.path().join("target");
        fs::create_dir_all(&target)?;
        fs::write(
            target.join("run_results.json"),
            json!({
                "elapsed_time": 1.5,
                "results": [{ "unique_id": "model.shop.orders", "status": "success" }],
            })
            .to_string(),
        )?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "dbt",
                "upload",
                "--target-path",
                target.to_str().ok_or("temp dir path is not UTF-8")?,
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(out.stdout, "Uploaded dbt project shop.");

        // A project named with spaces around it is sent trimmed; one of spaces is not sent.
        for (flag, sent) in [(" shop ", Some("shop")), ("  ", None)] {
            let out = run_cli(
                &args(&[
                    "oneuptime",
                    "dbt",
                    "upload",
                    "--target-path",
                    target.to_str().ok_or("temp dir path is not UTF-8")?,
                    "--project",
                    flag,
                ]),
                &rt,
            )
            .await;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
            let bodies = fake
                .bodies(Method::POST, "/telemetry/dbt/v1/artifacts")
                .await;
            assert_eq!(
                bodies.last().and_then(|body| body.get("project")),
                sent.map(|name| json!(name)).as_ref()
            );
        }
        let bodies = fake
            .bodies(Method::POST, "/telemetry/dbt/v1/artifacts")
            .await;
        assert_eq!(bodies.len(), 3);
        assert_eq!(
            bodies[0]["run_results"]["results"],
            json!([{ "unique_id": "model.shop.orders", "status": "success" }])
        );
        assert!(bodies[0].get("manifest").is_none(), "{}", bodies[0]);
        assert!(bodies[0].get("project").is_none(), "{}", bodies[0]);
        Ok(())
    }

    #[tokio::test]
    async fn dsym_upload_needs_readable_binaries() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty)?;
        let empty = empty.to_str().ok_or("temp dir path is not UTF-8")?;
        assert_fails(
            &rt,
            &["dsym", "upload", empty],
            CliExitCode::GeneralError,
            &format!(
                "Error: There is no dSYM in {empty}: no binary with a UUID and function symbols."
            ),
        )
        .await;
        let notes = dir.path().join("notes.txt");
        fs::write(&notes, "not a binary")?;
        let notes = notes.to_str().ok_or("temp dir path is not UTF-8")?;
        assert_fails(
            &rt,
            &["dsym", "upload", notes],
            CliExitCode::GeneralError,
            &format!("Error: {notes} is neither a dSYM's DWARF file nor a zip of dSYMs."),
        )
        .await;

        // A regular file whose read fails: /proc/self/mem refuses reads at offset 0.
        #[cfg(target_os = "linux")]
        assert_fails(
            &rt,
            &["dsym", "upload", "/proc/self/mem"],
            CliExitCode::GeneralError,
            "Error: Failed reading /proc/self/mem: Input/output error (os error 5)",
        )
        .await;
        Ok(())
    }

    /// Writes `bytes` as the DWARF file of a bundle `<name>.dSYM` in `dir`; returns the bundle.
    fn dsym_bundle(
        dir: &std::path::Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<String, Box<dyn std::error::Error>> {
        let bundle = dir.join(format!("{name}.dSYM"));
        let dwarf = bundle.join("Contents/Resources/DWARF");
        fs::create_dir_all(&dwarf)?;
        fs::write(dwarf.join(name), bytes)?;
        Ok(bundle
            .to_str()
            .ok_or("temp dir path is not UTF-8")?
            .to_string())
    }

    /// A temp dir holding one binary, `MyApp`, for `oneuptime dsym upload`.
    fn dsym_binary(dir: &std::path::Path) -> Result<String, Box<dyn std::error::Error>> {
        dsym_bundle(dir, "MyApp", &MachO::app().build())
    }

    /// What OneUptime answers of the app's binary once it has stored it.
    fn stored_app() -> Value {
        json!({ "debugId": APP_UUID, "architecture": "arm64", "binaryName": "MyApp" })
    }

    /// REGRESSION: an upload sent a random debugId, "arch" for "architecture" and one made-up
    /// symbol a file, so OneUptime named no frame by it and refused it: a symbol file needs
    /// its architecture.
    #[tokio::test]
    async fn dsym_upload_sends_each_binarys_uuid_architecture_and_functions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/dsyms/v1/upload",
            vec![Reply::ok(json!({ "dsyms": [stored_app()] }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let binary = dsym_binary(dir.path())?;

        for app in ["MyApp-iOS", ""] {
            let out = run_cli(
                &args(&["oneuptime", "dsym", "upload", &binary, "--app", app]),
                &rt,
            )
            .await;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
            assert_eq!(
                out.stdout,
                format!("Uploaded 1 dSYM: MyApp (arm64, {APP_UUID}).")
            );
        }
        let file = json!({
            "debugId": APP_UUID,
            "architecture": "arm64",
            "binaryName": "MyApp",
            "symbols": "oneuptime-apple-symbols 1\n4100\n4000 main\n20 helper\n20 $s5MyApp4mainyyF",
        });
        assert_eq!(
            fake.bodies(Method::POST, "/dsyms/v1/upload").await,
            [
                json!({ "appName": "MyApp-iOS", "symbolFiles": [file.clone()] }),
                // An empty --app is no app, as in Node.
                json!({ "symbolFiles": [file] }),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn dsym_upload_leaves_out_a_stripped_binary_saying_so(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/dsyms/v1/upload",
            vec![Reply::ok(json!({ "dsyms": [stored_app()] }))],
        )])
        .await?;
        let dir = tempdir()?;
        let mut rt = env_runtime(dir.path(), &base_url)?;
        let (live_stderr, live_lines) = LiveStderr::kept();
        rt.live_stderr = live_stderr;
        let app = dsym_binary(dir.path())?;
        let mut stripped = MachO::with_uuid(FRAMEWORK_UUID);
        stripped.symbols = None;
        let kit = dsym_bundle(dir.path(), "CartKit", &stripped.build())?;

        let out = run_cli(&args(&["oneuptime", "dsym", "upload", &app, &kit]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            kept_lines(&live_lines),
            [format!("Left out CartKit (arm64, {FRAMEWORK_UUID}), with no function symbols: a binary stripped before its dSYM is made leaves none.")]
        );
        let bodies = fake.bodies(Method::POST, "/dsyms/v1/upload").await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["symbolFiles"].as_array().map(Vec::len), Some(1));
        assert_eq!(bodies[0]["symbolFiles"][0]["binaryName"], json!("MyApp"));

        // Alone, a stripped binary is nothing to upload.
        let out = run_cli(&args(&["oneuptime", "dsym", "upload", &kit]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        assert_eq!(
            out.stderr,
            format!("Error: There are no function symbols in CartKit (arm64, {FRAMEWORK_UUID}): a binary stripped before its dSYM is made leaves none.")
        );
        assert_eq!(fake.bodies(Method::POST, "/dsyms/v1/upload").await.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn dsym_upload_counts_only_what_the_server_stored(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/dsyms/v1/upload",
            vec![Reply::ok(json!({}))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let binary = dsym_binary(dir.path())?;

        let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(out.stdout, "Uploaded no dSYM.");
        let bodies = fake.bodies(Method::POST, "/dsyms/v1/upload").await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["symbolFiles"][0]["binaryName"], json!("MyApp"));
        // No --app, no appName.
        assert!(bodies[0].get("appName").is_none(), "{}", bodies[0]);
        assert_eq!(fake.tokens().await, [Some("ingest-key-1".to_string())]);
        Ok(())
    }

    /// A refusal at the first attempt is OneUptime's message alone, as in Node: there is no
    /// wait to tell of.
    #[tokio::test]
    async fn dsym_upload_refused_at_once_says_what_oneuptime_said(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/dsyms/v1/upload",
            vec![Reply::status(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "Symbol store offline" }),
            )],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let binary = dsym_binary(dir.path())?;

        let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        assert_eq!(out.stderr, "API error (500): Symbol store offline");
        // A 500 is not retried.
        assert_eq!(fake.bodies(Method::POST, "/dsyms/v1/upload").await.len(), 1);
        Ok(())
    }

    /// The lines a [`LiveStderr::kept`] kept, in order.
    fn kept_lines(lines: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
        lines.lock().as_deref().cloned().unwrap_or_default()
    }

    /// Uploads one binary to a fake that refuses the first upload with a 429 carrying
    /// `retry_after` (or none) and stores the second, one second of waiting lasting a
    /// millisecond; returns the output, what was printed while it ran, and the time between
    /// the two uploads.
    async fn upload_refused_once(
        retry_after: Option<&'static str>,
    ) -> Result<(CliOutput, Vec<String>, Duration), Box<dyn std::error::Error>> {
        let mut refusal = Reply::status(
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "error": "Too many uploads" }),
        );
        if let Some(value) = retry_after {
            refusal = refusal.with_header("retry-after", value);
        }
        let stored = Reply::ok(json!({ "dsyms": [stored_app()] }));
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/dsyms/v1/upload",
            vec![refusal, stored],
        )])
        .await?;
        let dir = tempdir()?;
        let mut rt = env_runtime(dir.path(), &base_url)?;
        rt.retry_wait_unit = Duration::from_millis(1);
        let (live_stderr, live_lines) = LiveStderr::kept();
        rt.live_stderr = live_stderr;
        let binary = dsym_binary(dir.path())?;

        let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
        let arrivals = fake.arrivals(Method::POST, "/dsyms/v1/upload").await;
        assert_eq!(arrivals.len(), 2, "{retry_after:?}: {}", out.stderr);
        let waited = arrivals[1] - arrivals[0];
        Ok((out, kept_lines(&live_lines), waited))
    }

    /// REGRESSION: a refused upload always waited ten seconds, whatever its Retry-After asked,
    /// and said so only once the command was over, with the rest of its output.
    #[tokio::test]
    async fn dsym_upload_waits_as_long_as_its_retry_after_asks_and_says_so_at_once(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // At least a second, at most a minute.
        for (retry_after, seconds) in [(Some("5"), 5), (Some("0"), 1), (Some("120"), 60)] {
            let (out, live, waited) = upload_refused_once(retry_after).await?;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
            assert_eq!(
                out.stdout,
                format!("Uploaded 1 dSYM: MyApp (arm64, {APP_UUID}).")
            );
            // Nothing is left to print at the end: the warning was printed before the wait.
            assert_eq!(out.stderr, "");
            assert_eq!(
                live,
                [format!(
                    "OneUptime is busy (429): sending the upload again in {seconds} seconds, attempt 2 of 5."
                )]
            );
            assert!(
                waited >= Duration::from_millis(seconds),
                "{retry_after:?}: {waited:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn dsym_upload_waits_ten_seconds_when_the_refusal_asks_for_no_wait_it_can_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for retry_after in [None, Some("soon"), Some("1.5"), Some("-5")] {
            let (out, live, waited) = upload_refused_once(retry_after).await?;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
            assert_eq!(
                live,
                ["OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of 5."]
            );
            assert!(
                waited >= Duration::from_millis(10),
                "{retry_after:?}: {waited:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn dsym_upload_gives_up_after_the_last_rate_limited_attempt(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/dsyms/v1/upload",
            vec![Reply::status(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "Too many uploads" }),
            )
            .with_header("retry-after", "3")],
        )])
        .await?;
        let dir = tempdir()?;
        let mut rt = env_runtime(dir.path(), &base_url)?;
        let (live_stderr, live_lines) = LiveStderr::kept();
        rt.live_stderr = live_stderr;
        let binary = dsym_binary(dir.path())?;

        let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        assert_eq!(
            out.stderr,
            "API error (503): Too many uploads\nOneUptime refused it 5 times, over 12 seconds. Run the upload again in a few minutes."
        );
        let warnings: Vec<String> = (2..=DSYM_UPLOAD_MAX_ATTEMPTS)
            .map(|attempt| {
                format!(
                    "OneUptime is busy (503): sending the upload again in 3 seconds, attempt {attempt} of 5."
                )
            })
            .collect();
        assert_eq!(kept_lines(&live_lines), warnings);
        assert_eq!(
            fake.bodies(Method::POST, "/dsyms/v1/upload").await.len(),
            DSYM_UPLOAD_MAX_ATTEMPTS
        );
        Ok(())
    }

    /// When a request before the refused one was stored, the hint says what was uploaded and
    /// that the rest was refused (`describeDsymUploadRefusal`).
    #[tokio::test]
    async fn dsym_upload_refused_after_a_stored_request_says_what_was_uploaded(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let first = json!({ "debugId": APP_UUID, "architecture": "arm64", "binaryName": "B000" });
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/dsyms/v1/upload",
            vec![
                Reply::ok(json!({ "dsyms": [first] })),
                Reply::status(
                    StatusCode::TOO_MANY_REQUESTS,
                    json!({ "error": "Too many uploads" }),
                )
                .with_header("retry-after", "2"),
            ],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        // One more binary than a request carries: two requests.
        let dsyms = dir.path().join("dSYMs");
        for index in 0..=MAX_DSYM_FILES_PER_UPLOAD {
            let uuid = format!("{index:08X}-0000-4000-8000-000000000000");
            dsym_bundle(
                &dsyms,
                &format!("B{index:03}"),
                &MachO::with_uuid(&uuid).build(),
            )?;
        }
        let dsyms = dsyms.to_str().ok_or("temp dir path is not UTF-8")?;

        let out = run_cli(&args(&["oneuptime", "dsym", "upload", dsyms]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        assert_eq!(
            out.stderr,
            format!("API error (429): Too many uploads\nUploaded 1 dSYM: B000 (arm64, {APP_UUID}). OneUptime refused the rest 5 times, over 8 seconds. Run the upload again in a few minutes.")
        );
        let sent: Vec<usize> = fake
            .bodies(Method::POST, "/dsyms/v1/upload")
            .await
            .iter()
            .map(|body| body["symbolFiles"].as_array().map_or(0, Vec::len))
            .collect();
        assert_eq!(sent, [MAX_DSYM_FILES_PER_UPLOAD, 1, 1, 1, 1, 1]);
        Ok(())
    }

    /// Set in the child `live_stderr_prints_on_the_process_standard_error` starts.
    const PRINT_A_LIVE_LINE: &str = "OU_CLI_TEST_PRINT_A_LIVE_LINE";

    #[test]
    fn live_stderr_prints_on_the_process_standard_error() -> Result<(), Box<dyn std::error::Error>>
    {
        let line =
            "OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of 5.";
        if std::env::var_os(PRINT_A_LIVE_LINE).is_some() {
            CliRuntime::from_process(EnvSource::new(), false)
                .live_stderr
                .print(line);
            return Ok(());
        }
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command
            .args([
                "--exact",
                "commands::tests::live_stderr_prints_on_the_process_standard_error",
                "--nocapture",
            ])
            .env(PRINT_A_LIVE_LINE, "1");
        let child = command.output()?;
        assert!(child.status.success(), "{child:?}");
        let stderr = String::from_utf8(child.stderr)?;
        assert!(stderr.lines().any(|printed| printed == line), "{stderr}");
        Ok(())
    }

    #[tokio::test]
    async fn data_checks_apply_needs_a_readable_manifest() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        assert_fails(
            &rt,
            &["data-checks", "apply", "no-such-checks.yaml"],
            CliExitCode::GeneralError,
            "Error: There is no file at no-such-checks.yaml.",
        )
        .await;
        Ok(())
    }

    #[tokio::test]
    async fn data_checks_apply_summarises_a_reply_without_warnings_or_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/data-observability/checks/apply",
            // `DataObservabilityCheckApplyResult` names each check in a list.
            vec![Reply::ok(json!({
                "isDryRun": false,
                "created": ["orders-fresh"],
                "updated": [],
                "removed": [],
                "unchanged": [],
                "errors": [],
                "warnings": [],
            }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let manifest = dir.path().join("checks.yaml");
        fs::write(&manifest, "checks:\n  - name: orders-fresh\n")?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "data-checks",
                "apply",
                manifest.to_str().ok_or("temp dir path is not UTF-8")?,
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            out.stdout,
            "Applied: 1 to create, 0 to update, 0 to remove, 0 unchanged."
        );
        assert_eq!(out.stderr, "");
        assert_eq!(
            fake.bodies(Method::POST, "/api/data-observability/checks/apply")
                .await,
            [json!({
                "manifest": "checks:\n  - name: orders-fresh\n",
                "isDryRun": false,
                "shouldPrune": false,
            })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn cloud_cost_export_reports_a_file_it_cannot_write(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/cloud-cost/export",
            vec![Reply::text("BilledCost,ServiceName\n42.5,EC2\n")],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        assert_fails(
            &rt,
            &["cloud-cost", "export", "--file", "no-such-dir/focus.csv"],
            CliExitCode::GeneralError,
            "Error: Failed writing no-such-dir/focus.csv: No such file or directory (os error 2)",
        )
        .await;
        assert_eq!(
            fake.bodies(Method::POST, "/api/cloud-cost/export")
                .await
                .len(),
            1
        );
        Ok(())
    }

    /// One incident row with more columns than a narrow table shows.
    fn wide_incident_row() -> Value {
        json!({
            "_id": "i1",
            "title": "Disk full",
            "zeta1": "a",
            "zeta2": "b",
            "zeta3": "c",
            "zeta4": "d",
            "zeta5": "e",
        })
    }

    /// Runs `oneuptime -o <format> incident list`, which must succeed, and returns stdout.
    async fn list_with_root_format(rt: &CliRuntime, format: &str) -> String {
        let out = run_cli(&args(&["oneuptime", "-o", format, "incident", "list"]), rt).await;
        assert_eq!(
            out.exit_code,
            CliExitCode::Success,
            "{format}: {}",
            out.stderr
        );
        out.stdout
    }

    #[tokio::test]
    async fn output_format_given_before_the_resource_is_kept(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/get-list",
            vec![Reply::ok(json!({ "data": [wide_incident_row()] }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        assert_eq!(
            serde_json::from_str::<Value>(&list_with_root_format(&rt, "json").await)?,
            json!([wide_incident_row()])
        );
        let yaml = list_with_root_format(&rt, "yaml").await;
        assert!(yaml.starts_with("- _id: i1\n"), "{yaml}");
        assert!(yaml.contains("zeta5: e"), "{yaml}");
        // A table keeps six columns; a wide table keeps them all.
        let table = list_with_root_format(&rt, "table").await;
        let table_header = table.lines().nth(1).ok_or("empty table")?;
        assert!(
            table_header.contains("zeta4") && !table_header.contains("zeta5"),
            "{table}"
        );
        let wide = list_with_root_format(&rt, "wide").await;
        let wide_header = wide.lines().nth(1).ok_or("empty table")?;
        assert!(wide_header.contains("zeta5"), "{wide}");
        Ok(())
    }

    /// `-o` takes exactly one of its choices, read as commander reads it wherever it stands:
    /// `-o=json` is the value `=json`. A refusal is commander's own, on standard error alone,
    /// never as JSON nor painted, exit 1; and no request is sent.
    #[tokio::test]
    async fn output_takes_only_its_choices_in_commanders_words(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/get-list",
            vec![Reply::ok(json!({ "data": [wide_incident_row()] }))],
        )])
        .await?;
        let dir = tempdir()?;
        let mut rt = CliRuntime {
            stdout_is_tty: true,
            ..env_runtime(dir.path(), &base_url)?
        };
        rt.env.set("TERM", "xterm-256color");
        let invalid = |value: &str| {
            format!("error: option '-o, --output <format>' argument '{value}' is invalid. Allowed choices are json, table, wide, yaml.")
        };
        let cases: Vec<(&[&str], String)> = vec![
            (&["-o=json", "version"], invalid("=json")),
            (&["--json", "incident", "list", "-o=json"], invalid("=json")),
            (&["incident", "list", "-o", "yml"], invalid("yml")),
            (
                &["incident", "list", "--output=JSON", "--json"],
                invalid("JSON"),
            ),
            (
                &["incident", "list", "-o"],
                "error: option '-o, --output <format>' argument missing".to_string(),
            ),
            (
                &["incident", "list", "--api-key"],
                "error: option '--api-key <key>' argument missing".to_string(),
            ),
            (
                &["incident", "list", "--url"],
                "error: option '--url <url>' argument missing".to_string(),
            ),
            (
                &["incident", "list", "--context"],
                "error: option '--context <name>' argument missing".to_string(),
            ),
        ];
        for (tokens, stderr) in &cases {
            assert_fails(&rt, tokens, CliExitCode::GeneralError, stderr).await;
        }
        assert!(fake
            .bodies(Method::POST, "/api/incident/get-list")
            .await
            .is_empty());

        // `-ojson` after the resource is JSON; `-V` prints the version alone.
        let out = run_cli(&args(&["oneuptime", "incident", "list", "-ojson"]), &rt).await;
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!([wide_incident_row()])
        );
        let version = run_cli(&args(&["oneuptime", "-V", "-o", "nope"]), &rt).await;
        assert_eq!(
            (
                version.exit_code,
                version.stdout.as_str(),
                version.stderr.as_str()
            ),
            (CliExitCode::Success, "18.7.0", "")
        );
        Ok(())
    }

    /// Node's ApiClient sends each request to the instance URL's protocol and hostname and
    /// the request's route: a path, query or fragment in the instance URL, or a scheme in
    /// capitals, changes nothing.
    #[tokio::test]
    async fn requests_leave_out_the_instance_urls_path() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/get-list",
            vec![Reply::ok(json!({ "data": [] }))],
        )])
        .await?;
        let dir = tempdir()?;
        let host = base_url.trim_start_matches("http://");
        for instance_url in [
            format!("{base_url}/oneuptime/"),
            format!("HTTP://{host}/dashboard?tab=1#top"),
        ] {
            let rt = env_runtime(dir.path(), &instance_url)?;
            let out = run_cli(&args(&["oneuptime", "incident", "list", "--json"]), &rt).await;
            assert_eq!(
                (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
                (CliExitCode::Success, "[]", ""),
                "{instance_url}"
            );
        }
        assert_eq!(
            fake.bodies(Method::POST, "/api/incident/get-list")
                .await
                .len(),
            2
        );
        Ok(())
    }

    #[tokio::test]
    async fn trailing_url_flag_with_equals_overrides_the_environment(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/count",
            vec![Reply::ok(json!({ "count": 7 }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;

        let url_flag = format!("--url={base_url}");
        let out = run_cli(&args(&["oneuptime", "incident", "count", &url_flag]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(out.stdout, "7");
        // The request went to the --url server, not to ONEUPTIME_URL.
        let bodies = fake.bodies(Method::POST, "/api/incident/count").await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["query"], json!({}));
        Ok(())
    }

    /// 400 the server answers when the API key may not read `description`.
    fn refused_description() -> Reply {
        Reply::status(
            StatusCode::BAD_REQUEST,
            json!({ "error": "You do not have permissions to select on - description" }),
        )
    }

    #[tokio::test]
    async fn list_leaves_out_a_column_the_key_may_not_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/get-list",
            vec![
                refused_description(),
                Reply::ok(json!({ "data": [{ "_id": "i1", "title": "Disk full" }] })),
            ],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "incident", "list"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!([{ "_id": "i1", "title": "Disk full" }])
        );
        assert_eq!(
            out.stderr,
            "Left out fields this API key may not read: description."
        );
        let bodies = fake.bodies(Method::POST, "/api/incident/get-list").await;
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["select"]["description"], json!(true));
        assert_eq!(bodies[1]["select"].get("description"), None);
        Ok(())
    }

    #[tokio::test]
    async fn list_all_pages_until_a_short_page() -> Result<(), Box<dyn std::error::Error>> {
        let full_page: Vec<Value> = (0..100)
            .map(|n| json!({ "_id": format!("i{n}") }))
            .collect();
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/get-list",
            vec![
                refused_description(),
                Reply::ok(json!({ "data": full_page })),
                Reply::ok(json!({ "data": [{ "_id": "i100" }] })),
            ],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&["oneuptime", "incident", "list", "--all", "-q"]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        let ids: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(ids.len(), 101);
        assert_eq!(ids.first(), Some(&"i0"));
        assert_eq!(ids.last(), Some(&"i100"));
        // Only the first page was refused a column.
        assert_eq!(
            out.stderr,
            "Left out fields this API key may not read: description."
        );
        let skips: Vec<Value> = fake
            .bodies(Method::POST, "/api/incident/get-list")
            .await
            .iter()
            .map(|body| json!([body["skip"], body["limit"]]))
            .collect();
        assert_eq!(skips, [json!([0, 100]), json!([0, 100]), json!([100, 100])]);
        Ok(())
    }

    #[tokio::test]
    async fn list_all_stops_at_the_record_cap_when_every_page_is_full(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let full_page = vec![json!({ "_id": "same" }); 100];
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/get-list",
            vec![Reply::ok(json!({ "data": full_page }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&["oneuptime", "incident", "list", "--all", "-q"]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(out.stdout.lines().count(), 100_000);
        assert_eq!(out.stderr, "Stopped after 100000 records. Narrow the list with --query, or page with --limit and --skip.");
        let bodies = fake.bodies(Method::POST, "/api/incident/get-list").await;
        assert_eq!(bodies.len(), 1_000);
        assert_eq!(
            bodies.last().map(|body| body["skip"].clone()),
            Some(json!(99_900))
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_leaves_out_a_column_the_key_may_not_read() -> Result<(), Box<dyn std::error::Error>>
    {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/i1/get-item",
            vec![
                refused_description(),
                Reply::ok(json!({ "_id": "i1", "title": "Disk full" })),
            ],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(&args(&["oneuptime", "incident", "get", "i1"]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({ "_id": "i1", "title": "Disk full" })
        );
        assert_eq!(
            out.stderr,
            "Left out fields this API key may not read: description."
        );
        let bodies = fake.bodies(Method::POST, "/api/incident/i1/get-item").await;
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["select"]["description"], json!(true));
        assert_eq!(bodies[1]["select"].get("description"), None);
        Ok(())
    }

    #[tokio::test]
    async fn get_of_a_missing_record_points_at_list() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/gone/get-item",
            vec![Reply::status(
                StatusCode::NOT_FOUND,
                json!({ "error": "Incident does not exist" }),
            )],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        assert_fails(
            &rt,
            &["incident", "get", "gone"],
            CliExitCode::NotFound,
            "Not found: API error (404): Incident does not exist\n`oneuptime incident list` shows the ones this key may read.",
        )
        .await;
        Ok(())
    }

    /// Team members `ada@example.com` (u1) and `bob@example.com` (u2, wire-wrapped email).
    fn team_members() -> Reply {
        Reply::ok(json!({
            "data": [
                { "_id": "tm1", "user": { "_id": "u1", "email": "ada@example.com" } },
                {
                    "_id": "tm2",
                    "user": { "_id": "u2", "email": { "_type": "Email", "value": "bob@example.com" } }
                },
            ]
        }))
    }

    #[tokio::test]
    async fn create_turns_email_flags_into_user_ids() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                "/api/team-member/get-list",
                vec![team_members()],
            ),
            (
                Method::POST,
                "/api/on-call-duty-policy-user-override",
                vec![Reply::ok(json!({ "_id": "o1" }))],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "user-override",
                "create",
                "--override-user-email",
                "ADA@example.com",
                "--route-alerts-to-user-email",
                "bob@example.com",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({ "_id": "o1" })
        );
        assert_eq!(
            fake.bodies(Method::POST, "/api/on-call-duty-policy-user-override")
                .await,
            [json!({ "data": { "overrideUserId": "u1", "routeAlertsToUserId": "u2" } })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn create_with_an_unknown_email_sends_nothing() -> Result<(), Box<dyn std::error::Error>>
    {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/team-member/get-list",
            vec![team_members()],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        assert_fails(
            &rt,
            &[
                "user-override",
                "create",
                "--override-user-email",
                "eve@example.com",
            ],
            CliExitCode::GeneralError,
            "Error: No one in this project, or invited to it, has the email address eve@example.com. Invite them with `oneuptime team-member create --team-id <team-id> --user-email eve@example.com`, or, if they changed their address in OneUptime, use the new one.",
        )
        .await;
        assert_eq!(
            fake.bodies(Method::POST, "/api/on-call-duty-policy-user-override")
                .await
                .len(),
            0
        );
        Ok(())
    }

    #[tokio::test]
    async fn create_rejected_by_the_server_points_at_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident",
            vec![Reply::status(
                StatusCode::BAD_REQUEST,
                json!({ "error": "title is required" }),
            )],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        assert_fails(
            &rt,
            &["incident", "create", "--data", "{\"description\":\"Disk at 99%\"}"],
            CliExitCode::GeneralError,
            "API error (400): title is required\n`oneuptime incident fields` lists every field, and the flag that sets it.",
        )
        .await;
        Ok(())
    }

    #[tokio::test]
    async fn create_warns_about_fields_the_server_left_out(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident",
            vec![Reply::ok(json!({ "_id": "i9", "title": "Disk full" }))
                .with_header("x-oneuptime-fields-left-out", "rootCause")],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "create",
                "--data",
                "{\"title\":\"Disk full\",\"rootCause\":\"cron\"}",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({ "_id": "i9", "title": "Disk full" })
        );
        assert_eq!(
            out.stderr,
            "OneUptime left out rootCause: only OneUptime writes it, so the new record has OneUptime's value."
        );
        Ok(())
    }

    #[tokio::test]
    async fn update_turns_email_flags_into_user_ids_and_says_nothing_of_left_out_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                "/api/team-member/get-list",
                vec![team_members()],
            ),
            (
                Method::PUT,
                "/api/on-call-duty-policy-user-override/o1/",
                vec![Reply::ok(json!({ "_id": "o1" }))
                    .with_header("x-oneuptime-fields-left-out", "routeAlertsToUserId")],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "user-override",
                "update",
                "o1",
                "--route-alerts-to-user-email",
                "bob@example.com",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({ "_id": "o1" })
        );
        assert_eq!(out.stderr, "");
        assert_eq!(
            fake.bodies(Method::PUT, "/api/on-call-duty-policy-user-override/o1/")
                .await,
            [json!({ "data": { "routeAlertsToUserId": "u2" } })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn update_rejected_by_the_server_points_at_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_fake(vec![(
            Method::PUT,
            "/api/incident/i1/",
            vec![Reply::status(
                StatusCode::BAD_REQUEST,
                json!({ "error": "title cannot be empty" }),
            )],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        assert_fails(
            &rt,
            &["incident", "update", "i1", "--data", "{\"title\":\"\"}"],
            CliExitCode::GeneralError,
            "API error (400): title cannot be empty\n`oneuptime incident fields` lists every field, and the flag that sets it.",
        )
        .await;
        Ok(())
    }

    #[tokio::test]
    async fn quiet_update_with_an_empty_reply_prints_the_id(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::PUT,
            "/api/incident/i1/",
            vec![Reply::text("")],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "update",
                "i1",
                "--data",
                "{\"title\":\"Disk full\"}",
                "-q",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(out.stdout, "i1");
        assert_eq!(
            fake.bodies(Method::PUT, "/api/incident/i1/").await,
            [json!({ "data": { "title": "Disk full" } })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn delete_reports_the_deleted_record() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::DELETE,
            "/api/incident/i1/",
            vec![Reply::ok(json!({}))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&["oneuptime", "incident", "delete", "i1", "--force"]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(out.stdout, "Incident i1 deleted successfully.");

        let quiet = run_cli(
            &args(&["oneuptime", "incident", "delete", "i1", "--yes", "-q"]),
            &rt,
        )
        .await;
        assert_eq!(quiet.exit_code, CliExitCode::Success, "{}", quiet.stderr);
        assert_eq!(quiet.stdout, "i1");

        // Only custom roles send delete choices.
        assert_eq!(
            fake.bodies(Method::DELETE, "/api/incident/i1/").await,
            [Value::Null, Value::Null]
        );
        Ok(())
    }

    #[tokio::test]
    async fn custom_role_delete_sends_the_replacement_role(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let deleted = "6b0e4a5c-1d2e-4f3a-8b9c-0d1e2f3a4b5c";
        let replacement = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6d";
        let path = format!("/api/custom-role/{deleted}/");
        let (base_url, fake) = spawn_fake(vec![(
            Method::DELETE,
            path.as_str(),
            vec![Reply::ok(json!({}))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "custom-role",
                "delete",
                deleted,
                "--workflows-run-as",
                "CustomRole",
                "--workflows-run-as-custom-role-id",
                replacement,
                "--force",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            out.stdout,
            format!("Custom Role {deleted} deleted successfully.")
        );
        assert_eq!(
            fake.bodies(Method::DELETE, &path).await,
            [json!({
                "miscDataProps": {
                    "workflowsRunAs": "CustomRole",
                    "workflowsRunAsCustomRoleId": replacement,
                }
            })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn unconfirmed_interactive_delete_is_cancelled_as_json(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let mut rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        rt.stdout_is_tty = true;
        rt.stdin_is_tty = true;
        rt.prompter = SharedPrompter(crate::prompt::ScriptedPrompter::new(&["n"]));

        let out = run_cli(
            &args(&["oneuptime", "incident", "delete", "i1", "--json"]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&out.stdout)?,
            json!({ "_id": "i1", "deleted": false, "cancelled": true })
        );
        Ok(())
    }

    #[tokio::test]
    async fn delete_of_a_missing_record_points_at_list() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _fake) = spawn_fake(vec![(
            Method::DELETE,
            "/api/incident/gone/",
            vec![Reply::status(
                StatusCode::NOT_FOUND,
                json!({ "error": "Incident does not exist" }),
            )],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        assert_fails(
            &rt,
            &["incident", "delete", "gone", "--force"],
            CliExitCode::NotFound,
            "Not found: API error (404): Incident does not exist\n`oneuptime incident list` shows the ones this key may read.",
        )
        .await;
        Ok(())
    }

    #[tokio::test]
    async fn count_by_group_sends_the_query_and_prints_groups(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, fake) = spawn_fake(vec![(
            Method::POST,
            "/api/incident/count-by-group",
            vec![Reply::ok(json!({
                "groups": [{ "values": { "currentIncidentStateId": "s1" }, "count": 3 }],
                "hasMore": false,
            }))],
        )])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "count-by-group",
                "--group-by",
                "currentIncidentStateId",
                "--query",
                "{\"title\":\"Disk full\"}",
                "-o",
                "table",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            out.stdout.lines().collect::<Vec<_>>(),
            [
                "┌───────┬────────────────────────┐",
                "│ count │ currentIncidentStateId │",
                "├───────┼────────────────────────┤",
                "│ 3     │ s1                     │",
                "└───────┴────────────────────────┘",
            ]
        );
        // Not truncated, so no warning.
        assert_eq!(out.stderr, "");
        assert_eq!(
            fake.bodies(Method::POST, "/api/incident/count-by-group")
                .await,
            [json!({
                "query": { "title": "Disk full" },
                "groupBy": ["currentIncidentStateId"],
            })]
        );

        // Non-groupable field is refused locally with Node's message before hitting the server.
        let bad = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "count-by-group",
                "--group-by",
                "title",
            ]),
            &rt,
        )
        .await;
        assert_eq!(bad.exit_code, CliExitCode::GeneralError);
        assert!(
            bad.stderr
                .contains("incident can't be counted by \"title\". Group by one of these:"),
            "unexpected stderr: {}",
            bad.stderr
        );

        // team-member update must reject --user-email (create-only flag).
        let upd_bad = run_cli(
            &args(&[
                "oneuptime",
                "team-member",
                "update",
                INCIDENT_ID,
                "--user-email",
                "a@example.com",
            ]),
            &rt,
        )
        .await;
        assert_eq!(upd_bad.exit_code, CliExitCode::GeneralError);
        assert!(
            upd_bad.stderr.contains("unknown option '--user-email'"),
            "unexpected stderr: {}",
            upd_bad.stderr
        );
        Ok(())
    }

    const INCIDENT_ID: &str = "0b1c2d3e-4f50-4617-8899-aabbccddeeff";

    #[tokio::test]
    async fn add_note_defaults_to_an_internal_note() -> Result<(), Box<dyn std::error::Error>> {
        let item_path = format!("/api/incident/{INCIDENT_ID}/get-item");
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                item_path.as_str(),
                vec![Reply::ok(
                    json!({ "_id": INCIDENT_ID, "currentIncidentStateId": "s1" }),
                )],
            ),
            (
                Method::POST,
                "/api/incident-internal-note",
                vec![Reply::ok(json!({ "_id": "n1" }))],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let text = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "add-note",
                INCIDENT_ID,
                "--note",
                "  Rolled back  ",
            ]),
            &rt,
        )
        .await;
        assert_eq!(text.exit_code, CliExitCode::Success, "{}", text.stderr);
        assert_eq!(
            text.stdout,
            format!("Added the note to Incident {INCIDENT_ID}. Only the people who can see the Incident can read it.")
        );

        let structured = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "add-note",
                INCIDENT_ID,
                "--note",
                "Paged",
                "--json",
            ]),
            &rt,
        )
        .await;
        assert_eq!(
            structured.exit_code,
            CliExitCode::Success,
            "{}",
            structured.stderr
        );
        assert_eq!(
            serde_json::from_str::<Value>(&structured.stdout)?,
            json!({ "_id": "n1", "recordId": INCIDENT_ID, "visibility": "internal" })
        );

        assert_eq!(
            fake.bodies(Method::POST, "/api/incident-internal-note")
                .await,
            [
                // Node sends the note as given.
                json!({ "data": { "incidentId": INCIDENT_ID, "note": "  Rolled back  " } }),
                json!({ "data": { "incidentId": INCIDENT_ID, "note": "Paged" } }),
            ]
        );
        Ok(())
    }

    /// `resolveRecordId`'s refusals, the queries it sends, the answers it reads an ID from,
    /// and a UUID taken as it is: the results Node's own resolveRecordId gave.
    #[tokio::test]
    async fn friendly_ids_are_resolved_and_refused_as_node_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let none = || Reply::ok(json!({ "data": [] }));
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                "/api/incident/get-list",
                vec![
                    none(),
                    none(),
                    none(),
                    none(),
                    Reply::ok(json!([{ "_id": { "_type": "ObjectID", "value": "w1" } }])),
                    Reply::ok(json!({ "data": [{ "_id": { "_id": "w2" } }] })),
                    Reply::ok(json!({ "data": [{ "_id": 5 }] })),
                    Reply::ok(json!({ "data": {} })),
                ],
            ),
            (
                Method::POST,
                "/api/incident-internal-note",
                vec![Reply::ok(json!({ "_id": "n1" }))],
            ),
        ])
        .await?;
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let not_found = |id: &str| {
            format!(
                "Error: No Incident found with ID \"{id}\". Run `oneuptime incident list` to see available records."
            )
        };
        let not_valid = |id: &str| {
            format!(
                "Error: \"{id}\" is not a valid ID. Pass a UUID (like 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11) or friendly ID (like INC-18): `oneuptime incident list` shows them."
            )
        };
        let huge = "9".repeat(400);
        let mut refusals = vec![
            ("INC-99", not_found("INC-99")),
            (" inc-99 ", not_found("inc-99")),
            ("#007", not_found("#007")),
            ("18446744073709551616", not_found("18446744073709551616")),
        ];
        for id in [
            "#0",
            "0",
            "INC_18",
            " x ",
            "A-1-2",
            &huge,
            "\u{ff11}\u{ff18}",
        ] {
            refusals.push((id, not_valid(id)));
        }
        for (id, stderr) in &refusals {
            assert_fails(
                &rt,
                &["incident", "acknowledge", id],
                CliExitCode::GeneralError,
                stderr,
            )
            .await;
        }
        let lookups = fake.bodies(Method::POST, "/api/incident/get-list").await;
        assert_eq!(
            lookups.first(),
            Some(&json!({
                "query": { "incidentNumberWithPrefix": "INC-99" },
                "select": { "_id": true },
                "skip": 0,
                "limit": 1,
                "sort": {}
            }))
        );
        let queries: Vec<&Value> = lookups.iter().map(|body| &body["query"]).collect();
        assert_eq!(
            queries,
            [
                &json!({ "incidentNumberWithPrefix": "INC-99" }),
                &json!({ "incidentNumberWithPrefix": "INC-99" }),
                &json!({ "incidentNumber": 7 }),
                &json!({ "incidentNumber": 18_446_744_073_709_552_000.0 }),
            ]
        );

        // add-note takes friendly IDs too; the ID is read from a list or its `data`, as text
        // or wrapped, and an answer without one finds nothing.
        fn note(id: &str) -> Vec<&str> {
            vec!["incident", "add-note", id, "--note", "Seen"]
        }
        for _ in 0..2 {
            let mut argv = vec!["oneuptime"];
            argv.extend(note("#5"));
            let out = run_cli(&args(&argv), &rt).await;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        }
        for _ in 0..2 {
            assert_fails(
                &rt,
                &note("#5"),
                CliExitCode::GeneralError,
                &not_found("#5"),
            )
            .await;
        }
        let uuid = "6F1C2A40-3B1E-4C55-9A0B-3E2F8D7C1A11";
        let padded = format!("{uuid} ");
        let mut argv = vec!["oneuptime"];
        argv.extend(note(&padded));
        let out = run_cli(&args(&argv), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        let noted: Vec<Value> = fake
            .bodies(Method::POST, "/api/incident-internal-note")
            .await
            .iter()
            .map(|body| body["data"]["incidentId"].clone())
            .collect();
        assert_eq!(noted, [json!("w1"), json!("w2"), json!(uuid)]);
        assert_eq!(
            fake.bodies(Method::POST, "/api/incident/get-list")
                .await
                .len(),
            8
        );
        Ok(())
    }

    /// REGRESSION (#14472, finding 12): a log line named its service by ID and was never
    /// painted, a service name no service has exited 3 with "API error (404)", and
    /// `--interval 0.5` was refused.
    #[tokio::test]
    async fn logs_name_the_service_paint_the_line_and_take_a_fractional_interval(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/api/service/get-list",
                post(|| async {
                    Json(json!({ "data": [{ "_id": "svc-1", "name": "Checkout" }] }))
                }),
            )
            .route(
                "/api/logs/get-list",
                post(|| async {
                    Json(json!({ "data": [
                        { "time": { "_type": "DateTime", "value": "2026-12-12T12:04:55.000Z" }, "severityText": "error", "primaryEntityId": "svc-1", "body": "card declined" },
                        { "time": "2026-12-12T12:04:50.000Z", "primaryEntityId": "svc-2", "body": "started" }
                    ] }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), &base_url)?;

        let plain = run_cli(
            &args(&["oneuptime", "logs", "--service", "checkout", "-o", "table"]),
            &rt,
        )
        .await;
        assert_eq!(plain.exit_code, CliExitCode::Success, "{}", plain.stderr);
        assert_eq!(
            plain.stdout,
            "2026-12-12T12:04:50.000Z [INFO] [svc-2] started\n2026-12-12T12:04:55.000Z [ERROR] [Checkout] card declined"
        );

        let mut painted_rt = env_runtime(dir.path(), &base_url)?;
        painted_rt.env = EnvSource::from_pairs([
            ("HOME", dir.path().to_str().ok_or("utf8")?),
            ("ONEUPTIME_URL", base_url.as_str()),
            ("ONEUPTIME_API_KEY", "test-key-123456"),
            ("FORCE_COLOR", "1"),
        ]);
        let painted = run_cli(
            &args(&["oneuptime", "logs", "--service", "checkout", "-o", "table"]),
            &painted_rt,
        )
        .await;
        assert!(
            painted.stdout.ends_with(
                "\x1b[90m2026-12-12T12:04:55.000Z\x1b[39m [\x1b[31mERROR\x1b[39m] [\x1b[36mCheckout\x1b[39m] card declined"
            ),
            "{:?}",
            painted.stdout
        );

        let unknown = run_cli(&args(&["oneuptime", "logs", "--service", "billing"]), &rt).await;
        assert_eq!(unknown.exit_code, CliExitCode::NotFound);
        assert!(
            unknown.stderr.starts_with(
                "Not found: Service \"billing\" not found. Run `oneuptime service list` to see available services."
            ),
            "{}",
            unknown.stderr
        );

        let fraction = run_cli(
            &args(&[
                "oneuptime",
                "logs",
                "--follow",
                "--interval",
                "0.5",
                "-o",
                "json",
            ]),
            &{
                let mut follow_rt = env_runtime(dir.path(), &base_url)?;
                follow_rt.follow_max_polls = Some(1);
                follow_rt
            },
        )
        .await;
        assert_eq!(
            fraction.exit_code,
            CliExitCode::Success,
            "{}",
            fraction.stderr
        );
        let refused = run_cli(
            &args(&["oneuptime", "logs", "--follow", "--interval", "0"]),
            &rt,
        )
        .await;
        assert_eq!(refused.exit_code, CliExitCode::GeneralError);
        assert!(
            refused
                .stderr
                .contains("Invalid --interval value \"0\". Provide a positive number of seconds."),
            "{}",
            refused.stderr
        );
        Ok(())
    }

    #[tokio::test]
    async fn logs_follow_streams_deduplicates_handles_429_and_stops_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let poll_count = Arc::new(AtomicUsize::new(0));
        let seen_cursors = Arc::new(Mutex::new(Vec::<String>::new()));
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

        let pc = Arc::clone(&poll_count);
        let sc = Arc::clone(&seen_cursors);
        let tx = stop_tx.clone();
        let app = Router::new().route(
            "/api/logs/get-list",
            post(move |Json(body): Json<Value>| {
                let pc = Arc::clone(&pc);
                let sc = Arc::clone(&sc);
                let tx = tx.clone();
                async move {
                    if let Some(c) = body
                        .get("query")
                        .and_then(|q| q.get("time"))
                        .and_then(|t| t.get("value"))
                        .and_then(Value::as_str)
                    {
                        if let Ok(mut guard) = sc.lock() {
                            guard.push(c.to_string());
                        }
                    }
                    let n = pc.fetch_add(1, Ordering::SeqCst);
                    match n {
                        // Poll 1: initial two lines + Date header advancing cursor
                        0 => (
                            StatusCode::OK,
                            [("date", "Sat, 12 Dec 2026 12:05:00 GMT")],
                            Json(json!({
                                "data": [
                                    {"time": "2026-12-12T12:04:55Z", "timeUnixNano": "200", "severityText": "ERROR", "primaryEntityId": "svc-1", "body": "second"},
                                    {"time": "2026-12-12T12:04:50Z", "timeUnixNano": "100", "severityText": "INFO", "primaryEntityId": "svc-1", "body": "first"}
                                ]
                            })),
                        )
                            .into_response(),
                        // Poll 2: HTTP 429 with Retry-After -> must back off and retry, NOT fail
                        1 => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [("retry-after", "1")],
                            Json(json!({"error": "rate limited"})),
                        )
                            .into_response(),
                        // Poll 3: duplicate line ("200") + brand-new line ("300"), then signal stop
                        _ => {
                            let _ = tx.send(true);
                            (
                                StatusCode::OK,
                                [("date", "Sat, 12 Dec 2026 12:06:00 GMT")],
                                Json(json!({
                                    "data": [
                                        {"time": "2026-12-12T12:05:10Z", "timeUnixNano": "300", "severityText": "WARN", "primaryEntityId": "svc-1", "body": "third"},
                                        {"time": "2026-12-12T12:04:55Z", "timeUnixNano": "200", "severityText": "ERROR", "primaryEntityId": "svc-1", "body": "second"}
                                    ]
                                })),
                            )
                                .into_response()
                        }
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempdir()?;
        let (live_stdout, streamed_lines) = LiveStdout::kept();
        let mut rt = env_runtime(dir.path(), &base_url)?;
        rt.retry_wait_unit = Duration::from_millis(1);
        rt.live_stdout = live_stdout;
        rt.follow_stop = Some(stop_rx);
        rt.follow_max_polls = None;

        let out = run_cli(
            &args(&[
                "oneuptime",
                "logs",
                "--since",
                "2026-12-12T12:00:00Z",
                "--follow",
                "--interval",
                "1",
                "--json",
            ]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "stderr={}", out.stderr);
        assert_eq!(poll_count.load(Ordering::SeqCst), 3);

        // Exactly 3 unique NDJSON lines streamed in chronological order (duplicate "200" suppressed!)
        let lines: Vec<String> = streamed_lines.lock().map_err(|_| "lock")?.clone();
        assert_eq!(lines.len(), 3, "{lines:?}");
        let bodies: Vec<String> = lines
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| v.get("body").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert_eq!(bodies, vec!["first", "second", "third"]);

        // Verify cursor advanced from server Date header minus 30s overlap on poll 2+
        let cursors = seen_cursors.lock().map_err(|_| "lock")?.clone();
        assert_eq!(cursors.len(), 3);
        assert!(cursors[1].starts_with("2026-12-12T12:04:30"), "{cursors:?}");
        Ok(())
    }

    /// The words bash's completion of `oneuptime` offers for `words`, the last of them the
    /// word being completed, with `home` as the home folder.
    fn bash_completes(
        script: &str,
        home: &std::path::Path,
        words: &[&str],
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let quoted: Vec<String> = words.iter().map(|word| format!("'{word}'")).collect();
        let program = format!(
            "{script}\nCOMP_WORDS=({}); COMP_CWORD={}; _oneuptime_completions; printf '%s\\n' \"${{COMPREPLY[@]}}\"",
            quoted.join(" "),
            words.len() - 1
        );
        let out = std::process::Command::new("bash")
            .args(["--norc", "--noprofile", "-c", &program])
            .env("HOME", home)
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// `completion bash` completes each level of a command line, and the contexts saved
    /// after the script was written.
    #[tokio::test]
    async fn bash_completion_offers_the_words_each_level_takes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let out = run_cli(&args(&["oneuptime", "completion", "bash"]), &rt).await;
        assert_eq!(
            (out.exit_code, out.stderr.as_str()),
            (CliExitCode::Success, "")
        );
        let script = out.stdout;
        let home = dir.path();
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "whoa"])?,
            ["whoami"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "-o", "y"])?,
            ["yaml"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "completion", "f"])?,
            ["fish"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "context", "u"])?,
            ["use"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "dbt", "u"])?,
            ["upload"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "incident", "a"])?,
            ["acknowledge", "add-note"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "label", "c"])?,
            ["create", "count", "count-by-group"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "incident", "list", "--a"])?,
            ["--all", "--api-key"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "login", "--s"])?,
            ["--skip-verify"]
        );

        // The contexts are read from the config as bash completes, with jq or node.
        let reader = std::process::Command::new("sh")
            .args(["-c", "command -v jq || command -v node"])
            .output()?;
        if reader.stdout.is_empty() {
            eprintln!("neither jq nor node is on PATH: the saved contexts are not completed");
            return Ok(());
        }
        assert!(bash_completes(&script, home, &["oneuptime", "--context", ""])?.is_empty());
        std::fs::create_dir_all(home.join(".oneuptime"))?;
        std::fs::write(
            home.join(".oneuptime").join("config.json"),
            r#"{"currentContext":"prod","contexts":{"prod":{"name":"prod"},"staging":{"name":"staging"}},"defaults":{}}"#,
        )?;
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "--context", ""])?,
            ["prod", "staging"]
        );
        assert_eq!(
            bash_completes(&script, home, &["oneuptime", "context", "use", "s"])?,
            ["staging"]
        );
        Ok(())
    }

    /// `completion` refuses a shell it has no script for, naming it as given.
    #[tokio::test]
    async fn completion_refuses_other_shells() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let out = run_cli(&args(&["oneuptime", "completion", " CSH "]), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::GeneralError);
        assert_eq!(
            out.stderr,
            "Error: Unsupported shell \" CSH \". Supported shells: bash, zsh, fish, powershell."
        );
        // Any case, and space around it, are read as the shell.
        let out = run_cli(&args(&["oneuptime", "completion", " Fish "]), &rt).await;
        assert!(out.stdout.starts_with("# Fish completion for oneuptime\n"));
        Ok(())
    }

    /// `oneuptime <resource> create --help` and `update --help`: commander's help, wrapped
    /// to 80 columns, with a line for every field flag, in Node's words.
    #[tokio::test]
    async fn create_and_update_help_list_every_field_flag() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let out = run_cli(&args(&["oneuptime", "incident", "create", "--help"]), &rt).await;
        assert_eq!(
            (out.exit_code, out.stderr.as_str()),
            (CliExitCode::Success, "")
        );
        // As Node's `@oneuptime/cli` 18.7.0 printed them.
        for lines in [
            "Usage: oneuptime incident create [options]\n\nCreate a new Incident\n\nOptions:\n  --data <json>                         Resource data as JSON\n  --file <path>                         Read resource data from a JSON file\n  --title <text>                        Required. Title of this incident.\n",
            "  --monitors <ids>                      List of monitors affected by this\n                                        incident. IDs separated by commas, from\n                                        `oneuptime monitor list`.\n",
            "  -o, --output <format>                 Output format; defaults to table on a\n                                        terminal, json when piped (choices:\n                                        \"json\", \"table\", \"wide\", \"yaml\")\n  --json                                Print JSON, the same as -o json\n  -h, --help                            display help for command",
        ] {
            assert!(out.stdout.contains(lines), "missing {lines:?} in\n{}", out.stdout);
        }
        // A person's flag, and the flag of their email address.
        let out = run_cli(
            &args(&["oneuptime", "team-member", "create", "--help"]),
            &rt,
        )
        .await;
        assert!(out.stdout.contains("\n  --user-id <id> "), "{}", out.stdout);
        assert!(
            out.stdout.contains("\n  --user-email <email> "),
            "{}",
            out.stdout
        );

        // Every resource's create and update help names each of its field flags.
        for resource in build_resource_catalog() {
            for (sub, op) in [
                ("create", FieldFlagOperation::Create),
                ("update", FieldFlagOperation::Update),
            ] {
                if !resource.operations.iter().any(|operation| operation == sub) {
                    continue;
                }
                let help = resource_subcommand_help(
                    &resource,
                    sub,
                    resource_command(&resource, sub),
                    80,
                    HelpWidths { out: 80, err: 80 },
                );
                for option in field_flag_options_for(&resource, op) {
                    assert!(
                        help.contains(&format!("\n  {} ", option.flags))
                            || help.contains(&format!("\n  {}\n", option.flags)),
                        "{} {sub}: {} missing from\n{help}",
                        resource.name,
                        option.flags
                    );
                }
            }
        }
        Ok(())
    }

    /// `oneuptime <resource> fields -o json` has the keys of Node's `ResourceDescription`,
    /// in its order, for every resource.
    #[tokio::test]
    async fn fields_json_has_nodes_keys_for_every_resource(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
        let top = [
            "resource",
            "singularName",
            "pluralName",
            "type",
            "apiPath",
            "commands",
            "fields",
        ];
        let field = [
            "name",
            "title",
            "type",
            "description",
            "required",
            "create",
            "update",
            "read",
            "flag",
            "emailFlag",
            "relatedResource",
        ];
        // The keys at an indent, in the order they are written.
        let keys_at = |text: &str, indent: usize| -> Vec<String> {
            let prefix = format!("{}\"", " ".repeat(indent));
            text.lines()
                .filter_map(|line| line.strip_prefix(prefix.as_str()))
                .filter_map(|rest| rest.split_once("\":").map(|(key, _)| key.to_string()))
                .collect()
        };
        for resource in build_resource_catalog() {
            let out = run_cli(
                &args(&["oneuptime", &resource.name, "fields", "-o", "json"]),
                &rt,
            )
            .await;
            assert_eq!(out.exit_code, CliExitCode::Success, "{}", resource.name);
            let value: Value = serde_json::from_str(&out.stdout)?;
            let count = value["fields"].as_array().map_or(0, Vec::len);
            assert!(count > 0, "{} has no fields", resource.name);
            assert_eq!(keys_at(&out.stdout, 2), top, "{}", resource.name);
            assert_eq!(
                keys_at(&out.stdout, 6),
                field.repeat(count),
                "{}",
                resource.name
            );
            assert_eq!(value["resource"], json!(resource.name));
        }

        // The table: what the resource's commands are, a row for each field, and how to
        // set the fields with no flag.
        let out = run_cli(&args(&["oneuptime", "label", "fields", "-o", "table"]), &rt).await;
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(
            lines.get(..4),
            Some(
                [
                    "Labels: oneuptime label list, get, create, update, delete, count, count-by-group, fields",
                    "",
                    lines[2],
                    "│ Field                   │ Flag          │ Type      │ Required │ Writes         │ Description                                                  │",
                ]
                .as_slice()
            )
        );
        assert!(out.stdout.contains("\n│ name                    │ --name        │ Text      │ yes      │ create, update │ Any friendly name of this object                             │\n"));
        // Every field a label is written with has a flag.
        assert!(lines.last().is_some_and(|line| line.starts_with('└')));
        let out = run_cli(&args(&["oneuptime", "file", "fields", "-o", "table"]), &rt).await;
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(
            lines.get(lines.len() - 2..),
            Some(
                [
                    "",
                    "A field without a flag is set in --data, such as --data '{\"<field>\": <value>}'."
                ]
                .as_slice()
            )
        );
        Ok(())
    }
}
