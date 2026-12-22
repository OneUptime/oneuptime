use super::fleet_and_versions::{parse_valkey_server_version, scrub_mutation_fail_reason};
use super::queues::{parse_requested_job_name, scrubbed_first_line, validate_support_queue};
use super::reports_and_checks::{
    accepts_gzip, build_backup_script_run_record, is_kept_backup_run_newer,
    merge_host_checks_state, remove_host_checks_source,
};
use super::*;
use axum::body::Bytes;
use chrono::Duration as ChronoDuration;

#[test]
fn backup_run_preserves_verification_and_merges_restore_checks() {
    let t1 = DateTime::parse_from_rfc3339("2026-12-10T03:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let check1 = json!({
        "succeeded": true,
        "sizeInBytes": 4096,
        "verified": "ok",
        "verifySeconds": 42,
        "verifyWeekly": true,
        "source": "docker-compose"
    });
    let (_, run1) = build_backup_script_run_record(
        &check1,
        true,
        Some(4096),
        None,
        Some("docker-compose".to_string()),
        None,
        t1,
    );
    assert_eq!(run1["verified"], "ok");
    assert_eq!(run1["verifySeconds"], 42);
    assert_eq!(run1["verifyWeekly"], true);
    assert_eq!(run1["restoreChecks"]["isScheduled"], true);
    assert_eq!(run1["restoreChecks"]["passed"]["restoreSeconds"], 42);
    assert!(run1["restoreChecks"]["notPassed"].is_null());

    // Subsequent nightly run without verification carries forward passed check.
    let t2 = t1 + ChronoDuration::days(1);
    let check2 = json!({
        "succeeded": true,
        "sizeInBytes": 8192,
        "verifyWeekly": true,
        "source": "docker-compose"
    });
    let (_, run2) = build_backup_script_run_record(
        &check2,
        true,
        Some(8192),
        None,
        Some("docker-compose".to_string()),
        Some(&run1),
        t2,
    );
    assert_eq!(run2["restoreChecks"]["isScheduled"], true);
    assert_eq!(run2["restoreChecks"]["passed"]["restoreSeconds"], 42);
    assert_eq!(run2["restoreChecks"]["firstAt"], t1.to_rfc3339());

    // A failed restore check is recorded beside the last pass.
    let t3 = t2 + ChronoDuration::days(1);
    let check3 = json!({
        "succeeded": true,
        "sizeInBytes": 8192,
        "verified": "failed",
        "verifyWeekly": true
    });
    let (_, run3) =
        build_backup_script_run_record(&check3, true, Some(8192), None, None, Some(&run2), t3);
    assert_eq!(run3["verified"], "failed");
    assert_eq!(run3["restoreChecks"]["notPassed"]["couldNotRun"], false);
    assert_eq!(run3["restoreChecks"]["passed"]["restoreSeconds"], 42);

    // Older check-in is not allowed to overwrite a newer kept run.
    assert!(is_kept_backup_run_newer(Some(&run3), t1, t3));
    assert!(!is_kept_backup_run_newer(Some(&run1), t3, t3));
}

#[test]
fn host_checks_merge_keeps_other_sources_and_prior_schedule() {
    let initial = merge_host_checks_state(
        None,
        "host",
        json!({
            "source": "host",
            "everyMinutes": 15,
            "findings": []
        }),
    );
    let with_cluster = merge_host_checks_state(
        Some(initial),
        "cluster",
        json!({
            "source": "cluster",
            "everyMinutes": 30,
            "findings": []
        }),
    );
    assert_eq!(with_cluster["host"]["everyMinutes"], 15);
    assert_eq!(with_cluster["cluster"]["everyMinutes"], 30);

    // Manual run (everyMinutes: null) preserves existing schedule.
    let manual = merge_host_checks_state(
        Some(with_cluster),
        "host",
        json!({
            "source": "host",
            "everyMinutes": null,
            "findings": [{"id": "disk-low"}]
        }),
    );
    assert_eq!(manual["host"]["everyMinutes"], 15);
    assert_eq!(manual["cluster"]["everyMinutes"], 30);

    let (after_remove, removed) = remove_host_checks_source(Some(manual), "host", "npm-run-doctor");
    assert!(removed);
    assert!(after_remove.get("host").is_none());
    assert!(after_remove.get("cluster").is_some());
}

#[test]
fn accepts_gzip_respects_rfc_quality_values() {
    let headers_with = |val: &str| {
        let mut map = HeaderMap::new();
        if let Ok(hv) = HeaderValue::from_str(val) {
            map.insert(header::ACCEPT_ENCODING, hv);
        }
        map
    };
    assert!(!accepts_gzip(&HeaderMap::new()));
    assert!(accepts_gzip(&headers_with("gzip")));
    assert!(accepts_gzip(&headers_with("deflate, gzip, br")));
    assert!(accepts_gzip(&headers_with("x-gzip;q=0.5")));
    assert!(accepts_gzip(&headers_with("*")));
    assert!(!accepts_gzip(&headers_with("br, deflate")));
    assert!(!accepts_gzip(&headers_with("gzip;q=0")));
    assert!(!accepts_gzip(&headers_with("gzip;q=0, *;q=1")));
    assert!(!accepts_gzip(&headers_with("*;q=0")));
}

#[test]
fn diagnostics_helpers_scrub_secrets_validate_queues_and_parse_versions() {
    // Secret scrubbing & length caps on mutation reasons and queue failure first lines.
    let raw_mutation = format!(
        "Code: 497. Authorization: Bearer sk-secret-123 password=hunter2 {}",
        "x".repeat(600)
    );
    let scrubbed_mut = scrub_mutation_fail_reason(Some(&raw_mutation));
    let scrubbed_mut = scrubbed_mut.as_deref().unwrap_or("");
    assert!(!scrubbed_mut.contains("sk-secret-123"));
    assert!(!scrubbed_mut.contains("hunter2"));
    assert!(scrubbed_mut.chars().count() <= 500);

    let multiline_err =
        "Failed with Authorization: Bearer top-secret-token and password=mysecret\n  at stack:1";
    let first = scrubbed_first_line(Some(multiline_err));
    let first = first.as_deref().unwrap_or("");
    assert!(!first.contains("top-secret-token"));
    assert!(!first.contains("mysecret"));
    assert!(!first.contains('\n'));
    assert!(!first.contains("at stack:1"));
    assert!(first.chars().count() <= 300);

    // Queue validation and `{ job }` filter parsing.
    assert_eq!(validate_support_queue("Worker").ok(), Some("Worker"));
    assert_eq!(
        validate_support_queue("AuditLogWrite").ok(),
        Some("AuditLogWrite")
    );
    assert!(validate_support_queue("arbitrary-unknown-queue").is_err());

    assert_eq!(parse_requested_job_name(&Bytes::new()).ok(), Some(None));
    assert_eq!(
        parse_requested_job_name(&Bytes::from_static(br#"{"job":"Webhook:Send"}"#)).ok(),
        Some(Some("Webhook:Send".to_string()))
    );
    assert!(parse_requested_job_name(&Bytes::from_static(br#"{"job":"   "}"#)).is_err());
    assert!(parse_requested_job_name(&Bytes::from_static(br#"{"job":123}"#)).is_err());
    let too_long = format!(r#"{{"job":"{}"}}"#, "a".repeat(121));
    assert!(parse_requested_job_name(&Bytes::from(too_long)).is_err());

    // Valkey INFO server version parsing (valkey_version preferred, redis_version fallback).
    assert_eq!(
        parse_valkey_server_version("# Server\r\nvalkey_version:8.0.2\r\nredis_version:7.2.4\r\n")
            .as_deref(),
        Some("8.0.2")
    );
    assert_eq!(
        parse_valkey_server_version("# Server\r\nredis_version:7.2.4\r\n").as_deref(),
        Some("7.2.4")
    );
}
