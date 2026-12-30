use serde_json::{json, Map, Value};

use super::{clamp_payload, is_truthy, MAX_MESSAGE_CONTENT_CHARS, MAX_PAYLOAD_CHARS};

#[test]
fn is_truthy_and_clamp_payload_cover_all_value_types_and_drop_stages() {
    assert!(!is_truthy(&Value::Null));
    assert!(!is_truthy(&json!(false)));
    assert!(is_truthy(&json!(true)));
    assert!(!is_truthy(&json!(0)));
    assert!(is_truthy(&json!(3)));
    assert!(!is_truthy(&json!("")));
    assert!(is_truthy(&json!("x")));
    assert!(is_truthy(&json!([])));
    assert!(is_truthy(&json!({})));

    // Payload with requestMessages > MAX_MESSAGE_CONTENT_CHARS, non-string responseContent,
    // and oversized toolCalls + toolResult to exercise stages 0, 1, 2 of clamping.
    let big_msg = "m".repeat(MAX_MESSAGE_CONTENT_CHARS + 50);
    let big_arg = "a".repeat(MAX_PAYLOAD_CHARS / 2);
    let big_result = "r".repeat(MAX_PAYLOAD_CHARS / 2);

    let mut payload = Map::new();
    payload.insert(
        "requestMessages".to_string(),
        json!([
            { "role": "user", "content": big_msg },
            { "role": "assistant", "content": "short" }
        ]),
    );
    payload.insert("responseContent".to_string(), json!(12345));
    payload.insert(
        "toolCalls".to_string(),
        json!([
            { "id": "tc-1", "name": "query_logs", "arguments": { "big": big_arg } },
            { "id": "tc-2", "name": "query_logs", "arguments": { "big": big_arg } }
        ]),
    );
    payload.insert("toolResult".to_string(), json!(big_result));

    let clamped = clamp_payload(payload);
    assert_eq!(clamped["isTruncated"], json!(true));
    assert!(clamped.contains_key("toolCalls"));

    // Non-string responseContent is dropped on small payloads too
    let mut small = Map::new();
    small.insert("responseContent".to_string(), json!(12345));
    let clamped_small = clamp_payload(small);
    assert!(!clamped_small.contains_key("responseContent"));
}
