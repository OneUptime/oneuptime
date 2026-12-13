//! `oneuptime.captureMetric`, `oneuptime.getTotpCode` and `crypto.randomBytes`
//! behave as `VMRunner`'s.

use async_trait::async_trait;
use ou_sandbox::{
    CapturedMetric, DefaultTotpProvider, HttpBridge, HttpBridgeRequest, HttpBridgeResponse,
    SandboxError, SandboxOptions, SandboxResult, SandboxRunner, TotpProvider,
};
use serde_json::{json, Map};
use std::sync::Arc;

async fn run(code: &str, options: SandboxOptions) -> SandboxResult {
    SandboxRunner::new().run_code(code, options).await
}

#[tokio::test]
async fn capture_metric_ignores_what_vmrunner_ignores() {
    // VMRunner's shim returns early unless the name is a non-empty string and
    // the value a number that is not NaN.
    let result = run(
        "oneuptime.captureMetric('kept', 42, { region: 'test' });
         oneuptime.captureMetric('', 1);
         oneuptime.captureMetric(7, 1);
         oneuptime.captureMetric('string value', '42');
         oneuptime.captureMetric('not a number', NaN);
         oneuptime.captureMetric('no value');
         oneuptime.captureMetric('no attributes', -1.5);
         return 'done';",
        SandboxOptions::default(),
    )
    .await;
    assert_eq!(result.script_error, None);
    let mut region = Map::new();
    region.insert("region".to_string(), json!("test"));
    assert_eq!(
        result.captured_metrics,
        [
            CapturedMetric {
                name: "kept".to_string(),
                value: 42.0,
                attributes: Some(region),
            },
            CapturedMetric {
                name: "no attributes".to_string(),
                value: -1.5,
                attributes: None,
            },
        ]
    );
}

/// VMRunner keeps a metric's attributes as `JSON.parse(JSON.stringify(...))`
/// gives them back: nested values and all, functions left out.
#[tokio::test]
async fn capture_metric_keeps_attributes_as_json_gives_them_back() -> Result<(), serde_json::Error>
{
    let result = run(
        "oneuptime.captureMetric('nested', 1, { a: null, b: true, c: 1.5, d: [1, { e: 'x' }], f: () => 1 });
         return 'done';",
        SandboxOptions::default(),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let attributes: Map<String, serde_json::Value> =
        serde_json::from_value(json!({ "a": null, "b": true, "c": 1.5, "d": [1, { "e": "x" }] }))?;
    assert_eq!(
        result.captured_metrics,
        [CapturedMetric {
            name: "nested".to_string(),
            value: 1.0,
            attributes: Some(attributes),
        }]
    );
    Ok(())
}

/// A server answering with 256 KiB of zeros.
#[derive(Debug)]
struct Zeros;

#[async_trait]
impl HttpBridge for Zeros {
    async fn execute(&self, _: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: vec![0; 256 * 1024],
            body_failure: None,
        })
    }
}

/// Attributes are copied into JSON within the memory the run has left: a
/// Uint8Array of response data becomes an object of a key per byte, which a
/// run of 4 MiB has no room for, and the metric is not kept. VMRunner's
/// isolate holds such a copy in its own heap, which is not counted so.
#[tokio::test]
async fn capture_metric_copies_attributes_within_the_memory_left() {
    let result = run(
        "const r = await axios.get('https://api.example.com/', { responseType: 'arraybuffer' });
         oneuptime.captureMetric('bytes', 1, { data: r.data });
         return 'kept';",
        SandboxOptions {
            http_bridge: Some(Arc::new(Zeros)),
            memory_limit_bytes: 4 * 1024 * 1024,
            ..SandboxOptions::default()
        },
    )
    .await;
    assert!(
        result
            .script_error
            .as_deref()
            .is_some_and(|error| error.starts_with("Script memory limit exceeded")),
        "{result:?}"
    );
    assert_eq!(result.captured_metrics, []);
}

#[derive(Debug)]
struct NamedSecrets;

impl TotpProvider for NamedSecrets {
    fn get_code(&self, name: &str) -> Result<String, SandboxError> {
        match name {
            "LoginCode" => Ok("123456".to_string()),
            other => Err(SandboxError::RuntimeError(format!(
                "This monitor has no one-time code secret named \"{other}\"."
            ))),
        }
    }
}

#[tokio::test]
async fn get_totp_code_needs_the_monitors_secrets() {
    // VMRunnerTotpCodes.test.ts, "says it is a monitor script's in a script
    // that has no monitor". The code used to be made from the name itself, as
    // if it were a secret.
    let no_monitor = run(
        "return await oneuptime.getTotpCode('GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ');",
        SandboxOptions::default(),
    )
    .await;
    assert_eq!(
        no_monitor.script_error.as_deref(),
        Some("oneuptime.getTotpCode works only in a monitor's script, where the monitor's one-time code (TOTP) secrets are.")
    );

    let with_secrets = || SandboxOptions {
        totp_provider: Some(Arc::new(NamedSecrets)),
        ..SandboxOptions::default()
    };
    let known = run(
        "return await oneuptime.getTotpCode('LoginCode');",
        with_secrets(),
    )
    .await;
    assert_eq!(known.script_error, None);
    assert_eq!(known.return_value, json!("123456"));

    // A name that is not a string reaches the provider as "", as in VMRunner.
    let not_a_name = run("return await oneuptime.getTotpCode(42);", with_secrets()).await;
    assert_eq!(
        not_a_name.script_error.as_deref(),
        Some("This monitor has no one-time code secret named \"\".")
    );

    // A caller can still choose the RFC 6238 provider that reads the name as
    // a Base32 secret.
    let rfc6238 = run(
        "return oneuptime.getTotpCode('GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ');",
        SandboxOptions {
            totp_provider: Some(Arc::new(DefaultTotpProvider)),
            ..SandboxOptions::default()
        },
    )
    .await;
    assert_eq!(rfc6238.script_error, None);
    assert!(rfc6238
        .return_value
        .as_str()
        .is_some_and(|code| code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())));
}

#[tokio::test]
async fn random_bytes_sizes_are_checked_as_vmrunner_checks_them() {
    // VMRunnerSecurityLimits.test.ts: oversized and negative sizes fail with
    // a message about the size; VMRunner's limit is 1,000,000 bytes.
    for size in ["10000000", "1000001", "-1", "1.5", "'abc'"] {
        let result = run(
            &format!("return crypto.randomBytes({size}).toString('hex');"),
            SandboxOptions::default(),
        )
        .await;
        assert_eq!(
            result.script_error.as_deref(),
            Some("crypto.randomBytes size must be an integer between 0 and 1000000."),
            "size {size}"
        );
    }
    let small = run(
        "return [crypto.randomBytes(16).toString('hex'), crypto.randomBytes(1000000).toString('hex').length, crypto.randomBytes(0).toString('hex')];",
        SandboxOptions::default(),
    )
    .await;
    assert_eq!(small.script_error, None);
    assert!(small.return_value[0]
        .as_str()
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit())));
    assert_eq!(small.return_value[1], json!(2_000_000));
    assert_eq!(small.return_value[2], json!(""));
}
