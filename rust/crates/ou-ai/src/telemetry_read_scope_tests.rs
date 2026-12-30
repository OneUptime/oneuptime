use super::*;

#[test]
fn telemetry_scope_to_service_filter_covers_requested_excluded_blocked_and_empty_intersections() {
    // 1. Project-wide scope with no requested/excluded -> both None
    let pw = TelemetryScope::project_wide();
    let f = pw.to_service_filter(None, None);
    assert_eq!(f.service_ids, None);
    assert_eq!(f.excluded_service_ids, None);

    // 2. Project-wide with requested + excluded (normalized lowercase, blank ignored)
    let req = vec!["SVC-A".to_string(), "svc-b".to_string(), "  ".to_string()];
    let excl = vec!["SVC-B".to_string(), "".to_string()];
    let f2 = pw.to_service_filter(Some(&req), Some(&excl));
    assert_eq!(f2.service_ids, Some(vec!["svc-a".to_string()]));
    assert_eq!(f2.excluded_service_ids, Some(vec!["svc-b".to_string()]));

    // 3. Readable + blocked with requested intersecting -> keeps only readable & unblocked
    let scoped = TelemetryScope {
        readable_ids: Some(vec![
            "SVC-1".to_string(),
            "svc-2".to_string(),
            "svc-3".to_string(),
        ]),
        blocked_ids: vec!["SVC-2".to_string()],
    };
    let f3 = scoped.to_service_filter(
        Some(&[
            "svc-1".to_string(),
            "svc-2".to_string(),
            "svc-9".to_string(),
        ]),
        Some(&["svc-3".to_string()]),
    );
    assert_eq!(f3.service_ids, Some(vec!["svc-1".to_string()]));
    assert_eq!(
        f3.excluded_service_ids,
        Some(vec!["svc-2".to_string(), "svc-3".to_string()])
    );

    // 4. Readable + blocked with NO requested -> all readable minus blocked
    let f4 = scoped.to_service_filter(None, None);
    assert_eq!(
        f4.service_ids,
        Some(vec!["svc-1".to_string(), "svc-3".to_string()])
    );

    // 5. Empty intersection -> sentinel NO_RESOURCE_ID (never empty list!)
    let f5 = scoped.to_service_filter(Some(&["svc-2".to_string()]), None);
    assert_eq!(f5.service_ids, Some(vec![NO_RESOURCE_ID.to_string()]));

    let f6 = TelemetryScope::nothing().to_service_filter(None, None);
    assert_eq!(f6.service_ids, Some(vec![NO_RESOURCE_ID.to_string()]));
}
