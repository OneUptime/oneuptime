//! `oneuptime.captureMetric`, `oneuptime.getTotpCode` and `crypto.randomBytes`
//! behave as `VMRunner`'s.

use ou_sandbox::{CapturedMetric, SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Map};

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
