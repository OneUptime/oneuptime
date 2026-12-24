//! Integration commands: `deploy`, `dbt`, `dsym`, `data-checks`, and `cloud-cost`.

use super::*;

pub(super) async fn cmd_deploy(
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
    let event = build_change_event(ChangeEventInput {
        event_type: &args.event_type,
        title: args.title.as_deref(),
        service: args.service.as_deref(),
        service_version: args.service_version.as_deref(),
        previous_version: args.previous_version.as_deref(),
        commit: args.commit.as_deref(),
        repository: args.repository.as_deref(),
        branch: args.branch.as_deref(),
        pull_request: args.pull_request.as_deref(),
        environment: args.environment.as_deref(),
        description: args.description.as_deref(),
        time: args.time.as_deref(),
        attributes: &attrs,
    })?;

    let resp = runtime
        .api_client(&base_url, "")?
        .post_ingest(
            &key,
            "/telemetry/change-events/v1/ingest",
            json!({ "events": [event.to_value()] }),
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
            format_json(&js!({ "ingested": resp.answer.get("ingested"), "event": event })),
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
pub(super) async fn cmd_dbt(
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

    let client = runtime.api_client(&base_url, "")?;
    let resp = client
        .post_ingest(&key, "/telemetry/dbt/v1/artifacts", Value::Object(payload))
        .await?;
    let resp = client.holding(resp, "the dbt project", |summary| {
        summary.get("projectName").is_some_and(js_truthy)
    })?;

    if display.is_json_requested() {
        return Ok((format_json(&resp.answer), CliExitCode::Success));
    }
    Ok((
        crate::color::success(&describe_dbt_upload(&resp.body), display.use_color),
        CliExitCode::Success,
    ))
}

/// `readDbtArtifact`: the file named by its flag, else `default_name` in the target folder
/// (`path.join`), which may be missing. What is read must be a JSON object.
pub(super) fn read_dbt_artifact(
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
pub(super) fn node_path_join(dir: &str, file: &str) -> String {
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
pub(super) fn describe_dbt_upload(summary: &Value) -> String {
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
pub(super) fn js_truthy(value: &Value) -> bool {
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
pub(super) fn js_number_or_zero(value: Option<&Value>) -> f64 {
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
pub(super) fn js_text_to_number(text: &str) -> f64 {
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

pub(super) async fn cmd_dsym(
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
    // What OneUptime stored, to read, and as it answered it, to print.
    let mut stored = Vec::new();
    let mut stored_answers: Vec<JsValue> = Vec::new();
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
                .and_then(|resp| {
                    client.holding(resp, "the dSYMs it stored", |answer| {
                        holds_list(answer, "dsyms")
                    })
                }) {
                Ok(resp) => {
                    if let Some(answered) = resp.body.get("dsyms").and_then(Value::as_array) {
                        stored.extend(answered.iter().cloned());
                    }
                    if let Some(answered) = resp.answer.get("dsyms").and_then(JsValue::as_array) {
                        stored_answers.extend(answered.iter().cloned());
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
            format_json(&js!({ "dsyms": stored_answers })),
            CliExitCode::Success,
        ));
    }
    Ok((describe_dsym_upload(&stored), CliExitCode::Success))
}

pub(super) async fn cmd_data_checks(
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
    let resp = client.holding(resp, "what it applied", |result| {
        ["created", "updated", "removed", "unchanged"]
            .iter()
            .all(|list| holds_list(result, list))
    })?;
    let errors = js_list_len(resp.body.get("errors"));
    if display.is_json_requested() {
        // The result is printed whether it applied or not; then an error exits non-zero.
        let printed = format_json(&resp.answer);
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
pub(super) fn js_list_len(value: Option<&Value>) -> usize {
    value.and_then(Value::as_array).map_or(0, Vec::len)
}

/// `describeApplyResult`: what changed, in one line, then each warning; or nothing applied,
/// and each error on its own line.
pub(super) fn describe_apply_result(result: &Value) -> String {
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

pub(super) async fn cmd_cloud_cost(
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
                let csv_text = resp.body.as_str().unwrap_or_default();
                let left_to_print = runtime.live_stdout.write_file_text(csv_text);
                return Ok((left_to_print, CliExitCode::Success));
            }
            let resp = client.holding(resp, "the costs", |answer| {
                ["shares", "rest", "items"]
                    .iter()
                    .any(|list| holds_list(answer, list))
            })?;
            if display.is_json_requested() {
                return Ok((format_json(&resp.answer), CliExitCode::Success));
            }
            let rows = cloud_cost_breakdown_rows(&resp.body);
            let total_line = cloud_cost_total_line(&resp.body);
            Ok((
                format!(
                    "{}\n{}",
                    format_value(&JsValue::Array(rows), display),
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
                        format_json(&js!({
                            "file": path.to_string_lossy().into_owned(),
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
            let left_to_print = runtime.live_stdout.write_file_text(csv_text);
            Ok((left_to_print, CliExitCode::Success))
        }
    }
}

/// `Number.parseFloat(options.interval)`, refused when it is not a number above zero.
pub(super) fn follow_interval_seconds(raw: &str) -> Result<f64, CliError> {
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
pub(super) fn non_empty(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// The days a cloud-cost request reads: both dates, else the period (`period`, else
/// `default_period`), as `toBreakdownBody` and `toExportBody` put them.
pub(super) fn insert_cloud_cost_window(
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
pub(super) fn cents(value: f64) -> JsValue {
    let rounded = (value * 100.0 + 0.5).floor() / 100.0;
    if rounded.fract() == 0.0 && rounded.abs() < 9.0e15 {
        (rounded as i64).to_js()
    } else {
        rounded.to_js()
    }
}

/// `toChangePercent`: a change in percent, or "" with nothing to compare with.
pub(super) fn change_percent(amount: f64, previous: f64) -> String {
    if !previous.is_finite() || previous.abs() < 0.005 {
        return String::new();
    }
    format!("{:.1}%", (amount - previous) / previous.abs() * 100.0)
}

/// `toBreakdownRows`: each share and the rest, with the period before and the change between
/// them when the answer has it, each row's keys in Node's order. An answer that lists `items`
/// (each a `key` with its billed cost) gives a row for each.
pub(super) fn cloud_cost_breakdown_rows(answer: &Value) -> Vec<JsValue> {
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
            rows.push(js!({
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
            let mut row = JsObject::new();
            row.insert(
                "name",
                JsValue::String(text_of(item.get("name")).unwrap_or_default()),
            );
            row.insert(
                "key",
                JsValue::String(
                    text_of(item.get("key"))
                        .or_else(|| text_of(item.get("kind")))
                        .unwrap_or_default(),
                ),
            );
            row.insert("amount", cents(amount));
            if has_previous {
                row.insert("previousAmount", cents(previous));
                row.insert("change", JsValue::String(change_percent(amount, previous)));
            }
            rows.push(JsValue::Object(row));
        }
    }
    rows
}

/// The line after a breakdown's table: its days, its basis and its total, and the period
/// before's. An answer with `totalBilledCost` in place of `total` is billed costs.
pub(super) fn cloud_cost_total_line(answer: &Value) -> String {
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
