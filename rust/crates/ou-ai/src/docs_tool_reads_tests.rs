use super::record_dashboard_path;

#[test]
fn record_dashboard_path_maps_every_supported_record_type_and_rejects_unknown(
) -> std::io::Result<()> {
    let routes = ou_testkit::DashboardRoutes::read()?;
    let pid = "proj-1";
    let rid = "rec-9";
    let cases = [
        ("incident", "/dashboard/proj-1/incidents/rec-9"),
        ("alert", "/dashboard/proj-1/alerts/rec-9"),
        ("monitor", "/dashboard/proj-1/monitors/rec-9"),
        ("service", "/dashboard/proj-1/service/rec-9"),
        ("telemetryService", "/dashboard/proj-1/service/rec-9"),
        ("status_page", "/dashboard/proj-1/status-pages/rec-9"),
        (
            "onCallDutyPolicy",
            "/dashboard/proj-1/on-call-duty/policies/rec-9",
        ),
        ("workflow", "/dashboard/proj-1/workflows/rec-9"),
        ("runbook", "/dashboard/proj-1/runbooks/rec-9"),
        ("slo", "/dashboard/proj-1/slos/rec-9"),
        (
            "security_case",
            "/dashboard/proj-1/security-events/cases/rec-9",
        ),
        ("dataStore", "/dashboard/proj-1/data-security/stores/rec-9"),
        (
            "data_security_issue",
            "/dashboard/proj-1/data-security/issues/rec-9",
        ),
        (
            "dataTable",
            "/dashboard/proj-1/data-observability/tables/rec-9",
        ),
        (
            "codeRepository",
            "/dashboard/proj-1/code/repositories/rec-9",
        ),
        (
            "scheduledMaintenance",
            "/dashboard/proj-1/scheduled-maintenance-events/rec-9",
        ),
    ];
    for (kind, expected) in cases {
        assert_eq!(
            record_dashboard_path(pid, kind, rid).as_deref(),
            Some(expected),
            "for {kind}"
        );
        assert!(
            routes.has(expected, &[pid, rid]),
            "{expected} is no page of the Dashboard"
        );
    }
    assert_eq!(record_dashboard_path(pid, "unknown_kind", rid), None);
    Ok(())
}
