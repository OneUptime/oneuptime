//! `oneuptime.captureMetric`, `oneuptime.getTotpCode` and `crypto.randomBytes`
//! behave as `VMRunner`'s.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str, options: SandboxOptions) -> SandboxResult {
    SandboxRunner::new().run_code(code, options).await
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
