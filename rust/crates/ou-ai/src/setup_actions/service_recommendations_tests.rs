use uuid::Uuid;

use super::{
    monitor_name, recommendation_fingerprints, service_recommendation, telemetry_recommendations,
    ServiceMonitorDefaults,
};

#[test]
fn monitor_name_and_telemetry_recommendations_cover_empty_and_milestones() {
    let recs = telemetry_recommendations(None);
    assert!(!recs.is_empty());
    let first = recs[0];
    assert_eq!(monitor_name(first, "   "), first.name);
    assert_eq!(
        monitor_name(first, "Billing"),
        format!("Billing - {}", first.name)
    );

    let reached = vec!["logs".to_string(), "traces".to_string()];
    let filtered = telemetry_recommendations(Some(&reached));
    assert!(!filtered.is_empty());

    let defaults = ServiceMonitorDefaults {
        online_monitor_status_id: Uuid::new_v4(),
        offline_monitor_status_id: Uuid::new_v4(),
        incident_severity_id: Uuid::new_v4(),
        alert_severity_id: Uuid::new_v4(),
    };
    if let Some(rec) = service_recommendation(&first.template_id) {
        let fps = recommendation_fingerprints(rec, Uuid::new_v4(), "Checkout", &defaults);
        assert!(!fps.is_empty());
    }

    let long_service = "checkout-".repeat(15);
    let clipped = monitor_name(first, &long_service);
    assert!(
        clipped.encode_utf16().count() <= 100,
        "service monitor name exceeded varchar(100): {}",
        clipped.encode_utf16().count()
    );
    assert!(
        clipped.ends_with(&format!(" - {}", first.name)),
        "expected recommendation suffix to be preserved: {clipped}"
    );
}
