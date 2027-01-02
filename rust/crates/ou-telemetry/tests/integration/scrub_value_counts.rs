//! How many values each scrub rule changed (`ScrubRuleValueCountV1`), added up as Node's
//! `ScrubRuleValueCounter` did: a batch has one row for each rule, service and version, never one
//! for each record.

use super::key_resources::{post, rows, text};
use super::otlp_http_grpc::TestHarness;
use super::pipelines::{make_log, make_span};
use chrono::Utc;
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::named_logs::NamedLogFiler;
use ou_telemetry::pipelines::{
    compile_scrub_rules, LogScrubRuleService, ScrubActionType, ScrubFieldsTarget, ScrubPatternType,
    ScrubRule, ScrubSidecars, TraceScrubRuleService,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const COUNTS: &str = "ScrubRuleValueCountV1";

/// A rule that hides what `pattern` matches.
fn rule(id: &str, pattern: &str) -> ScrubRule {
    ScrubRule {
        id: id.to_string(),
        name: id.to_string(),
        pattern_type: ScrubPatternType::Custom,
        custom_regex: Some(pattern.to_string()),
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: Vec::new(),
        sort_order: 1,
    }
}

/// The counts among `rows`, by the rule, the service and the version they are of.
fn counted(rows: &[(String, Value)]) -> TestResult<BTreeMap<[String; 3], u64>> {
    let mut counts = BTreeMap::new();
    for (_, row) in rows.iter().filter(|(table, _)| table == COUNTS) {
        let text = |column: &str| row[column].as_str().unwrap_or_default().to_string();
        let of = ["scrubRuleId", "serviceId", "serviceVersion"].map(text);
        let count = row["valueCount"].as_u64().ok_or("a count is a number")?;
        let earlier = counts.insert(of.clone(), count);
        assert_eq!(earlier, None, "{of:?} has two rows");
    }
    Ok(counts)
}

#[tokio::test]
async fn a_request_has_one_count_for_each_rule_service_and_version() -> TestResult {
    keep_fixed_times();
    let long = "1".repeat(100_000);
    // Each of a batch's records, of which one rule hides two values and another one.
    let batches = [
        ("shop", "1.0", 30),
        ("shop", "1.1", 20),
        ("cart", "1.0", 10),
        ("shop", "1.0", 5),
        // Longer than any version is: it is counted under none.
        ("cart", long.as_str(), 8),
    ];
    let resource = |service: &str, version: &str| json!({ "attributes": [text("service.name", service), text("service.version", version)] });
    let expected = |rules: [&str; 2]| {
        let of =
            |rule: &str, service: &str, version: &str| [rule, service, version].map(str::to_string);
        let [twice, once] = rules;
        let mut expected = BTreeMap::new();
        for (service, version, records) in [
            ("service-shop", "1.0", 35),
            ("service-shop", "1.1", 20),
            ("service-cart", "1.0", 10),
            ("service-cart", "", 8),
        ] {
            expected.insert(of(twice, service, version), 2 * records);
            expected.insert(of(once, service, version), records);
        }
        expected
    };

    let h = TestHarness::new()?;
    let of_logs = vec![
        rule("log-pins", "pin-[0-9]+"),
        rule("log-tans", "tan-[0-9]+"),
    ];
    h.scrub_store.set_log_rules("proj-1", of_logs);
    let log = json!({
        "timeUnixNano": "1700000000000000000", "body": { "stringValue": "pin-1 or pin-2, and tan-3" }
    });
    let logs = batches.map(|(service, version, records)| {
        json!({
            "resource": resource(service, version),
            "scopeLogs": [{ "logRecords": vec![log.clone(); records] }],
        })
    });
    let body = serde_json::to_vec(&json!({ "resourceLogs": logs }))?;
    post(&h, "srv-token", "/otlp/v1/logs", "application/json", body).await?;
    assert_eq!(
        counted(&rows(&h, "proj-1").await?)?,
        expected(["log-pins", "log-tans"])
    );

    let h = TestHarness::new()?;
    let of_spans = vec![
        rule("span-pins", "pin-[0-9]+"),
        rule("span-tans", "tan-[0-9]+"),
    ];
    h.scrub_store.set_trace_rules("proj-1", of_spans);
    let span = json!({
        "traceId": "aa".repeat(16), "spanId": "11".repeat(8), "name": "pin-1 or pin-2, and tan-3",
        "startTimeUnixNano": "1700000000000000000", "endTimeUnixNano": "1700000001000000000"
    });
    let spans = batches.map(|(service, version, records)| {
        json!({
            "resource": resource(service, version),
            "scopeSpans": [{ "spans": vec![span.clone(); records] }],
        })
    });
    let body = serde_json::to_vec(&json!({ "resourceSpans": spans }))?;
    post(&h, "srv-token", "/otlp/v1/traces", "application/json", body).await?;
    assert_eq!(
        counted(&rows(&h, "proj-1").await?)?,
        expected(["span-pins", "span-tans"])
    );
    Ok(())
}

/// What a probe hears of syslog and of SNMP traps is read a line at a time.
#[tokio::test]
async fn logs_that_are_read_one_by_one_have_one_count_too() -> TestResult {
    let h = TestHarness::new()?;
    h.scrub_store
        .set_log_rules("proj-1", vec![rule("pins", "pin-[0-9]+")]);
    let filer = NamedLogFiler::of(&h.service);
    let now = Utc::now();
    let service = filer.service("proj-1", "edge", now).await?;
    let processing = filer.processing("proj-1").await?;
    let mut sidecars = ScrubSidecars::default();
    for _ in 0..3 {
        let line = make_log("pin-1 or pin-2", "INFO", 9, &[]);
        let kept = processing.file(line, &service, "edge", now, &mut sidecars);
        assert!(kept.is_some());
    }
    let counts = sidecars.value_counts.iter();
    let counts: Vec<u64> = counts.map(|count| count.value_count).collect();
    assert_eq!(counts, [6]);
    Ok(())
}

/// The versions that are counted of a log and of a span with these `attributes`.
fn versions(attributes: &[(&str, &str)], rules: Vec<ScrubRule>) -> [String; 2] {
    let rules = compile_scrub_rules(rules);
    let now = Utc::now();
    let of = |scrubbed: ScrubSidecars| {
        let versions = scrubbed.value_counts.into_iter();
        versions
            .map(|count| count.service_version)
            .collect::<String>()
    };
    let (mut of_log, mut of_span) = (ScrubSidecars::default(), ScrubSidecars::default());
    let mut log = make_log("pin-1", "INFO", 9, attributes);
    LogScrubRuleService::scrub_log(&mut log, &rules, "secret", now, &mut of_log);
    let mut span = make_span("pin-1", "SPAN_KIND_SERVER", attributes);
    TraceScrubRuleService::scrub_span(&mut span, &rules, "secret", now, &mut of_span);
    [of(of_log), of(of_span)]
}

#[test]
fn a_version_is_read_as_node_read_it() {
    let longest = "1".repeat(128);
    let longer = "1".repeat(129);
    for (attributes, version) in [
        (&[("resource.service.version", " 1.0 ")][..], "1.0"),
        (&[("service.version", "2.0")], "2.0"),
        (
            &[
                ("resource.service.version", " "),
                ("service.version", "2.0"),
            ],
            "2.0",
        ),
        (
            &[
                ("resource.service.version", "1.0"),
                ("service.version", "2.0"),
            ],
            "1.0",
        ),
        (&[("resource.service.version", &longest)], &longest),
        (&[("resource.service.version", &longer)], ""),
        (&[], ""),
    ] {
        let read = versions(attributes, vec![rule("pins", "pin-[0-9]+")]);
        assert_eq!(read, [version, version], "{attributes:?}");
    }
}

/// What a rule hides in the version is nowhere to be read.
#[test]
fn a_version_is_counted_as_the_rules_leave_it() {
    let attributes = [("resource.service.version", "pin-1234")];
    for version in versions(&attributes, vec![rule("pins", "pin-[0-9]+")]) {
        assert!(!version.contains("1234"), "{version}");
    }
}
