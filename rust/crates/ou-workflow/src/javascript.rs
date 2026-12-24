//! The Custom JavaScript Code and Check With JavaScript steps, as Node's
//! `JavaScript.ts` and `JavaScriptCheck.ts` run them, in `ou-sandbox`.
//!
//! A step whose script cannot run, or throws, takes the error port with the
//! reason; it does not fail the workflow.
//!
//! Not as Node:
//!
//! - Arguments that are text but not JSON fail the step with `serde_json`'s
//!   reason, not V8's.

use ou_config::js_json::{JsObject, JsValue};
use ou_http_kit::WEBHOOK_PRIVATE_NETWORK_HINT;
use ou_runtime::job_places::WaitsOutside;
use ou_sandbox::SandboxOptions;

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::js;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

const NO_TIME_LEFT: &str = "Not enough workflow execution time remains to run the JavaScript step.";

/// The longest reason Check With JavaScript keeps, in UTF-16 code units.
const MAX_REASON_LENGTH: usize = 1_000;

/// Custom JavaScript Code: what the script returns, on success.
/// Leaves `returnValue` out when the script returns nothing (`undefined`),
/// matching Node's `JavaScript.ts`.
pub(crate) async fn run_javascript(
    args: &JsObject,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let remaining_ms = ctx.remaining_workflow_ms;
    Ok(match run_script(args, ctx, Some(remaining_ms)).await {
        Ok(Some(returned)) => {
            ComponentRunOutcome::ok("success", JsObject::from([("returnValue", returned)]))
        }
        Ok(None) => ComponentRunOutcome::ok("success", JsObject::new()),
        Err(error) => script_failed(error, ctx.logs),
    })
}

/// Check With JavaScript: Yes when the script returns true or an object
/// whose `proceed` is true, No otherwise, with the reason (the script's own
/// when it gives one). Its script runs for the script time limit alone, as
/// Node's does.
pub(crate) async fn run_javascript_check(
    args: &JsObject,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let (mut outcome, reason) = match run_script(args, ctx, None).await {
        Ok(returned) => {
            let returned = returned.unwrap_or_default();
            let (is_yes, reason) = decide(&returned);
            let (port, said) = if is_yes { ("yes", "Yes") } else { ("no", "No") };
            ctx.logs.push(format!("{said}: {reason}"));
            let values = [
                ("returnValue", returned),
                ("reason", reason.as_str().into()),
            ];
            let values = JsObject::from(values);
            (ComponentRunOutcome::ok(port, values), reason)
        }
        Err(error) => (script_failed(error.clone(), ctx.logs), error),
    };
    outcome.execute_port_reason = Some(reason);
    Ok(outcome)
}

/// Runs the step's code with its arguments, within `remaining_ms` as well
/// as the script time limit when given; the script's log lines are the
/// step's. Returns `Ok(None)` when the script returned nothing (`undefined`),
/// `Ok(Some(value))` when it returned a JSON value (`null` included), and
/// `Err` for why the script did not run or what it threw.
async fn run_script(
    args: &JsObject,
    ctx: &mut ComponentRunContext<'_>,
    remaining_ms: Option<u64>,
) -> Result<Option<JsValue>, String> {
    let script_args = script_args(args)?;
    if remaining_ms == Some(0) {
        return Err(NO_TIME_LEFT.to_string());
    }
    // A workflow's script reaches what the webhook settings allow, as Node's
    // `allowPrivateNetworkRequests: true` asks for, so a refusal names them.
    let options = SandboxOptions {
        args: script_args,
        script_timeout_ms: ctx.script_timeout_ms,
        remaining_workflow_ms: remaining_ms,
        http_policy: ctx.ssrf_policy.clone(),
        http_bridge: ctx.sandbox_http_bridge.clone(),
        private_network_hint: WEBHOOK_PRIVATE_NETWORK_HINT.to_string(),
        project_id: Some(ctx.project_id.to_string()),
        ..SandboxOptions::default()
    };
    let code = args
        .get("code")
        .and_then(JsValue::as_str)
        .unwrap_or_default();
    let result = ctx.sandbox_runner.run_code(code, options).outside().await;
    ctx.logs.extend(result.log_messages);
    // The sandbox, as Node's, says "Sandbox script failed" when what was
    // thrown has nothing to say: never an empty reason.
    match result.script_error {
        Some(error) => Err(error),
        None if result.has_return_value => Ok(Some(result.return_value)),
        None => Ok(None),
    }
}

/// `args.arguments || {}`, text read as JSON.
fn script_args(args: &JsObject) -> Result<JsValue, String> {
    match args.get("arguments") {
        Some(JsValue::String(text)) if !text.is_empty() => js::json_parse(text),
        Some(value) if js::is_truthy(value) => Ok(value.clone()),
        _ => Ok(JsObject::new().into()),
    }
}

/// The error port, the reason logged after "Error running script".
fn script_failed(error: String, logs: &mut StepLog) -> ComponentRunOutcome {
    logs.push("Error running script".to_string());
    logs.push(error.clone());
    ComponentRunOutcome::ok("error", JsObject::from([("error", error.into())]))
}

/// `decideJavaScriptCheck`: whether to go on Yes, and why.
fn decide(returned: &JsValue) -> (bool, String) {
    match returned {
        JsValue::Bool(true) => (true, "The script returned true.".to_string()),
        JsValue::Object(object) => {
            let given = match object.get("reason") {
                Some(JsValue::String(text)) => shortened(js::js_trim(text)),
                _ => String::new(),
            };
            let is_yes = object.get("proceed") == Some(&JsValue::Bool(true));
            let fallback = if is_yes {
                "The script returned proceed: true."
            } else {
                "The script did not return proceed: true."
            };
            let reason = if given.is_empty() {
                fallback.to_string()
            } else {
                given
            };
            (is_yes, reason)
        }
        JsValue::Bool(false) => (false, "The script returned false.".to_string()),
        _ => (
            false,
            "The script returned neither true nor proceed: true.".to_string(),
        ),
    }
}

/// A reason longer than the step keeps: its first 999 code units and "…".
/// A character the cut would split is left out whole.
fn shortened(reason: &str) -> String {
    if js::utf16_len(reason) <= MAX_REASON_LENGTH {
        return reason.to_string();
    }
    let mut kept = String::new();
    let mut units = 0;
    for c in reason.chars() {
        units += c.len_utf16();
        if units >= MAX_REASON_LENGTH {
            break;
        }
        kept.push(c);
    }
    kept.push('…');
    kept
}

#[cfg(test)]
mod tests {
    //! The answers are Node's `JavaScript.ts`, `JavaScriptCheck.ts` and
    //! `decideJavaScriptCheck`.

    use super::*;
    use crate::test_step_context::StepHarness;
    use serde_json::{json, Map, Value};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn run(
        harness: &mut StepHarness,
        component_id: &str,
        args: Value,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        let args: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
        let args = args.into();
        let mut ctx = harness.context();
        if component_id == "javascript" {
            run_javascript(&args, &mut ctx).await
        } else {
            run_javascript_check(&args, &mut ctx).await
        }
    }

    /// Port, return values, port reason and log lines.
    type Seen = (String, Value, Option<String>, Vec<String>);

    async fn seen(
        component_id: &str,
        args: Value,
        remaining_ms: u64,
    ) -> Result<Seen, WorkflowError> {
        let mut harness = StepHarness::new();
        harness.remaining_ms = remaining_ms;
        let outcome = run(&mut harness, component_id, args).await?;
        Ok((
            outcome.execute_port,
            outcome.return_values.into(),
            outcome.execute_port_reason,
            harness.logs.to_vec(),
        ))
    }

    fn lines(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    #[tokio::test]
    async fn custom_javascript_returns_what_its_script_returns() -> TestResult {
        let cases = [
            (
                json!({ "code": "return args.v + 1;", "arguments": { "v": 41 } }),
                Some(json!(42)),
                vec![],
            ),
            (
                json!({ "code": "return args.v;", "arguments": "{\"v\": 1}" }),
                Some(json!(1)),
                vec![],
            ),
            (
                json!({ "code": "return args;", "arguments": "" }),
                Some(json!({})),
                vec![],
            ),
            (
                json!({ "code": "return args;", "arguments": 0 }),
                Some(json!({})),
                vec![],
            ),
            (
                json!({ "code": "return args;", "arguments": null }),
                Some(json!({})),
                vec![],
            ),
            (json!({ "code": "return args;" }), Some(json!({})), vec![]),
            (
                json!({ "code": "return args;", "arguments": [1, 2] }),
                Some(json!([1, 2])),
                vec![],
            ),
            (
                json!({ "code": "return args;", "arguments": 5 }),
                Some(json!(5)),
                vec![],
            ),
            (
                json!({ "code": "return args;", "arguments": "5" }),
                Some(json!(5)),
                vec![],
            ),
            (
                json!({ "code": "console.log('hi', 1); return null;" }),
                Some(Value::Null),
                vec!["hi 1"],
            ),
            (
                json!({ "code": "console.log('no return');" }),
                None,
                vec!["no return"],
            ),
            (json!({ "code": "return undefined;" }), None, vec![]),
            (json!({ "code": "return () => 1;" }), None, vec![]),
            (json!({}), None, vec![]),
            (json!({ "code": 5 }), None, vec![]),
        ];
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (args, returned, logs) in cases {
            actual.push(seen("javascript", args, 60_000).await?);
            let values = match returned {
                Some(value) => json!({ "returnValue": value }),
                None => json!({}),
            };
            expected.push(("success".to_string(), values, None, lines(&logs)));
        }
        assert_eq!(actual, expected);
        Ok(())
    }

    #[tokio::test]
    async fn custom_javascript_that_cannot_run_or_throws_takes_the_error_port() -> TestResult {
        let not_json = "expected ident at line 1 column 2";
        let cases = [
            (
                json!({ "code": "return 1;", "arguments": "not json" }),
                60_000,
                not_json,
                vec![],
            ),
            (
                json!({ "code": "console.log('before'); throw new Error('boom');" }),
                60_000,
                "boom",
                vec!["before"],
            ),
            (
                json!({ "code": "throw '';" }),
                60_000,
                "Sandbox script failed",
                vec![],
            ),
            (json!({ "code": "return 1;" }), 0, NO_TIME_LEFT, vec![]),
        ];
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (args, remaining_ms, error, mut logs) in cases {
            actual.push(seen("javascript", args, remaining_ms).await?);
            logs.extend(["Error running script", error]);
            expected.push((
                "error".to_string(),
                json!({ "error": error }),
                None,
                lines(&logs),
            ));
        }
        assert_eq!(actual, expected);
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_private_address_names_the_webhook_settings() -> TestResult {
        // What Node's VMRunner says with the `allowPrivateNetworkRequests:
        // true` both steps pass, and the instance's settings left unset.
        let private = "Request URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
        let local =
            "Request URL points to a private, loopback, or link-local address and is not allowed.";
        let code = "for (const url of ['http://10.0.0.1/', 'http://127.0.0.1/', 'http://192.168.1.1:8080/x']) {
                      try { await axios.get(url); console.log('sent'); } catch (e) { console.log(e.message); }
                    }
                    await axios.get('http://10.0.0.1/');";
        let logs = lines(&[private, local, private, "Error running script", private]);
        assert_eq!(
            seen("javascript", json!({ "code": code }), 60_000).await?,
            (
                "error".to_string(),
                json!({ "error": private }),
                None,
                logs.clone()
            )
        );
        assert_eq!(
            seen("javascript-check", json!({ "code": code }), 60_000).await?,
            (
                "error".to_string(),
                json!({ "error": private }),
                Some(private.to_string()),
                logs
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn check_with_javascript_decides_as_node_decides() -> TestResult {
        let neither = "The script returned neither true nor proceed: true.";
        let not_proceed = "The script did not return proceed: true.";
        let long = "x".repeat(MAX_REASON_LENGTH + 1);
        let longest = "x".repeat(MAX_REASON_LENGTH);
        let cases = [
            (
                "return true;",
                json!({}),
                json!(true),
                "yes",
                "The script returned true.",
            ),
            (
                "return false;",
                json!({}),
                json!(false),
                "no",
                "The script returned false.",
            ),
            (
                "return { proceed: true };",
                json!({}),
                json!({ "proceed": true }),
                "yes",
                "The script returned proceed: true.",
            ),
            (
                "return { proceed: true, reason: '  all good  ' };",
                json!({}),
                json!({ "proceed": true, "reason": "  all good  " }),
                "yes",
                "all good",
            ),
            (
                "return { proceed: false, reason: 'not yet' };",
                json!({}),
                json!({ "proceed": false, "reason": "not yet" }),
                "no",
                "not yet",
            ),
            (
                "return { proceed: 'true' };",
                json!({}),
                json!({ "proceed": "true" }),
                "no",
                not_proceed,
            ),
            (
                "return { reason: 5 };",
                json!({}),
                json!({ "reason": 5 }),
                "no",
                not_proceed,
            ),
            (
                "return { reason: '   ' };",
                json!({}),
                json!({ "reason": "   " }),
                "no",
                not_proceed,
            ),
            ("return 1;", json!({}), json!(1), "no", neither),
            ("return 'yes';", json!({}), json!("yes"), "no", neither),
            ("return [true];", json!({}), json!([true]), "no", neither),
            ("return null;", json!({}), Value::Null, "no", neither),
            ("", json!({}), Value::Null, "no", neither),
        ];
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (code, arguments, returned, port, reason) in cases {
            actual.push(
                seen(
                    "javascript-check",
                    json!({ "code": code, "arguments": arguments }),
                    60_000,
                )
                .await?,
            );
            let said = if port == "yes" { "Yes" } else { "No" };
            expected.push((
                port.to_string(),
                json!({ "returnValue": returned, "reason": reason }),
                Some(reason.to_string()),
                vec![format!("{said}: {reason}")],
            ));
        }
        assert_eq!(actual, expected);

        // A reason longer than the step keeps is cut to 999 code units and "…".
        for (given, kept) in [
            (
                long.clone(),
                format!("{}…", "x".repeat(MAX_REASON_LENGTH - 1)),
            ),
            (longest.clone(), longest),
        ] {
            let args = json!({ "code": "return { proceed: true, reason: args.r };", "arguments": { "r": given } });
            let (port, values, reason, _) = seen("javascript-check", args, 60_000).await?;
            assert_eq!(
                (port.as_str(), &values["reason"], reason),
                ("yes", &json!(kept), Some(kept.clone()))
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn check_with_javascript_that_throws_takes_the_error_port() -> TestResult {
        let cases = [
            (
                json!({ "code": "throw new Error('boom');" }),
                60_000,
                "boom",
            ),
            (
                json!({ "code": "return true;", "arguments": "not json" }),
                60_000,
                "expected ident at line 1 column 2",
            ),
        ];
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (args, remaining_ms, error) in cases {
            actual.push(seen("javascript-check", args, remaining_ms).await?);
            expected.push((
                "error".to_string(),
                json!({ "error": error }),
                Some(error.to_string()),
                lines(&["Error running script", error]),
            ));
        }
        assert_eq!(actual, expected);

        // Its script runs for the script time limit alone, the workflow's
        // time spent or not.
        let (port, _, _, _) =
            seen("javascript-check", json!({ "code": "return true;" }), 0).await?;
        assert_eq!(port, "yes");
        Ok(())
    }
}
