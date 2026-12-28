//! Comprehensive unit and integration test suite for `ou-sandbox`.

use async_trait::async_trait;
use axum::{
    extract::Query,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{
    compute_hash_bytes, compute_hmac_bytes, generate_totp_code, random_bytes, random_int,
    random_uuid, resolve_effective_request_url, sanitize_error_message, validate_and_strip_config,
    DefaultTotpProvider, DnsLookup, HashAlgorithm, HttpBridge, HttpBridgeRequest,
    HttpBridgeResponse, HttpBudgetTracker, HttpCallSize, PinnedHttpBridge, QuickJsDriver,
    SandboxError, SandboxOptions, SandboxResult, SandboxRunner, ScriptEngineDriver, TotpProvider,
    MAX_CAPTURED_METRICS, MAX_CONCURRENT_TIMERS, MAX_HTTP_CONFIG_BYTES, MAX_HTTP_REQUEST_BYTES,
    MAX_HTTP_RESPONSE_BYTES, MAX_HTTP_URL_BYTES, MAX_LOG_BYTES, MAX_LOG_MESSAGES,
    MAX_MEMORY_LIMIT_BYTES, MAX_PENDING_HTTP_REQUESTS, MAX_RANDOM_BYTES,
    MAX_SCRIPT_ERROR_MESSAGE_LEN, MIN_MEMORY_LIMIT_BYTES,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tokio::net::TcpListener;

#[derive(Debug)]
struct StaticDns(Vec<IpAddr>);

#[async_trait]
impl DnsLookup for StaticDns {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(self.0.clone())
    }
}

#[derive(Debug)]
struct MockHttpBridge {
    response_bytes: usize,
    status: u16,
    fail_with: Option<String>,
}

#[async_trait]
impl HttpBridge for MockHttpBridge {
    async fn execute(&self, req: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        if let Some(ref msg) = self.fail_with {
            return Err(SandboxError::HttpError(msg.clone()));
        }
        // A JSON echo of the request, padded to the response's size.
        let body = json!({
            "url": req.url,
            "len": self.response_bytes,
            "rejectUnauthorized": req.reject_unauthorized,
            "headers": req.headers,
            "bodyLen": req.body.as_ref().map_or(0, Vec::len),
            "pad": "X".repeat(self.response_bytes),
        });
        Ok(HttpBridgeResponse {
            status: self.status,
            status_text: "OK".to_string(),
            headers: vec![("x-echo-method".to_string(), req.method)],
            body: body.to_string().into_bytes(),
            body_failure: None,
        })
    }
}

#[derive(Debug)]
struct FixedTotpProvider(String);

impl TotpProvider for FixedTotpProvider {
    fn get_code(&self, secret_or_name: &str) -> Result<String, SandboxError> {
        if secret_or_name == "my-monitor-secret" {
            Ok(self.0.clone())
        } else {
            Err(SandboxError::RuntimeError(
                "Unknown TOTP secret".to_string(),
            ))
        }
    }
}

#[derive(Debug)]
struct FakeWasmDriver;

#[async_trait]
impl ScriptEngineDriver for FakeWasmDriver {
    fn engine_name(&self) -> &'static str {
        "quickjs-wasm-stub"
    }

    async fn execute(
        &self,
        code: &str,
        _options: SandboxOptions,
    ) -> Result<SandboxResult, SandboxError> {
        if code == "HARD_ERR" {
            return Err(SandboxError::RuntimeError("engine fault\x00!".to_string()));
        }
        Ok(SandboxResult {
            return_value: json!({ "driver": "quickjs-wasm-stub", "len": code.len() }).into(),
            has_return_value: true,
            log_messages: vec![],
            captured_metrics: vec![],
            script_error: None,
            has_engine_stopped: false,
            was_cut_short: false,
            fuel_consumed: 1,
            peak_memory_bytes: 128,
            elapsed_ms: 0,
            waited_ms: 0,
        })
    }
}

#[tokio::test]
async fn js_language_features_closures_control_flow_and_builtins() {
    let runner = SandboxRunner::new();
    assert_eq!(runner.engine_name(), "quickjs-wasm");

    let code = r#"
        // Line comment & block comment
        /* multi
           line */
        const { title, count: n } = args;
        const [first, second] = args.items;
        let total = 0;
        for (let i = 0; i < n; i++) {
            if (i === 1) continue;
            if (i === 4) break;
            total += i;
        }
        let w = 3;
        while (w > 0) {
            w--;
            ++total;
        }
        let ofSum = 0;
        for (const v of [10, 20, 30]) {
            ofSum += v;
        }
        let inKeys = [];
        const sampleObj = { a: 1, b: 2 };
        for (const k in sampleObj) {
            inKeys.push(k);
        }
        function adder(base = 5) {
            return (x) => base + x;
        }
        const add10 = adder(10);
        const addDefault = adder();
        let swOut = "";
        switch (first) {
            case "beta": swOut = "no"; break;
            case "alpha": swOut = "matched"; break;
            default: swOut = "def";
        }
        let caughtMsg = "";
        let finRan = false;
        try {
            throw new Error("boom");
        } catch (e) {
            caughtMsg = e.message;
        } finally {
            finRan = true;
        }

        const spreadArr = [0, ...[1, 2], 3];
        const spreadObj = { ...sampleObj, c: 3 };
        let optChain = args.missing?.deep?.[0] ?? "fallback";
        let assignOps = 10;
        assignOps -= 2;
        assignOps *= 3;
        assignOps /= 4;
        assignOps %= 5;
        let nullishVar = null;
        nullishVar ??= "filled";
        let orVar = "";
        orVar ||= "or-filled";
        let andVar = "yes";
        andVar &&= "and-filled";

        const mapped = [1, 2, 3, 4]
            .map((x) => x * 2)
            .filter((x) => x > 2);
        const sumReduced = mapped.reduce((acc, x) => acc + x, 0);
        const foundItem = mapped.find((x) => x === 6);
        const hasEight = mapped.some((x) => x === 8);
        const allPos = mapped.every((x) => x > 0);
        let eachAcc = 0;
        mapped.forEach((x) => { eachAcc += x; });

        const strVal = `  Hello ${title} (${first}/${second})  `;
        const trimmed = strVal.trim();
        const mathCheck = Math.max(Math.abs(-5), Math.floor(3.9), Math.ceil(2.1), Math.round(2.6), Math.trunc(4.9), Math.sqrt(16), Math.pow(2, 3));
        const parsedJson = JSON.parse(JSON.stringify({ ok: true, hex: 0x10, sci: 1.5e2 }));
        const objEntries = Object.fromEntries(Object.entries({ k1: "v1" }));
        const objAssigned = Object.assign({ x: 1 }, { y: 2 });
        const encodedUri = encodeURIComponent("a b+c/d");
        const decodedUri = decodeURIComponent(encodedUri);
        const dateObj = new Date("2026-01-01T00:00:00Z");

        return {
            total,
            ofSum,
            inKeys,
            add10: add10(7),
            addDefault: addDefault(2),
            swOut,
            caughtMsg,
            finRan,
            spreadArr,
            spreadObj,
            optChain,
            assignOps,
            nullishVar,
            orVar,
            andVar,
            sumReduced,
            foundItem,
            hasEight,
            allPos,
            eachAcc,
            trimmedLower: trimmed.toLowerCase(),
            trimmedUpper: trimmed.toUpperCase(),
            strChecks: [
                trimmed.includes("Alert"),
                trimmed.startsWith("Hello"),
                trimmed.endsWith(")"),
                trimmed.indexOf("Alert"),
                "a,b,c".split(",").join("-"),
                "foo foo".replace("foo", "bar"),
                "foo foo".replaceAll("foo", "baz"),
                "ab".repeat(3),
                "abcdef".slice(1, -1),
                "abcdef".substring(2, 4),
                "a".concat("b", "c"),
            ],
            arrChecks: [
                [1, 2, 3].includes(2),
                [1, 2, 3].indexOf(3),
                [1, 2, 3, 4].slice(1, 3),
                [1].concat([2, 3], 4),
                [1, 2, 3].reverse(),
                [[1], [2, 3]].flat(),
                Array.isArray([1]),
                Array.from("hi"),
            ],
            mathCheck,
            parsedJson,
            objKeys: Object.keys(objAssigned),
            objVals: Object.values(objAssigned),
            objEntries,
            encodedUri,
            decodedUri,
            parseIntHex: parseInt("0xff"),
            parseFloatVal: parseFloat("3.25"),
            isNaNTrue: isNaN("nope"),
            isFiniteTrue: isFinite(42),
            typeofStr: typeof title,
            typeofMissing: typeof totallyUndeclaredIdent,
            voidCheck: void 0 === undefined,
            bitCheck: ((5 & 3) | (1 << 2)) ^ (8 >> 1),
            inCheck: "a" in sampleObj,
            powCheck: 2 ** 5,
            dateMs: dateObj.getTime(),
            dateIso: dateObj.toISOString(),
            nowPositive: Date.now() > 0,
            promiseVal: await Promise.resolve("resolved"),
            promiseAll: await Promise.all([1, 2]),
        };
    "#;

    let opts = SandboxOptions {
        args: json!({
            "title": "Alert",
            "count": 6,
            "items": ["alpha", "beta"]
        })
        .into(),
        ..SandboxOptions::default()
    };

    let res = runner.run_code(code, opts).await;
    assert_eq!(
        res.script_error, None,
        "unexpected error: {:?}",
        res.script_error
    );
    assert_eq!(res.return_value["total"], json!(8)); // 0+2+3 + 3 while iterations
    assert_eq!(res.return_value["ofSum"], json!(60));
    assert_eq!(res.return_value["add10"], json!(17));
    assert_eq!(res.return_value["addDefault"], json!(7));
    assert_eq!(res.return_value["swOut"], json!("matched"));
    assert_eq!(res.return_value["caughtMsg"], json!("boom"));
    assert_eq!(res.return_value["finRan"], json!(true));
    assert_eq!(res.return_value["optChain"], json!("fallback"));
    assert_eq!(res.return_value["nullishVar"], json!("filled"));
    assert_eq!(res.return_value["orVar"], json!("or-filled"));
    assert_eq!(res.return_value["andVar"], json!("and-filled"));
    assert_eq!(res.return_value["sumReduced"], json!(18));
    assert_eq!(res.return_value["foundItem"], json!(6));
    assert_eq!(res.return_value["hasEight"], json!(true));
    assert_eq!(res.return_value["allPos"], json!(true));
    assert_eq!(res.return_value["eachAcc"], json!(18));
    assert_eq!(res.return_value["decodedUri"], json!("a b+c/d"));
    assert_eq!(res.return_value["parseIntHex"], json!(255));
    assert_eq!(res.return_value["typeofMissing"], json!("undefined"));
    assert_eq!(res.return_value["voidCheck"], json!(true));
    assert_eq!(res.return_value["powCheck"], json!(32));
    assert_eq!(res.return_value["promiseVal"], json!("resolved"));
    assert!(res.fuel_consumed > 0);
    assert!(res.peak_memory_bytes > 0);
}

#[tokio::test]
async fn sandbox_enforces_zero_host_fs_process_require_and_sanitizes_errors() {
    let runner = SandboxRunner::new();

    for forbidden in ["fs", "process", "require"] {
        let res = runner
            .run_code(&format!("return {forbidden};"), SandboxOptions::default())
            .await;
        assert_eq!(
            res.script_error,
            Some(format!("{forbidden} is not defined")),
            "{forbidden}"
        );
    }
    // What `Function` and `eval` run sees the sandbox and nothing of the host (#13959).
    let fn_res = runner
        .run_code(
            "return [Function('return typeof process')(), Function('return typeof fs')(), Function('return typeof require')(),
                     eval('typeof process'), eval('[fs]'.slice(1, 1) + '6 * 7')];",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(fn_res.script_error, None);
    assert_eq!(
        fn_res.return_value,
        json!(["undefined", "undefined", "undefined", "undefined", 42])
    );

    // Error message sanitization strips ASCII control chars and caps at 10,000 chars
    let dirty = format!(
        "\x00\x07hello\tworld\nline2\x7f{}",
        "Z".repeat(MAX_SCRIPT_ERROR_MESSAGE_LEN + 500)
    );
    let cleaned = sanitize_error_message(&dirty);
    assert!(!cleaned.contains('\x00'));
    assert!(!cleaned.contains('\x07'));
    assert!(!cleaned.contains('\x7f'));
    assert!(cleaned.starts_with("hello\tworld\nline2"));
    assert_eq!(cleaned.chars().count(), MAX_SCRIPT_ERROR_MESSAGE_LEN);
    assert_eq!(
        sanitize_error_message("\x00\x01\x02"),
        "Sandbox script failed"
    );

    // Syntax error paths
    let bad_comment = runner
        .run_code("/* unterminated", SandboxOptions::default())
        .await;
    assert!(bad_comment.script_error.is_some());
    let bad_str = runner
        .run_code("const s = 'unterminated;", SandboxOptions::default())
        .await;
    assert!(bad_str.script_error.is_some());
    let deep_parens = format!("return {}1{};", "(".repeat(140), ")".repeat(140));
    let deep = runner
        .run_code(&deep_parens, SandboxOptions::default())
        .await;
    assert_eq!(deep.script_error, None);
    assert_eq!(deep.return_value, json!(1));
}

#[tokio::test]
async fn sandbox_enforces_timeout_fuel_memory_and_stack_overflow_limits() {
    let runner = SandboxRunner::new();

    // ADR-004 memory limit validator (32..=128 MiB)
    assert!(SandboxOptions::default()
        .with_adr004_memory_limit(MIN_MEMORY_LIMIT_BYTES)
        .is_ok());
    assert!(SandboxOptions::default()
        .with_adr004_memory_limit(MAX_MEMORY_LIMIT_BYTES)
        .is_ok());
    assert!(SandboxOptions::default()
        .with_adr004_memory_limit(MIN_MEMORY_LIMIT_BYTES - 1)
        .is_err());
    assert!(SandboxOptions::default()
        .with_adr004_memory_limit(MAX_MEMORY_LIMIT_BYTES + 1)
        .is_err());

    // Effective timeout clamping: min(script_timeout_ms, remaining_workflow_ms)
    let clamped = SandboxOptions {
        script_timeout_ms: 5_000,
        remaining_workflow_ms: Some(1_200),
        ..SandboxOptions::default()
    };
    assert_eq!(clamped.effective_timeout_ms(), Ok(1_200));

    let exhausted_wf = SandboxOptions {
        script_timeout_ms: 5_000,
        remaining_workflow_ms: Some(0),
        ..SandboxOptions::default()
    };
    let immediate = runner.run_code("return 1;", exhausted_wf).await;
    assert!(immediate
        .script_error
        .as_deref()
        .is_some_and(|e| e.contains("timed out")));

    // 1. Fuel exhaustion on infinite loop
    let fuel_opts = SandboxOptions {
        fuel_limit: 500,
        script_timeout_ms: 5_000,
        ..SandboxOptions::default()
    };
    let fuel_res = runner.run_code("while (true) {}", fuel_opts).await;
    assert!(fuel_res
        .script_error
        .as_deref()
        .is_some_and(|e| e.contains("fuel limit")));

    // 2. A sleep waits at most the timeout, and waiting is not working, so
    // the script goes on (as in VMRunner).
    let timeout_opts = SandboxOptions {
        script_timeout_ms: 400,
        ..SandboxOptions::default()
    };
    let timeout_res = runner
        .run_code("await sleep(5000); return 'late';", timeout_opts)
        .await;
    assert_eq!(timeout_res.script_error, None);
    assert_eq!(timeout_res.return_value, json!("late"));

    // 3. Memory budget limit exceeded on huge allocation
    let mem_opts = SandboxOptions {
        memory_limit_bytes: 8_192,
        ..SandboxOptions::default()
    };
    let mem_res = runner.run_code("return 'A'.repeat(20000);", mem_opts).await;
    assert!(mem_res
        .script_error
        .as_deref()
        .is_some_and(|e| e.contains("memory limit exceeded")));

    // 4. Recursion stack overflow
    let stack_res = runner
        .run_code(
            "function f(n) { return f(n + 1); } return f(0);",
            SandboxOptions::default(),
        )
        .await;
    assert!(stack_res
        .script_error
        .as_deref()
        .is_some_and(|e| e.contains("Maximum call stack")));
}

#[tokio::test]
async fn sandbox_enforces_console_1000_and_1mib_caps_and_100_metric_cap() {
    let runner = SandboxRunner::new();

    // Console message count cap (1,000)
    let res_count = runner
        .run_code(
            r#"
            console.log("start");
            console.log("mid", { a: 1 });
            console.log("err");
            for (let i = 0; i < 1200; i++) {
                console.log("msg", i);
            }
            return "done";
            "#,
            SandboxOptions {
                fuel_limit: 500_000,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(res_count.script_error, None);
    assert_eq!(res_count.log_messages.len(), MAX_LOG_MESSAGES);
    assert_eq!(res_count.log_messages[0], "start");
    assert_eq!(res_count.log_messages[1], "mid {\"a\":1}");

    // Console 1 MiB cumulative byte cap
    let res_bytes = runner
        .run_code(
            r#"
            const chunk = "X".repeat(200000);
            for (let i = 0; i < 10; i++) {
                console.log(chunk);
            }
            return "ok";
            "#,
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(res_bytes.script_error, None);
    let total_bytes: usize = res_bytes.log_messages.iter().map(String::len).sum();
    assert!(total_bytes <= MAX_LOG_BYTES);
    // VMRunner's console.log stops at 500,000 characters: 2 * 200,000 fit.
    assert_eq!(res_bytes.log_messages.len(), 2);

    // Metrics cap (100) + name truncation + NaN rejection
    let res_metrics = runner
        .run_code(
            r#"
            oneuptime.captureMetric("bad-nan", NaN);
            oneuptime.captureMetric("m".repeat(250), 42.5, { env: "prod" });
            for (let i = 0; i < 130; i++) {
                oneuptime.captureMetric(`metric_${i}`, i);
            }
            return true;
            "#,
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(res_metrics.script_error, None);
    assert_eq!(res_metrics.captured_metrics.len(), MAX_CAPTURED_METRICS);
    assert_eq!(res_metrics.captured_metrics[0].name.len(), 200);
    assert_eq!(res_metrics.captured_metrics[0].value, 42.5);
    assert_eq!(
        res_metrics.captured_metrics[0]
            .attributes
            .as_ref()
            .and_then(|a| a.get("env")),
        Some(&json!("prod"))
    );
}

#[tokio::test]
async fn sandbox_crypto_helpers_and_rfc6238_totp() -> Result<(), Box<dyn std::error::Error>> {
    // Direct RFC 6238 test vector ("12345678901234567890" -> Base32 GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ)
    let rfc_secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    assert_eq!(generate_totp_code(rfc_secret, 59, 30, 8)?, "94287082");
    assert_eq!(generate_totp_code(rfc_secret, 59, 30, 6)?, "287082");
    assert!(generate_totp_code("", 59, 30, 6).is_err());
    assert!(generate_totp_code("!!!invalid!!!", 59, 30, 6).is_err());
    assert!(generate_totp_code(rfc_secret, 59, 0, 6).is_err());
    assert!(generate_totp_code(rfc_secret, 59, 30, 4).is_err());

    // Direct crypto helpers
    assert_eq!(
        hex::encode(compute_hash_bytes(HashAlgorithm::Sha256, b"hello")),
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    assert_eq!(
        hex::encode(compute_hash_bytes(HashAlgorithm::Md5, b"hello")),
        "5d41402abc4b2a76b9719d911017c592"
    );
    assert_eq!(compute_hash_bytes(HashAlgorithm::Sha1, b"hello").len(), 20);
    assert_eq!(
        compute_hash_bytes(HashAlgorithm::Sha384, b"hello").len(),
        48
    );
    assert_eq!(
        compute_hash_bytes(HashAlgorithm::Sha512, b"hello").len(),
        64
    );
    assert!(HashAlgorithm::parse("unknown-alg").is_err());
    assert_eq!(
        compute_hmac_bytes(HashAlgorithm::Sha256, b"key", b"data")?.len(),
        32
    );
    assert_eq!(random_bytes(16)?.len(), 16);
    assert!(random_bytes(MAX_RANDOM_BYTES + 1).is_err());
    assert_eq!(random_uuid().len(), 36);
    let r = random_int(10, 20)?;
    assert!((10..20).contains(&r));
    assert!(random_int(10, 10).is_err());

    // Via JavaScript inside SandboxRunner
    let runner = SandboxRunner::new();
    let res = runner
        .run_code(
            r#"
            const h = crypto.createHash("sha-256").update("hel").update("lo").digest("hex");
            const mac = crypto.createHmac("sha256", "sec").update("msg").digest("base64");
            const mac384 = crypto.createHmac("sha384", "sec").update("msg").digest("hex");
            const mac512 = crypto.createHmac("sha512", "sec").update("msg").digest("hex");
            const mac1 = crypto.createHmac("sha1", "sec").update("msg").digest("hex");
            const macMd5 = crypto.createHmac("md5", "sec").update("msg").digest("hex");
            const rb = crypto.randomBytes(32);
            const uuid = crypto.randomUUID();
            const ri1 = crypto.randomInt(100);
            const ri2 = crypto.randomInt(50, 60);
            const totp = await oneuptime.getTotpCode("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
            return {
                h,
                macLen: mac.length,
                mac384Len: mac384.length,
                mac512Len: mac512.length,
                mac1Len: mac1.length,
                macMd5Len: macMd5.length,
                rbLen: rb.length,
                rbHexLen: rb.toString("hex").length,
                uuidLen: uuid.length,
                ri1Ok: ri1 >= 0 && ri1 < 100,
                ri2Ok: ri2 >= 50 && ri2 < 60,
                totpLen: totp.length,
            };
            "#,
            SandboxOptions {
                totp_provider: Some(Arc::new(DefaultTotpProvider)),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(res.script_error, None);
    // VMRunner's shim hashes every chunk `update` was given ("hel", then
    // "lo": "hello", #13960), and its random bytes have no length, only
    // `toString`.
    assert_eq!(
        res.return_value["h"],
        json!("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
    );
    assert_eq!(res.return_value.get("rbLen"), None);
    assert_eq!(res.return_value["rbHexLen"], json!(64));
    assert_eq!(res.return_value["uuidLen"], json!(36));
    assert_eq!(res.return_value["ri1Ok"], json!(true));
    assert_eq!(res.return_value["ri2Ok"], json!(true));
    assert_eq!(res.return_value["totpLen"], json!(6));

    // Reject crypto.randomBytes > 1,000,000 inside JS (VMRunner's limit)
    let big_rb = runner
        .run_code(
            "return crypto.randomBytes(1000001).toString('hex');",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(
        big_rb.script_error.as_deref(),
        Some("crypto.randomBytes size must be an integer between 0 and 1000000.")
    );

    // Custom TotpProvider
    let custom_totp = runner
        .run_code(
            "return oneuptime.getTotpCode('my-monitor-secret');",
            SandboxOptions {
                totp_provider: Some(Arc::new(FixedTotpProvider("654321".to_string()))),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(custom_totp.script_error, None);
    assert_eq!(custom_totp.return_value, json!("654321"));

    Ok(())
}

#[tokio::test]
async fn sandbox_axios_ssrf_dns_pinning_callbacks_and_10mib_caps(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Real Axum test server verifying PinnedHttpBridge DNS pinning + redirect refusal + SSRF
    let app = Router::new()
        .route(
            "/echo",
            post(
                |Query(q): Query<HashMap<String, String>>, Json(body): Json<Value>| async move {
                    Json(json!({ "query": q, "echo": body }))
                },
            ),
        )
        .route(
            "/redirect",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "/echo")],
                    "redirecting",
                )
                    .into_response()
            }),
        )
        .route(
            "/cookies",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.append(header::SET_COOKIE, HeaderValue::from_static("a=1; Path=/"));
                headers.append(header::SET_COOKIE, HeaderValue::from_static("b=2; Path=/"));
                // A byte past ASCII, which Node's http module reads as Latin-1.
                if let Ok(latin1) = HeaderValue::from_bytes(b"caf\xe9") {
                    headers.insert("x-latin", latin1);
                }
                (headers, "ok")
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let allow_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("sandbox.pinned.test".to_string())],
        ..SsrfPolicy::default()
    };
    let pinned_bridge: Arc<dyn HttpBridge> = Arc::new(PinnedHttpBridge::with_dns(
        allow_policy,
        Arc::new(StaticDns(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])),
    ));

    let runner = SandboxRunner::new();
    let ok_res = runner
        .run_code(
            &format!(
                r#"
                const agent = new https.Agent({{ rejectUnauthorized: false }});
                const r1 = await axios.post("http://sandbox.pinned.test:{port}/echo", {{ hi: 1 }}, {{
                    params: {{ tag: "v1" }},
                    headers: {{ "x-custom": "abc" }},
                    httpsAgent: agent
                }});
                const r2 = await axios.get("http://sandbox.pinned.test:{port}/redirect", {{
                    validateStatus: null
                }});
                const r3 = await axios.get("http://sandbox.pinned.test:{port}/cookies");
                return {{
                    s1: r1.status, echo: r1.data.echo, tag: r1.data.query.tag, s2: r2.status,
                    cookies: r3.headers["set-cookie"], latin1: r3.headers["x-latin"], text: r3.data,
                }};
                "#
            ),
            SandboxOptions {
                http_bridge: Some(Arc::clone(&pinned_bridge)),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(ok_res.script_error, None, "{ok_res:?}");
    assert_eq!(ok_res.return_value["s1"], json!(200));
    assert_eq!(ok_res.return_value["echo"], json!({ "hi": 1 }));
    assert_eq!(ok_res.return_value["tag"], json!("v1"));
    // Redirects are NEVER followed: the 302 itself is the response, which
    // only resolves because `validateStatus: null` accepts every status.
    assert_eq!(ok_res.return_value["s2"], json!(302));
    // Every cookie line, and header bytes as Latin-1, as Node's http module reads them.
    assert_eq!(
        ok_res.return_value["cookies"],
        json!(["a=1; Path=/", "b=2; Path=/"])
    );
    assert_eq!(ok_res.return_value["latin1"], json!("café"));
    assert_eq!(ok_res.return_value["text"], json!("ok"));

    // 2. Strict SSRF policy blocks loopback, metadata IMDS, private RFC1918, and file://
    let strict_bridge: Arc<dyn HttpBridge> = Arc::new(PinnedHttpBridge::with_dns(
        SsrfPolicy::default(),
        Arc::new(StaticDns(vec![IpAddr::V4(Ipv4Addr::new(
            169, 254, 169, 254,
        ))])),
    ));
    for blocked_url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1/admin",
        "http://metadata.example.com/secret",
        "file:///etc/passwd",
    ] {
        let ssrf_res = runner
            .run_code(
                &format!(r#"return await axios.get("{blocked_url}");"#),
                SandboxOptions {
                    http_bridge: Some(Arc::clone(&strict_bridge)),
                    ..SandboxOptions::default()
                },
            )
            .await;
        assert!(
            ssrf_res.script_error.is_some(),
            "SSRF must block {blocked_url}"
        );
    }

    // 3. Reject function callbacks; `maxRedirects` is forced to 0, not refused
    let cb_res = runner
        .run_code(
            r#"return await axios.get("https://example.com/", { validateStatus: (s) => s < 500 });"#,
            SandboxOptions {
                http_bridge: Some(Arc::new(MockHttpBridge {
                    response_bytes: 10,
                    status: 200,
                    fail_with: None,
                })),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert!(cb_res
        .script_error
        .as_deref()
        .is_some_and(|e| e.contains("Found a function at \"config.validateStatus\"")));

    let redir_cfg = runner
        .run_code(
            r#"return await axios.get("https://example.com/", { maxRedirects: 3 });"#,
            SandboxOptions {
                http_bridge: Some(Arc::new(MockHttpBridge {
                    response_bytes: 10,
                    status: 200,
                    fail_with: None,
                })),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(redir_cfg.script_error, None, "{redir_cfg:?}");
    assert_eq!(redir_cfg.return_value["status"], json!(200));

    // 4. URL > 16 KiB, Config > 256 KiB, cumulative request > 10 MiB, cumulative response > 10 MiB, > 100 concurrent
    let tracker = Arc::new(HttpBudgetTracker::default());
    let get = |url: usize, config: usize| HttpCallSize::WithoutBody { url, config };
    assert!(tracker
        .reserve_request(get(MAX_HTTP_URL_BYTES + 1, 0))
        .is_err());
    assert!(tracker
        .reserve_request(HttpCallSize::WithBody {
            url: 100,
            data: 0,
            config: MAX_HTTP_CONFIG_BYTES + 1
        })
        .is_err());
    assert!(tracker
        .reserve_request(HttpCallSize::WithBody {
            url: 100,
            data: MAX_HTTP_REQUEST_BYTES + 1,
            config: 0
        })
        .is_err());

    // 100 concurrent in-flight cap
    let mut guards = Vec::new();
    for _ in 0..MAX_PENDING_HTTP_REQUESTS {
        guards.push(tracker.reserve_request(get(16, 0))?);
    }
    assert_eq!(tracker.active_requests(), MAX_PENDING_HTTP_REQUESTS);
    assert!(tracker.reserve_request(get(16, 0)).is_err());
    drop(guards);
    assert_eq!(tracker.active_requests(), 0);

    // Cumulative 10 MiB response cap via JS axios: the second body is over
    // what is left of it, and refused in Node's words.
    let big_resp_bridge: Arc<dyn HttpBridge> = Arc::new(MockHttpBridge {
        response_bytes: 6 * 1024 * 1024, // 6 MiB each -> 2nd exceeds 10 MiB!
        status: 200,
        fail_with: None,
    });
    let resp_cap_res = runner
        .run_code(
            r#"
            await axios({ method: "GET", baseURL: "https://api.example.com", url: "/part1" });
            await axios({ method: "GET", baseURL: "https://api.example.com", url: "/part2" });
            return "ok";
            "#,
            SandboxOptions {
                http_bridge: Some(big_resp_bridge),
                memory_limit_bytes: MAX_MEMORY_LIMIT_BYTES,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(
        resp_cap_res.script_error.as_deref(),
        Some("Remote response exceeded the allowed size.")
    );

    // resolve_effective_request_url & validate_and_strip_config edge cases
    let mut cfg = Map::new();
    cfg.insert("baseURL".to_string(), json!("https://base.example/v1/"));
    cfg.insert("allowAbsoluteUrls".to_string(), json!(false));
    assert_eq!(
        resolve_effective_request_url("get", Some("https://other/path"), Some(&cfg))?,
        "https://base.example/v1/https://other/path"
    );
    assert_eq!(
        resolve_effective_request_url("get", Some("/items"), Some(&cfg))?,
        "https://base.example/v1/items"
    );
    // A callback key can only hold plain JSON here, which is dropped.
    let mut bad_cfg = Map::new();
    bad_cfg.insert("transformRequest".to_string(), json!("fn"));
    let stripped = validate_and_strip_config(Some(&bad_cfg))?;
    assert!(!stripped.clean_config.contains_key("transformRequest"));
    assert_eq!(MAX_HTTP_RESPONSE_BYTES, 10 * 1024 * 1024);

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn sandbox_timers_cap_100_clear_timeout_deadline_cancel_and_custom_driver() {
    let runner = SandboxRunner::new();

    // setTimeout + clearTimeout + sleep
    let timer_res = runner
        .run_code(
            r#"
            let fired = [];
            const id1 = setTimeout(() => { fired.push("t1"); }, 5);
            const id2 = setTimeout(() => { fired.push("cancelled"); }, 5);
            clearTimeout(id2);
            await sleep(20);
            return { fired, id1Type: typeof id1 };
            "#,
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(timer_res.script_error, None, "{timer_res:?}");
    assert_eq!(timer_res.return_value["fired"], json!(["t1"]));
    assert_eq!(timer_res.return_value["id1Type"], json!("object"));

    // Timers past VMRunner's cap are dropped without a word.
    let too_many_timers = runner
        .run_code(
            &format!(
                r#"
                for (let i = 0; i < {}; i++) {{
                    setTimeout(() => {{}}, 5000);
                }}
                return "ok";
                "#,
                MAX_CONCURRENT_TIMERS + 5
            ),
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(too_many_timers.script_error, None);
    assert_eq!(too_many_timers.return_value, json!("ok"));

    // A setTimeout still pending when the script returns never fires, and
    // the result does not wait for it (as in VMRunner).
    let timer_pending = runner
        .run_code(
            "setTimeout(() => { console.log('never'); }, 5000); return 'started';",
            SandboxOptions {
                script_timeout_ms: 400,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(timer_pending.script_error, None);
    assert_eq!(timer_pending.return_value, json!("started"));
    assert!(timer_pending.log_messages.is_empty());

    // Custom ScriptEngineDriver pluggability (ADR-004 QuickJS/WASM driver interface)
    let wasm_runner = SandboxRunner::with_driver(Arc::new(FakeWasmDriver));
    assert_eq!(wasm_runner.engine_name(), "quickjs-wasm-stub");
    let custom_ok = wasm_runner
        .run_code("return 42;", SandboxOptions::default())
        .await;
    assert_eq!(custom_ok.return_value["driver"], json!("quickjs-wasm-stub"));
    let custom_err = wasm_runner
        .run_code("HARD_ERR", SandboxOptions::default())
        .await;
    assert_eq!(custom_err.script_error.as_deref(), Some("engine fault!"));

    let _ = format!("{:?}", QuickJsDriver);
}

/// A bridge with an error in its own code.
#[derive(Debug)]
struct PanickingBridge;

#[async_trait]
impl HttpBridge for PanickingBridge {
    async fn execute(&self, _: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        std::panic::resume_unwind(Box::new("index out of bounds"))
    }
}

#[tokio::test]
async fn an_error_of_the_engine_s_own_is_told_from_one_of_the_script_s() {
    let run = |code: &'static str| async move {
        let options = SandboxOptions {
            http_bridge: Some(Arc::new(PanickingBridge)),
            ..SandboxOptions::default()
        };
        let ran = SandboxRunner::new().run_code(code, options).await;
        (ran.script_error.unwrap_or_default(), ran.has_engine_stopped)
    };
    let says = "The script stopped without a result".to_string();
    let stopped = run("await axios.get('https://example.com');").await;
    assert_eq!(stopped, (says.clone(), true));
    // A script may say the same of itself.
    let thrown = run("throw new Error('The script stopped without a result');").await;
    assert_eq!(thrown, (says, false));
}

/// Nobody knows what a script would have come to that a limit ended. One that throws has said what
/// it has to say.
#[tokio::test]
async fn a_run_that_was_cut_short_is_told_from_one_that_failed() {
    let few_steps = || SandboxOptions {
        fuel_limit: 10_000,
        ..SandboxOptions::default()
    };
    let little_time = || SandboxOptions {
        fuel_limit: u64::MAX,
        script_timeout_ms: 200,
        ..SandboxOptions::default()
    };
    let little_memory = || SandboxOptions {
        memory_limit_bytes: 1024 * 1024,
        ..SandboxOptions::default()
    };
    let no_time = || SandboxOptions {
        remaining_workflow_ms: Some(0),
        ..SandboxOptions::default()
    };
    for (code, options, was_cut_short) in [
        ("while (true) {}", few_steps(), true),
        ("while (true) {}", little_time(), true),
        ("return 'x'.repeat(2 * 1024 * 1024);", little_memory(), true),
        ("return 1;", no_time(), true),
        ("return 1;", few_steps(), false),
        ("return (;", few_steps(), false),
        ("return missing.field;", few_steps(), false),
        (
            "throw new Error('Script execution timed out.');",
            few_steps(),
            false,
        ),
    ] {
        let ran = SandboxRunner::new().run_code(code, options).await;
        assert_eq!(ran.was_cut_short, was_cut_short, "{code}: {ran:?}");
        assert!(ran.script_error.is_some() || !was_cut_short, "{ran:?}");
    }
}
