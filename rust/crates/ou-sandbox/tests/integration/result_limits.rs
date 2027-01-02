//! What a script hands out of its run - its return value, a request's body,
//! the text of an array - is held to the run's limits while it is made, as
//! VMRunner's isolate held it: the run fails, never the process around it.
//!
//! An array holding one large string many times is small, but its copy and
//! its text are not; a value can be built deeper than a variable may hold one
//! level at a time; and an array held in many places has more paths through
//! it than any walk of each could follow.

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner, DEFAULT_MEMORY_LIMIT_BYTES,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Answers every request, counting them.
#[derive(Debug, Default)]
struct CountingBridge {
    sent: AtomicUsize,
}

#[async_trait]
impl HttpBridge for CountingBridge {
    async fn execute(&self, _: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: b"{}".to_vec(),
            body_failure: None,
        })
    }
}

/// Runs `code` with the production memory limit and time enough
/// that only the memory limit can stop it.
async fn run_with(code: &str, bridge: Option<Arc<CountingBridge>>) -> (SandboxResult, Duration) {
    run_within(code, bridge, DEFAULT_MEMORY_LIMIT_BYTES).await
}

async fn run_within(
    code: &str,
    bridge: Option<Arc<CountingBridge>>,
    memory_limit_bytes: usize,
) -> (SandboxResult, Duration) {
    let started = Instant::now();
    let result = SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 120_000,
                memory_limit_bytes,
                http_bridge: bridge.map(|bridge| bridge as Arc<dyn HttpBridge>),
                ..SandboxOptions::default()
            },
        )
        .await;
    (result, started.elapsed())
}

async fn run(code: &str) -> SandboxResult {
    run_with(code, None).await.0
}

fn ran_out_of_memory(result: &SandboxResult) -> bool {
    result
        .script_error
        .as_deref()
        .is_some_and(|error| error.starts_with("Script memory limit exceeded ("))
}

/// 100,000 places holding one string of 50 MB: about 52 MB held, 5 TB to copy.
const ONE_STRING_IN_MANY_PLACES: &str =
    "const s = 'x'.repeat(5e7); const many = new Array(100000).fill(s);";

#[tokio::test]
async fn a_return_value_holding_one_string_many_times_fails_the_run_for_memory() {
    let (result, took) = run_with(&format!("{ONE_STRING_IN_MANY_PLACES} return many;"), None).await;
    assert!(ran_out_of_memory(&result), "{:?}", result.script_error);
    assert_eq!(result.return_value, Value::Null);
    assert!(!result.has_return_value);
    // It stops at the limit, long before a copy of 5 TB.
    assert!(took < Duration::from_secs(60), "{took:?}");

    // What fits is copied as it was.
    let fits =
        run("const s = 'x'.repeat(1000); return { many: new Array(10).fill(s), n: 1 };").await;
    assert_eq!(fits.script_error, None);
    assert_eq!(fits.return_value["many"][9], json!("x".repeat(1000)));
    assert_eq!(fits.return_value["n"], json!(1));
}

#[tokio::test]
async fn an_arrays_text_is_made_within_the_memory_the_run_has_left() {
    for (code, how) in [
        ("return many.join('').length;", "join"),
        ("return many.toString().length;", "toString"),
        ("return ('' + many).length;", "+"),
        ("return String(many).length;", "String()"),
        ("return `${many}`.length;", "template"),
        ("console.log(many); return 1;", "console.log"),
        (
            "oneuptime.captureMetric('m', 1, { many }); return 1;",
            "captureMetric",
        ),
    ] {
        let (result, took) = run_with(&format!("{ONE_STRING_IN_MANY_PLACES} {code}"), None).await;
        assert!(
            ran_out_of_memory(&result),
            "{how}: {:?} {:?}",
            result.script_error,
            result.return_value
        );
        assert!(took < Duration::from_secs(60), "{how}: {took:?}");
    }

    // Texts that fit are the ones JavaScript makes.
    let fits = run(
        "const nested = [1, [2, [3, null]], undefined, 'x'];
         return [nested.join('-'), String(nested), `${nested}`, '' + [], new Uint8Array([1, 2]).join(':'), [new Uint8Array([3, 4])].join()];",
    )
    .await;
    assert_eq!(fits.script_error, None);
    assert_eq!(
        fits.return_value,
        json!(["1-2,3,--x", "1,2,3,,,x", "1,2,3,,,x", "", "1:2", "3,4"])
    );

    // A failed text can be neither caught nor sent on.
    let bridge = Arc::new(CountingBridge::default());
    let (sent_on, _) = run_with(
        &format!(
            "{ONE_STRING_IN_MANY_PLACES}
             let caught = 'no';
             try {{ const text = String(many); await axios.post('http://example.com/', {{ text }}); }} catch (e) {{ caught = e.message; }}
             return caught;"
        ),
        Some(Arc::clone(&bridge)),
    )
    .await;
    assert!(ran_out_of_memory(&sent_on), "{:?}", sent_on.script_error);
    assert_eq!(bridge.sent.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_return_value_too_deep_to_copy_is_undefined_as_in_node() {
    // Each step stores an empty object one level down, so no store is deep,
    // but the chain is 10,000 levels deep. VMRunner's JSON.stringify of it
    // ran out of stack, which its catch turned into `undefined`; the copy
    // here stops at the depth a variable may hold.
    let deep = run("const head = {}; let tail = head;
         for (let i = 0; i < 10000; i++) { const next = {}; tail.next = next; tail = next; }
         return head;")
    .await;
    assert_eq!(deep.script_error, None);
    assert!(!deep.has_return_value);
    assert_eq!(deep.return_value, Value::Null);

    // A value as deep as a variable may hold is returned whole.
    let as_deep_as_allowed = run("let a = 0; for (let i = 0; i < 999; i++) { a = [a]; }
         return { a };")
    .await;
    assert_eq!(as_deep_as_allowed.script_error, None);
    let mut depth = 0;
    let mut cursor = &as_deep_as_allowed.return_value["a"];
    while let Some([inner]) = cursor.as_array() {
        depth += 1;
        cursor = inner;
    }
    assert_eq!(depth, 999);
    assert_eq!(cursor, &json!(0));

    // A request's body that deep fails as JSON.stringify fails on it, and is
    // not sent.
    let bridge = Arc::new(CountingBridge::default());
    let (body, _) = run_with(
        "const head = {}; let tail = head;
         for (let i = 0; i < 10000; i++) { const next = {}; tail.next = next; tail = next; }
         try { await axios.post('http://example.com/', head); return 'sent'; } catch (e) { return e.message; }",
        Some(Arc::clone(&bridge)),
    )
    .await;
    assert_eq!(body.script_error, None);
    assert_eq!(body.return_value, json!("Maximum call stack size exceeded"));
    assert_eq!(bridge.sent.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_array_held_in_many_places_is_walked_once_and_its_copy_held_to_memory() {
    // Sixty times `a = [a, a]`: 61 arrays, and 2^60 paths through them.
    const SHARED: &str = "let a = [1]; for (let i = 0; i < 60; i++) { a = [a, a]; }";

    // Looking for functions in a body looks into each array once: one at
    // the bottom is found at once, and named by the first path to it.
    let bridge = Arc::new(CountingBridge::default());
    let (with_function, took) = run_with(
        "let a = [() => 1]; for (let i = 0; i < 60; i++) { a = [a, a]; }
         try { await axios.post('http://example.com/', a); return 'sent'; } catch (e) { return e.message; }",
        Some(Arc::clone(&bridge)),
    )
    .await;
    assert_eq!(with_function.script_error, None);
    let refusal = with_function
        .return_value
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        refusal.contains(&format!("data{}[0]", "[0]".repeat(60))),
        "{refusal}"
    );
    assert!(took < Duration::from_secs(60), "{took:?}");

    // Without one, its copy as the body stops at the memory limit, unsent.
    let (body, took) = run_within(
        &format!("{SHARED} await axios.post('http://example.com/', a); return 'sent';"),
        Some(Arc::clone(&bridge)),
        16 * 1024 * 1024,
    )
    .await;
    assert!(ran_out_of_memory(&body), "{:?}", body.script_error);
    assert!(took < Duration::from_secs(60), "{took:?}");
    assert_eq!(bridge.sent.load(Ordering::SeqCst), 0);

    // So do its texts, and the return value's copy.
    // (The texts are written leaf by leaf until they reach the limit: a small
    // limit keeps that short.)
    for code in [
        "return JSON.stringify(a).length;",
        "return String(a).length;",
        "return a;",
    ] {
        let (result, _) = run_within(&format!("{SHARED} {code}"), None, 4 * 1024 * 1024).await;
        assert!(
            ran_out_of_memory(&result),
            "{code}: {:?}",
            result.script_error
        );
    }
}

/// The name of a list goes out with each value in it, and counts each time, for all requests of a
/// run together.
#[tokio::test]
async fn the_params_and_forms_of_a_run_hold_ten_megabytes_together() {
    let over = "The params and forms of a script's requests may hold 10 MB together. The name of a list or an object is sent again with each value in it.";
    for (calls, answer, sent) in [
        ("await axios.get(url, { params: list(2000) })", "sent", 1),
        ("await axios.get(url, { params: list(11000) })", over, 0),
        (
            "await axios.get(url, { params: { a: list(11000) } })",
            over,
            0,
        ),
        ("await axios.post(url, list(2000), form)", "sent", 1),
        ("await axios.post(url, list(11000), form)", over, 0),
        ("await axios.post(url, { a: list(11000) }, form)", over, 0),
        (
            "for (let i = 0; i < 6; i++) await axios.post(url, list(2000), form)",
            over,
            5,
        ),
    ] {
        let bridge = Arc::new(CountingBridge::default());
        let (result, _) = run_with(
            &format!(
                "const url = 'http://example.com/';
                 const list = count => ({{ ['n'.repeat(1000)]: Array(count).fill(1) }});
                 const form = {{ headers: {{ 'content-type': 'application/x-www-form-urlencoded' }} }};
                 try {{ {calls}; return 'sent'; }} catch (e) {{ return e.message; }}"
            ),
            Some(Arc::clone(&bridge)),
        )
        .await;
        assert_eq!(result.return_value, json!(answer), "{calls}: {result:?}");
        assert_eq!(bridge.sent.load(Ordering::SeqCst), sent, "{calls}");
    }
}

/// Where a function stands is written when one is found, not for each value looked into.
#[tokio::test]
async fn a_request_with_a_long_name_over_many_values_is_looked_through_once() {
    let bridge = Arc::new(CountingBridge::default());
    let (result, took) = run_with(
        "const values = JSON.parse('[' + '{},'.repeat(3e5) + '{}]');
         await axios.post('http://example.com/', { ['n'.repeat(8e6)]: values });
         return 'sent';",
        Some(Arc::clone(&bridge)),
    )
    .await;
    assert_eq!(result.return_value, json!("sent"), "{result:?}");
    assert_eq!(bridge.sent.load(Ordering::SeqCst), 1);
    assert!(took < Duration::from_secs(20), "{took:?}");
}
