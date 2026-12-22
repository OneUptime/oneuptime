use super::*;

#[test]
fn sensitive_report_enums_and_infrastructure_severities_cover_every_variant() {
    for kind in [
        SensitiveDataLeakKind::Telemetry,
        SensitiveDataLeakKind::Infrastructure,
        SensitiveDataLeakKind::Migration,
    ] {
        assert!(!kind.as_str().is_empty());
    }
    for sink in [
        SensitiveDataSink::Log,
        SensitiveDataSink::Span,
        SensitiveDataSink::Metric,
        SensitiveDataSink::AiPrompt,
        SensitiveDataSink::Exception,
        SensitiveDataSink::Session,
    ] {
        assert!(!sink.as_str().is_empty());
    }
    for col in [
        SensitiveDataColumn::PersonalData,
        SensitiveDataColumn::PlaintextPassword,
        SensitiveDataColumn::CardNumber,
        SensitiveDataColumn::CardSecurityCode,
    ] {
        assert!(!col.as_str().is_empty());
    }

    for check_id in INFRASTRUCTURE_LEAK_CHECK_IDS {
        assert!(infrastructure_severity(check_id, "Restricted").is_some());
        assert!(infrastructure_severity(check_id, "Confidential").is_some());
        let _ = infrastructure_severity(check_id, "Internal");
        let _ = infrastructure_severity(check_id, "Public");
    }
    assert_eq!(
        infrastructure_severity("public-read", "Restricted"),
        Some("Critical")
    );
    assert_eq!(
        infrastructure_severity("public-read", "Public"),
        Some("Low")
    );
    assert_eq!(infrastructure_severity("no-backups", "Public"), None);
    assert_eq!(infrastructure_severity("public-read", "Unknown"), None);
    assert_eq!(infrastructure_severity("unknown-check", "Restricted"), None);
}
