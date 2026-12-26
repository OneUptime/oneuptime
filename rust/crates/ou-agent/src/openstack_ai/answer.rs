//! What a service answered, as the agent prints it: a list in its columns, which says when it is
//! not whole and how to go on, one object field by field, and a refusal with what to do about it.

use super::columns::project_list_rows;
use super::executor::never_ran;
use super::session::{ServiceResponse, MAX_OPENSTACK_RESPONSE_BYTES};
use super::{
    redact_openstack_text, OpenStackApiRequest, OpenStackApiService, OpenStackOutputFormat,
    OPENSTACK_COMMAND_ROUTES, OPENSTACK_MAX_LIST_LIMIT, OPENSTACK_PROGRAM,
    OPENSTACK_REDACTED_MARKER,
};
use crate::proxmox_ai::render::{
    limited, render, text_value, Rendered, SecretNames, RENDER_BUDGET_BYTES,
};
use crate::resource_ai::{redacted_exec_result, ResourceCommandExecutionResult};
use crate::xcp_ng_ai::json::shorten;
use ou_config::js_json::{self, JsValue};
use ou_resource_policy::proxmox::ProxmoxOutputFormat;
use ou_resource_policy::AiResourceType;
use serde_json::Value;

/// How much of a service's own words about a refusal is said.
const MAX_API_MESSAGE_CHARS: usize = 500;

/// How deep an answer is looked through for secrets. No real one is as deep: what lies below is
/// not printed.
const MAX_MASK_DEPTH: usize = 32;

/// What came of a command that a service answered. It went well when there is no `error`.
fn finish(
    exit_code: i32,
    stdout: &str,
    stderr: &str,
    error: Option<String>,
) -> ResourceCommandExecutionResult {
    redacted_exec_result(
        AiResourceType::OpenStackCloud,
        OPENSTACK_PROGRAM,
        error.is_none(),
        exit_code,
        stdout,
        stderr,
        error,
    )
}

/// A service's answer to the read `request`, as the command's result (`describeAnswer`).
pub(super) fn describe_answer(
    request: &OpenStackApiRequest,
    answer: &ServiceResponse,
) -> ResourceCommandExecutionResult {
    let (service, path) = (request.service.display_name(), &request.path);
    let status = answer.status;
    if !(200..300).contains(&status) {
        let refused = describe_refusal(request.service, &request.method, path, answer);
        if is_redirect(status) {
            // Nothing was read of the service: the command never ran.
            return never_ran(refused);
        }
        let stderr = match said_of(answer) {
            said if said.is_empty() => format!("HTTP {status}"),
            said => format!("HTTP {status} {said}"),
        };
        return finish(1, "", &stderr, Some(format!("Exit code 1: {refused}")));
    }
    if answer.is_cut {
        let limit = MAX_OPENSTACK_RESPONSE_BYTES / (1024 * 1024);
        let message = format!("{service}'s answer is longer than the {limit} MiB the agent reads. Ask for less, e.g. with --limit.");
        let error = format!("Exit code 1: {message}");
        return finish(1, "", &message, Some(error));
    }
    match js_json::parse(&answer.body_text) {
        Some(body) => finish(0, &render_answer(request, body), "", None),
        None => finish(
            1,
            &limited(&answer.body_text),
            &format!("HTTP {status}: the answer is not {service}'s JSON"),
            Some(format!("Exit code 1: the server at {path} answered, but not as {service} does (its answer is not JSON). Is the catalog's URL for it right?")),
        ),
    }
}

/// Whether a service sent the agent somewhere else, where it never goes: its token stays with it.
fn is_redirect(status: u16) -> bool {
    // 300 is a choice between versions of the API.
    (301..400).contains(&status)
}

/// Why a service did not do what it was asked, in its own words, and what to do about it
/// (`describeHttpFailure`). It names the credential that was used, and never its secret.
pub(super) fn describe_refusal(
    service: OpenStackApiService,
    method: &str,
    path: &str,
    answer: &ServiceResponse,
) -> String {
    let service = service.display_name();
    let is_change = method != "GET";
    let (status, source) = (answer.status, &answer.credential_source);
    if is_redirect(status) {
        return format!("{service} answered {method} {path} with a redirect (HTTP {status}), which the agent never follows, so its token stays with it. The cloud's catalog should name the API itself, not a proxy or a login page.");
    }
    let advice = match status {
        401 if answer.has_access_rules => {
            let (rules, call) = if is_change {
                ("write-application-credential-access-rules.json", "change")
            } else {
                ("application-credential-access-rules.json", "read")
            };
            format!(" This credential is limited by access rules, and they do not list this path, or {service} has no service_type set for keystonemiddleware. Make a new credential from the rules the OpenStack agent ships (access/{rules}), which list every {call} the AI agent makes.")
        }
        401 => format!(" {service} did not accept the token from {source}. Check that {service}'s keystonemiddleware can validate tokens."),
        403 if is_change => format!(" The credential in {source} may not make this change. The OpenStack agent's README says how to give the write credential the least it needs, on each way of deploying a cloud."),
        403 => format!(" The credential in {source} may not read this. The OpenStack agent's README says what each level of access sees: hypervisors and services take level 1 or 2, and Cinder's services and pools level 1."),
        404 => format!(" This cloud has no such thing, or {service} here does not have this API."),
        409 if is_change => format!(" {service} will not do this while the thing it names is in the state it is in: read it again before trying anything else."),
        300 | 406 => format!(" This {service} does not speak the API version the agent asked for."),
        500.. => {
            let region = answer.region.as_ref();
            let region = region.map_or_else(String::new, |region| format!(" in region {region}"));
            format!(" {service} is failing{region}, or something in front of it is: this is itself a finding.")
        }
        _ => String::new(),
    };
    let said = match said_of(answer) {
        said if said.is_empty() => said,
        said => format!(" ({said})"),
    };
    format!("{service} answered {method} {path} with HTTP {status}{said}.{advice}")
}

/// What a service says of its refusal, on one line: in its answer, or else in the status line. It
/// is redacted on its own, before a sentence quotes it.
fn said_of(answer: &ServiceResponse) -> String {
    let said = answer.json().as_ref().and_then(read_api_error_message);
    redact_openstack_text(&said.unwrap_or_else(|| shorten(&answer.reason)))
}

/// What a service's error answer says (`readApiErrorMessage`): Nova and Cinder wrap it in the
/// error's own name, Neutron in NeutronError, Keystone in error and Placement in errors.
pub(super) fn read_api_error_message(body: &Value) -> Option<String> {
    let said = |of: &Value, key: &str| of.get(key).and_then(Value::as_str).map(str::to_string);
    let text = match body.pointer("/errors/0") {
        Some(first) => [said(first, "title"), said(first, "detail")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(": "),
        None => body
            .as_object()?
            .values()
            .find_map(|value| said(value, "message"))
            .or_else(|| said(body, "message"))?,
    };
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    Some(match flat.char_indices().nth(MAX_API_MESSAGE_CHARS) {
        Some((end, _)) => format!("{}...", &flat[..end]),
        None => flat,
    })
}

/// Whether the field `name` holds a secret. An extension puts its own name before a field's:
/// `OS-EXT-SRV-ATTR:user_data`.
fn is_secret(secrets: &mut SecretNames, name: &str) -> bool {
    secrets.has(name)
        || name
            .rsplit_once(':')
            .is_some_and(|(_, own)| secrets.has(own))
}

/// `value` without what its fields' names say is a secret: the redactor does not see the name of
/// a column next to a value in a table. A secret that is null or empty stays, so an instance
/// without user data reads as having none (`maskSecretFields`).
pub(super) fn mask_secret_fields(
    value: JsValue,
    secrets: &mut SecretNames,
    depth: usize,
) -> JsValue {
    match value {
        JsValue::Array(_) | JsValue::Object(_) if depth > MAX_MASK_DEPTH => {
            JsValue::from(OPENSTACK_REDACTED_MARKER)
        }
        JsValue::Array(items) => {
            let items = items.into_iter();
            JsValue::Array(
                items
                    .map(|item| mask_secret_fields(item, secrets, depth + 1))
                    .collect(),
            )
        }
        JsValue::Object(fields) => {
            let fields = fields.into_iter().map(|(name, field)| {
                let has_value = !field.is_null() && field.as_str() != Some("");
                let field = if has_value && is_secret(secrets, &name) {
                    JsValue::from(OPENSTACK_REDACTED_MARKER)
                } else {
                    mask_secret_fields(field, secrets, depth + 1)
                };
                (name, field)
            });
            JsValue::Object(fields.collect())
        }
        value => value,
    }
}

/// One object's answer: `{"server": {...}}` is the server, and Glance's is itself
/// (`unwrapObjectAnswer`).
fn unwrapped(body: &JsValue) -> &JsValue {
    let only = body.as_object().filter(|fields| fields.len() == 1);
    only.and_then(|fields| fields.iter().next())
        .map(|(_, inner)| inner)
        .filter(|inner| inner.as_object().is_some())
        .unwrap_or(body)
}

/// What a read prints of its answer (`renderAnswer`).
fn render_answer(request: &OpenStackApiRequest, body: JsValue) -> String {
    let mut secrets = SecretNames::new(redact_openstack_text);
    let body = mask_secret_fields(body, &mut secrets, 0);
    let mut print = |data: &JsValue, format: ProxmoxOutputFormat| {
        render(data, format, RENDER_BUDGET_BYTES, &mut |name: &str| {
            is_secret(&mut secrets, name)
        })
    };
    let format = match request.format {
        OpenStackOutputFormat::Json => ProxmoxOutputFormat::JsonPretty,
        OpenStackOutputFormat::Table => ProxmoxOutputFormat::Text,
    };
    let Some(list_key) = request.list_key.as_deref() else {
        let Rendered { text, omitted } = print(unwrapped(&body), format);
        if omitted == 0 {
            return text;
        }
        return format!("{text}\n... [{omitted} more fields not shown: the answer is longer than the agent prints.]");
    };
    // Swift's list is one itself: there is no key to look under.
    let rows = body.as_array().or_else(|| body.get(list_key)?.as_array());
    let Some(rows) = rows else {
        let Rendered { text, .. } = print(&body, ProxmoxOutputFormat::JsonPretty);
        return format!("[The answer has no list of {list_key}.]\n{text}");
    };
    let printed = JsValue::Array(project_list_rows(&request.route, rows));
    let count = printed.as_array().map_or(0, <[JsValue]>::len);
    let Rendered { text, omitted } = print(&printed, format);
    let mut lines = vec![match request.format {
        OpenStackOutputFormat::Table if count == 0 => format!("[No {list_key} in this answer.]"),
        _ => text,
    }];
    if omitted > 0 {
        lines.push(format!("... [{omitted} more rows not shown: the answer is longer than the agent prints. Ask for less with --limit or a filter.]"));
    }
    if may_have_more(&body, list_key, rows.len(), request.limit) {
        let last_shown = (count - omitted)
            .checked_sub(1)
            .and_then(|last| printed.as_array()?.get(last));
        lines.push(format!(
            "... [There may be more than these {} rows: this list stops at its limit. {}]",
            rows.len(),
            how_to_go_on(request, last_shown)
        ));
    }
    if body.get("truncated") == Some(&JsValue::Bool(true)) {
        lines.push("... [Keystone cut this list at its own limit, and there are more rows than it answered. Narrow it with a filter.]".to_string());
    }
    lines.join("\n")
}

/// Whether the cloud may have more of a list than it answered: it names a next page, or the page
/// is full (`saysThereIsMore`). The agent makes one call, so it goes to no next page.
fn may_have_more(body: &JsValue, list_key: &str, rows: usize, limit: Option<usize>) -> bool {
    let is_text = |value: &JsValue| value.as_str().is_some_and(|text| !text.is_empty());
    let names_a_page = |links: &JsValue| match links {
        JsValue::Array(links) => links
            .iter()
            .any(|link| link.get("rel").and_then(JsValue::as_str) == Some("next")),
        JsValue::Object(links) => links.get("next").is_some_and(is_text),
        address => is_text(address),
    };
    // Nova, Neutron, Cinder and Manila name it under the list's own key, Trove, Keystone and
    // Designate under links, and Glance as next.
    let own_links = format!("{list_key}_links");
    let says_so = [own_links.as_str(), "links", "next"]
        .into_iter()
        .any(|key| body.get(key).is_some_and(names_a_page));
    says_so || limit.is_some_and(|limit| rows >= limit)
}

/// How to read the rows that come after `last`, the last one shown.
fn how_to_go_on(request: &OpenStackApiRequest, last: Option<&JsValue>) -> String {
    let mut routes = OPENSTACK_COMMAND_ROUTES.iter();
    let route = routes.find(|route| route.command == request.route);
    // Swift's containers have a name and no ID.
    let marker = last.and_then(|row| row.get("id").or_else(|| row.get("name")));
    let marker = marker
        .map(text_value)
        .filter(|marker| route.is_some_and(|route| route.takes_marker(marker)));
    match marker {
        Some(marker) => format!("Continue with --marker {marker}."),
        None if request
            .limit
            .is_some_and(|limit| limit < OPENSTACK_MAX_LIST_LIMIT) =>
        {
            format!("Ask for more with --limit, up to {OPENSTACK_MAX_LIST_LIMIT}, or narrow it with a filter.")
        }
        None => "Narrow it with a filter.".to_string(),
    }
}

#[cfg(test)]
mod tests;
