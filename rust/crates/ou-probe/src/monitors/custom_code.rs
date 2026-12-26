//! Safe, zero-unsafe, bounded sandboxed script engine for `CustomCodeMonitor`,
//! powered by `ou-sandbox` so probe scripts match Node's `VMRunner.runCodeInSandbox`:
//! - Hard wall-clock deadline (`timeout`)
//! - ADR-004 memory budget (`max_memory_bytes`, default `128 MiB`)
//! - `PinnedHttpBridge`: SSRF-guarded, DNS-pinned `axios` with 10 MiB per-response /
//!   10 MiB per-run HTTP budget, `https.Agent` (`rejectUnauthorized`, `ca`, `cert`,
//!   `key`, `servername`, protocol bounds, ciphers, ALPN), and Node's exact `AxiosError`
//!   and transport error wording (#14008)
//! - `console.log` capture, `oneuptime.captureMetric(name, value, attrs?)`,
//!   `oneuptime.getTotpCode(name)` + `{{monitorSecrets.NAME}}` pre-fill and output redaction

use crate::monitors::totp::{TotpCodeIssuer, TotpSecretSpec};
use crate::trusted_ca::TrustedCas;
use crate::unreadable;
use crate::wire::{CapturedMetric, CustomCodeMonitorResponse};
use ou_http_kit::{SsrfPolicy, TrustRoots};
use ou_sandbox::{
    SandboxError, SandboxOptions, SandboxRunner, TotpProvider, DEFAULT_MEMORY_LIMIT_BYTES,
    MAX_CAPTURED_METRICS, MAX_LOG_MESSAGES, MAX_RECURSION_DEPTH,
};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default maximum allocated heap memory bytes inside sandbox (`128 MiB`, ADR-004).
pub const DEFAULT_SANDBOX_MAX_MEMORY_BYTES: usize = DEFAULT_MEMORY_LIMIT_BYTES;
/// Default maximum expression/statement recursion depth (`ou-sandbox`'s `MAX_RECURSION_DEPTH`).
pub const DEFAULT_SANDBOX_MAX_DEPTH: usize = MAX_RECURSION_DEPTH;
/// Maximum captured `console.log` lines per script run (`VMRunner`'s 1,000 cap).
pub const DEFAULT_MAX_LOG_MESSAGES: usize = MAX_LOG_MESSAGES;
/// Maximum captured metrics per script run (`VMRunner`'s 100 cap).
pub const DEFAULT_MAX_CAPTURED_METRICS: usize = MAX_CAPTURED_METRICS;

/// Options controlling sandboxed `CustomCodeMonitor` execution.
#[derive(Debug, Clone)]
pub struct CustomCodeOptions {
    /// User script source code.
    pub script: String,
    /// Hard wall-clock execution timeout.
    pub timeout: Duration,
    /// Maximum approximate memory bytes allocated in script variables/buffers.
    pub max_memory_bytes: usize,
    /// SSRF policy applied to outbound HTTP calls from `axios`.
    pub ssrf_policy: SsrfPolicy,
    /// The certificate authorities of your own those calls trust beside the public ones.
    pub trusted_cas: TrustedCas,
    /// Optional TOTP secrets available via `{{monitorSecrets.NAME}}` and `oneuptime.getTotpCode`.
    pub totp_secrets: BTreeMap<String, TotpSecretSpec>,
    /// Optional refusal hint appended when a private network address is blocked.
    pub private_network_hint: Option<String>,
    /// The monitor's project, if known: projects share what memory there is for scripts.
    pub project_id: Option<String>,
}

impl Default for CustomCodeOptions {
    fn default() -> Self {
        Self {
            script: String::new(),
            timeout: Duration::from_secs(30),
            max_memory_bytes: DEFAULT_SANDBOX_MAX_MEMORY_BYTES,
            ssrf_policy: SsrfPolicy::default(),
            trusted_cas: TrustedCas::default(),
            totp_secrets: BTreeMap::new(),
            private_network_hint: None,
            project_id: None,
        }
    }
}

/// Bridges the probe's per-check [`TotpCodeIssuer`] into [`ou_sandbox::TotpProvider`]
/// so `oneuptime.getTotpCode(name)` draws from the monitor's configured secrets and
/// every issued code is recorded for post-run redaction.
#[derive(Debug)]
struct ProbeTotpProvider {
    issuer: Arc<Mutex<TotpCodeIssuer>>,
}

impl TotpProvider for ProbeTotpProvider {
    fn get_code(&self, secret_or_name: &str) -> Result<String, SandboxError> {
        self.issuer
            .lock()
            .issue_now(secret_or_name)
            .map_err(|err| SandboxError::RuntimeError(err.to_string()))
    }
}

/// Formats `x` as ECMAScript's `Number::toString` does (`ou_config::js::number_to_string`).
pub(crate) fn js_number_to_string(x: f64) -> String {
    ou_config::js::number_to_string(x)
}

/// Executes a `CustomCodeMonitor` script inside `ou-sandbox` (matching Node's
/// `VMRunner.runCodeInSandbox` semantics) and returns an exact, TOTP-redacted
/// `CustomCodeMonitorResponse`.
pub async fn execute_custom_code(options: &CustomCodeOptions) -> CustomCodeMonitorResponse {
    let sandbox = SandboxRunner::new();
    let ran = unreadable::part(run_script(&sandbox, options)).await;
    ran.unwrap_or_else(|| script_without_result(SandboxError::EngineStopped.to_string()))
}

/// The response of a script that `error` kept from giving a result.
pub(super) fn script_without_result(error: String) -> CustomCodeMonitorResponse {
    CustomCodeMonitorResponse {
        result: None,
        script_error: Some(error),
        log_messages: Vec::new(),
        captured_metrics: Vec::new(),
        execution_time_in_ms: 0.0,
        retry_attempts: None,
        total_attempts: Some(1),
    }
}

async fn run_script(
    sandbox: &SandboxRunner,
    options: &CustomCodeOptions,
) -> CustomCodeMonitorResponse {
    let mut totp = TotpCodeIssuer::new(options.totp_secrets.clone());
    // Filled before the clock starts so waiting for an expiring TOTP period is not
    // charged against script execution time (`waitedBeforeRunInMs`).
    let script = match totp.fill(&options.script).await {
        Ok(s) => s,
        Err(e) => return script_without_result(totp.redact_str(&e.to_string())),
    };
    let waited_before_run_ms = totp.waited_in_ms();

    let trust_roots = if options.trusted_cas.is_empty() {
        TrustRoots::of_process()
    } else {
        TrustRoots::of_process().with_extra(options.trusted_cas.certificates().iter().cloned())
    };

    // Match CustomCodeMonitor.ts (`includeResolutionDetailInError: false`):
    // a script on a probe must never learn whether an internal DNS name resolved.
    let mut http_policy = options.ssrf_policy.clone();
    http_policy.opaque_errors = true;

    let totp_shared = Arc::new(Mutex::new(totp));
    let totp_provider: Arc<dyn TotpProvider> = Arc::new(ProbeTotpProvider {
        issuer: Arc::clone(&totp_shared),
    });

    let timeout_ms = u64::try_from(options.timeout.as_millis()).unwrap_or(u64::MAX);
    let sandbox_options = SandboxOptions {
        args: Value::Object(Map::new()),
        script_timeout_ms: timeout_ms.max(1),
        remaining_workflow_ms: options.timeout.is_zero().then_some(0),
        // Its time and its memory bound a script, as the guide says, not how much it computes.
        fuel_limit: u64::MAX,
        memory_limit_bytes: options.max_memory_bytes.max(1024),
        http_policy,
        http_bridge: None,
        totp_provider: Some(totp_provider),
        private_network_hint: options.private_network_hint.clone().unwrap_or_default(),
        project_id: options.project_id.clone(),
        trust_roots,
    };

    let start = Instant::now();
    let sandbox_result = sandbox.run_code(&script, sandbox_options).await;
    if sandbox_result.has_engine_stopped {
        // An error in the engine's own code, on a thread of its own, which logged the place. For
        // the monitor it is an error of its script, as in the TS probe.
        unreadable::note("the script engine stopped without a result");
    }
    let issuer = totp_shared.lock();
    // For a one-time code, and for memory that other scripts held.
    let waited_during_run_ms =
        issuer.waited_in_ms().saturating_sub(waited_before_run_ms) + sandbox_result.waited_ms;
    let elapsed_ms =
        (start.elapsed().as_secs_f64() * 1000.0 - waited_during_run_ms as f64).max(0.0);

    // Redact any issued TOTP codes from logs, metrics, return value, and error.
    let log_messages = sandbox_result
        .log_messages
        .iter()
        .map(|l| issuer.redact_str(l))
        .collect();
    let captured_metrics = sandbox_result
        .captured_metrics
        .into_iter()
        .map(|m| CapturedMetric {
            name: issuer.redact_str(&m.name),
            value: m.value,
            attributes: m.attributes.map(|attrs| {
                let mut clean = Map::new();
                for (k, v) in attrs {
                    clean.insert(issuer.redact_str(&k), issuer.redact_value(&v));
                }
                clean
            }),
        })
        .collect();

    // Match Node `CustomCodeMonitor.ts:128`: `scriptResult.result = result?.returnValue?.data;`.
    // Only an object's `data` property becomes `result`; primitives (`return 5`) or objects without
    // a `data` key produce `None` (Node's `undefined`).
    let result = if sandbox_result.script_error.is_none() && sandbox_result.has_return_value {
        sandbox_result
            .return_value
            .as_object()
            .and_then(|obj| obj.get("data"))
            .map(|data| issuer.redact_value(data))
    } else {
        None
    };
    let script_error = sandbox_result.script_error.map(|e| issuer.redact_str(&e));

    CustomCodeMonitorResponse {
        result,
        script_error,
        log_messages,
        captured_metrics,
        execution_time_in_ms: elapsed_ms,
        retry_attempts: None,
        total_attempts: Some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::totp::TotpAlgorithm;
    use crate::test_support::{capture_logs, serve, serve_https, TestCa};
    use axum::{http::StatusCode, routing::get, Json, Router};
    use ou_http_kit::AllowlistEntry;
    use ou_sandbox::{SandboxResult, ScriptEngineDriver};
    use serde_json::json;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex as AsyncMutex;

    async fn run(script: &str) -> CustomCodeMonitorResponse {
        execute_custom_code(&CustomCodeOptions {
            script: script.to_string(),
            ..CustomCodeOptions::default()
        })
        .await
    }

    /// An engine whose own code panicked while a script ran.
    #[derive(Debug)]
    struct LostEngine;

    #[async_trait::async_trait]
    impl ScriptEngineDriver for LostEngine {
        fn engine_name(&self) -> &'static str {
            "lost"
        }

        async fn execute(
            &self,
            _code: &str,
            _options: SandboxOptions,
        ) -> Result<SandboxResult, SandboxError> {
            Err(SandboxError::EngineStopped)
        }
    }

    #[tokio::test]
    async fn a_script_that_its_engine_did_not_finish_has_failed() {
        let (logs, _guard) = capture_logs();
        let sandbox = SandboxRunner::with_driver(Arc::new(LostEngine));
        let options = CustomCodeOptions::default();
        let what = "Monitor mon-1".to_string();
        let ran = unreadable::checking(what, run_script(&sandbox, &options)).await;
        let words = "The script stopped without a result";
        assert_eq!(ran.script_error.as_deref(), Some(words));
        assert_eq!(ran.result, None);
        let line = "Monitor mon-1: the script engine stopped without a result";
        assert_eq!(logs.count(line), 1, "{logs:?}");
    }

    #[test]
    fn numbers_print_as_javascript_prints_them() -> Result<(), Box<dyn std::error::Error>> {
        // Each literal, and what `String(Number(literal))` returns for it in Node v26.
        let cases = [
            ("0", "0"),
            ("-0", "0"),
            ("1", "1"),
            ("-1", "-1"),
            ("42", "42"),
            ("1.5", "1.5"),
            ("-1.5", "-1.5"),
            ("0.1", "0.1"),
            ("0.30000000000000004", "0.30000000000000004"),
            ("0.3333333333333333", "0.3333333333333333"),
            ("100", "100"),
            ("123.456", "123.456"),
            ("-123.456", "-123.456"),
            ("1e20", "100000000000000000000"),
            ("123456789012345680000", "123456789012345680000"),
            ("9.999999999999999e20", "999999999999999900000"),
            ("1e21", "1e+21"),
            ("-1e21", "-1e+21"),
            ("1.5e21", "1.5e+21"),
            ("1.2345e25", "1.2345e+25"),
            ("9007199254740992", "9007199254740992"),
            ("18446744073709551616", "18446744073709552000"),
            ("1e-6", "0.000001"),
            ("0.0000015", "0.0000015"),
            ("1e-7", "1e-7"),
            ("1.5e-7", "1.5e-7"),
            ("-1.5e-7", "-1.5e-7"),
            ("1.23e-18", "1.23e-18"),
            ("5e-324", "5e-324"),
            ("1.7976931348623157e308", "1.7976931348623157e+308"),
            ("2.2250738585072014e-308", "2.2250738585072014e-308"),
            ("1e100", "1e+100"),
            ("0.5", "0.5"),
            ("0.05", "0.05"),
            ("4.35", "4.35"),
            ("NaN", "NaN"),
            ("Infinity", "Infinity"),
            ("-Infinity", "-Infinity"),
        ];
        for (literal, expected) in cases {
            assert_eq!(js_number_to_string(literal.parse()?), expected, "{literal}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn numbers_are_equal_only_when_they_are_the_same_double() {
        let res = run("return { data: [0.1 + 0.2 === 0.3, 0.5 + 0.25 === 0.75, 0 === 0 * -1, 1 === 1.0000000000000002] };")
            .await;
        assert_eq!(res.result, Some(json!([false, true, true, false])));
    }

    #[tokio::test]
    async fn unwraps_data_property_from_return_value_matching_node() {
        assert_eq!(
            run("return { data: 'Hello World' };").await.result,
            Some(json!("Hello World"))
        );
        assert_eq!(run("return { data: 95 };").await.result, Some(json!(95)));
        assert_eq!(
            run("return { data: true };").await.result,
            Some(json!(true))
        );
        assert_eq!(
            run("return { data: { status: 'UP' } };").await.result,
            Some(json!({ "status": "UP" }))
        );
        assert_eq!(
            run("return { data: null };").await.result,
            Some(Value::Null)
        );
        // Primitives and objects without `data` yield `None` (Node `result?.returnValue?.data === undefined`).
        assert_eq!(run("return 5;").await.result, None);
        assert_eq!(run("return 'UP';").await.result, None);
        assert_eq!(run("return { status: 'UP' };").await.result, None);
    }

    /// What a script returns is cleaned, sent and dropped on the probe's own threads, whose stack
    /// is far smaller than the one the script runs on.
    #[test]
    fn a_value_nested_as_deep_as_a_script_can_make_one_is_returned(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for around in ["[value]", "{ value }"] {
            let script = format!(
                "let value = 1; for (let level = 0; level < 990; level++) {{ value = {around}; }} \
                 return {{ data: value }};"
            );
            let work = move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let response = runtime.block_on(run(&script)).clone();
                let sent = serde_json::to_string(&response)?;
                Ok::<_, std::io::Error>((response.script_error, sent.len()))
            };
            let probe = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
            let ran = probe.spawn(work)?.join();
            let (error, sent) = ran.map_err(|_| "the thread panicked")??;
            assert_eq!(error, None, "{around}");
            assert!(sent > 990, "{around}: {sent} bytes");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_script_may_compute_for_as_long_as_its_time_allows() {
        // A hundred and ten million steps, which a loop of twenty million rounds passes too.
        let script = "const list = new Uint8Array(1000000); let sum = 0; \
                      for (let i = 1; i <= 110; i++) { list.fill(i); sum += list[i]; } \
                      return { data: sum };";
        let computed = run(script).await;
        assert_eq!(computed.script_error, None);
        assert_eq!(computed.result, Some(json!(6105)));
    }

    /// The guide gives each run 128 MB.
    #[tokio::test]
    async fn a_script_may_hold_as_much_memory_as_the_guide_says() {
        let hold = |mib: usize| {
            format!(
                "const held = [];
                 for (let i = 0; i < {mib}; i++) {{ held.push('x'.repeat(1024 * 1024)); }}
                 return {{ data: held.length }};"
            )
        };
        let fits = run(&hold(100)).await;
        assert_eq!(fits.script_error, None);
        assert_eq!(fits.result, Some(json!(100)));
        let too_much = run(&hold(130)).await.script_error;
        assert!(
            too_much.is_some_and(|error| error.contains("memory limit")),
            "a script of 130 MiB"
        );
    }

    #[tokio::test]
    async fn whole_numbers_leave_the_script_without_a_decimal_point(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bodies = Arc::new(AsyncMutex::new(Vec::new()));
        let seen = bodies.clone();
        let app = Router::new().route(
            "/echo",
            axum::routing::post(move |body: String| async move {
                seen.lock().await.push(body);
                Json(json!({}))
            }),
        );
        let addr = serve(app).await?;
        let script = format!(
            r#"
            const values = {{ a: 5, b: 2 + 3, c: 5 / 2, d: 0 * -1, e: Math.floor(4.7), f: -7 }};
            await axios.post("http://{addr}/echo", values);
            console.log(JSON.stringify(values));
            return {{ data: values }};
            "#
        );
        let res = execute_custom_code(&CustomCodeOptions {
            script,
            ssrf_policy: crate::test_support::loopback_ssrf_policy(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(res.script_error, None);
        let node = r#"{"a":5,"b":5,"c":2.5,"d":0,"e":4,"f":-7}"#;
        assert_eq!(res.log_messages, [node]);
        assert_eq!(*bodies.lock().await, [node]);
        assert_eq!(serde_json::to_string(&res.result)?, node);
        Ok(())
    }

    #[tokio::test]
    async fn scripts_print_numbers_as_javascript_does() {
        let res = run(r#"
            const big = 1000000 * 1000000 * 1000000 * 1000;
            console.log(0.00000015, big, -big, 0 * -1, 0.000001, 100);
            return { data: "" + 0.00000015 + " " + big };
        "#)
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.log_messages, ["1.5e-7 1e+21 -1e+21 0 0.000001 100"]);
        assert_eq!(res.result, Some(json!("1.5e-7 1e+21")));
    }

    #[tokio::test]
    async fn json_stringify_and_logged_objects_write_numbers_as_javascript_does() {
        let res = run(r#"
            const big = 1000000 * 1000000 * 1000000 * 1000;
            console.log([big, JSON.parse("2.0")], { n: 0 * -1 });
            return { data: JSON.stringify({
                a: big,
                b: 0.00000015,
                c: JSON.parse("1.0"),
                d: [0.5, 2, 9500000 * 1000000 * 1000000],
                e: JSON.parse("12345678901234567890"),
                f: "x",
                g: true,
                h: null
            }) };
        "#)
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.log_messages, [r#"[1e+21,2] {"n":0}"#]);
        assert_eq!(
            res.result,
            Some(json!(
                r#"{"a":1e+21,"b":1.5e-7,"c":1,"d":[0.5,2,9500000000000000000],"e":12345678901234567000,"f":"x","g":true,"h":null}"#
            ))
        );
    }

    #[tokio::test]
    async fn an_index_held_as_a_whole_float_reads_its_element() {
        let res = run(
            r#"return { data: [[5, 6][JSON.parse("1.0")], [5, 6][1.5], [5, 6][10000000000 * 1000000000]] };"#,
        )
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.result, Some(json!([6, null, null])));
    }

    #[tokio::test]
    async fn sandbox_executes_http_metrics_logs_totp_and_enforces_limits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/health",
            get(|| async { Json(json!({ "ok": true, "latency": 12.5 })) }),
        );
        let addr = serve(app).await?;

        let mut secrets = BTreeMap::new();
        secrets.insert(
            "APP_OTP".to_string(),
            TotpSecretSpec {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );

        let script = format!(
            r#"
            const prefilled = "{{{{monitorSecrets.APP_OTP}}}}";
            const resp = await axios.get("http://{addr}/health");
            const otp = await oneuptime.getTotpCode("APP_OTP");
            console.log("status", resp.status, "otp", otp, "pre", prefilled);
            if (resp.status !== 200 || !resp.data.ok) {{
                throw new Error("unhealthy");
            }}
            oneuptime.captureMetric("api.latency." + otp, resp.data.latency, {{ region: "us-east", code: otp }});
            return {{ data: {{ status: resp.status, ok: true, leakedOtp: otp }} }};
            "#
        );

        let opts = CustomCodeOptions {
            script,
            timeout: Duration::from_secs(3),
            ssrf_policy: crate::test_support::loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            totp_secrets: secrets,
            private_network_hint: None,
            ..CustomCodeOptions::default()
        };
        let res = execute_custom_code(&opts).await;
        assert!(
            res.script_error.is_none(),
            "unexpected error: {:?}",
            res.script_error
        );
        assert_eq!(res.captured_metrics.len(), 1);
        assert_eq!(res.captured_metrics[0].name, "api.latency.******");
        assert_eq!(res.captured_metrics[0].value, 12.5);
        assert_eq!(
            res.captured_metrics[0]
                .attributes
                .as_ref()
                .and_then(|a| a.get("code")),
            Some(&json!("******"))
        );
        assert!(res.log_messages[0].contains("******"));
        assert_eq!(
            res.result.as_ref().and_then(|v| v.get("leakedOtp")),
            Some(&json!("******"))
        );

        // SSRF blocks private/loopback without allowlist in Node's exact words
        let ssrf_res = execute_custom_code(&CustomCodeOptions {
            script: format!(r#"const r = await axios.get("http://{addr}/health"); return r.data;"#),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(
            ssrf_res.script_error.as_deref(),
            Some("Request URL points to a private, loopback, or link-local address and is not allowed.")
        );

        // An endless loop is stopped at the time limit
        let endless = execute_custom_code(&CustomCodeOptions {
            script: "let i = 0; while (true) { i = i + 1; }".to_string(),
            timeout: Duration::from_millis(300),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(
            endless.script_error.as_deref(),
            Some("Script execution timed out.")
        );

        // Memory bomb hits memory cap cleanly
        let mem_res = execute_custom_code(&CustomCodeOptions {
            script: r#"let s = "AAAAAAAAAA"; let i = 0; while (i < 20) { s = s + s; i = i + 1; }"#
                .to_string(),
            max_memory_bytes: 4096,
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(mem_res
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("memory limit")));

        // Missing TOTP secret fails cleanly
        let missing_totp = run("return oneuptime.getTotpCode('MISSING');").await;
        assert!(missing_totp.script_error.is_some());

        // Bad TOTP secret in placeholder fails before script starts
        let mut bad_totp = BTreeMap::new();
        bad_totp.insert(
            "BAD".to_string(),
            TotpSecretSpec {
                secret: "!!!".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );
        let totp_fail = execute_custom_code(&CustomCodeOptions {
            script: "return '{{monitorSecrets.BAD}}';".to_string(),
            totp_secrets: bad_totp,
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(totp_fail.script_error.is_some());

        // No return / bare return leaves result as None (matching Node's undefined)
        let no_ret = run("const a = 1; ; const b = a + 2;").await;
        assert_eq!(no_ret.script_error, None);
        assert_eq!(no_ret.result, None);

        let bare_ret = run("return;").await;
        assert_eq!(bare_ret.script_error, None);
        assert_eq!(bare_ret.result, None);

        let explicit_null = run("return { data: null };").await;
        assert_eq!(explicit_null.script_error, None);
        assert_eq!(explicit_null.result, Some(Value::Null));

        Ok(())
    }

    #[tokio::test]
    async fn responses_over_one_mib_and_ten_mib_budget_match_vmrunner(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const MIB: usize = 1024 * 1024;
        let app = Router::new()
            .route("/m2", get(|| async { "x".repeat(2 * MIB) }))
            .route("/m6", get(|| async { vec![b'a'; 6 * MIB] }))
            .route("/m4", get(|| async { vec![b'b'; 4 * MIB] }))
            .route("/m11", get(|| async { vec![b'c'; 10 * MIB + 1] }))
            .route("/small", get(|| async { "small" }));
        let addr = serve(app).await?;
        let policy = crate::test_support::loopback_ssrf_policy();

        // 1. A 2 MiB response (previously rejected by the 1 MiB cap) succeeds!
        let two_mib = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"const r = await axios.get("http://{addr}/m2"); return {{ data: {{ status: r.status, len: r.data.length }} }};"#
            ),
            ssrf_policy: policy.clone(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(two_mib.script_error, None, "{two_mib:?}");
        assert_eq!(
            two_mib.result,
            Some(json!({ "status": 200, "len": 2 * MIB }))
        );

        // 2. A > 10 MiB response rejects with Node's exact AxiosError shape and wording.
        let over_ten = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"
                try {{
                    await axios.get("http://{addr}/m11", {{ responseType: "arraybuffer" }});
                    return {{ data: {{ ok: true }} }};
                }} catch (e) {{
                    return {{
                        data: {{
                            message: e.message,
                            code: e.code,
                            isAxiosError: e.isAxiosError,
                            status: e.status,
                            responseStatus: e.response && e.response.status,
                            responseLen: e.response && e.response.data.length,
                        }}
                    }};
                }}
                "#
            ),
            ssrf_policy: policy.clone(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(over_ten.script_error, None, "{over_ten:?}");
        assert_eq!(
            over_ten.result,
            Some(json!({
                "message": "Remote response exceeded the allowed size.",
                "code": "ERR_BAD_RESPONSE",
                "isAxiosError": true,
                "status": 200,
                "responseStatus": 200,
                "responseLen": 0,
            }))
        );

        // 3. Cumulative 10 MiB per-run response budget matches VMRunner:
        //    6 MiB + 4 MiB succeed (10 MiB spent), then even a tiny 5-byte response rejects.
        let cumulative = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"
                const a = await axios.get("http://{addr}/m6", {{ responseType: "arraybuffer" }});
                const b = await axios.get("http://{addr}/m4", {{ responseType: "arraybuffer" }});
                try {{
                    await axios.get("http://{addr}/small");
                    return {{ data: {{ spent: false }} }};
                }} catch (e) {{
                    return {{
                        data: {{
                            aLen: a.data.length,
                            bLen: b.data.length,
                            message: e.message,
                            code: e.code,
                            isAxiosError: e.isAxiosError,
                            status: e.status,
                        }}
                    }};
                }}
                "#
            ),
            ssrf_policy: policy,
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(cumulative.script_error, None, "{cumulative:?}");
        assert_eq!(
            cumulative.result,
            Some(json!({
                "aLen": 6 * MIB,
                "bLen": 4 * MIB,
                "message": "Remote response exceeded the allowed cumulative size.",
                "code": "ERR_BAD_RESPONSE",
                "isAxiosError": true,
                "status": 200,
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn axios_errors_and_transport_failures_match_vmrunner_shapes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/fail500",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "err": "boom" })),
                )
            }),
        );
        let addr = serve(app).await?;
        let closed = TcpListener::bind("127.0.0.1:0").await?;
        let closed_port = closed.local_addr()?.port();
        drop(closed);

        let policy = crate::test_support::loopback_ssrf_policy();

        // 1. HTTP 500 rejects with Node's exact AxiosError shape.
        let status_err = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"
                try {{
                    await axios.get("http://{addr}/fail500");
                    return {{ data: {{ threw: false }} }};
                }} catch (e) {{
                    return {{
                        data: {{
                            threw: true,
                            name: e.name,
                            message: e.message,
                            code: e.code,
                            isAxiosError: e.isAxiosError,
                            isAxiosCheck: axios.isAxiosError(e),
                            status: e.status,
                            responseStatus: e.response.status,
                            responseData: e.response.data,
                        }}
                    }};
                }}
                "#
            ),
            ssrf_policy: policy.clone(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(status_err.script_error, None, "{status_err:?}");
        assert_eq!(
            status_err.result,
            Some(json!({
                "threw": true,
                "name": "AxiosError",
                "message": "Request failed with status code 500",
                "code": "ERR_BAD_RESPONSE",
                "isAxiosError": true,
                "isAxiosCheck": true,
                "status": 500,
                "responseStatus": 500,
                "responseData": { "err": "boom" },
            }))
        );

        // 2. Closed port rejects with Node's exact `connect ECONNREFUSED 127.0.0.1:<port>`
        //    (NOT the old `"HTTP request failed: ..."` string).
        let refused = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"
                try {{
                    await axios.get("http://127.0.0.1:{closed_port}/");
                    return {{ data: {{ threw: false }} }};
                }} catch (e) {{
                    return {{
                        data: {{
                            name: e.name,
                            message: e.message,
                            isAxiosError: e.isAxiosError === undefined,
                            hasResponse: e.response !== undefined,
                        }}
                    }};
                }}
                "#
            ),
            ssrf_policy: policy,
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(refused.script_error, None, "{refused:?}");
        assert_eq!(
            refused.result,
            Some(json!({
                "name": "Error",
                "message": format!("connect ECONNREFUSED 127.0.0.1:{closed_port}"),
                "isAxiosError": true,
                "hasResponse": false,
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn https_agent_reject_unauthorized_custom_ca_and_probe_trusted_cas_work(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let ca = TestCa::new()?;
        let (addr, server_task) = serve_https(&ca, r#"{"tls":"ok"}"#).await?;
        let policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: ["127.0.0.1/32", "localhost"]
                .iter()
                .filter_map(|e| AllowlistEntry::parse(e))
                .collect(),
            ..SsrfPolicy::default()
        };

        // 1. Default (untrusted local CA) fails in Node's exact certificate words.
        let untrusted = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"const r = await axios.get("https://127.0.0.1:{}/"); return {{ data: r.data }};"#,
                addr.port()
            ),
            ssrf_policy: policy.clone(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(
            untrusted.script_error.as_deref(),
            Some("unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca")
        );

        // 2. `new https.Agent({ rejectUnauthorized: false })` succeeds.
        let skipped = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"const r = await axios.get("https://127.0.0.1:{}/", {{ httpsAgent: new https.Agent({{ rejectUnauthorized: false }}) }}); return {{ data: r.data }};"#,
                addr.port()
            ),
            ssrf_policy: policy.clone(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(skipped.script_error, None, "{skipped:?}");
        assert_eq!(skipped.result, Some(json!({ "tls": "ok" })));

        // 3. `new https.Agent({ ca })` succeeds with the private CA PEM.
        let ca_json = serde_json::to_string(&ca.pem())?;
        let with_agent_ca = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"const r = await axios.get("https://127.0.0.1:{}/", {{ httpsAgent: new https.Agent({{ ca: {ca_json} }}) }}); return {{ data: r.data }};"#,
                addr.port()
            ),
            ssrf_policy: policy.clone(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(with_agent_ca.script_error, None, "{with_agent_ca:?}");
        assert_eq!(with_agent_ca.result, Some(json!({ "tls": "ok" })));

        // 4. Probe's `trusted_cas` trusts the private CA without per-request agent options.
        let (trusted_cas, unreadable) = TrustedCas::from_pem(&ca.pem());
        assert_eq!(unreadable, 0);
        let with_probe_ca = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"const r = await axios.get("https://127.0.0.1:{}/"); return {{ data: r.data }};"#,
                addr.port()
            ),
            ssrf_policy: policy,
            trusted_cas,
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(with_probe_ca.script_error, None, "{with_probe_ca:?}");
        assert_eq!(with_probe_ca.result, Some(json!({ "tls": "ok" })));

        server_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn an_exhausted_deadline_stops_the_script_immediately() {
        let res = execute_custom_code(&CustomCodeOptions {
            script: "console.log('never');".to_string(),
            timeout: Duration::ZERO,
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(
            res.script_error.as_deref(),
            Some("Script execution timed out.")
        );
        assert!(res.log_messages.is_empty());
    }

    #[tokio::test]
    async fn log_and_metric_capture_follow_vmrunner_caps() {
        let res = run("let i = 0; while (i < 1200) { console.log(i); \
             if (i < 150) { oneuptime.captureMetric('m', i); } i = i + 1; } return { data: i };")
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.result, Some(json!(1200)));
        assert_eq!(res.log_messages.len(), DEFAULT_MAX_LOG_MESSAGES);
        assert_eq!(res.log_messages.last().map(String::as_str), Some("999"));
        assert_eq!(res.captured_metrics.len(), DEFAULT_MAX_CAPTURED_METRICS);
        assert_eq!(res.captured_metrics.last().map(|m| m.value), Some(99.0));
    }

    #[tokio::test]
    async fn modern_es_features_work_in_custom_code_monitors() {
        let res = run(r#"
            class Checker {
                constructor(items) { this.items = items; }
                sorted() { return this.items.sort((a, b) => a - b); }
            }
            const arr = [3, 1, 2];
            const alias = arr;
            alias.push(0);
            const c = new Checker(arr);
            const m = "status=200".match(/status=(\d+)/);
            const delayed = await new Promise((resolve) => setTimeout(() => resolve("ok"), 5));
            return { data: { sorted: c.sorted(), code: m[1], delayed } };
        "#)
        .await;
        assert_eq!(res.script_error, None, "{res:?}");
        assert_eq!(
            res.result,
            Some(json!({ "sorted": [0, 1, 2, 3], "code": "200", "delayed": "ok" }))
        );
    }
}
