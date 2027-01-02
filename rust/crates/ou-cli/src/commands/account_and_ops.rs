//! Account, context, status, doctor, log streaming, and shell completion commands.

use super::*;
use crate::printable::{printable, printable_on_one_line, printable_set_in};
#[cfg(unix)]
use tokio::signal::unix::{signal, SignalKind};

/// The instance `oneuptime login` offers when it asks for one (`DEFAULT_INSTANCE_URL`).
pub const DEFAULT_INSTANCE_URL: &str = "https://oneuptime.com";

/// `oneuptime login`, as `ConfigCommands.ts` runs it: the instance URL from the argument,
/// `--url` or `ONEUPTIME_URL`, else asked for at a terminal; the key from standard input, the
/// argument, `--api-key` or `ONEUPTIME_API_KEY`, the first one given, trimmed, else asked for,
/// hidden, at a terminal; checked against the instance unless `--skip-verify`; saved and made
/// current.
pub(super) async fn cmd_login(
    args: LoginArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    // Contexts that cannot be read would keep the new one from being saved: that is said before
    // a key is asked for.
    runtime.config.load().map_err(CliError::new)?;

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
        // `{ name, apiUrl, isCurrent, verified, ...(project ? { project } : {}) }`.
        let mut payload = JsObject::new();
        payload.insert("name", args.context_name.to_js());
        payload.insert("apiUrl", api_url.to_js());
        payload.insert("isCurrent", true.to_js());
        payload.insert("verified", verified.to_js());
        if let Some((id, name)) = &project {
            payload.insert("project", js!({ "_id": id, "name": name }));
        }
        return Ok((
            format_value(&JsValue::Object(payload), display),
            CliExitCode::Success,
        ));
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
            Some((id, name)) if name.is_empty() => format!("Project: {}", printable(id)),
            Some((id, name)) => format!("Project: {} ({})", printable(name), printable(id)),
            None => "Project: API key accepted (limited project read scope)".to_string(),
        });
    }
    Ok((lines.join("\n"), CliExitCode::Success))
}

/// `readKeyProject`'s project from the first row it read: its `_id`, as text or the `value`
/// it wraps, and `String(first.name || "")`.
pub(super) fn key_project(row: &Value) -> (String, String) {
    let id = match row.get("_id") {
        Some(Value::String(id)) => id.clone(),
        other => js_string_or_empty(other.and_then(|id| id.get("value"))),
    };
    (id, js_string_or_empty(row.get("name")))
}

/// `String(value || "")`: nothing for a missing or falsy value, else `js_string`.
pub(super) fn js_string_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => String::new(),
        Some(other) => js_string(other),
    }
}

/// `String(value)` for a JSON value: a number as JavaScript writes it (`110.0` is `110`), an
/// array's items joined with `,`, a missing one as nothing, and any object as `[object Object]`.
pub(super) fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number_text(number.as_f64().unwrap_or_default()),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

pub(super) fn cmd_context(
    action: ContextSubcommand,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    match action {
        ContextSubcommand::List => {
            let cfg = runtime.config.load().map_err(CliError::new)?;
            let problems = runtime.config.problems(&cfg).map_err(CliError::new)?;
            let warning = |problem: &String| crate::color::warning(problem, display.use_color);
            stderr_lines.extend(problems.iter().map(warning));
            if display.quiet {
                let names: Vec<String> = cfg.contexts.keys().cloned().collect();
                return Ok((names.join("\n"), CliExitCode::Success));
            }
            let items: Vec<JsValue> = cfg
                .contexts
                .values()
                .map(|c| {
                    js!({
                        "name": c.name,
                        "apiUrl": c.api_url,
                        "isCurrent": c.name == cfg.current_context,
                    })
                })
                .collect();
            if matches!(display.format, OutputFormat::Json | OutputFormat::Yaml) {
                return Ok((
                    format_value(&JsValue::Array(items), display),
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
                    format_value(&js!({ "name": name, "isCurrent": true }), display),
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
            let cfg = runtime.config.load().map_err(CliError::new)?;
            let current = runtime
                .config
                .saved_context(&cfg, &cfg.current_context)
                .map_err(CliError::new)?;
            match current {
                None => {
                    if display.is_structured_requested() {
                        Ok((format_value(&JsValue::Null, display), CliExitCode::Success))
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
                                &js!({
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
                    format_value(&js!({ "name": name, "deleted": true }), display),
                    CliExitCode::Success,
                ))
            } else {
                Ok((format!("Context \"{name}\" deleted."), CliExitCode::Success))
            }
        }
    }
}

/// What `whoami --check` says first when OneUptime takes the key (`KEY_TAKEN`).
pub(super) const KEY_TAKEN: &str = "OneUptime takes this API key.";

/// The version a development build reports: it names no release, so it is never compared.
pub(super) const DEVELOPMENT_VERSION: &str = "1.0.0";

/// `versionsMatch`: whether the CLI and the OneUptime it talks to are of one release, or
/// nothing when the server did not say, or either is a development build.
pub(super) fn versions_match(cli_version: &str, server_version: Option<&str>) -> Option<bool> {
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
pub(super) fn version_mismatch_warning(cli_version: &str, server_version: &str) -> String {
    format!(
        "This CLI is {cli_version}, and the OneUptime it talks to is {server_version}. Install the CLI of your OneUptime's version, so its commands match the resources your server has: npm install -g @oneuptime/cli@{server_version}"
    )
}

pub(super) async fn cmd_whoami(
    check: bool,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    let creds = match runtime.config.resolve_credentials(cred_flags, &runtime.env) {
        Ok(c) => c,
        // Asked to check, a missing key is the answer: it exits with 2. So do contexts that
        // cannot be read: whether one of them has a key is not known.
        Err(msg) if check || runtime.config.load().is_err() => return Err(CliError::new(msg)),
        Err(_) if display.is_structured_requested() => {
            return Ok((
                format_value(&js!({ "authenticated": false }), display),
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
    // `{ authenticated, url, apiKey, context, cliVersion }`, then what --check learns.
    let mut payload = JsObject::new();
    payload.insert("authenticated", true.to_js());
    payload.insert("url", creds.api_url.to_js());
    payload.insert("apiKey", masked.to_js());
    payload.insert("context", creds.context_name.to_js());
    payload.insert("cliVersion", cli_version.to_js());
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
        payload.insert(
            "project",
            project
                .as_ref()
                .map_or(JsValue::Null, |(id, name)| js!({ "_id": id, "name": name })),
        );
        payload.insert("serverVersion", server_version.to_js());
        payload.insert("versionsMatch", matched.to_js());
        if let (Some(false), Some(sv)) = (matched, server_version.as_deref()) {
            warning = Some(version_mismatch_warning(cli_version, sv));
        }
    }

    let out = if display.is_structured_requested() {
        format_value(&JsValue::Object(payload), display)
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
                Some((id, name)) => format!("Project: {} ({})", printable(name), printable(id)),
                None => "Project: this key may not read its project".to_string(),
            });
            lines.push(format!(
                "Server:  {}",
                printable(
                    server_version
                        .as_deref()
                        .unwrap_or("did not say its version")
                )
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

pub(super) fn cmd_resources(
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
        // Each resource's keys in the order Node's `resources` wrote them.
        let rows: Vec<JsValue> = filtered
            .iter()
            .map(|r| {
                js!({
                    "name": r.name,
                    "singularName": r.singular_name,
                    "pluralName": r.plural_name,
                    "modelType": model_type_name(r.model_type),
                    "apiPath": r.api_path,
                    "operations": r.operations,
                    "actions": r.actions,
                })
            })
            .collect();
        return Ok((
            format_value(&JsValue::Array(rows), display),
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
                model_type_name(r.model_type).to_string(),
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

/// A resource's `modelType`: `database` or `analytics`.
pub(super) fn model_type_name(model_type: ResourceModelType) -> &'static str {
    match model_type {
        ResourceModelType::Database => "database",
        ResourceModelType::Analytics => "analytics",
    }
}

pub(super) async fn cmd_doctor(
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

    // The server the key reaches: its credentials, reachability, the key, and its own health,
    // each check's keys in the order Node's doctor wrote them.
    let mut checks: Vec<JsValue> = Vec::new();
    let mut exit_code = CliExitCode::Success;
    let cli_version = runtime.cli_version.as_str();

    let creds = match runtime.config.resolve_credentials(cred_flags, &runtime.env) {
        Ok(c) => {
            let masked = mask_api_key(&c.api_key);
            checks.push(js!({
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
            checks.push(js!({ "name": "credentials", "status": "fail", "detail": msg }));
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
                    (Some(false), Some(sv)) => checks.push(js!({
                        "name": "version",
                        "status": "warn",
                        "detail": version_mismatch_warning(cli_version, sv),
                    })),
                    (_, Some(sv)) => checks.push(js!({
                        "name": "reachability",
                        "status": "pass",
                        "detail": format!(
                            "Reachable at {} (server {sv}, CLI {cli_version})",
                            creds.api_url
                        ),
                    })),
                    (_, None) => checks.push(js!({
                        "name": "reachability",
                        "status": "pass",
                        "detail": format!("Reachable at {} (CLI {cli_version})", creds.api_url),
                    })),
                }
            }
            Err(e) => {
                let detail = match e.hint() {
                    // Something answered there: what to do about it is said nowhere else.
                    Some(hint) if e.is_not_from_oneuptime() => format!("{} {hint}", e.message),
                    _ => format!("Could not reach {}: {}", creds.api_url, e.message),
                };
                checks.push(js!({ "name": "reachability", "status": "fail", "detail": detail }));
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
                checks.push(js!({ "name": "authentication", "status": "pass", "detail": detail }));
            }
            Err(e) => {
                checks.push(js!({
                    "name": "authentication",
                    "status": "fail",
                    "detail": e.message,
                }));
                if exit_code == CliExitCode::Success {
                    exit_code = if e.is_not_from_oneuptime() {
                        CliExitCode::GeneralError
                    } else {
                        CliExitCode::AuthError
                    };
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
                checks.push(js!({
                    "name": "server-health",
                    "status": "skip",
                    "detail": "Skipped /api/admin/health/doctor (master admin access required)",
                }));
            }
            Ok(AdminDoctorHealthResponse::Error { status, message }) => {
                checks.push(js!({
                    "name": "server-health",
                    "status": "warn",
                    "detail": format!("Admin doctor returned HTTP {status}: {message}"),
                }));
            }
            Err(e) => {
                checks.push(js!({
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
        .any(|check| check.get("status").and_then(JsValue::as_str) == Some("fail"));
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
pub(super) fn format_doctor_output(
    ok: bool,
    cli_version: &str,
    checks: &[JsValue],
    display: DisplayOptions,
) -> String {
    if display.is_structured_requested() {
        return format_value(
            &js!({ "ok": ok, "cliVersion": cli_version, "checks": checks }),
            display,
        );
    }
    checks
        .iter()
        .map(|c| {
            let status = c.get("status").and_then(JsValue::as_str).unwrap_or("skip");
            let name = c.get("name").and_then(JsValue::as_str).unwrap_or("check");
            let detail = c.get("detail").and_then(JsValue::as_str).unwrap_or("");
            let label = doctor_status_label(status, display.use_color);
            // Under server-health, each of the server's findings and its fix.
            std::iter::once(format!("{label} {name}: {}", printable(detail)))
                .chain(
                    crate::doctor::server_health_lines_of(c)
                        .iter()
                        .map(|line| printable(line).into_owned()),
                )
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `formatDoctorStatus`: `[PASS]`, `[WARN]`, `[FAIL]` or `[SKIP]`, its word painted green,
/// yellow, red or gray when output is painted.
pub(super) fn doctor_status_label(status: &str, use_color: bool) -> String {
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

/// `oneuptime logs`: the newest lines, or, with `--follow`, each new line as it arrives until
/// Ctrl-C or SIGTERM. Those end a follow at once, whatever it waits for: a request on its way
/// is given up.
pub(super) async fn cmd_logs(
    args: LogsArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
) -> Result<(String, CliExitCode), CliError> {
    if args.follow {
        let mut kept = Vec::new();
        tokio::select! {
            biased;
            () = asked_to_stop(runtime.follow_stop.clone()) => {}
            ended = follow_logs(&args, cred_flags, display, runtime, &mut kept) => ended?,
        }
        return Ok((kept.join("\n"), CliExitCode::Success));
    }

    let search = LogSearch::read(&args, cred_flags, runtime).await?;
    let (rows, _) = search.newest_since(search.since).await?;
    if display.format == OutputFormat::Json || display.format == OutputFormat::Yaml {
        return Ok((
            format_value(&JsValue::Array(rows), display),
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
        .map(|row| format_log_line(&row.to_value(), &search.service_names, display.use_color))
        .collect();
    Ok((lines.join("\n"), CliExitCode::Success))
}

/// What `oneuptime logs` reads, as its flags say.
struct LogSearch {
    client: ApiClient,
    since: DateTime<Utc>,
    /// `--interval`: the shortest wait between two polls of a follow.
    interval_seconds: f64,
    limit: u64,
    /// The filter, but for the time.
    query: Map<String, Value>,
    /// The name of the service that `--service` names, by its ID.
    service_names: BTreeMap<String, String>,
}

impl LogSearch {
    async fn read(
        args: &LogsArgs,
        cred_flags: &CredentialFlags,
        runtime: &CliRuntime,
    ) -> Result<Self, CliError> {
        // In Node's order: the credentials, `--since`, `--interval`, then `--severity`.
        let creds = runtime
            .config
            .resolve_credentials(cred_flags, &runtime.env)
            .map_err(CliError::new)?;
        let since = parse_since(&args.since, Utc::now())?;
        let interval_seconds = follow_interval_seconds(&args.interval)?;
        let severity_text = match args.severity.as_deref() {
            Some(raw) => Some(normalize_log_severity(raw)?),
            None => None,
        };
        let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
        let service = match args.service.as_deref() {
            Some(service) => Some(find_log_service(&client, service).await?),
            None => None,
        };

        let mut query = Map::new();
        if let Some((id, _)) = &service {
            query.insert("primaryEntityId".to_string(), Value::String(id.clone()));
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
        Ok(Self {
            client,
            since,
            interval_seconds,
            limit: args.limit,
            query,
            service_names: service.into_iter().collect(),
        })
    }

    /// The newest lines since `since`, the oldest of them first, each row's keys in the order
    /// the server sent them, and the server's time of the answer.
    async fn newest_since(
        &self,
        since: DateTime<Utc>,
    ) -> Result<(Vec<JsValue>, Option<DateTime<Utc>>), CliError> {
        let mut query = self.query.clone();
        query.insert(
            "time".to_string(),
            json!({ "_type": "GreaterThanOrEqual", "value": since.to_rfc3339() }),
        );
        let select = json!({
            "time": true,
            "timeUnixNano": true,
            "severityText": true,
            "primaryEntityId": true,
            "body": true,
            "traceId": true,
            "spanId": true,
        });
        let resp = self
            .client
            .list(
                "/logs",
                Value::Object(query),
                select,
                0,
                self.limit,
                json!({ "time": "DESC" }),
            )
            .await?;
        let mut rows = resp
            .answer
            .get("data")
            .and_then(JsValue::as_array)
            .cloned()
            .unwrap_or_default();
        rows.reverse();
        Ok((rows, parse_server_date(resp.server_date.as_deref())))
    }
}

/// `resolveServiceFilter`: the ID and the name of the service `--service` names: an ID as it
/// is, else the service of that name, in any case.
async fn find_log_service(client: &ApiClient, service: &str) -> Result<(String, String), CliError> {
    if uuid::Uuid::parse_str(service.trim()).is_ok() {
        return Ok((service.trim().to_string(), service.trim().to_string()));
    }
    let trimmed = ou_config::js::trim(service);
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
        .find(|row| read_string_field(row, "name").to_lowercase() == trimmed.to_lowercase())
        .ok_or_else(|| {
            CliError::new(format!(
                "Service \"{service}\" not found. Run `oneuptime service list` to see available services."
            ))
        })?;
    let name = read_string_field(exact, "name");
    Ok((
        read_string_field(exact, "_id"),
        if name.is_empty() {
            trimmed.to_string()
        } else {
            name
        },
    ))
}

/// Prints each new line as it arrives, until a request fails or whatever reads the lines has
/// gone: a line once ([`LogFollowDeduper`]), from the server's time of the last answer less an
/// overlap, waiting longer while nothing new comes and as long as a 429 asks for. `kept` gets
/// the lines that the runtime does not stream.
async fn follow_logs(
    args: &LogsArgs,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    kept: &mut Vec<String>,
) -> Result<(), CliError> {
    let search = LogSearch::read(args, cred_flags, runtime).await?;
    let mut wait_seconds = search.interval_seconds;
    let mut cursor = search.since;
    let mut deduper = LogFollowDeduper::new(FOLLOW_SEEN_LIMIT);
    let mut polls_done = 0usize;

    loop {
        polls_done += 1;
        match search.newest_since(cursor).await {
            Ok((rows, answered_at)) => {
                let mut printed = 0usize;
                let mut newest_line_time = None;
                for row in &rows {
                    let read = row.to_value();
                    if !deduper.insert_row(&read) {
                        continue;
                    }
                    if let Some(ts) = parse_row_time(&read) {
                        if newest_line_time.is_none_or(|prev| ts > prev) {
                            newest_line_time = Some(ts);
                        }
                    }
                    let formatted = format_follow_log_row(row, &search.service_names, display);
                    runtime.live_stdout.print(&formatted);
                    if !runtime.live_stdout.is_streaming() {
                        kept.push(formatted);
                    }
                    printed += 1;
                }

                cursor = next_follow_cursor(cursor, newest_line_time, answered_at);
                wait_seconds =
                    next_follow_interval_seconds(wait_seconds, search.interval_seconds, printed);
            }
            Err(err) if err.resolved_status() == Some(429) => {
                let retry_wait = parse_retry_after_seconds(err.retry_after.as_deref(), Utc::now())
                    .unwrap_or(FOLLOW_MAX_IDLE_INTERVAL_SECONDS);
                wait_seconds = search.interval_seconds.max(retry_wait as f64);
            }
            Err(err) => return Err(err),
        }

        if runtime.live_stdout.is_closed()
            || runtime
                .follow_max_polls
                .is_some_and(|max_polls| polls_done >= max_polls)
        {
            return Ok(());
        }

        // `Math.round(waitSeconds * 1000)` milliseconds, of the runtime's unit of a second.
        let pause = runtime
            .retry_wait_unit
            .mul_f64(((wait_seconds * 1000.0).round() / 1000.0).min(f64::from(u32::MAX)));
        tokio::time::sleep(pause).await;
    }
}

/// Waits for Ctrl-C or SIGTERM, or for `stand_in`, which takes their place in a test. From the
/// first time this is polled neither ends the program by itself any more.
async fn asked_to_stop(stand_in: Option<tokio::sync::watch::Receiver<bool>>) {
    if let Some(mut stop) = stand_in {
        let _ = stop.wait_for(|stop| *stop).await;
        return;
    }
    #[cfg(unix)]
    {
        let [interrupt, terminate] =
            [SignalKind::interrupt(), SignalKind::terminate()].map(|kind| async move {
                match signal(kind) {
                    Ok(mut signal) => {
                        signal.recv().await;
                    }
                    // Not listened for, it ends the program by itself.
                    Err(_) => std::future::pending().await,
                }
            });
        tokio::select! {
            () = interrupt => {}
            () = terminate => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// `readStringField`: a field as text, the `value` of a `{ _type, value }` object, and nothing
/// for a missing or null one.
pub(super) fn read_string_field(row: &Value, key: &str) -> String {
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
pub(super) const GRAY: &str = "\x1b[90m";
pub(super) const CYAN: &str = "\x1b[36m";

/// `formatLogLine`: the time, the severity, the service (its name when `--service` named it)
/// and the body; painted, the severity in red, yellow, gray or blue by how severe it is. Whoever
/// sends a project telemetry wrote all of it, so a log starts at the left and the rest of its
/// body is set in under it: no line of a body can pass for another log.
pub(super) fn format_log_line(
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
    let [time, severity, service_label] =
        [time, severity, service_label].map(|text| printable_on_one_line(&text).into_owned());
    let body = read_string_field(row, "body");
    let body = printable_set_in(&body);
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

/// A row `logs --follow` prints: its JSON on one line (`JSON.stringify(row)`), its keys in the
/// order the server sent them; or its YAML; or its line.
pub(super) fn format_follow_log_row(
    row: &JsValue,
    service_names: &BTreeMap<String, String>,
    display: DisplayOptions,
) -> String {
    // `emitRows`: `JSON.stringify(row)` for JSON, and for every other format the line
    // `formatLogLine` writes, as at a terminal (#14782).
    match display.format {
        OutputFormat::Json => row.to_string(),
        _ => format_log_line(&row.to_value(), service_names, display.use_color),
    }
}

/// What `completion` completes, read from the commands as `collectCompletionMetadata` reads
/// Node's.
pub(super) fn completion_metadata(catalog: &[ResourceDescriptor]) -> CompletionMetadata {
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
pub(super) fn cmd_completion(
    shell: &str,
    display: DisplayOptions,
) -> Result<(String, CliExitCode), CliError> {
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
            format_value(&js!({ "shell": normalized, "script": script }), display),
            CliExitCode::Success,
        ))
    } else {
        Ok((script, CliExitCode::Success))
    }
}
