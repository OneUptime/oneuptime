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
