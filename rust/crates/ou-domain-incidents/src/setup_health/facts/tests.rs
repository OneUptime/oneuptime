use super::*;
use serde_json::json;

#[test]
fn a_host_monitor_watches_each_of_its_steps_hosts() {
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {"_type": "MonitorStep", "value": {"hostMonitor": {"hostIdentifier": "web-1", "resourceId": " a "}}},
                {"_type": "MonitorStep", "value": {"hostMonitor": "not an object"}},
                {"_type": "MonitorStep", "value": {"dockerMonitor": {"hostIdentifier": "x"}}}
            ]
        }
    });
    assert_eq!(
        monitor_watches(Some("Host"), Some(&steps)),
        vec![MonitorWatch {
            kind: RecordKind::Host,
            resource_id: "a".to_string(),
            identifier: "web-1".to_string(),
        }]
    );
    assert!(monitor_watches(Some("Website"), Some(&steps)).is_empty());
}

#[test]
fn a_twilio_config_fails_for_what_it_is_used_for() {
    assert_eq!(
        twilio_failing(&["account"], Some("SMS only")),
        Some(TwilioFailing::Sms)
    );
    assert_eq!(
        twilio_failing(&["account"], Some("Calls only")),
        Some(TwilioFailing::Calls)
    );
    assert_eq!(
        twilio_failing(&["account"], None),
        Some(TwilioFailing::SmsAndCalls)
    );
    assert_eq!(
        twilio_failing(&["sms", "call"], None),
        Some(TwilioFailing::SmsAndCalls)
    );
    assert_eq!(twilio_failing(&["sms"], None), Some(TwilioFailing::Sms));
    assert_eq!(twilio_failing(&["call"], None), Some(TwilioFailing::Calls));
    assert_eq!(twilio_failing(&[], None), None);
}

#[test]
fn a_senders_status_takes_its_earliest_failure_and_its_newest_words() {
    let health = json!({
        "sms": {"failingSince": "2026-12-01T00:00:00.000Z", "lastFailedAt": "2026-12-03T00:00:00.000Z", "lastFailure": " old ", "errorCode": 21211},
        "call": {"failingSince": "2026-12-02T00:00:00.000Z", "lastFailedAt": "2026-12-04T00:00:00.000Z", "lastFailure": "new", "errorCode": "  "},
        "account": {"lastSucceededAt": "2026-11-01T00:00:00.000Z"}
    });
    let status = sender_status(Some(&health), &["account", "sms", "call"]);
    assert_eq!(
        status
            .failing_since
            .map(super::super::model::iso)
            .as_deref(),
        Some("2026-12-01T00:00:00.000Z")
    );
    assert_eq!(status.last_failure.as_deref(), Some("new"));
    assert_eq!(status.error_code, None);
    assert_eq!(status.failing_parts, vec!["sms", "call"]);
}

#[test]
fn a_notice_is_read_only_when_whole() {
    let notice = json!({
        "state": "renewal-failing",
        "reason": "The CA refused.",
        "stopsWorkingAt": "2026-12-20T00:00:00Z",
        "foundAt": "2026-12-10T00:00:00Z"
    });
    assert_eq!(
        certificate_notice(Some(&notice)),
        Some(DomainCertificateNoticeFact {
            reason: CertificateEndingReason::RenewalFailing,
            why: "The CA refused.".to_string(),
            stops_working_at: "2026-12-20T00:00:00.000Z".to_string(),
        })
    );
    let mut no_found_at = notice.clone();
    if let Some(object) = no_found_at.as_object_mut() {
        object.remove("foundAt");
    }
    assert_eq!(certificate_notice(Some(&no_found_at)), None);
    let uploaded = json!({"state": "uploaded-expires-soon", "reason": "", "stopsWorkingAt": "2026-12-20T00:00:00Z", "foundAt": "2026-12-10T00:00:00Z"});
    assert_eq!(certificate_notice(Some(&uploaded)), None);
}

#[test]
fn hidden_products_are_those_a_member_chose_to_hide() {
    let chosen = json!({"hidden": ["dashboards", "nonsense"], "chosenBy": "member"});
    assert!(is_hidden(Some(&chosen), ProductKey::Dashboards));
    assert!(!is_hidden(Some(&chosen), ProductKey::Forms));
    let goals = json!({"hidden": ["dashboards"], "chosenBy": "goals"});
    assert!(!is_hidden(Some(&goals), ProductKey::Dashboards));
    assert!(!is_hidden(None, ProductKey::Dashboards));
}

#[test]
fn javascript_slices_count_utf16_units() {
    assert_eq!(js_slice("abc", 2), "ab");
    assert_eq!(js_slice("a😀b", 2), "a");
    assert_eq!(js_slice("a😀b", 3), "a😀");
}
