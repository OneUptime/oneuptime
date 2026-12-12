//! The limits a run meets are VMRunner's, in VMRunner's words. Every
//! expectation here is what Node's VMRunner answered.

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

const TOO_MANY_TIMERS: &str = "Exceeded maximum concurrent timers (100) in script execution.";

#[tokio::test]
async fn an_error_message_is_cut_at_ten_thousand_utf16_units() {
    let even = run("throw new Error('ab' + '\\u{1F600}'.repeat(6000));").await;
    let expected = format!("ab{}", "\u{1F600}".repeat(4999));
    assert_eq!(even.script_error.as_deref(), Some(expected.as_str()));

    // The cut goes through a character: VMRunner keeps half of it, a lone
    // surrogate, which is U+FFFD once written out.
    let odd = run("throw new Error('a' + '\\u{1F600}'.repeat(6000));").await;
    let expected = format!("a{}\u{fffd}", "\u{1F600}".repeat(4999));
    assert_eq!(odd.script_error.as_deref(), Some(expected.as_str()));

    let controls = run("throw 'x\\u0001y';").await;
    assert_eq!(controls.script_error.as_deref(), Some("xy"));
}

#[tokio::test]
async fn a_run_holds_ninety_nine_timers() {
    // A timer past the cap is dropped without a word.
    let dropped =
        run("for (let i = 0; i < 105; i++) { setTimeout(() => {}, 1000); } return 'ok';").await;
    assert_eq!(dropped.script_error, None, "{dropped:?}");
    assert_eq!(dropped.return_value, json!("ok"));

    // A sleep past it is refused.
    let refused = run("const fired = [];
         for (let i = 0; i < 100; i++) { setTimeout(() => fired.push(i), 10); }
         try { await sleep(100); } catch (e) { return [fired.length, e.name, e.message]; }
         return fired.length;")
    .await;
    assert_eq!(refused.return_value, json!([0, "Error", TOO_MANY_TIMERS]));

    let uncaught = run(
        "for (let i = 0; i < 99; i++) { setTimeout(() => {}, 10); } await sleep(100); return 1;",
    )
    .await;
    assert_eq!(uncaught.script_error.as_deref(), Some(TOO_MANY_TIMERS));

    let under = run(
        "const fired = []; for (let i = 0; i < 98; i++) { setTimeout(() => fired.push(i), 10); }
         await sleep(50); return fired.length;",
    )
    .await;
    assert_eq!(under.return_value, json!(98), "{under:?}");
}

#[tokio::test]
async fn a_function_in_a_request_is_refused_where_it_was_found() {
    let result = run(
        "const url = 'http://127.0.0.1:1/';
         const t = async (f) => { try { await f(); return 'sent'; } catch (e) { return e.name + ': ' + e.message; } };
         return [
             await t(() => axios.get(url, { validateStatus: () => true })),
             await t(() => axios.post(url, { a: { b: () => 1 } })),
             await t(() => axios.get(url, { headers: { x: () => 1 } })),
             await t(() => axios({ url, transformRequest: [() => 1] })),
             await t(() => axios.post(url, [1, [2, () => 1]], { validateStatus: () => true })),
             await t(() => axios.request({ url, data: { f: () => 1 } })),
         ];",
    )
    .await;
    let found = |path: &str| {
        format!("Error: Functions are not supported in axios config because of security. Found a function at \"{path}\". Please remove it or replace it with a plain value.")
    };
    assert_eq!(
        result.return_value,
        json!([
            found("config.validateStatus"),
            found("data.a.b"),
            found("config.headers.x"),
            found("config.transformRequest[0]"),
            found("data[1][1]"),
            found("config.data.f"),
        ]),
        "{result:?}"
    );
}

/// A server slower than any timeout below.
#[derive(Debug)]
struct SlowBridge;

#[async_trait]
impl HttpBridge for SlowBridge {
    async fn execute(&self, _: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
        })
    }
}

#[tokio::test]
async fn a_request_past_its_timeout_fails_in_axios_words() {
    let result = SandboxRunner::new()
        .run_code(
            "const url = 'http://example.com/slow';
             const t = async (config) => { try { await axios.get(url, config); return 'answered'; } catch (e) { return e.name + ': ' + e.message; } };
             return [
                 await t({ timeout: 100 }),
                 await t({ timeout: 100, timeoutErrorMessage: 'too slow' }),
                 await t({ timeout: 100, timeoutErrorMessage: '' }),
             ];",
            SandboxOptions {
                http_bridge: Some(Arc::new(SlowBridge)),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(
        result.return_value,
        json!([
            "Error: timeout of 100ms exceeded",
            "Error: too slow",
            "Error: timeout of 100ms exceeded",
        ]),
        "{result:?}"
    );
}
