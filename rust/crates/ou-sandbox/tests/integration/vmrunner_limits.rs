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
async fn a_run_holds_a_hundred_timers() {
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
        "for (let i = 0; i < 100; i++) { setTimeout(() => {}, 10); } await sleep(100); return 1;",
    )
    .await;
    assert_eq!(uncaught.script_error.as_deref(), Some(TOO_MANY_TIMERS));

    // The hundredth is the script's: the run's own deadline is not counted
    // among them, as VMRunner once counted it (#13960).
    let under = run(
        "const fired = []; for (let i = 0; i < 99; i++) { setTimeout(() => fired.push(i), 10); }
         await sleep(50); return fired.length;",
    )
    .await;
    assert_eq!(under.return_value, json!(99), "{under:?}");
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
            body_failure: None,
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

/// A server answering 200 at once, or 431 for a URL past Node's 16 KiB of
/// request head, as the server VMRunner was asked against does.
#[derive(Debug)]
struct HeadLimited;

#[async_trait]
impl HttpBridge for HeadLimited {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        Ok(HttpBridgeResponse {
            status: if request.url.len() > 16 * 1024 {
                431
            } else {
                200
            },
            status_text: String::new(),
            headers: Vec::new(),
            body: Vec::new(),
            body_failure: None,
        })
    }
}

/// A call is counted as VMRunner's shim hands it over, before its URL is
/// read: the URL as given, and the data and config as JSON, escapes and
/// all. A `get`'s config holds its data; a `request` has room for its data
/// and config together, then for its config without its data; every call of
/// the run shares one total. Every answer is VMRunner's.
#[tokio::test]
async fn a_request_is_counted_as_vmrunner_counts_it() {
    let config_too_big = "HTTP request config exceeded the allowed size.";
    let total_spent = "Sandbox HTTP requests exceeded the allowed cumulative request size.";
    let cases = [
        ("await axios.get(url, { data: 'x'.repeat(300 * KiB) })", config_too_big),
        ("await axios.get(url, { data: 'x'.repeat(250 * KiB) })", "sent"),
        (
            "await axios.request({ url, method: 'post', data: 'x'.repeat(10.3 * MiB) })",
            "HTTP request data exceeded the allowed size.",
        ),
        (
            "await axios.request({ url, method: 'post', data: 'x'.repeat(10.1 * MiB) })",
            total_spent,
        ),
        (
            "await axios.request({ url, headers: { 'x-a': 'x'.repeat(300 * KiB) } })",
            config_too_big,
        ),
        (
            "await axios.post(url, 'x'.repeat(6 * MiB)); await axios.post(url, 'x'.repeat(6 * MiB))",
            total_spent,
        ),
        (
            "await axios.post(url, 'x', { headers: { 'x-a': 'x'.repeat(300 * KiB) } })",
            config_too_big,
        ),
        (
            "await axios.post(url, 'x'.repeat(10.1 * MiB))",
            "HTTP request body exceeded the allowed size.",
        ),
        (
            "await axios.get(url + '?q=' + 'x'.repeat(17 * KiB))",
            "HTTP request URL exceeded the allowed size.",
        ),
        (
            "await axios.get('ftp://x', { data: 'x'.repeat(300 * KiB) })",
            config_too_big,
        ),
        (
            "await axios.post(url, '\\n'.repeat(5.5 * MiB))",
            "HTTP request body exceeded the allowed size.",
        ),
        (
            "await axios.request({ url: url + '?q=' + 'x'.repeat(17 * KiB) })",
            "Request failed with status code 431",
        ),
        (
            "await axios(url + '?q=' + 'x'.repeat(17 * KiB))",
            "Request failed with status code 431",
        ),
    ];
    for (call, answer) in cases {
        let result = SandboxRunner::new()
            .run_code(
                &format!(
                    "const url = 'http://example.com/status/200'; const KiB = 1024, MiB = 1024 * 1024;
                     try {{ {call}; return 'sent'; }} catch (e) {{ return e.message; }}"
                ),
                SandboxOptions {
                    http_bridge: Some(Arc::new(HeadLimited)),
                    ..SandboxOptions::default()
                },
            )
            .await;
        assert_eq!(result.return_value, json!(answer), "{call}: {result:?}");
    }
}

/// A server that answers 300 ms late: slower than any timeout below.
#[derive(Debug)]
struct LateBridge;

#[async_trait]
impl HttpBridge for LateBridge {
    async fn execute(&self, _: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        tokio::time::sleep(Duration::from_millis(300)).await;
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            body_failure: None,
        })
    }
}

/// axios reads a truthy timeout as `parseInt` of its text, and names it as
/// given when it passes; one that is no number, or a negative one, fails
/// before anything is sent, and 0 sets none. Every answer is VMRunner's,
/// against a server slower than any of these timeouts.
#[tokio::test]
async fn a_timeout_is_read_as_axios_reads_it() {
    let not_an_int = "Error: error trying to parse `config.timeout` to int";
    let out_of_range = |received: &str| {
        format!("Error: The value of \"msecs\" is out of range. It must be a non-negative finite number. Received {received}")
    };
    let cases = [
        ("1.5", "Error: timeout of 1.5ms exceeded".to_string()),
        (
            "'100abc'",
            "Error: timeout of 100abcms exceeded".to_string(),
        ),
        ("'abc'", not_an_int.to_string()),
        ("true", not_an_int.to_string()),
        ("[100]", "Error: timeout of 100ms exceeded".to_string()),
        ("0.5", "answered".to_string()),
        ("-5", out_of_range("-5")),
        ("{}", not_an_int.to_string()),
        ("''", "answered".to_string()),
        ("' 50'", "Error: timeout of  50ms exceeded".to_string()),
        ("-5000000000", out_of_range("-5_000_000_000")),
        ("'-0'", "answered".to_string()),
        ("[]", not_an_int.to_string()),
        ("[[30]]", "Error: timeout of 30ms exceeded".to_string()),
        ("'0x20'", "answered".to_string()),
        ("-0.5", "answered".to_string()),
        ("0", "answered".to_string()),
    ];
    for (timeout, answer) in cases {
        let result = SandboxRunner::new()
            .run_code(
                &format!(
                    "try {{ await axios.get('http://example.com/slow', {{ timeout: {timeout} }}); return 'answered'; }}
                     catch (e) {{ return e.name + ': ' + e.message; }}"
                ),
                SandboxOptions {
                    http_bridge: Some(Arc::new(LateBridge)),
                    ..SandboxOptions::default()
                },
            )
            .await;
        assert_eq!(result.return_value, json!(answer), "{timeout}: {result:?}");
    }
}

/// A run of `code` with a 300 ms timeout and no step limit.
async fn run_for_300ms(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 300,
                fuel_limit: u64::MAX,
                ..SandboxOptions::default()
            },
        )
        .await
}

#[tokio::test]
async fn the_timeout_bounds_work_until_the_script_first_waits() {
    // Waiting is not working: two sleeps past the timeout end well.
    let waits = run_for_300ms(
        "const t = Date.now(); await sleep(200); await sleep(200); return Date.now() - t >= 400;",
    )
    .await;
    assert_eq!(waits.return_value, json!(true), "{waits:?}");

    // A sleep waits at most the timeout.
    let clamped = run_for_300ms(
        "const t = Date.now(); await sleep(5000); return Math.round((Date.now() - t) / 100);",
    )
    .await;
    assert_eq!(clamped.return_value, json!(3), "{clamped:?}");

    // Work after the first wait goes on past the timeout.
    let worked = run_for_300ms(
        "await sleep(0); const t = Date.now(); while (Date.now() - t < 600) {} return 'done';",
    )
    .await;
    assert_eq!(worked.return_value, json!("done"), "{worked:?}");

    let busy = run_for_300ms("while (true) {}").await;
    assert_eq!(
        busy.script_error.as_deref(),
        Some("Script execution timed out.")
    );
}

#[tokio::test]
async fn the_overall_timer_ends_the_run_five_seconds_past_its_timeout() {
    let started = std::time::Instant::now();
    let (sleeping, working) = tokio::join!(
        run_for_300ms("for (let i = 0; i < 40; i++) { await sleep(300); } return 'slept';"),
        run_for_300ms("await sleep(0); while (true) {}"),
    );
    assert_eq!(
        sleeping.script_error.as_deref(),
        Some("Script execution timed out")
    );
    assert_eq!(
        working.script_error.as_deref(),
        Some("Script execution timed out")
    );
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(5_300) && waited < Duration::from_secs(20),
        "waited {waited:?}"
    );
}
