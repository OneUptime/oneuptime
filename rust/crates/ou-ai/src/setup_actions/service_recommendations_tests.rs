use serde_json::json;
use uuid::Uuid;

use super::{
    group_by_attributes, is_truthy, js_string, js_string_or_empty, monitor_name,
    normalized_strings, recommendation_fingerprints, service_recommendation, stable_record_key,
    step_fingerprint, telemetry_recommendations, ServiceMonitorDefaults,
};

#[test]
fn helpers_cover_js_string_truthiness_normalization_and_group_by() {
    assert_eq!(js_string(&json!(null)), "null");
    assert_eq!(js_string(&json!(true)), "true");
    assert_eq!(js_string(&json!(42.5)), "42.5");
    assert_eq!(js_string(&json!("hi")), "hi");
    assert_eq!(js_string(&json!([null, 1, "a", true])), ",1,a,true");
    assert_eq!(js_string(&json!({"k": 1})), "[object Object]");

    assert_eq!(js_string_or_empty(None), "");
    assert_eq!(js_string_or_empty(Some(&json!(null))), "");
    assert_eq!(js_string_or_empty(Some(&json!(7))), "7");

    assert_eq!(stable_record_key(None), "");
    assert_eq!(stable_record_key(Some(&json!("not-obj"))), "");
    assert_eq!(
        stable_record_key(Some(&json!({"b": 2, "a": "x"}))),
        "a=x,b=2"
    );

    assert_eq!(
        normalized_strings(Some(&json!("  prod  "))),
        vec!["prod".to_string()]
    );
    assert_eq!(
        normalized_strings(Some(&json!(["  prod ", "", "prod", 123, "staging"]))),
        vec!["prod".to_string(), "staging".to_string()]
    );
    assert!(normalized_strings(Some(&json!(42))).is_empty());

    let too_long = "x".repeat(201);
    assert!(group_by_attributes(None).is_empty());
    assert_eq!(
        group_by_attributes(Some(&json!([
            123,
            "",
            "  ",
            "__proto__",
            too_long,
            "service.name",
            "service.name",
            " http.route "
        ]))),
        vec!["service.name".to_string(), "http.route".to_string()]
    );

    assert!(!is_truthy(None));
    assert!(!is_truthy(Some(&json!(null))));
    assert!(!is_truthy(Some(&json!(false))));
    assert!(is_truthy(Some(&json!(true))));
    assert!(!is_truthy(Some(&json!(0))));
    assert!(is_truthy(Some(&json!(3))));
    assert!(!is_truthy(Some(&json!(""))));
    assert!(is_truthy(Some(&json!("ok"))));
    assert!(is_truthy(Some(&json!([]))));
    assert!(is_truthy(Some(&json!({}))));
}

#[test]
fn step_fingerprint_covers_non_service_and_all_four_service_monitor_kinds() {
    // Non-service config kind returns None.
    assert!(step_fingerprint(&json!({
        "kubernetesMonitor": { "clusterIdentifier": "prod" }
    }))
    .is_none());

    // Metric monitor with fleetGroupBy (empty resource_identifier), flags, attributes, formulas, criteria.
    let metric_fp = step_fingerprint(&json!({
        "_type": "MonitorStep",
        "value": {
            "metricMonitor": {
                "rollingTime": 5,
                "aggregatesWholeWindow": true,
                "judgeLatestReading": true,
                "telemetryServiceIds": [123],
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricQueryData": {
                            "filterData": {
                                "metricName": "http.server.duration",
                                "attributes": { "b": "2", "a": "1" }
                            },
                            "groupByAttributeKeys": ["host.name", "host.name", " ", "region"]
                        },
                        "metricAliasData": { "metricVariable": "a" }
                    }],
                    "formulaConfigs": [{
                        "metricFormulaData": { "metricFormula": "a * 100" }
                    }]
                }
            },
            "monitorCriteria": {
                "value": {
                    "monitorCriteriaInstanceArray": [{
                        "value": {
                            "filters": [{
                                "checkOn": "Metric Value",
                                "filterType": "Greater Than",
                                "value": 500,
                                "metricMonitorOptions": { "metricAlias": "a" }
                            }]
                        }
                    }]
                }
            }
        }
    }));
    let metric_fp = metric_fp.unwrap_or_default();
    assert!(metric_fp.contains("aggregatesWholeWindow=true"));
    assert!(metric_fp.contains("judgeLatestReading=true"));
    assert!(metric_fp.contains("fleetGroupBy=host.name,region"));

    // Trace monitor with identifier field, attributes, spanStatuses, spanName, entityKeys, groupByAttributes.
    let trace_fp = step_fingerprint(&json!({
        "traceMonitor": {
            "clusterIdentifier": "c1",
            "attributes": { "http.method": "GET" },
            "spanStatuses": ["Error", "Ok"],
            "spanName": "GET /items",
            "entityKeys": ["svc-1"],
            "lastXSecondsOfSpans": 300,
            "groupByAttributes": ["http.route", "service.name"]
        }
    }));
    let trace_fp = trace_fp.unwrap_or_default();
    assert!(trace_fp.contains("traceMonitor"));
    assert!(trace_fp.contains("groupByAttributes=http.route,service.name"));

    // Exception monitor with environments, excludedExceptionTypes, unhandledOnly="true".
    let exc_fp = step_fingerprint(&json!({
        "exceptionMonitor": {
            "telemetryServiceIds": ["svc-a", { "value": "svc-b" }],
            "exceptionTypes": ["TypeError"],
            "environments": ["prod", "staging"],
            "message": "boom",
            "entityKeys": ["ek-1"],
            "includeResolved": true,
            "includeArchived": false,
            "lastXSecondsOfExceptions": 600,
            "excludedExceptionTypes": ["AbortError", "CancelError"],
            "unhandledOnly": "true"
        }
    }));
    let exc_fp = exc_fp.unwrap_or_default();
    assert!(exc_fp.contains("excludedExceptionTypes=AbortError,CancelError"));
    assert!(exc_fp.contains("unhandledOnly=true"));

    // Exception monitor with unhandledOnly=true bool
    let exc_bool = step_fingerprint(&json!({
        "exceptionMonitor": { "unhandledOnly": true }
    }))
    .unwrap_or_default();
    assert!(exc_bool.contains("unhandledOnly=true"));

    // Log monitor with attributes, severityTexts, body, entityKeys, groupByAttributes, resolvedByAttributes.
    let log_fp = step_fingerprint(&json!({
        "logMonitor": {
            "attributes": { "env": "prod" },
            "severityTexts": ["ERROR", "FATAL"],
            "body": "timeout",
            "entityKeys": ["ek-2"],
            "lastXSecondsOfLogs": 120,
            "groupByAttributes": ["service.name"],
            "resolvedByAttributes": { "k": "v" }
        }
    }));
    let log_fp = log_fp.unwrap_or_default();
    assert!(log_fp.contains("logMonitor"));
    assert!(log_fp.contains("resolvedByAttributes=k=v"));
}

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
}
