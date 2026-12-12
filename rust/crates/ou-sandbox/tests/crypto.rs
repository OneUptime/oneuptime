//! The `crypto` shim, against Node's `crypto` as `VMRunner` exposes it.

use ou_sandbox::{random_int, SandboxError, SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn random_int_out_of_range_fails_with_nodes_messages() {
    for (code, message) in [
        (
            "crypto.randomInt(5, 5)",
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (5). Received 5",
        ),
        (
            "crypto.randomInt(10, 5)",
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (10). Received 5",
        ),
        (
            "crypto.randomInt(-1, -6000000000)",
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (-1). Received -6_000_000_000",
        ),
        (
            "crypto.randomInt(0, 281474976710656)",
            "The value of \"max - min\" is out of range. It must be <= 281474976710655. Received 281_474_976_710_656",
        ),
        (
            "crypto.randomInt(-1, 281474976710655)",
            "The value of \"max - min\" is out of range. It must be <= 281474976710655. Received 281_474_976_710_656",
        ),
    ] {
        let result = run(&format!("return {code};")).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
    }
    let in_range = run(
        "const values = []; for (let i = 0; i < 50; i++) { values.push(crypto.randomInt(-3, -1)); }
         return [values.every(v => v === -3 || v === -2), crypto.randomInt(0, 281474976710655) >= 0];",
    )
    .await;
    assert_eq!(in_range.script_error, None);
    assert_eq!(in_range.return_value, json!([true, true]));
}

#[test]
fn random_int_quotes_small_values_plainly() {
    assert_eq!(
        random_int(4_294_967_296, 4_294_967_296),
        Err(SandboxError::RuntimeError(
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (4294967296). Received 4294967296".to_string()
        ))
    );
    assert_eq!(
        random_int(4_294_967_298, 4_294_967_297),
        Err(SandboxError::RuntimeError(
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (4294967298). Received 4_294_967_297".to_string()
        ))
    );
}
