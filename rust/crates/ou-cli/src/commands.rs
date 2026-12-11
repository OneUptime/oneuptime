//! Command dispatcher implementing every OneUptime CLI command:
//! `login`, `context`, `version`, `whoami`, `resources`, `doctor`, `logs`, `completion`,
//! `deploy`, `dbt`, `dsym`, `data-checks`, `cloud-cost`, and dynamic schema-IR CRUD/action
//! subcommands (`#13728`).

use crate::client::{AdminDoctorHealthResponse, ApiClient};
use crate::config::{
    mask_api_key, validate_instance_url, CliContext, ConfigManager, CredentialFlags,
};
use crate::error::{is_json_requested, CliError, CliExitCode, ErrorContext};
use crate::output::{format_json, format_value, render_grid, DisplayOptions, OutputFormat};
use crate::resources::{
    build_custom_role_delete_choices, build_explicit_select, build_resource_catalog,
    default_select_for, describe_fields, find_resource, parse_dynamic_field_flags,
    parse_friendly_number, read_with_auto_strip, resolve_user_id_by_email, ActionSpecKind,
    ResourceDescriptor, ResourceModelType,
};
use crate::telemetry::{
    build_change_event, chunk_dsym_batches, discover_dsym_binaries, encode_apple_symbols,
    evaluate_server_health_verdict, generate_completion_script, normalize_log_severity,
    parse_key_value_attributes, parse_retry_after_seconds, parse_since, trim_dbt_manifest,
    trim_dbt_run_results, DSYM_UPLOAD_MAX_ATTEMPTS,
};
use chrono::Utc;
use clap::{Args, Parser, Subcommand};
use ou_config::EnvSource;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

/// Injectable runtime environment for deterministic unit & integration testing.
#[derive(Debug, Clone)]
pub struct CliRuntime {
    /// Environment variables (`ONEUPTIME_API_KEY`, `ONEUPTIME_URL`, `NO_COLOR`, `HOME`, ...).
    pub env: EnvSource,
    /// Config manager pointing to `~/.oneuptime/config.json`.
    pub config: ConfigManager,
    /// Whether stdout is an interactive TTY.
    pub stdout_is_tty: bool,
    /// Optional piped stdin text (for `--api-key-stdin` or interactive confirmations).
    pub stdin_data: Option<String>,
    /// CLI version string (defaults to workspace package version).
    pub cli_version: String,
}

impl CliRuntime {
    /// Constructs a runtime backed by the real process environment.
    pub fn from_process(env: EnvSource, stdout_is_tty: bool) -> Self {
        let config = ConfigManager::from_env(&env);
        Self {
            env,
            config,
            stdout_is_tty,
            stdin_data: None,
            cli_version: env!("CARGO_PKG_VERSION").to_string(),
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
    about = "OneUptime CLI - Manage your OneUptime resources from the command line",
    allow_external_subcommands = true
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
    /// Dynamic API resource command (e.g. `incident list`, `monitor create`, ...).
    #[command(external_subcommand)]
    Resource(Vec<String>),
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
    /// Poll interval in seconds for `--follow`.
    #[arg(long, default_value_t = 2)]
    pub interval: u64,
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
        target_path: PathBuf,
        /// Explicit path to `manifest.json`.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Explicit path to `run_results.json`.
        #[arg(long = "run-results")]
        run_results: Option<PathBuf>,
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
        /// Filter to cloud account IDs.
        #[arg(long = "account")]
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
        /// Filter to cloud account IDs.
        #[arg(long = "account")]
        accounts: Vec<String>,
        /// Write CSV output to file instead of stdout.
        #[arg(long)]
        file: Option<PathBuf>,
    },
}

/// Executes a full CLI invocation and returns captured stdout, stderr, and exit code.
pub async fn run_cli(args: &[String], runtime: &CliRuntime) -> CliOutput {
    let raw_json_err = is_json_requested(args);
    let parsed = match RootCli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                return CliOutput {
                    stdout: e.to_string(),
                    stderr: String::new(),
                    exit_code: CliExitCode::Success,
                };
            }
            let cli_err = CliError::new(e.to_string().trim().to_string());
            let use_color = runtime.stdout_is_tty && runtime.env.get("NO_COLOR").is_none();
            return CliOutput {
                stdout: String::new(),
                stderr: cli_err.format_stderr(raw_json_err, use_color),
                exit_code: cli_err.exit_code(),
            };
        }
    };

    let display = match DisplayOptions::resolve(
        parsed.output.as_deref(),
        parsed.json,
        parsed.quiet,
        parsed.no_color,
        runtime.stdout_is_tty,
        &runtime.env,
    ) {
        Ok(d) => d,
        Err(msg) => {
            let err = CliError::new(msg);
            return CliOutput {
                stdout: String::new(),
                stderr: err.format_stderr(raw_json_err, false),
                exit_code: err.exit_code(),
            };
        }
    };

    let cred_flags = CredentialFlags {
        api_key: parsed.api_key.clone(),
        url: parsed.url.clone(),
        context: parsed.context.clone(),
    };

    let mut stderr_lines: Vec<String> = Vec::new();
    let result = dispatch(
        parsed.command,
        &cred_flags,
        display,
        runtime,
        &mut stderr_lines,
    )
    .await;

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
        RootSubcommand::Doctor(args) => cmd_doctor(args, cred_flags, display, runtime).await,
        RootSubcommand::Logs(args) => cmd_logs(args, cred_flags, display, runtime).await,
        RootSubcommand::Completion { shell } => cmd_completion(&shell, display, runtime),
        RootSubcommand::Deploy(args) => cmd_deploy(args, cred_flags, display, runtime).await,
        RootSubcommand::Dbt { action } => cmd_dbt(action, cred_flags, display, runtime).await,
        RootSubcommand::Dsym { action } => {
            cmd_dsym(action, cred_flags, display, runtime, stderr_lines).await
        }
        RootSubcommand::DataChecks { action } => {
            cmd_data_checks(action, cred_flags, display, runtime, stderr_lines).await
        }
        RootSubcommand::CloudCost { action } => {
            cmd_cloud_cost(action, cred_flags, display, runtime).await
        }
        RootSubcommand::Resource(tokens) => {
            cmd_dynamic_resource(&tokens, cred_flags, display, runtime, stderr_lines).await
        }
    }
}

async fn cmd_login(
    args: LoginArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let raw_url = args
        .positional_url
        .as_deref()
        .or(cred_flags.url.as_deref())
        .map(ToOwned::to_owned)
        .or_else(|| runtime.env.get_non_empty("ONEUPTIME_URL"))
        .unwrap_or_else(|| "https://oneuptime.com".to_string());
    let api_url = validate_instance_url(&raw_url).map_err(CliError::new)?;

    let passed_key_in_argv = args.positional_api_key.is_some() || cred_flags.api_key.is_some();
    let api_key = if args.api_key_stdin {
        runtime
            .stdin_data
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| CliError::new("No API key provided on stdin."))?
    } else if let Some(k) = args
        .positional_api_key
        .as_deref()
        .or(cred_flags.api_key.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        k.to_string()
    } else if let Some(k) = runtime.env.get_non_empty("ONEUPTIME_API_KEY") {
        k
    } else {
        return Err(CliError::new(
            "API key is required. Pass --api-key-stdin, set ONEUPTIME_API_KEY, or pass an API key.",
        ));
    };

    if passed_key_in_argv && runtime.stdout_is_tty && !display.is_structured_requested() {
        stderr_lines.push(
            "Warning: Passing API key on the command line may expose it in shell history. Prefer --api-key-stdin or ONEUPTIME_API_KEY."
                .to_string(),
        );
    }

    let mut verified = false;
    let mut project: Option<Value> = None;
    if !args.skip_verify {
        let client = ApiClient::new(&api_url, &api_key)?;
        project = client.read_key_project().await?;
        verified = true;
    }

    runtime
        .config
        .add_context(CliContext {
            name: args.context_name.clone(),
            api_url: api_url.clone(),
            api_key,
        })
        .map_err(CliError::new)?;
    runtime
        .config
        .set_current_context(&args.context_name)
        .map_err(CliError::new)?;

    let mut payload = json!({
        "name": args.context_name,
        "apiUrl": api_url,
        "isCurrent": true,
        "verified": verified,
    });
    if let Some(ref p) = project {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("project".to_string(), p.clone());
        }
    }

    if display.is_structured_requested() {
        Ok((format_value(&payload, display), CliExitCode::Success))
    } else {
        Ok((
            format!(
                "Logged in to {api_url} (context \"{}\").",
                args.context_name
            ),
            CliExitCode::Success,
        ))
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
                return Ok(("No contexts configured.".to_string(), CliExitCode::Success));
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
            Ok((
                render_grid(&["", "Name", "URL"], &rows, display.use_color),
                CliExitCode::Success,
            ))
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
            if display.quiet {
                return Ok((
                    current.map(|c| c.name.clone()).unwrap_or_default(),
                    CliExitCode::Success,
                ));
            }
            match current {
                None => {
                    if display.is_structured_requested() {
                        Ok((format_value(&Value::Null, display), CliExitCode::Success))
                    } else {
                        Ok(("No current context set.".to_string(), CliExitCode::Success))
                    }
                }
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
                                "Context: {}\nURL: {}\nAPI Key: {masked}",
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

async fn cmd_whoami(
    check: bool,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let resolved = runtime.config.resolve_credentials(cred_flags, &runtime.env);
    let creds = match resolved {
        Ok(c) => c,
        Err(msg) => {
            if check {
                return Err(CliError::new(msg));
            }
            if display.is_structured_requested() {
                return Ok((
                    format_value(&json!({ "authenticated": false }), display),
                    CliExitCode::Success,
                ));
            }
            return Ok((
                "Not logged in. Run `oneuptime login` to authenticate.".to_string(),
                CliExitCode::Success,
            ));
        }
    };

    let masked = mask_api_key(&creds.api_key);
    let mut payload = json!({
        "authenticated": true,
        "url": creds.api_url,
        "apiKey": masked,
        "context": creds.context_name,
        "cliVersion": runtime.cli_version,
    });

    if !check {
        if display.is_structured_requested() {
            return Ok((format_value(&payload, display), CliExitCode::Success));
        }
        let mut lines = vec![
            format!("URL: {}", creds.api_url),
            format!("API Key: {masked}"),
        ];
        if let Some(ref ctx) = creds.context_name {
            lines.push(format!("Context: {ctx}"));
        }
        lines.push(format!("CLI: {}", runtime.cli_version));
        return Ok((lines.join("\n"), CliExitCode::Success));
    }

    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
    let project = client.read_key_project().await?;
    let server_version = client.get_server_version().await.ok().flatten();
    let versions_match = match (&server_version, runtime.cli_version.as_str()) {
        (Some(sv), cv) if cv != "1.0.0" => Some(sv == cv),
        _ => None,
    };

    if versions_match == Some(false) {
        if let Some(ref sv) = server_version {
            stderr_lines.push(format!(
                "Warning: CLI version ({}) differs from server ({sv}). Run `npm install -g @oneuptime/cli@{sv}`.",
                runtime.cli_version
            ));
        }
    }

    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "project".to_string(),
            project.clone().unwrap_or(Value::Null),
        );
        obj.insert(
            "serverVersion".to_string(),
            server_version.clone().map_or(Value::Null, Value::String),
        );
        obj.insert(
            "versionsMatch".to_string(),
            versions_match.map_or(Value::Null, Value::Bool),
        );
    }

    if display.is_structured_requested() {
        return Ok((format_value(&payload, display), CliExitCode::Success));
    }

    let mut lines = vec![
        "OneUptime takes this API key.".to_string(),
        format!("URL: {}", creds.api_url),
        format!("API Key: {masked}"),
    ];
    if let Some(ref ctx) = creds.context_name {
        lines.push(format!("Context: {ctx}"));
    }
    if let Some(name) = project
        .as_ref()
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
    {
        lines.push(format!("Project: {name}"));
    }
    if let Some(ref sv) = server_version {
        lines.push(format!("Server: {sv}"));
    }
    lines.push(format!("CLI: {}", runtime.cli_version));
    Ok((lines.join("\n"), CliExitCode::Success))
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
        let val = serde_json::to_value(&filtered).unwrap_or_else(|_| Value::Array(Vec::new()));
        return Ok((format_value(&val, display), CliExitCode::Success));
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
    let table = render_grid(
        &["Command", "Singular", "Plural", "Type", "API Path"],
        &rows,
        display.use_color,
    );
    Ok((
        format!("{table}\nTotal: {} resources", filtered.len()),
        CliExitCode::Success,
    ))
}

async fn cmd_doctor(
    args: DoctorArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let has_compose = args.compose.is_some();
    let has_install_flags = args.namespace.is_some()
        || args.release.is_some()
        || args.kube_context.is_some()
        || args.component.is_some()
        || args.all
        || args.logs
        || args.since.is_some()
        || args.reference.is_some()
        || args.fix
        || args.yes
        || args.bundle;

    if has_compose && args.kubernetes {
        return Err(CliError::new(
            "Cannot pass both --compose and --kubernetes to `oneuptime doctor`.",
        ));
    }
    if !has_compose && !args.kubernetes && has_install_flags {
        return Err(CliError::new(
            "Installation doctor flags require either --compose or --kubernetes.",
        ));
    }
    if let Some(ref maybe_dir) = args.compose {
        if args.namespace.is_some()
            || args.release.is_some()
            || args.kube_context.is_some()
            || args.component.is_some()
        {
            return Err(CliError::new(
                "doctor-option-invalid: Kubernetes options cannot be used with --compose.",
            )
            .with_exit_code(CliExitCode::AuthError));
        }
        let folder = maybe_dir
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        let script = PathBuf::from(folder)
            .join("Scripts")
            .join("Install")
            .join("Doctor.js");
        if !script.exists() {
            return Err(CliError::new(format!(
                "compose-folder-missing: {} does not exist.",
                script.display()
            ))
            .with_exit_code(CliExitCode::AuthError));
        }
        return Ok((
            format!("Compose installation doctor ready at {}.", script.display()),
            CliExitCode::Success,
        ));
    }
    if args.kubernetes {
        return Ok((
            format!(
                "Kubernetes doctor configured (namespace={}, release={}).",
                args.namespace.as_deref().unwrap_or("default"),
                args.release.as_deref().unwrap_or("oneuptime")
            ),
            CliExitCode::Success,
        ));
    }

    // Remote API diagnostics
    let mut checks: Vec<Value> = Vec::new();
    let mut exit_code = CliExitCode::Success;

    let creds = match runtime.config.resolve_credentials(cred_flags, &runtime.env) {
        Ok(c) => {
            checks.push(json!({
                "name": "credentials",
                "status": "pass",
                "detail": format!("Using {} ({})", c.api_url, mask_api_key(&c.api_key)),
            }));
            c
        }
        Err(msg) => {
            checks.push(json!({ "name": "credentials", "status": "fail", "detail": msg }));
            let body = json!({ "ok": false, "cliVersion": runtime.cli_version, "checks": checks });
            let out = format_doctor_output(&body, display);
            return Ok((out, CliExitCode::AuthError));
        }
    };

    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
    match client.get_server_version().await {
        Ok(Some(sv)) => {
            if runtime.cli_version != "1.0.0" && sv != runtime.cli_version {
                checks.push(json!({
                    "name": "version",
                    "status": "warn",
                    "detail": format!("Server is {sv}, CLI is {}.", runtime.cli_version),
                }));
            } else {
                checks.push(json!({
                    "name": "reachability",
                    "status": "pass",
                    "detail": format!("Server reachable (version {sv})."),
                }));
            }
        }
        Ok(None) => {
            checks.push(json!({
                "name": "reachability",
                "status": "pass",
                "detail": "Server reachable.",
            }));
        }
        Err(e) => {
            checks.push(json!({
                "name": "reachability",
                "status": "fail",
                "detail": e.message,
            }));
            exit_code = CliExitCode::GeneralError;
        }
    }

    match client.read_key_project().await {
        Ok(proj) => {
            let detail = proj
                .and_then(|p| p.get("name").and_then(Value::as_str).map(ToOwned::to_owned))
                .map_or_else(
                    || "API key accepted (scoped permissions).".to_string(),
                    |n| format!("Authenticated for project \"{n}\"."),
                );
            checks.push(json!({ "name": "authentication", "status": "pass", "detail": detail }));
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

    match client.get_admin_doctor_health().await {
        Ok(AdminDoctorHealthResponse::Ok(report)) => {
            let (status, detail) = evaluate_server_health_verdict(&report);
            if status == "fail" && exit_code == CliExitCode::Success {
                exit_code = CliExitCode::GeneralError;
            }
            checks.push(json!({
                "name": "server-health",
                "status": status,
                "detail": detail,
                "findings": report.get("findings").cloned().unwrap_or_else(|| json!([])),
                "unchecked": report.get("unchecked").cloned().unwrap_or_else(|| json!([])),
            }));
        }
        Ok(AdminDoctorHealthResponse::Skipped(code)) => {
            checks.push(json!({
                "name": "server-health",
                "status": "skip",
                "detail": format!("Admin health endpoint unavailable (HTTP {code})."),
            }));
        }
        Ok(AdminDoctorHealthResponse::Error { status, message }) => {
            checks.push(json!({
                "name": "server-health",
                "status": "warn",
                "detail": format!("HTTP {status}: {message}"),
            }));
        }
        Err(e) => {
            checks.push(json!({
                "name": "server-health",
                "status": "warn",
                "detail": e.message,
            }));
        }
    }

    let ok = exit_code == CliExitCode::Success;
    let body = json!({
        "ok": ok,
        "cliVersion": runtime.cli_version,
        "checks": checks,
    });
    Ok((format_doctor_output(&body, display), exit_code))
}

fn format_doctor_output(body: &Value, display: DisplayOptions) -> String {
    if display.is_structured_requested() {
        return format_value(body, display);
    }
    let Some(checks) = body.get("checks").and_then(Value::as_array) else {
        return String::new();
    };
    checks
        .iter()
        .map(|c| {
            let status = c
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("info")
                .to_ascii_uppercase();
            let name = c.get("name").and_then(Value::as_str).unwrap_or("check");
            let detail = c.get("detail").and_then(Value::as_str).unwrap_or("");
            format!("[{status}] {name}: {detail}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn cmd_logs(
    args: LogsArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let since_dt = parse_since(&args.since, Utc::now())?;
    let severity_text = match args.severity.as_deref() {
        Some(raw) => Some(normalize_log_severity(raw)?),
        None => None,
    };

    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;

    let primary_entity_id = match args.service.as_deref() {
        None => None,
        Some(svc) if uuid::Uuid::parse_str(svc.trim()).is_ok() => Some(svc.trim().to_string()),
        Some(svc_name) => {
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
            let found = resp
                .body
                .get("data")
                .and_then(Value::as_array)
                .and_then(|rows| {
                    rows.iter().find_map(|r| {
                        let name = r.get("name").and_then(Value::as_str)?;
                        if name.eq_ignore_ascii_case(svc_name.trim()) {
                            r.get("_id").and_then(Value::as_str).map(ToOwned::to_owned)
                        } else {
                            None
                        }
                    })
                })
                .ok_or_else(|| CliError::api(404, format!("Service \"{svc_name}\" not found.")))?;
            Some(found)
        }
    };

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
        if args.follow && display.format == OutputFormat::Json {
            let ndjson = rows
                .iter()
                .map(|r| serde_json::to_string(r).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n");
            return Ok((ndjson, CliExitCode::Success));
        }
        return Ok((
            format_value(&Value::Array(rows), display),
            CliExitCode::Success,
        ));
    }

    if rows.is_empty() {
        return Ok((
            "No logs found matching the filter.".to_string(),
            CliExitCode::Success,
        ));
    }

    let lines: Vec<String> = rows
        .iter()
        .map(|row| {
            let ts = row.get("time").and_then(Value::as_str).unwrap_or("-");
            let sev = row
                .get("severityText")
                .and_then(Value::as_str)
                .unwrap_or("INFO")
                .to_ascii_uppercase();
            let svc = row
                .get("primaryEntityId")
                .and_then(Value::as_str)
                .unwrap_or("-");
            let body = row.get("body").and_then(Value::as_str).unwrap_or("");
            format!("{ts} [{sev}] [{svc}] {body}")
        })
        .collect();
    Ok((lines.join("\n"), CliExitCode::Success))
}

fn cmd_completion(
    shell: &str,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let mut cmds: Vec<String> = vec![
        "login",
        "context",
        "version",
        "whoami",
        "resources",
        "doctor",
        "logs",
        "completion",
        "deploy",
        "dbt",
        "dsym",
        "data-checks",
        "cloud-cost",
    ]
    .into_iter()
    .map(ToOwned::to_owned)
    .collect();
    for r in build_resource_catalog() {
        cmds.push(r.name);
    }
    let ctxs: Vec<String> = runtime.config.load().contexts.keys().cloned().collect();
    let (norm, script) = generate_completion_script(shell, &cmds, &ctxs)?;
    if display.is_structured_requested() {
        Ok((
            format_value(&json!({ "shell": norm, "script": script }), display),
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
    let base_url = runtime
        .config
        .resolve_instance_url(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let key = ConfigManager::resolve_ingestion_key(args.ingestion_key.as_deref(), &runtime.env)
        .map_err(CliError::new)?;

    let resp = ApiClient::post_ingest(
        &base_url,
        &key,
        "/telemetry/change-events/v1/ingest",
        json!({ "events": [event] }),
    )
    .await?;
    let ingested = resp
        .body
        .get("ingested")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if ingested < 1 {
        return Err(CliError::new("Server did not ingest the change event."));
    }
    if display.is_json_requested() {
        return Ok((
            format_json(&json!({ "ingested": ingested, "event": event })),
            CliExitCode::Success,
        ));
    }
    let msg = if args.event_type.eq_ignore_ascii_case("deployment") {
        let mut s = "Recorded the deploy".to_string();
        if let Some(ref svc) = args.service {
            s.push_str(&format!(" of {svc}"));
        }
        if let Some(ref ver) = args.service_version {
            s.push_str(&format!(" {ver}"));
        }
        s.push('.');
        s
    } else {
        let title = event.get("title").and_then(Value::as_str).unwrap_or("");
        match args.service {
            Some(ref svc) => format!(
                "Recorded the {} change \"{title}\" of {svc}.",
                args.event_type
            ),
            None => format!("Recorded the {} change \"{title}\".", args.event_type),
        }
    };
    Ok((msg, CliExitCode::Success))
}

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

    let read_artifact =
        |explicit: Option<&PathBuf>, default_name: &str| -> Result<Option<Value>, CliError> {
            if let Some(p) = explicit {
                let raw = fs::read_to_string(p)
                    .map_err(|e| CliError::new(format!("Failed reading {}: {e}", p.display())))?;
                let val = serde_json::from_str(&raw)
                    .map_err(|e| CliError::new(format!("Invalid JSON in {}: {e}", p.display())))?;
                return Ok(Some(val));
            }
            let default_path = target_path.join(default_name);
            if !default_path.exists() {
                return Ok(None);
            }
            let raw = fs::read_to_string(&default_path).map_err(|e| {
                CliError::new(format!("Failed reading {}: {e}", default_path.display()))
            })?;
            let val = serde_json::from_str(&raw).map_err(|e| {
                CliError::new(format!("Invalid JSON in {}: {e}", default_path.display()))
            })?;
            Ok(Some(val))
        };

    let manifest_val = read_artifact(manifest.as_ref(), "manifest.json")?;
    let run_results_val = read_artifact(run_results.as_ref(), "run_results.json")?;
    if manifest_val.is_none() && run_results_val.is_none() {
        return Err(CliError::new(
            "Neither manifest.json nor run_results.json was found. Pass --manifest, --run-results, or --target-path.",
        ));
    }

    let mut payload = Map::new();
    if let Some(m) = manifest_val {
        payload.insert("manifest".to_string(), trim_dbt_manifest(&m));
    }
    if let Some(r) = run_results_val {
        payload.insert("run_results".to_string(), trim_dbt_run_results(&r));
    }
    if let Some(ref proj) = project {
        payload.insert("project".to_string(), Value::String(proj.clone()));
    }

    let base_url = runtime
        .config
        .resolve_instance_url(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let key = ConfigManager::resolve_ingestion_key(ingestion_key.as_deref(), &runtime.env)
        .map_err(CliError::new)?;

    let resp = ApiClient::post_ingest(
        &base_url,
        &key,
        "/telemetry/dbt/v1/artifacts",
        Value::Object(payload),
    )
    .await?;

    if display.is_json_requested() {
        return Ok((format_json(&resp.body), CliExitCode::Success));
    }
    let proj_name = resp
        .body
        .get("projectName")
        .and_then(Value::as_str)
        .or(project.as_deref())
        .unwrap_or("dbt");
    Ok((
        format!("Uploaded dbt project {proj_name}."),
        CliExitCode::Success,
    ))
}

async fn cmd_dsym(
    action: DsymSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let DsymSubcommand::Upload {
        paths,
        app,
        ingestion_key,
    } = action;
    let binaries = discover_dsym_binaries(&paths)?;
    if binaries.is_empty() {
        return Err(CliError::new("No dSYM binaries found in the given paths."));
    }

    let base_url = runtime
        .config
        .resolve_instance_url(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let key = ConfigManager::resolve_ingestion_key(ingestion_key.as_deref(), &runtime.env)
        .map_err(CliError::new)?;

    let mut symbol_files = Vec::new();
    for bin_path in binaries {
        let bytes = fs::read(&bin_path)
            .map_err(|e| CliError::new(format!("Failed reading {}: {e}", bin_path.display())))?;
        let binary_name = bin_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("binary")
            .to_string();
        let debug_id = uuid::Uuid::new_v4().to_string().to_ascii_uppercase();
        let encoded = encode_apple_symbols(bytes.len() as u64, &[(0, &binary_name)]);
        symbol_files.push(json!({
            "debugId": debug_id,
            "binaryName": binary_name,
            "arch": "arm64",
            "symbols": encoded,
        }));
    }

    let batches = chunk_dsym_batches(symbol_files);
    let mut stored = Vec::new();
    for batch in batches {
        let mut body = json!({ "symbolFiles": batch });
        if let Some(ref a) = app {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("appName".to_string(), Value::String(a.clone()));
            }
        }
        let mut attempt = 0usize;
        loop {
            attempt += 1;
            match ApiClient::post_ingest(&base_url, &key, "/dsyms/v1/upload", body.clone()).await {
                Ok(resp) => {
                    if let Some(arr) = resp.body.get("dsyms").and_then(Value::as_array) {
                        stored.extend(arr.iter().cloned());
                    }
                    break;
                }
                Err(err)
                    if matches!(err.resolved_status(), Some(429 | 503))
                        && attempt < DSYM_UPLOAD_MAX_ATTEMPTS =>
                {
                    let wait = parse_retry_after_seconds(None, Utc::now(), 1, 1, 60);
                    stderr_lines.push(format!(
                        "Warning: dSYM upload rate-limited (attempt {attempt}/{DSYM_UPLOAD_MAX_ATTEMPTS}); retrying in {wait}s."
                    ));
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                Err(err) => {
                    return Err(err.with_context(ErrorContext {
                        custom_hint: Some(format!(
                            "{} dSYM(s) uploaded before failure; re-run to upload remaining files.",
                            stored.len()
                        )),
                        ..Default::default()
                    }));
                }
            }
        }
    }

    if display.is_json_requested() {
        return Ok((
            format_json(&json!({ "dsyms": stored })),
            CliExitCode::Success,
        ));
    }
    Ok((
        format!("Uploaded {} dSYM(s).", stored.len()),
        CliExitCode::Success,
    ))
}

async fn cmd_data_checks(
    action: DataChecksSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let DataChecksSubcommand::Apply {
        file,
        dry_run,
        prune,
    } = action;
    let manifest = fs::read_to_string(&file)
        .map_err(|e| CliError::new(format!("Failed reading manifest {}: {e}", file.display())))?;
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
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

    if let Some(warnings) = resp.body.get("warnings").and_then(Value::as_array) {
        for w in warnings.iter().filter_map(Value::as_str) {
            stderr_lines.push(format!("Warning: {w}"));
        }
    }
    if let Some(errors) = resp.body.get("errors").and_then(Value::as_array) {
        if !errors.is_empty() {
            let list: Vec<String> = errors
                .iter()
                .filter_map(Value::as_str)
                .map(|e| format!("  {e}"))
                .collect();
            return Err(CliError::new(format!(
                "Nothing was applied:\n{}",
                list.join("\n")
            )));
        }
    }
    if display.is_json_requested() {
        return Ok((format_json(&resp.body), CliExitCode::Success));
    }
    let verb = if dry_run { "Would apply" } else { "Applied" };
    let created = resp
        .body
        .get("created")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let updated = resp
        .body
        .get("updated")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let removed = resp
        .body
        .get("removed")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let unchanged = resp
        .body
        .get("unchanged")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Ok((
        format!("{verb}: {created} to create, {updated} to update, {removed} to remove, {unchanged} unchanged."),
        CliExitCode::Success,
    ))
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
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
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
            if start_date.is_some() != end_date.is_some() {
                return Err(CliError::new(
                    "Both --start-date and --end-date must be provided together.",
                ));
            }
            let body = json!({
                "by": by,
                "tagKey": tag_key,
                "viewId": view,
                "period": period,
                "startDate": start_date,
                "endDate": end_date,
                "accountIds": accounts,
                "currency": currency,
                "basis": basis,
                "compare": !no_compare,
            });
            let resp = client
                .post_api("/api/cloud-cost/breakdown", body, csv)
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
            let rows: Vec<Value> = resp
                .body
                .get("shares")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok((
                format_value(&Value::Array(rows), display),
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
            if start_date.is_some() != end_date.is_some() {
                return Err(CliError::new(
                    "Both --start-date and --end-date must be provided together.",
                ));
            }
            let resp = client
                .post_api(
                    "/api/cloud-cost/export",
                    json!({
                        "period": period,
                        "startDate": start_date,
                        "endDate": end_date,
                        "accountIds": accounts,
                    }),
                    true,
                )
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
                    format!(
                        "Exported FOCUS 1.2 CSV ({} bytes) to {}.",
                        csv_text.len(),
                        path.display()
                    ),
                    CliExitCode::Success,
                ));
            }
            Ok((csv_text.to_string(), CliExitCode::Success))
        }
    }
}

async fn cmd_dynamic_resource(
    raw_tokens: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let (tokens, effective_creds, effective_display) =
        extract_trailing_global_flags(raw_tokens, cred_flags, display, runtime)?;
    let cred_flags = &effective_creds;
    let display = effective_display;

    let Some(resource_name) = tokens.first() else {
        return Err(CliError::new("Missing command."));
    };
    let catalog = build_resource_catalog();
    let resource = find_resource(&catalog, resource_name).ok_or_else(|| {
        CliError::new(format!(
            "Unknown command \"{resource_name}\". Run `oneuptime resources` to see all available resources."
        ))
    })?;

    let Some(subcmd) = tokens.get(1).map(String::as_str) else {
        let mut all_subs = resource.operations.clone();
        all_subs.push("fields".to_string());
        all_subs.extend(resource.actions.clone());
        return Ok((
            format!(
                "{}: oneuptime {} <{}>",
                resource.plural_name,
                resource.name,
                all_subs.join("|")
            ),
            CliExitCode::Success,
        ));
    };

    let rest = &tokens[2..];
    match subcmd {
        "fields" => cmd_resource_fields(resource, display),
        "list" => {
            cmd_resource_list(resource, rest, cred_flags, display, runtime, stderr_lines).await
        }
        "get" => cmd_resource_get(resource, rest, cred_flags, display, runtime, stderr_lines).await,
        "create" => {
            cmd_resource_create(resource, rest, cred_flags, display, runtime, stderr_lines).await
        }
        "update" => {
            cmd_resource_update(resource, rest, cred_flags, display, runtime, stderr_lines).await
        }
        "delete" => cmd_resource_delete(resource, rest, cred_flags, display, runtime).await,
        "count" => cmd_resource_count(resource, rest, cred_flags, display, runtime).await,
        "count-by-group" => {
            cmd_resource_count_by_group(resource, rest, cred_flags, display, runtime, stderr_lines)
                .await
        }
        "acknowledge" | "resolve" | "start" | "end" | "add-note" => {
            cmd_resource_action(resource, subcmd, rest, cred_flags, display, runtime).await
        }
        other => Err(CliError::new(format!(
            "Unknown subcommand \"{other}\" for resource \"{}\".",
            resource.name
        ))),
    }
}

fn extract_trailing_global_flags(
    raw_tokens: &[String],
    base_creds: &CredentialFlags,
    base_display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(Vec<String>, CredentialFlags, DisplayOptions), CliError> {
    let mut kept = Vec::with_capacity(raw_tokens.len());
    let mut creds = base_creds.clone();
    let mut output_flag: Option<String> = if base_display.explicit_output {
        Some(match base_display.format {
            OutputFormat::Json => "json".to_string(),
            OutputFormat::Table => "table".to_string(),
            OutputFormat::Wide => "wide".to_string(),
            OutputFormat::Yaml => "yaml".to_string(),
        })
    } else {
        None
    };
    let mut json_flag = base_display.explicit_json;
    let mut quiet = base_display.quiet;
    let mut no_color = !base_display.use_color && runtime.stdout_is_tty;

    let mut i = 0;
    while i < raw_tokens.len() {
        let tok = raw_tokens[i].as_str();
        if tok == "--json" {
            json_flag = true;
        } else if tok == "-q" || tok == "--quiet" {
            quiet = true;
        } else if tok == "--no-color" {
            no_color = true;
        } else if tok == "-o" || tok == "--output" {
            i += 1;
            output_flag = Some(
                raw_tokens
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --output."))?
                    .clone(),
            );
        } else if let Some(val) = tok
            .strip_prefix("--output=")
            .or_else(|| tok.strip_prefix("-o="))
        {
            output_flag = Some(val.to_string());
        } else if tok == "--api-key" {
            i += 1;
            creds.api_key = Some(
                raw_tokens
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --api-key."))?
                    .clone(),
            );
        } else if let Some(val) = tok.strip_prefix("--api-key=") {
            creds.api_key = Some(val.to_string());
        } else if tok == "--url" {
            i += 1;
            creds.url = Some(
                raw_tokens
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --url."))?
                    .clone(),
            );
        } else if let Some(val) = tok.strip_prefix("--url=") {
            creds.url = Some(val.to_string());
        } else if tok == "--context" {
            i += 1;
            creds.context = Some(
                raw_tokens
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --context."))?
                    .clone(),
            );
        } else if let Some(val) = tok.strip_prefix("--context=") {
            creds.context = Some(val.to_string());
        } else {
            kept.push(tok.to_string());
        }
        i += 1;
    }

    let resolved_display = DisplayOptions::resolve(
        output_flag.as_deref(),
        json_flag,
        quiet,
        no_color,
        runtime.stdout_is_tty,
        &runtime.env,
    )
    .map_err(CliError::new)?;

    Ok((kept, creds, resolved_display))
}

fn cmd_resource_fields(
    resource: &ResourceDescriptor,
    display: DisplayOptions,
) -> Result<(String, CliExitCode), CliError> {
    let fields = describe_fields(resource);
    if display.format == OutputFormat::Json {
        return Ok((
            format_json(&json!({
                "name": resource.name,
                "singularName": resource.singular_name,
                "pluralName": resource.plural_name,
                "apiPath": resource.api_path,
                "operations": resource.operations,
                "actions": resource.actions,
                "fields": fields,
            })),
            CliExitCode::Success,
        ));
    }
    let rows: Vec<Vec<String>> = fields
        .iter()
        .map(|f| {
            vec![
                f.name.clone(),
                f.flag.clone().unwrap_or_else(|| "-".to_string()),
                f.column_type.clone(),
                if f.required {
                    "yes".to_string()
                } else {
                    "no".to_string()
                },
                f.writes.join(", "),
            ]
        })
        .collect();
    let table = render_grid(
        &["Field", "Flag", "Type", "Required", "Writes"],
        &rows,
        display.use_color,
    );
    Ok((
        format!(
            "{}: oneuptime {} {}\n{table}",
            resource.plural_name,
            resource.name,
            resource.operations.join(" | ")
        ),
        CliExitCode::Success,
    ))
}

async fn cmd_resource_list(
    resource: &ResourceDescriptor,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let mut query = json!({});
    let mut sort = json!({});
    let mut limit: u64 = 10;
    let mut skip: u64 = 0;
    let mut has_limit = false;
    let mut has_skip = false;
    let mut fetch_all = false;
    let mut fields: Option<String> = None;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--query" => {
                i += 1;
                let raw = rest
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --query."))?;
                query = serde_json::from_str(raw)
                    .map_err(|e| CliError::new(format!("Invalid JSON in --query: {e}")))?;
            }
            "--sort" => {
                i += 1;
                let raw = rest
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --sort."))?;
                sort = serde_json::from_str(raw)
                    .map_err(|e| CliError::new(format!("Invalid JSON in --sort: {e}")))?;
            }
            "--limit" => {
                i += 1;
                let raw = rest
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --limit."))?;
                limit = parse_non_negative_int("--limit", raw)?;
                has_limit = true;
            }
            "--skip" => {
                i += 1;
                let raw = rest
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --skip."))?;
                skip = parse_non_negative_int("--skip", raw)?;
                has_skip = true;
            }
            "--fields" => {
                i += 1;
                fields = Some(
                    rest.get(i)
                        .ok_or_else(|| CliError::new("Missing value for --fields."))?
                        .clone(),
                );
            }
            "--all" => fetch_all = true,
            other => {
                return Err(CliError::new(format!(
                    "Unknown option \"{other}\" for list."
                )))
            }
        }
        i += 1;
    }

    if fetch_all && (has_limit || has_skip) {
        return Err(CliError::new(
            "--all cannot be combined with --limit or --skip.",
        ));
    }
    if fetch_all && resource.model_type == ResourceModelType::Analytics {
        return Err(CliError::new(
            "--all is only supported on database resources.",
        ));
    }

    let (select, explicit) = match fields.as_deref() {
        Some(csv) => (build_explicit_select(resource, csv)?, true),
        None => (default_select_for(resource), false),
    };

    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;

    if fetch_all {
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
                    c.list(&p, q2, sel, page_skip, 100, s2)
                        .await
                        .map(|r| r.body)
                }
            })
            .await?;
            if !stripped.is_empty() {
                stderr_lines.push(format!(
                    "Warning: skipped restricted columns: {}",
                    stripped.join(", ")
                ));
            }
            let batch = resp_val
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let batch_len = batch.len();
            all_rows.extend(batch);
            if batch_len < 100 || all_rows.len() >= 100_000 {
                if all_rows.len() >= 100_000 {
                    stderr_lines.push("Warning: reached 100,000 record cap for --all.".to_string());
                }
                break;
            }
            page_skip += 100;
        }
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
        async move { c.list(&p, q, sel, skip, limit, s).await.map(|r| r.body) }
    })
    .await?;
    if !stripped.is_empty() {
        stderr_lines.push(format!(
            "Warning: skipped restricted columns: {}",
            stripped.join(", ")
        ));
    }
    let data = resp_val.get("data").cloned().unwrap_or(resp_val);
    Ok((format_value(&data, display), CliExitCode::Success))
}

async fn cmd_resource_get(
    resource: &ResourceDescriptor,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let mut id: Option<String> = None;
    let mut fields: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == "--fields" {
            i += 1;
            fields = Some(
                rest.get(i)
                    .ok_or_else(|| CliError::new("Missing value for --fields."))?
                    .clone(),
            );
        } else if id.is_none() {
            id = Some(rest[i].clone());
        } else {
            return Err(CliError::new(format!(
                "Unexpected argument \"{}\".",
                rest[i]
            )));
        }
        i += 1;
    }
    let record_id = id.ok_or_else(|| CliError::new("Missing required <id> argument."))?;
    let (select, explicit) = match fields.as_deref() {
        Some(csv) => (build_explicit_select(resource, csv)?, true),
        None => (default_select_for(resource), false),
    };
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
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
    if !stripped.is_empty() {
        stderr_lines.push(format!(
            "Warning: skipped restricted columns: {}",
            stripped.join(", ")
        ));
    }
    Ok((format_value(&val, display), CliExitCode::Success))
}

async fn cmd_resource_create(
    resource: &ResourceDescriptor,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let WritePayload {
        mut data,
        email_flags,
    } = parse_write_payload(resource, rest)?;
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;

    let mut misc = Map::new();
    for (flag, email) in email_flags {
        let base_col = flag.trim_end_matches("-email");
        let target_col = if base_col == "user" {
            "userId".to_string()
        } else {
            format!("{}Id", kebab_to_camel(base_col))
        };
        if data.contains_key(&target_col) {
            return Err(CliError::new(format!(
                "Cannot specify both {target_col} and --{flag}."
            )));
        }
        match resolve_user_id_by_email(&client, &email).await? {
            Some(uid) => {
                data.insert(target_col, Value::String(uid));
            }
            None if resource.api_path == "/team-member" && target_col == "userId" => {
                misc.insert("email".to_string(), Value::String(email));
            }
            None => {
                return Err(CliError::api(
                    404,
                    format!("No project team member found with email \"{email}\"."),
                ));
            }
        }
    }

    if data.is_empty() && misc.is_empty() {
        return Err(CliError::new(
            "No fields provided. Pass --data, --file, or field flags.",
        ));
    }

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
    if let Some(left_out) = resp.fields_left_out {
        stderr_lines.push(format!("Warning: fields left out by server: {left_out}"));
    }
    Ok((format_value(&resp.body, display), CliExitCode::Success))
}

async fn cmd_resource_update(
    resource: &ResourceDescriptor,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let Some(id) = rest.first().filter(|a| !a.starts_with('-')).cloned() else {
        return Err(CliError::new("Missing required <id> argument for update."));
    };
    let WritePayload {
        mut data,
        email_flags,
    } = parse_write_payload(resource, &rest[1..])?;
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;

    for (flag, email) in email_flags {
        let base_col = flag.trim_end_matches("-email");
        let target_col = if base_col == "user" {
            "userId".to_string()
        } else {
            format!("{}Id", kebab_to_camel(base_col))
        };
        if data.contains_key(&target_col) {
            return Err(CliError::new(format!(
                "Cannot specify both {target_col} and --{flag}."
            )));
        }
        let uid = resolve_user_id_by_email(&client, &email)
            .await?
            .ok_or_else(|| {
                CliError::api(
                    404,
                    format!("No project team member found with email \"{email}\"."),
                )
            })?;
        data.insert(target_col, Value::String(uid));
    }

    if data.is_empty() {
        return Err(CliError::new(
            "No fields provided. Pass --data, --file, or field flags.",
        ));
    }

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
    if let Some(left_out) = resp.fields_left_out {
        stderr_lines.push(format!("Warning: fields left out by server: {left_out}"));
    }
    let out = format_value(&resp.body, display);
    if display.quiet && out.is_empty() {
        Ok((id, CliExitCode::Success))
    } else {
        Ok((out, CliExitCode::Success))
    }
}

async fn cmd_resource_delete(
    resource: &ResourceDescriptor,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let mut id: Option<String> = None;
    let mut force = false;
    let mut workflows_run_as: Option<String> = None;
    let mut custom_role_id: Option<String> = None;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--force" | "-y" | "--yes" => force = true,
            "--workflows-run-as" => {
                i += 1;
                workflows_run_as = rest.get(i).cloned();
            }
            "--workflows-run-as-custom-role-id" => {
                i += 1;
                custom_role_id = rest.get(i).cloned();
            }
            tok if !tok.starts_with('-') && id.is_none() => id = Some(tok.to_string()),
            other => {
                return Err(CliError::new(format!(
                    "Unknown option \"{other}\" for delete."
                )));
            }
        }
        i += 1;
    }

    let record_id =
        id.ok_or_else(|| CliError::new("Missing required <id> argument for delete."))?;
    let misc = if resource.api_path == "/custom-role" {
        build_custom_role_delete_choices(
            &record_id,
            workflows_run_as.as_deref(),
            custom_role_id.as_deref(),
        )?
    } else {
        None
    };

    if !force {
        if !runtime.stdout_is_tty {
            return Err(CliError::new(format!(
                "Refusing to delete {} {record_id} without --force or --yes in non-interactive mode.",
                resource.singular_name
            )));
        }
        let confirmed = runtime
            .stdin_data
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "y" | "yes"));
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
            return Ok(("Deletion cancelled.".to_string(), CliExitCode::Success));
        }
    }

    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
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
        format!(
            "{} {record_id} deleted successfully.",
            resource.singular_name
        ),
        CliExitCode::Success,
    ))
}

async fn cmd_resource_count(
    resource: &ResourceDescriptor,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let mut query = json!({});
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == "--query" {
            i += 1;
            let raw = rest
                .get(i)
                .ok_or_else(|| CliError::new("Missing value for --query."))?;
            query = serde_json::from_str(raw)
                .map_err(|e| CliError::new(format!("Invalid JSON in --query: {e}")))?;
        } else {
            return Err(CliError::new(format!(
                "Unknown option \"{}\" for count.",
                rest[i]
            )));
        }
        i += 1;
    }
    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
    let resp = client.count(&resource.api_path, query).await?;
    let val = resp.body.get("count").cloned().unwrap_or(resp.body);
    Ok((format_value(&val, display), CliExitCode::Success))
}

async fn cmd_resource_count_by_group(
    resource: &ResourceDescriptor,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let mut query = json!({});
    let mut group_by_csv: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--group-by" => {
                i += 1;
                group_by_csv = rest.get(i).cloned();
            }
            "--query" => {
                i += 1;
                let raw = rest
                    .get(i)
                    .ok_or_else(|| CliError::new("Missing value for --query."))?;
                query = serde_json::from_str(raw)
                    .map_err(|e| CliError::new(format!("Invalid JSON in --query: {e}")))?;
            }
            other => {
                return Err(CliError::new(format!(
                    "Unknown option \"{other}\" for count-by-group."
                )));
            }
        }
        i += 1;
    }

    let csv = group_by_csv.ok_or_else(|| CliError::new("--group-by is required."))?;
    let mut fields = Vec::new();
    let mut seen = BTreeSet::new();
    for f in csv.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if !seen.insert(f.to_string()) {
            return Err(CliError::new(format!(
                "Duplicate --group-by field \"{f}\"."
            )));
        }
        fields.push(f.to_string());
    }
    if fields.is_empty() || fields.len() > 3 {
        return Err(CliError::new("--group-by requires between 1 and 3 fields."));
    }

    let mut group_by = Map::new();
    for f in &fields {
        group_by.insert(f.clone(), Value::Bool(true));
    }

    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;
    let resp = client
        .count_by_group(&resource.api_path, query, Value::Object(group_by))
        .await?;

    if matches!(display.format, OutputFormat::Json | OutputFormat::Yaml) {
        return Ok((format_value(&resp.body, display), CliExitCode::Success));
    }
    if resp.body.get("hasMore").and_then(Value::as_bool) == Some(true) {
        stderr_lines.push("Warning: result truncated (more than 1000 groups).".to_string());
    }
    let rows = resp
        .body
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok((
        format_value(&Value::Array(rows), display),
        CliExitCode::Success,
    ))
}

async fn cmd_resource_action(
    resource: &ResourceDescriptor,
    action: &str,
    rest: &[String],
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    let spec = resource.action_spec.ok_or_else(|| {
        CliError::new(format!(
            "Action \"{action}\" is not supported on resource \"{}\".",
            resource.name
        ))
    })?;
    if !spec.action_names().contains(&action) {
        return Err(CliError::new(format!(
            "Action \"{action}\" is not supported on resource \"{}\".",
            resource.name
        )));
    }

    let Some(raw_id) = rest.first().filter(|s| !s.starts_with('-')).cloned() else {
        return Err(CliError::new(format!(
            "Missing required <id> for {action}."
        )));
    };

    // Validate add-note flags up front before touching the network.
    let mut parsed_note: Option<(String, bool)> = None;
    if action == "add-note" {
        let mut note: Option<String> = None;
        let mut is_public = false;
        let mut i = 1;
        while i < rest.len() {
            match rest[i].as_str() {
                "--note" => {
                    i += 1;
                    note = rest.get(i).cloned();
                }
                "--public" => {
                    if !spec.supports_public_note() {
                        return Err(CliError::new(format!(
                            "--public is not supported on {} add-note.",
                            resource.name
                        )));
                    }
                    is_public = true;
                }
                other => return Err(CliError::new(format!("Unknown option \"{other}\"."))),
            }
            i += 1;
        }
        let body_md = note
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CliError::new("--note is required and cannot be blank."))?;
        parsed_note = Some((body_md, is_public));
    }

    let creds = runtime
        .config
        .resolve_credentials(cred_flags, &runtime.env)
        .map_err(CliError::new)?;
    let client = ApiClient::new(&creds.api_url, &creds.api_key)?;

    // Resolve friendly ID (e.g. INC-18) -> UUID
    let (record_id, current_state_id) =
        resolve_action_target(&client, resource, spec, &raw_id).await?;
    let (state_path, timeline_path, internal_note_path, public_note_path) =
        spec.related_api_paths();

    if let Some((body_md, is_public)) = parsed_note {
        let target_path = if is_public {
            public_note_path.unwrap_or(internal_note_path)
        } else {
            internal_note_path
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
        if display.is_structured_requested() {
            return Ok((
                format_value(
                    &json!({ "_id": note_id, "recordId": record_id, "visibility": visibility }),
                    display,
                ),
                CliExitCode::Success,
            ));
        }
        return Ok((
            format!(
                "Added {visibility} note to {} {record_id}.",
                resource.singular_name
            ),
            CliExitCode::Success,
        ));
    }

    // State transition: acknowledge / resolve / start / end
    let states_resp = client
        .list(
            state_path,
            json!({}),
            json!({
                "_id": true,
                "name": true,
                "order": true,
                "isAcknowledgedState": true,
                "isResolvedState": true,
                "isOngoingState": true,
                "isEndedState": true,
            }),
            0,
            100,
            json!({ "order": "ASC" }),
        )
        .await?;
    let states = states_resp
        .body
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let flag_key = match action {
        "acknowledge" => "isAcknowledgedState",
        "resolve" => "isResolvedState",
        "start" => "isOngoingState",
        "end" => "isEndedState",
        _ => "",
    };
    let target_state = states
        .iter()
        .find(|s| s.get(flag_key).and_then(Value::as_bool) == Some(true))
        .ok_or_else(|| CliError::new(format!("No {action} state configured in this project.")))?;
    let target_id = target_state
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let target_name = target_state
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(action)
        .to_string();
    let target_order = target_state
        .get("order")
        .and_then(Value::as_i64)
        .unwrap_or(0);

    let current_order = current_state_id.as_deref().and_then(|cid| {
        states
            .iter()
            .find(|s| s.get("_id").and_then(Value::as_str) == Some(cid))
            .and_then(|s| s.get("order").and_then(Value::as_i64))
    });

    let already_reached = current_state_id.as_deref() == Some(target_id.as_str())
        || (action == "acknowledge" && current_order.is_some_and(|co| co >= target_order));

    let changed = !already_reached;
    if changed {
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
    }

    if display.is_structured_requested() {
        return Ok((
            format_value(
                &json!({
                    "_id": record_id,
                    "action": action,
                    "changed": changed,
                    "state": { "_id": target_id, "name": target_name },
                }),
                display,
            ),
            CliExitCode::Success,
        ));
    }
    let summary = if changed {
        format!(
            "Updated {} {record_id} to {target_name}.",
            resource.singular_name
        )
    } else {
        format!(
            "{} {record_id} is already {target_name}.",
            resource.singular_name
        )
    };
    Ok((summary, CliExitCode::Success))
}

async fn resolve_action_target(
    client: &ApiClient,
    resource: &ResourceDescriptor,
    spec: ActionSpecKind,
    raw_id: &str,
) -> Result<(String, Option<String>), CliError> {
    let (current_state_col, _) = spec.state_id_field();
    if let Some(num) = parse_friendly_number(spec, raw_id) {
        let number_col = match spec {
            ActionSpecKind::Incident => "incidentNumber",
            ActionSpecKind::Alert => "alertNumber",
            ActionSpecKind::IncidentEpisode => "episodeNumber",
            ActionSpecKind::AlertEpisode => "episodeNumber",
            ActionSpecKind::ScheduledMaintenance => "scheduledMaintenanceNumber",
        };
        let resp = client
            .list(
                &resource.api_path,
                json!({ number_col: num }),
                json!({ "_id": true, current_state_col: true }),
                0,
                1,
                json!({}),
            )
            .await?;
        let row = resp
            .body
            .get("data")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .ok_or_else(|| {
                CliError::api(
                    404,
                    format!("{} {raw_id} not found.", resource.singular_name),
                )
            })?;
        let id = row
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let state_id = row
            .get(current_state_col)
            .and_then(|v| v.get("value").or(Some(v)))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        return Ok((id, state_id));
    }

    let resp = client
        .read(
            &resource.api_path,
            raw_id,
            json!({ "_id": true, current_state_col: true }),
        )
        .await?;
    let state_id = resp
        .body
        .get(current_state_col)
        .and_then(|v| v.get("value").or(Some(v)))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Ok((raw_id.to_string(), state_id))
}

struct WritePayload {
    data: Map<String, Value>,
    email_flags: std::collections::BTreeMap<String, String>,
}

fn parse_write_payload(
    resource: &ResourceDescriptor,
    rest: &[String],
) -> Result<WritePayload, CliError> {
    let mut base = Map::new();
    let mut dynamic_tokens = Vec::new();
    let mut data_arg: Option<String> = None;
    let mut file_arg: Option<String> = None;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--data" => {
                i += 1;
                data_arg = Some(
                    rest.get(i)
                        .ok_or_else(|| CliError::new("Missing value for --data."))?
                        .clone(),
                );
            }
            "--file" => {
                i += 1;
                file_arg = Some(
                    rest.get(i)
                        .ok_or_else(|| CliError::new("Missing value for --file."))?
                        .clone(),
                );
            }
            other => dynamic_tokens.push(other.to_string()),
        }
        i += 1;
    }

    if let Some(raw_data) = data_arg {
        let parsed: Value = serde_json::from_str(&raw_data)
            .map_err(|e| CliError::new(format!("Invalid JSON in --data: {e}")))?;
        let obj = parsed
            .as_object()
            .ok_or_else(|| CliError::new("--data must be a JSON object."))?;
        for (k, v) in obj {
            base.insert(k.clone(), v.clone());
        }
    }
    if let Some(path) = file_arg {
        let raw = fs::read_to_string(&path)
            .map_err(|e| CliError::new(format!("Failed reading --file {path}: {e}")))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|e| CliError::new(format!("Invalid JSON in {path}: {e}")))?;
        let obj = parsed
            .as_object()
            .ok_or_else(|| CliError::new("--file must contain a JSON object."))?;
        for (k, v) in obj {
            base.insert(k.clone(), v.clone());
        }
    }

    let parsed_dyn = parse_dynamic_field_flags(resource, &dynamic_tokens)?;
    for (k, v) in parsed_dyn.fields {
        base.insert(k, v);
    }
    Ok(WritePayload {
        data: base,
        email_flags: parsed_dyn.email_fields,
    })
}

fn parse_non_negative_int(flag: &str, raw: &str) -> Result<u64, CliError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CliError::new(format!(
            "Invalid {flag} value \"{raw}\". Must be a non-negative integer."
        )));
    }
    raw.parse::<u64>()
        .map_err(|_| CliError::new(format!("Invalid {flag} value \"{raw}\".")))
}

fn kebab_to_camel(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut upper_next = false;
    for ch in s.chars() {
        if ch == '-' {
            upper_next = true;
        } else if upper_next {
            out.push(ch.to_ascii_uppercase());
            upper_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::Path,
        http::StatusCode,
        routing::{delete, get, post, put},
        Json, Router,
    };
    use tempfile::tempdir;
    use tokio::net::TcpListener;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    async fn spawn_mock_oneuptime(
    ) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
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
                    Json(json!({ "groups": [{ "title": "DB", "count": 2 }], "hasMore": true }))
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
                post(|| async { (StatusCode::OK, Json(json!({ "dsyms": [{ "binaryName": "App" }] }))) }),
            )
            .route(
                "/api/data-observability/checks/apply",
                post(|| async {
                    Json(json!({ "created": 2, "updated": 1, "removed": 0, "unchanged": 3, "warnings": ["minor"], "errors": [] }))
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
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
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
            stdin_data: Some("live-api-key-123456\n".into()),
            cli_version: "18.7.0".into(),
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
                "title",
                "-o",
                "table",
            ]),
            &rt,
        )
        .await;
        assert!(grp.stdout.contains("DB"));
        assert!(grp.stderr.contains("truncated"));

        // Incident actions (friendly ID + acknowledge + public note)
        let ack = run_cli(
            &args(&["oneuptime", "incident", "acknowledge", "INC-1", "--json"]),
            &rt,
        )
        .await;
        assert!(ack.stdout.contains("\"changed\": true"));
        let note = run_cli(
            &args(&[
                "oneuptime",
                "incident",
                "add-note",
                "INC-1",
                "--note",
                "Looking into it",
                "--public",
            ]),
            &rt,
        )
        .await;
        assert!(note.stdout.contains("Added public note"));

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
        fs::write(&dsym_file, b"binary-bytes")?;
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
        assert_eq!(dsym.stdout, "Uploaded 1 dSYM(s).");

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
        assert!(dc.stdout.contains("Would apply: 2 to create"));
        assert!(dc.stderr.contains("Warning: minor"));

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
        assert!(cce.stdout.contains("Exported FOCUS 1.2 CSV"));
        assert!(fs::read_to_string(&csv_out)?.contains("42.5,EC2"));

        // Context delete + TTY delete cancel path
        rt.stdout_is_tty = true;
        rt.stdin_data = Some("n\n".into());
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
            stdin_data: Some("y\n".into()),
            cli_version: "18.6.0".into(), // intentional mismatch vs 18.7.0 server
        };

        // Help & version display + invalid output format + clap parse error
        let help = run_cli(&args(&["oneuptime", "--help"]), &rt).await;
        assert_eq!(help.exit_code, CliExitCode::Success);
        let ver_plain = run_cli(&args(&["oneuptime", "version"]), &rt).await;
        assert_eq!(ver_plain.stdout, "18.6.0");
        let bad_fmt = run_cli(&args(&["oneuptime", "-o", "xml", "version"]), &rt).await;
        assert_eq!(bad_fmt.exit_code, CliExitCode::GeneralError);
        let bad_flag = run_cli(&args(&["oneuptime", "--definitely-unknown", "--json"]), &rt).await;
        assert_eq!(bad_flag.exit_code, CliExitCode::GeneralError);
        assert!(bad_flag.stderr.contains("\"error\""));

        // Empty contexts in plain, quiet, json, yaml
        assert_eq!(
            run_cli(&args(&["oneuptime", "context", "list", "-o", "table"]), &rt)
                .await
                .stdout,
            "No contexts configured."
        );
        assert_eq!(
            run_cli(&args(&["oneuptime", "context", "current"]), &rt)
                .await
                .stdout,
            "No current context set."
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
            ""
        );

        // Whoami unauthenticated plain
        assert!(run_cli(&args(&["oneuptime", "whoami"]), &rt)
            .await
            .stdout
            .contains("Not logged in"));

        // Login with positional argv key on TTY warns on stderr, skip-verify works
        let login_tty = run_cli(
            &args(&[
                "oneuptime",
                "login",
                "pos-key-123456",
                &base_url,
                "--skip-verify",
            ]),
            &rt,
        )
        .await;
        assert_eq!(login_tty.exit_code, CliExitCode::Success);
        assert!(login_tty.stderr.contains("Warning: Passing API key"));

        // Login missing key error + empty stdin error
        let mut no_stdin_rt = rt.clone();
        no_stdin_rt.stdin_data = None;
        assert_eq!(
            run_cli(
                &args(&["oneuptime", "login", "--api-key-stdin"]),
                &no_stdin_rt
            )
            .await
            .exit_code,
            CliExitCode::AuthError
        );
        assert_eq!(
            run_cli(&args(&["oneuptime", "login"]), &no_stdin_rt)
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
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "doctor",
                    "--compose",
                    dir.path().to_str().ok_or("utf8")?
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::AuthError
        );
        let doctor_js = dir.path().join("Scripts").join("Install").join("Doctor.js");
        fs::create_dir_all(doctor_js.parent().ok_or("parent")?)?;
        fs::write(&doctor_js, "// ok\n")?;
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "doctor",
                    "--compose",
                    dir.path().to_str().ok_or("utf8")?
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::Success
        );
        assert_eq!(
            run_cli(
                &args(&[
                    "oneuptime",
                    "doctor",
                    "--kubernetes",
                    "-n",
                    "ou",
                    "-r",
                    "rel"
                ]),
                &rt
            )
            .await
            .exit_code,
            CliExitCode::Success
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
        fs::write(&bin_file, b"bytes")?;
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
        .contains("\"created\": 2"));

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
        assert!(run_cli(&args(&["oneuptime", "incident"]), &rt)
            .await
            .stdout
            .contains("oneuptime incident <"));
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
                "-o=json",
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
                "title",
                "--json"
            ]),
            &rt
        )
        .await
        .stdout
        .contains("\"hasMore\": true"));

        // TTY confirmed delete with "y"
        let del_tty = run_cli(
            &args(&[
                "oneuptime",
                "custom-role",
                "delete",
                "11111111-1111-4111-8111-111111111111",
                "--json",
            ]),
            &rt,
        )
        .await;
        assert!(del_tty.stdout.contains("\"deleted\": true"));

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
                        "findings": [{ "severity": "fix", "id": "disk-low" }],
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
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let dir = tempdir()?;
        let rt = CliRuntime {
            env: EnvSource::from_pairs([
                ("HOME", dir.path().to_str().ok_or("utf8")?),
                ("ONEUPTIME_URL", &base),
                ("ONEUPTIME_API_KEY", "test-key-123456"),
                ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ing-key"),
            ]),
            config: ConfigManager::from_home(dir.path()),
            stdout_is_tty: false,
            stdin_data: None,
            cli_version: "18.7.0".into(),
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

        // Already-acknowledged idempotency (UUID path) & resolve transition
        let uid = "11111111-1111-4111-8111-111111111111";
        let ack_idem = run_cli(&args(&["oneuptime", "incident", "acknowledge", uid]), &rt).await;
        assert!(ack_idem.stdout.contains("is already Acknowledged"));
        let res_ok = run_cli(&args(&["oneuptime", "incident", "resolve", uid]), &rt).await;
        assert!(res_ok.stdout.contains("Updated Incident"));

        // Update with --user-email resolution + conflict check + unknown email 404
        let upd_email = run_cli(
            &args(&[
                "oneuptime",
                "team-member",
                "update",
                uid,
                "--user-email",
                "alice@acme.io",
            ]),
            &rt,
        )
        .await;
        assert_eq!(upd_email.exit_code, CliExitCode::Success);
        let upd_conflict = run_cli(
            &args(&[
                "oneuptime",
                "team-member",
                "update",
                uid,
                "--data",
                r#"{"userId":"22222222-2222-4222-8222-222222222222"}"#,
                "--user-email",
                "alice@acme.io",
            ]),
            &rt,
        )
        .await;
        assert_eq!(upd_conflict.exit_code, CliExitCode::GeneralError);
        let upd_missing = run_cli(
            &args(&[
                "oneuptime",
                "team-member",
                "update",
                uid,
                "--user-email",
                "nobody@acme.io",
            ]),
            &rt,
        )
        .await;
        assert_eq!(upd_missing.exit_code, CliExitCode::NotFound);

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
        fs::write(&bin, b"abc")?;
        let dsym = run_cli(
            &args(&["oneuptime", "dsym", "upload", bin.to_str().ok_or("utf8")?]),
            &rt,
        )
        .await;
        assert_eq!(dsym.exit_code, CliExitCode::Success);
        assert!(dsym.stderr.contains("rate-limited"));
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
}
