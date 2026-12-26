//! Dynamic Schema-IR resource CRUD, count, and state-change action commands.

use super::*;
use crate::client::ApiResponse;
use serde::de::DeserializeOwned;

/// Runs a resource's command, with what commander read for it.
pub(super) async fn cmd_dynamic_resource(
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
        "update" => {
            cmd_resource_update(resource, parsed, cred_flags, display, runtime, stderr_lines).await
        }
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
pub(super) struct ResourceDescription {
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
pub(super) fn describe_writes(field: &DescribedField) -> &'static str {
    match (field.create, field.update) {
        (true, true) => "create, update",
        (true, false) => "create",
        (false, true) => "update",
        (false, false) => "read only",
    }
}

/// The flag a field is set with: its own, its address's, or `--data` (`describeFlag`).
pub(super) fn describe_flag(field: &DescribedField) -> String {
    match (&field.flag, &field.email_flag) {
        (Some(flag), Some(email_flag)) => format!("{flag} or {email_flag}"),
        (Some(flag), None) => flag.clone(),
        _ if field.create || field.update => "in --data".to_string(),
        _ => String::new(),
    }
}

/// `oneuptime <resource> fields`: what the resource's fields are, from the models, with no
/// key and no request (`printResourceFields`): JSON for `-o json`, else a table.
pub(super) fn cmd_resource_fields(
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
pub(super) const LIST_ALL_PAGE_SIZE: usize = 100;
pub(super) const LIST_ALL_MAX_RECORDS: usize = 100_000;

pub(super) async fn cmd_resource_list(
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
    let query: Value = json_option(parsed, "--query")?;
    let sort: JsValue = json_option(parsed, "--sort")?;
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
        let mut all_rows: Vec<JsValue> = Vec::new();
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
                        .map(|r| r.answer)
                }
            })
            .await?;
            if let Some(warning) = left_out_fields_warning(&stripped) {
                stderr_lines.push(crate::color::warning(&warning, display.use_color));
            }
            let batch = resp_val
                .get("data")
                .and_then(JsValue::as_array)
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
            format_value(&JsValue::Array(all_rows), display),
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
        async move { c.list(&p, q, sel, skip, limit, s).await.map(|r| r.answer) }
    })
    .await?;
    if let Some(warning) = left_out_fields_warning(&stripped) {
        stderr_lines.push(crate::color::warning(&warning, display.use_color));
    }
    let data = resp_val.get("data").cloned().unwrap_or(resp_val);
    Ok((format_value(&data, display), CliExitCode::Success))
}

pub(super) async fn cmd_resource_get(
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
            c.read(&p, &r, sel).await.map(|x| x.answer).map_err(|e| {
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
pub(super) fn invalid_json_argument(raw: &str) -> CliError {
    CliError::new(format!("Invalid JSON: {raw}"))
}

pub(super) async fn cmd_resource_create(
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
    say_what_it_takes(&resp, display, stderr_lines);
    Ok((format_value(&resp.answer, display), CliExitCode::Success))
}

/// Says what a write that was made takes from others, when OneUptime said so: a drop filter whose
/// logs a monitor reads, say.
fn say_what_it_takes(
    answer: &ApiResponse,
    display: DisplayOptions,
    stderr_lines: &mut Vec<String>,
) {
    if let Some(warning) = &answer.write_warning {
        stderr_lines.push(crate::color::warning(warning, display.use_color));
    }
}

pub(super) async fn cmd_resource_update(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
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
    say_what_it_takes(&resp, display, stderr_lines);
    // Node's update says nothing of what OneUptime left out: the note is about a new record.
    let out = format_value(&resp.answer, display);
    if display.quiet && out.is_empty() {
        Ok((id, CliExitCode::Success))
    } else {
        Ok((out, CliExitCode::Success))
    }
}

pub(super) async fn cmd_resource_delete(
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
                        &js!({ "_id": record_id, "deleted": false, "cancelled": true }),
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
            format_value(&js!({ "_id": record_id, "deleted": true }), display),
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

pub(super) async fn cmd_resource_count(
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
    let query: Value = json_option(parsed, "--query")?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    let resp = client.count(&resource.api_path, query).await?;
    let count = resp.answer.get("count").unwrap_or(&JsValue::Null);
    Ok((format_value(count, display), CliExitCode::Success))
}

pub(super) async fn cmd_resource_count_by_group(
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
    let query: Value = json_option(parsed, "--query")?;
    let client = runtime.api_client(&creds.api_url, &creds.api_key)?;
    let resp = client
        .count_by_group(&resource.api_path, query, group_by)
        .await?;

    if matches!(display.format, OutputFormat::Json | OutputFormat::Yaml) {
        return Ok((format_value(&resp.answer, display), CliExitCode::Success));
    }
    // `toCountByGroupRows`: a group's values under their fields' names, in --group-by's
    // order, then its count.
    let mut rows = Vec::new();
    let groups = resp.answer.get("groups").and_then(JsValue::as_array);
    for group in groups.into_iter().flatten() {
        let mut row = JsObject::new();
        let values = group.get("values").and_then(JsValue::as_object);
        for field in &fields {
            let val = values
                .and_then(|v| v.get(field))
                .or_else(|| group.get(field))
                .cloned()
                .unwrap_or(JsValue::Null);
            row.insert(field.as_str(), val);
        }
        row.insert(
            "count",
            group.get("count").cloned().unwrap_or(JsValue::Null),
        );
        rows.push(JsValue::Object(row));
    }
    if resp.body.get("hasMore").and_then(Value::as_bool) == Some(true) {
        stderr_lines.push(format!(
            "Warning: More than {COUNT_BY_GROUP_MAX_GROUPS} groups: these are the largest {COUNT_BY_GROUP_MAX_GROUPS}. Narrow --query, or group by fewer fields."
        ));
    }
    Ok((
        format_value(&JsValue::Array(rows), display),
        CliExitCode::Success,
    ))
}

pub(super) async fn cmd_resource_action(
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
                    &js!({ "_id": note_id, "recordId": record_id, "visibility": visibility }),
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

    if let Some(current) = current.filter(|current| is_at_or_past(current, &target, flag)) {
        let result = js!({
            "_id": record_id,
            "action": action,
            "changed": false,
            "state": js!({
                "_id": id_of(current.get("_id")),
                "name": js_string_or_empty(current.get("name")),
            }),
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
    let result = js!({
        "_id": record_id,
        "action": action,
        "changed": true,
        "state": js!({ "_id": target_id, "name": target_name }),
    });
    Ok(state_change_output(
        &result, resource, &raw_id, action, display,
    ))
}

/// `DONE` in `ActionCommands.ts`: what a state change did, in the past tense.
pub(super) fn state_change_done(action: &str) -> &'static str {
    match action {
        "acknowledge" => "acknowledged",
        "resolve" => "resolved",
        "start" => "started",
        _ => "ended",
    }
}

/// The plural name of the states at `state_path` (`new machine.stateModelType().pluralName`):
/// "Incident States", "Alert States", "Scheduled Maintenance States".
pub(super) fn state_path_plural_name(state_path: &str) -> String {
    build_resource_catalog()
        .iter()
        .find(|resource| resource.api_path == state_path)
        .map(|resource| resource.plural_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "states".to_string())
}

/// Whether a record in the state `current` is where an action moves it already, or past it: its
/// state has the action's `flag`, or a place at or after `target` in the order of the project's
/// states, from where OneUptime lets no record move back to `target`. A resolved record counts as
/// acknowledged wherever its state stands (`AcknowledgedStateUtil.isStateAcknowledged`).
pub(super) fn is_at_or_past(current: &Value, target: &Value, flag: &str) -> bool {
    let has = |flag: &str| current.get(flag).and_then(Value::as_bool) == Some(true);
    if has(flag) || (flag == "isAcknowledgedState" && has("isResolvedState")) {
        return true;
    }
    let place = |state: &Value| state.get("order").and_then(Value::as_f64);
    matches!((place(current), place(target)), (Some(current), Some(target)) if current >= target)
}

/// What a state change prints, as `registerStateChangeCommand` prints it: `-q` the record's
/// ID; JSON or YAML the result (`StateChangeResult`); else a sentence naming the record as it
/// was given and the state it is in (green when it moved, blue when it was there already).
pub(super) fn state_change_output(
    result: &JsValue,
    resource: &ResourceDescriptor,
    given_id: &str,
    action: &str,
    display: DisplayOptions,
) -> (String, CliExitCode) {
    if display.quiet {
        let id = result
            .get("_id")
            .and_then(JsValue::as_str)
            .unwrap_or_default();
        return (id.to_string(), CliExitCode::Success);
    }
    if display.is_structured_requested() {
        return (format_value(result, display), CliExitCode::Success);
    }
    let done = state_change_done(action);
    let state_name = result
        .get("state")
        .and_then(|state| state.get("name"))
        .and_then(JsValue::as_str)
        .unwrap_or_default();
    let singular = &resource.singular_name;
    let line = if result.get("changed").and_then(JsValue::as_bool) == Some(true) {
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
pub(super) async fn resolve_record_id(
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
pub(super) fn rows_of(answer: &Value) -> &[Value] {
    match answer {
        Value::Array(rows) => rows,
        _ => answer
            .get("data")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
    }
}

/// `idOf` in `ActionCommands.ts`: an ID as text, or the `value` or `_id` text it wraps.
pub(super) fn id_of(value: Option<&Value>) -> String {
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

pub(super) fn parse_write_payload(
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
pub(super) async fn resolve_people(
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
pub(super) fn not_in_project_error(email: &str) -> CliError {
    CliError::new(format!(
        "No one in this project, or invited to it, has the email address {email}. Invite them with `oneuptime team-member create --team-id <team-id> --user-email {email}`, or, if they changed their address in OneUptime, use the new one."
    ))
}

/// `String(value)`: `null` as `null`, and everything else as `js_string` writes it.
pub(super) fn js_to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Number(number) => js_number_text(number.as_f64().unwrap_or_default()),
        other => js_string(other),
    }
}

/// `JSON.parse(fs.readFileSync(path, "utf-8"))`, failing as it fails in Node: with the
/// file system's error, or the parser's.
pub(super) fn read_json_file(path: &str) -> Result<Value, CliError> {
    let bytes = fs::read(path).map_err(|error| CliError::new(node_read_error(path, &error)))?;
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(&text).map_err(|error| {
        // A text V8 reads that serde does not: a string with half a surrogate pair.
        CliError::new(json_parse_error(&text).unwrap_or_else(|| error.to_string()))
    })
}

/// Errors Node's `fs.readFileSync` throws, by the kind of error the system gave: its code,
/// its words, and the call and path when Node names them.
pub(super) const NODE_READ_ERRORS: &[(std::io::ErrorKind, &str)] = &[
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
pub(super) fn node_read_error(path: &str, error: &std::io::Error) -> String {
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
pub(super) fn spread_into(fields: &mut Map<String, Value>, value: Value) {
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
pub(super) fn parse_count(flag: &str, raw: &str) -> Result<Value, CliError> {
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
pub(super) fn select_for(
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
/// `{}` in place of none, or of what JavaScript holds false (`0`, `null`, `false`, `""`). Read as
/// a [`JsValue`], it keeps its fields in the order they were typed.
pub(super) fn json_option<T: DeserializeOwned>(parsed: &Parsed, flag: &str) -> Result<T, CliError> {
    const NONE: &str = "{}";
    let mut given = parsed
        .text(flag)
        .filter(|raw| !raw.is_empty())
        .unwrap_or(NONE);
    let refused = |raw: &str| invalid_json_argument(raw);
    let value: Value = serde_json::from_str(given).map_err(|_| refused(given))?;
    if !js_truthy(&value) {
        given = NONE;
    }
    serde_json::from_str(given).map_err(|_| refused(given))
}
