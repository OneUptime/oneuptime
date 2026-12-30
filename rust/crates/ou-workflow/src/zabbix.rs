//! `Update Zabbix Problem` (`zabbix-update-problem`) workflow step
//! (`#14458` Finding 1, porting Node's `Zabbix/UpdateProblem.ts`).

use std::net::IpAddr;
use std::time::Duration;

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method};
use ou_config::js_json::{self, JsValue};
use ou_http_kit::{
    answer_too_large, not_sent, CertificateCheck, PinnedRequest, PinnedRequestError, RetryConfig,
    SsrfPolicy, TlsOptions,
};
use ou_sandbox::DnsLookup;
use serde_json::{json, Map, Value};
use url::Url;

use crate::api_step::{check_url, refusal_message};
use crate::components::ComponentRunOutcome;
use crate::step_log::StepLog;
use crate::types::WorkflowError;
use crate::webhook_target::WebhookTarget;

/// Zabbix `event.acknowledge` action flags.
const ZABBIX_ACTION_CLOSE: u32 = 1;
const ZABBIX_ACTION_ACKNOWLEDGE: u32 = 2;
const ZABBIX_ACTION_MESSAGE: u32 = 4;

/// Maximum Zabbix problem message length (`ZABBIX_MESSAGE_MAX_LENGTH`).
pub(crate) const ZABBIX_MESSAGE_MAX_LENGTH: usize = 2_048;

/// The most of an answer that is read (`ZABBIX_MAX_RESPONSE_BYTES`).
const ZABBIX_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Sentence appended when a Zabbix trigger forbids manual close (`ZABBIX_CANNOT_CLOSE_SENTENCE`).
pub(crate) const ZABBIX_CANNOT_CLOSE_SENTENCE: &str =
    "Its trigger does not allow closing problems by hand, so the problem stays open until Zabbix sees it recover.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZabbixUpdateKind {
    Acknowledge,
    Close,
    Message,
}

fn read_zabbix_update_kind(val: Option<&Value>) -> Option<ZabbixUpdateKind> {
    let word = val
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())?;
    match word.as_str() {
        "acknowledge" | "acknowledged" | "ack" => Some(ZabbixUpdateKind::Acknowledge),
        "close" | "closed" | "resolve" => Some(ZabbixUpdateKind::Close),
        "message" | "note" | "comment" => Some(ZabbixUpdateKind::Message),
        _ => None,
    }
}

fn is_zabbix_event_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

fn zabbix_api_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    format!("{trimmed}/api_jsonrpc.php")
}

fn limit_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        format!(
            "{}…",
            text.chars()
                .take(max_chars.saturating_sub(1))
                .collect::<String>()
        )
    }
}

fn as_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn read_zabbix_answer(body: &[u8]) -> Result<Value, String> {
    let parsed: Value = serde_json::from_slice(body).map_err(|_| {
        "The answer did not come from Zabbix's API. Check that the Zabbix URL is the address you open Zabbix at.".to_string()
    })?;
    let Some(obj) = parsed.as_object() else {
        return Err("The answer did not come from Zabbix's API. Check that the Zabbix URL is the address you open Zabbix at.".to_string());
    };
    if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
        let msg = as_text(err.get("message")).trim().to_string();
        let data = as_text(err.get("data")).trim().to_string();
        let combined = [msg, data]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        return Err(format!(
            "Zabbix said: {}",
            if combined.is_empty() {
                "an error with no message".to_string()
            } else {
                limit_text(&combined, 500)
            }
        ));
    }
    if let Some(result) = obj.get("result") {
        return Ok(result.clone());
    }
    Err("The answer did not come from Zabbix's API. Check that the Zabbix URL is the address you open Zabbix at.".to_string())
}

enum ZabbixChoice {
    Skip(String),
    Send {
        action: u32,
        message: String,
        summary: String,
    },
}

fn choose_zabbix_update(
    wanted: ZabbixUpdateKind,
    event_id: &str,
    message: &str,
    events: &Value,
) -> ZabbixChoice {
    let problem = events
        .as_array()
        .and_then(|arr| arr.iter().find(|ev| as_text(ev.get("eventid")) == event_id));
    let Some(problem) = problem else {
        return ZabbixChoice::Skip(format!(
            "Zabbix has no problem with event ID {event_id}, or the API token's user cannot see it, so Zabbix was not updated."
        ));
    };
    let r_event_id = as_text(problem.get("r_eventid"));
    let is_resolved = is_zabbix_event_id(&r_event_id) && r_event_id != "0";
    if is_resolved {
        return ZabbixChoice::Skip(format!(
            "Zabbix problem {event_id} is already resolved in Zabbix, so it was left as it is."
        ));
    }
    let is_acked = as_text(problem.get("acknowledged")) == "1";
    let can_close = problem
        .get("relatedObject")
        .and_then(|ro| ro.get("manual_close"))
        .map(|v| as_text(Some(v)) == "1")
        .unwrap_or(false);

    match wanted {
        ZabbixUpdateKind::Acknowledge => {
            if is_acked {
                return ZabbixChoice::Skip(format!(
                    "Zabbix problem {event_id} is already acknowledged in Zabbix, so it was left as it is."
                ));
            }
            let action = if message.is_empty() {
                ZABBIX_ACTION_ACKNOWLEDGE
            } else {
                ZABBIX_ACTION_ACKNOWLEDGE | ZABBIX_ACTION_MESSAGE
            };
            ZabbixChoice::Send {
                action,
                message: limit_text(message, ZABBIX_MESSAGE_MAX_LENGTH),
                summary: format!("Acknowledged Zabbix problem {event_id}."),
            }
        }
        ZabbixUpdateKind::Close => {
            if can_close {
                let action = if message.is_empty() {
                    ZABBIX_ACTION_CLOSE
                } else {
                    ZABBIX_ACTION_CLOSE | ZABBIX_ACTION_MESSAGE
                };
                ZabbixChoice::Send {
                    action,
                    message: limit_text(message, ZABBIX_MESSAGE_MAX_LENGTH),
                    summary: format!("Closed Zabbix problem {event_id}."),
                }
            } else {
                let note = if message.is_empty() {
                    ZABBIX_CANNOT_CLOSE_SENTENCE.to_string()
                } else {
                    format!("{message}\n\n{ZABBIX_CANNOT_CLOSE_SENTENCE}")
                };
                ZabbixChoice::Send {
                    action: ZABBIX_ACTION_ACKNOWLEDGE | ZABBIX_ACTION_MESSAGE,
                    message: limit_text(&note, ZABBIX_MESSAGE_MAX_LENGTH),
                    summary: format!(
                        "Acknowledged Zabbix problem {event_id} instead of closing it: {ZABBIX_CANNOT_CLOSE_SENTENCE}"
                    ),
                }
            }
        }
        ZabbixUpdateKind::Message => ZabbixChoice::Send {
            action: ZABBIX_ACTION_MESSAGE,
            message: limit_text(message, ZABBIX_MESSAGE_MAX_LENGTH),
            summary: format!("Added the message to Zabbix problem {event_id}."),
        },
    }
}

struct ZabbixRpcEndpoint<'a> {
    ssrf_policy: &'a SsrfPolicy,
    api_url: &'a Url,
    ips: &'a [IpAddr],
    token: &'a str,
    token_in_body: bool,
}

/// Why there is no result of Zabbix's.
enum NoResult {
    /// It gave no answer.
    Unreached(String),
    /// It answered something else, as the step says it.
    Answered(String),
}

impl NoResult {
    /// The step's error, `doing` being what it asked Zabbix for.
    fn while_it(self, doing: &str) -> String {
        match self {
            Self::Unreached(why) => format!("Could not reach Zabbix: {why}"),
            Self::Answered(said) => format!("{doing}: {said}"),
        }
    }
}

async fn call_zabbix_rpc(
    endpoint: &ZabbixRpcEndpoint<'_>,
    method: &str,
    params: Value,
) -> Result<Value, NoResult> {
    let ZabbixRpcEndpoint {
        ssrf_policy,
        api_url,
        ips,
        token,
        token_in_body,
    } = *endpoint;
    let mut body_obj = Map::new();
    body_obj.insert("jsonrpc".to_string(), Value::String("2.0".to_string()));
    if token_in_body {
        body_obj.insert("auth".to_string(), Value::String(token.to_string()));
    }
    body_obj.insert("method".to_string(), Value::String(method.to_string()));
    body_obj.insert("params".to_string(), params);
    body_obj.insert("id".to_string(), Value::from(1));

    let body = serde_json::to_vec(&Value::Object(body_obj))
        .map_err(|err| NoResult::Unreached(err.to_string()))?;

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if !token_in_body {
        let auth_val = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            NoResult::Unreached("API Token contains invalid header characters.".to_string())
        })?;
        headers.insert(AUTHORIZATION, auth_val);
    }

    let retry = RetryConfig {
        max_attempts: 1,
        base_delay: Duration::from_millis(100),
        max_delay: Duration::from_secs(1),
        request_timeout: Duration::from_secs(15),
        max_response_bytes: ZABBIX_MAX_RESPONSE_BYTES,
    };

    let request = PinnedRequest {
        method: Method::POST,
        url: api_url.as_str(),
        resolved_ips: ips.to_vec(),
        headers,
        body: Some(Bytes::from(body)),
        certificate_check: CertificateCheck::of_process(),
        tls_options: TlsOptions::default(),
    };
    let answer = match request.send(ssrf_policy, &retry).await {
        Ok(answer) => answer,
        Err(PinnedRequestError::TooLarge { .. }) => {
            return Err(NoResult::Answered(answer_too_large(
                "Zabbix's answer",
                ZABBIX_MAX_RESPONSE_BYTES,
            )));
        }
        Err(error) => {
            let why = not_sent(&error, api_url).unwrap_or_else(|| error.to_string());
            return Err(NoResult::Unreached(why));
        }
    };
    if !answer.status.is_success() {
        let body = js_json::from_slice::<JsValue>(&answer.body).unwrap_or_default();
        let said = match refusal_message(&body) {
            said if said.is_empty() => "an error".to_string(),
            said => said,
        };
        let status = answer.status.as_u16();
        return Err(NoResult::Answered(format!(
            "Zabbix answered {status}: {said}"
        )));
    }
    read_zabbix_answer(&answer.body).map_err(NoResult::Answered)
}

/// Zabbix's API and the addresses it may be asked at, held to the API steps' rules before anything
/// is sent, or why it may not be asked (`SafeWebhookRequest.resolveTarget`).
async fn zabbix_target(
    base_url: &str,
    policy: &SsrfPolicy,
    dns_lookup: &dyn DnsLookup,
) -> Result<(Url, Vec<IpAddr>), String> {
    let url = check_url(&zabbix_api_url(base_url))?;
    let target = WebhookTarget {
        label: "Zabbix URL",
        policy,
        dns_lookup,
    };
    let addresses = target.addresses_of(&url).await?;
    policy
        .validate_url_and_ips(url.as_str(), &addresses)
        .map_err(|err| err.to_string())?;
    Ok((url, addresses))
}

/// Executes `zabbix-update-problem`, returning a multi-port outcome (`updated`, `unchanged`, or `error`).
pub(crate) async fn run_zabbix_update_problem(
    args: &Map<String, Value>,
    ssrf_policy: &SsrfPolicy,
    dns_lookup: &dyn DnsLookup,
    logs: &mut StepLog,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let finish = |port: &str, summary: String, logs: &mut StepLog| {
        logs.push(summary.clone());
        ComponentRunOutcome {
            execute_port_reason: Some(summary.clone()),
            ..ComponentRunOutcome::ok(port, json!({ "summary": summary }))
        }
    };
    let fail = |reason: String, logs: &mut StepLog| {
        logs.push(reason.clone());
        ComponentRunOutcome::ok("error", json!({ "error": reason, "summary": reason }))
    };

    let Some(wanted) = read_zabbix_update_kind(args.get("what-to-do")) else {
        let given = args
            .get("what-to-do")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let msg = if given.is_empty() {
            "What To Do is empty, so Zabbix was not updated."
        } else {
            "What To Do is not acknowledge, close or message, so Zabbix was not updated."
        };
        return Ok(finish("unchanged", msg.to_string(), logs));
    };

    let event_id = as_text(args.get("event-id")).trim().to_string();
    if !is_zabbix_event_id(&event_id) {
        return Ok(fail(
            "Event ID must be a Zabbix event ID, a number, so Zabbix was not updated.".to_string(),
            logs,
        ));
    }

    let token = args
        .get("api-token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if token.is_empty() {
        return Ok(fail(
            "API Token is empty, so Zabbix was not updated.".to_string(),
            logs,
        ));
    }

    let raw_url = args
        .get("zabbix-url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if raw_url.is_empty() {
        return Ok(fail(
            "Zabbix URL is empty, so Zabbix was not updated.".to_string(),
            logs,
        ));
    }

    let message = args
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();

    let token_in_body = matches!(args.get("zabbix-6-0"), Some(Value::Bool(true)))
        || matches!(args.get("zabbix-6-0"), Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("true"));

    let (api_url, ips) = match zabbix_target(raw_url, ssrf_policy, dns_lookup).await {
        Ok(target) => target,
        Err(refusal) => return Ok(fail(refusal, logs)),
    };

    let zabbix_endpoint = ZabbixRpcEndpoint {
        ssrf_policy,
        api_url: &api_url,
        ips: &ips,
        token,
        token_in_body,
    };

    let (action, sent_message, summary) = if wanted == ZabbixUpdateKind::Message {
        if message.is_empty() {
            return Ok(finish(
                "unchanged",
                "Message is empty, so Zabbix was not updated.".to_string(),
                logs,
            ));
        }
        (
            ZABBIX_ACTION_MESSAGE,
            limit_text(message, ZABBIX_MESSAGE_MAX_LENGTH),
            format!("Added the message to Zabbix problem {event_id}."),
        )
    } else {
        let read_result = match call_zabbix_rpc(
            &zabbix_endpoint,
            "event.get",
            json!({
                "eventids": [event_id],
                "output": ["eventid", "r_eventid", "acknowledged"],
                "selectRelatedObject": ["triggerid", "manual_close"],
            }),
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                let doing = format!("Could not read Zabbix problem {event_id}");
                return Ok(fail(err.while_it(&doing), logs));
            }
        };

        match choose_zabbix_update(wanted, &event_id, message, &read_result) {
            ZabbixChoice::Skip(reason) => return Ok(finish("unchanged", reason, logs)),
            ZabbixChoice::Send {
                action,
                message,
                summary,
            } => (action, message, summary),
        }
    };

    let mut params = Map::new();
    params.insert("eventids".to_string(), json!([event_id]));
    params.insert("action".to_string(), Value::from(action));
    if !sent_message.is_empty() {
        params.insert("message".to_string(), Value::String(sent_message));
    }

    let ack_result =
        match call_zabbix_rpc(&zabbix_endpoint, "event.acknowledge", Value::Object(params)).await {
            Ok(res) => res,
            Err(err) => {
                let doing = format!("Zabbix did not update problem {event_id}");
                return Ok(fail(err.while_it(&doing), logs));
            }
        };

    let updated_ids = ack_result
        .get("eventids")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if updated_ids == 0 {
        return Ok(fail(
            format!("Zabbix answered, but did not say it updated problem {event_id}."),
            logs,
        ));
    }

    Ok(finish("updated", summary, logs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_zabbix_update_handles_resolved_acked_and_manual_close_fallback() {
        let resolved = json!([{ "eventid": "42", "r_eventid": "99", "acknowledged": "0" }]);
        assert!(matches!(
            choose_zabbix_update(ZabbixUpdateKind::Close, "42", "", &resolved),
            ZabbixChoice::Skip(_)
        ));

        let acked = json!([{ "eventid": "42", "r_eventid": "0", "acknowledged": "1" }]);
        assert!(matches!(
            choose_zabbix_update(ZabbixUpdateKind::Acknowledge, "42", "", &acked),
            ZabbixChoice::Skip(_)
        ));

        let no_manual_close = json!([{
            "eventid": "42",
            "r_eventid": "0",
            "acknowledged": "0",
            "relatedObject": { "triggerid": "1", "manual_close": "0" }
        }]);
        let choice = choose_zabbix_update(
            ZabbixUpdateKind::Close,
            "42",
            "Resolved in OneUptime",
            &no_manual_close,
        );
        assert!(matches!(
            choice,
            ZabbixChoice::Send { action, ref message, .. }
                if action == (ZABBIX_ACTION_ACKNOWLEDGE | ZABBIX_ACTION_MESSAGE)
                    && message.contains(ZABBIX_CANNOT_CLOSE_SENTENCE)
        ));
    }
}
