use serde_json::json;

use super::{
    sort_digest_items, DigestItem, DigestKind, DigestPriority, ExceptionDigest,
    EXCEPTION_AI_DIGEST_VERSION,
};

#[test]
fn digest_kind_priority_sorting_and_json_serialization() {
    assert_eq!(DigestKind::New.as_str(), "new");
    assert_eq!(DigestKind::Regressed.as_str(), "regressed");
    assert_eq!(DigestKind::read(Some(&json!("new"))), Some(DigestKind::New));
    assert_eq!(
        DigestKind::read(Some(&json!("regressed"))),
        Some(DigestKind::Regressed)
    );
    assert_eq!(DigestKind::read(Some(&json!("other"))), None);

    assert_eq!(DigestPriority::High.as_str(), "high");
    assert_eq!(DigestPriority::Medium.as_str(), "medium");
    assert_eq!(DigestPriority::Low.as_str(), "low");
    assert_eq!(
        DigestPriority::read(Some(&json!("high"))),
        DigestPriority::High
    );
    assert_eq!(
        DigestPriority::read(Some(&json!("low"))),
        DigestPriority::Low
    );
    assert_eq!(
        DigestPriority::read(Some(&json!("unknown"))),
        DigestPriority::Medium
    );

    let items = sort_digest_items(vec![
        DigestItem {
            telemetry_exception_id: "low-1".to_string(),
            kind: DigestKind::New,
            exception_type: "WarnError".to_string(),
            summary: "Minor warning".to_string(),
            priority: DigestPriority::Low,
        },
        DigestItem {
            telemetry_exception_id: "high-1".to_string(),
            kind: DigestKind::Regressed,
            exception_type: "NullPointerException".to_string(),
            summary: "Checkout fails".to_string(),
            priority: DigestPriority::High,
        },
        DigestItem {
            telemetry_exception_id: "med-1".to_string(),
            kind: DigestKind::New,
            exception_type: "TimeoutError".to_string(),
            summary: "Slow upstream".to_string(),
            priority: DigestPriority::Medium,
        },
    ]);
    assert_eq!(items[0].telemetry_exception_id, "high-1");
    assert_eq!(items[1].telemetry_exception_id, "med-1");
    assert_eq!(items[2].telemetry_exception_id, "low-1");

    let digest = ExceptionDigest {
        headline: "2 new exceptions and 1 regression".to_string(),
        items,
    };
    let serialized = digest.to_json();
    assert_eq!(serialized["version"], EXCEPTION_AI_DIGEST_VERSION);
    assert_eq!(serialized["headline"], "2 new exceptions and 1 regression");
    assert_eq!(serialized["items"][0]["kind"], "regressed");
    assert_eq!(serialized["items"][0]["priority"], "high");
    assert_eq!(serialized["items"][2]["priority"], "low");
}
