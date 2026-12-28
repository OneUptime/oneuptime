//! Node's `TelemetryScrubCoverage.test.ts` (the coverage half), `ScrubCoverageFoundByContext.test.ts`
//! and the proof reader of `ScrubRuleProof.ts`, at `9d77202ce4e`.

use serde_json::{json, Value};

use super::*;
use crate::data_security::kinds::kind;

const CHECKOUT: &str = "0192f1a0-0000-7000-8000-0000000d5401";
const PAYMENTS: &str = "0192f1a0-0000-7000-8000-0000000d5402";

fn rule(signal: ScrubRuleSignal, pattern_type: &str, fields_to_scrub: &str) -> CoveringScrubRule {
    CoveringScrubRule {
        id: "rule".to_string(),
        name: "Rule".to_string(),
        signal,
        pattern_type: pattern_type.to_string(),
        custom_regex: None,
        fields_to_scrub: fields_to_scrub.to_string(),
        attribute_key: None,
        service_id: None,
        filters: Vec::new(),
        attribute_keys: Vec::new(),
        proven_places: Vec::new(),
    }
}

fn finding<'a>(
    kind: &'a str,
    location: &'a str,
    data_type_id: &'a str,
) -> TelemetryFindingReference<'a> {
    TelemetryFindingReference {
        kind,
        data_type_id,
        location,
        service_id: None,
        is_found_by_context: None,
        is_found_by_model: None,
    }
}

fn covered(rule: &CoveringScrubRule, kind: &str, location: &str, data_type_id: &str) -> bool {
    is_finding_scrubbed(
        &ScrubCoverage {
            rules: vec![rule.clone()],
        },
        &finding(kind, location, data_type_id),
    )
}

/// A metric attribute finding of checkout's metrics.
fn metric_finding<'a>(location: &'a str, data_type_id: &'a str) -> TelemetryFindingReference<'a> {
    TelemetryFindingReference {
        kind: kind::TELEMETRY_METRICS,
        data_type_id,
        location,
        service_id: Some(CHECKOUT),
        is_found_by_context: None,
        is_found_by_model: None,
    }
}

fn metric_rule(
    rule_type: &str,
    key: Option<&str>,
    service: Option<&str>,
    filters: Value,
) -> MetricRuleRow {
    MetricRuleRow {
        id: "metric-rule".to_string(),
        name: Some("Metric rule".to_string()),
        rule_type: Some(rule_type.to_string()),
        add_attribute_key: key.map(str::to_string),
        service_id: service.map(str::to_string),
        filters: Some(filters),
    }
}

fn covered_by_metric_rule(saved: &MetricRuleRow, finding: &TelemetryFindingReference<'_>) -> bool {
    to_covering_metric_rule(saved).is_some_and(|covering| {
        is_finding_scrubbed(
            &ScrubCoverage {
                rules: vec![covering],
            },
            finding,
        )
    })
}

/// Scrub It's filter for an email address: the Email Address pattern type.
fn redact_emails() -> Value {
    json!({
        "checkOn": "Attribute",
        "attributeKey": "user.email",
        "conditionType": "Matches Pattern Type",
        "value": "email",
    })
}

#[test]
fn a_metric_rule_that_redacts_or_removes_the_attribute_for_the_service_or_every_service_covers_it()
{
    for rule_type in ["RedactAttribute", "RemoveAttribute"] {
        for service in [Some(CHECKOUT), None] {
            assert!(covered_by_metric_rule(
                &metric_rule(rule_type, Some("user.email"), service, json!([])),
                &metric_finding("attributes.user.email", "email-address"),
            ));
        }
    }
    // Its resource's attribute, by the name it was sent with or by its key as the row holds it,
    // which names no attribute of the row's own.
    let address = |key: &str| metric_rule("RedactAttribute", Some(key), None, json!([]));
    let of_resource = metric_finding("attributes.resource.client.ip", "ip-address");
    for key in ["client.ip", "resource.client.ip"] {
        assert!(covered_by_metric_rule(&address(key), &of_resource), "{key}");
    }
    assert!(!covered_by_metric_rule(
        &address("resource.client.ip"),
        &metric_finding("attributes.client.ip", "ip-address"),
    ));
    // A service's id is compared in lower case.
    assert!(covered_by_metric_rule(
        &metric_rule(
            "RedactAttribute",
            Some("user.email"),
            Some(&CHECKOUT.to_uppercase()),
            json!([])
        ),
        &metric_finding("attributes.user.email", "email-address"),
    ));
}

#[test]
fn a_metric_rule_of_another_service_another_key_or_another_kind_covers_nothing() {
    let email = metric_finding("attributes.user.email", "email-address");
    assert!(!covered_by_metric_rule(
        &metric_rule(
            "RedactAttribute",
            Some("user.email"),
            Some(PAYMENTS),
            json!([])
        ),
        &email,
    ));
    assert!(!covered_by_metric_rule(
        &metric_rule("RedactAttribute", Some("user.id"), None, json!([])),
        &email,
    ));
    // A Drop rule is read, but with a person's own filter covers no attribute.
    assert!(!covered_by_metric_rule(
        &metric_rule(
            "Drop",
            Some("user.email"),
            None,
            json!([{"checkOn": "Metric Name", "conditionType": "Starts With", "value": "debug."}]),
        ),
        &email,
    ));
    for rule_type in ["Filter", "RenameAttribute", "AddAttribute", "Sample"] {
        assert!(to_covering_metric_rule(&metric_rule(
            rule_type,
            Some("user.email"),
            None,
            json!([])
        ))
        .is_none());
    }
    // Nor a log rule a metric finding, nor a metric rule a log finding.
    assert!(!is_finding_scrubbed(
        &ScrubCoverage {
            rules: vec![rule(ScrubRuleSignal::Log, "email", "both")],
        },
        &email,
    ));
    let metric = to_covering_metric_rule(&metric_rule(
        "RedactAttribute",
        Some("user.email"),
        None,
        json!([]),
    ));
    assert!(!is_finding_scrubbed(
        &ScrubCoverage {
            rules: metric.into_iter().collect(),
        },
        &finding(
            kind::TELEMETRY_LOGS,
            "attributes.user.email",
            "email-address"
        ),
    ));
}

#[test]
fn a_metric_rule_with_filters_covers_only_when_they_are_exactly_the_one_scrub_it_makes_for_the_type(
) {
    let saved = metric_rule(
        "RedactAttribute",
        Some("user.email"),
        None,
        json!([redact_emails()]),
    );
    assert!(covered_by_metric_rule(
        &saved,
        &metric_finding("attributes.user.email", "email-address")
    ));
    // Scrub It's filter for one type is not another type's.
    assert!(!covered_by_metric_rule(
        &saved,
        &metric_finding("attributes.user.email", "phone-number")
    ));
    // Its key is compared trimmed, as Node's filterText compares it.
    let mut spaced = redact_emails();
    spaced["attributeKey"] = json!(" user.email ");
    assert!(covered_by_metric_rule(
        &metric_rule("RedactAttribute", Some("user.email"), None, json!([spaced])),
        &metric_finding("attributes.user.email", "email-address"),
    ));
    // A filter a person wrote never counts: it may let the data through. Nor does a pattern
    // frozen into the rule, Scrub It's own before its pattern type.
    let with = |change: &dyn Fn(&mut Value)| {
        let mut filter = redact_emails();
        change(&mut filter);
        filter
    };
    for filters in [
        json!([{"checkOn": "Metric Name", "conditionType": "Equal To", "value": "user.logins"}]),
        json!([with(&|filter| {
            filter["conditionType"] = json!("Matches Regex");
            filter["value"] = json!("[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\\.[A-Za-z]{2,}");
        })]),
        json!([with(&|filter| filter["value"] = json!("phoneNumber"))]),
        json!([with(&|filter| filter["value"] = json!("ipAddress"))]),
        json!([with(&|filter| filter["attributeKey"] = json!("user.id"))]),
        json!([with(&|filter| {
            filter["conditionType"] = json!("Matches Regex");
            filter["value"] = json!("@acmecorp\\.io$");
        })]),
        json!([
            redact_emails(),
            {"checkOn": "Attribute", "attributeKey": "region", "conditionType": "Equal To", "value": "eu"},
        ]),
    ] {
        assert!(
            !covered_by_metric_rule(
                &metric_rule("RedactAttribute", Some("user.email"), None, filters.clone()),
                &metric_finding("attributes.user.email", "email-address"),
            ),
            "{filters}"
        );
    }
}

#[test]
fn scrub_its_metric_filter_is_the_built_in_pattern_type_of_the_types_that_have_one() {
    assert_eq!(
        metric_scrub_filters_of_type("ip-address", "peer"),
        vec![MetricFilter {
            check_on: "Attribute".to_string(),
            attribute_key: "peer".to_string(),
            condition_type: "Matches Pattern Type".to_string(),
            value: "ipAddress".to_string(),
        }]
    );
    for (data_type, pattern_type) in [
        ("email-address", "email"),
        ("credit-card-number", "creditCard"),
        ("phone-number", "phoneNumber"),
        ("us-ssn", "ssn"),
        ("postal-code", "postalCode"),
        ("geolocation", "coordinates"),
    ] {
        assert_eq!(
            metric_scrub_filters_of_type(data_type, "k")[0].value,
            pattern_type
        );
    }
    // Every other type the scanner finds by value keeps its own pattern.
    assert_eq!(
        metric_scrub_filters_of_type("iban", "payout.iban"),
        vec![MetricFilter {
            check_on: "Attribute".to_string(),
            attribute_key: "payout.iban".to_string(),
            condition_type: "Matches Regex".to_string(),
            value: build_scrub_pattern_for_data_type("iban").unwrap_or_default(),
        }]
    );
    // Found by the field's name, or one of the project's own: every value under the key.
    assert!(metric_scrub_filters_of_type("person-name", "customer.name").is_empty());
    assert!(metric_scrub_filters_of_type(
        "custom:0192f1a0-0000-7000-8000-0000000d5300",
        "account.code"
    )
    .is_empty());
}

#[test]
fn a_drop_rule_with_no_filter_stores_none_of_the_services_metrics() {
    let drop = metric_rule("Drop", None, Some(CHECKOUT), json!([]));
    for location in ["name", "attributes.user.email"] {
        assert!(covered_by_metric_rule(
            &drop,
            &metric_finding(location, "email-address")
        ));
    }
    // Another service's metrics, or a filter of the metric's name a person wrote.
    let mut payments = metric_finding("name", "email-address");
    payments.service_id = Some(PAYMENTS);
    assert!(!covered_by_metric_rule(&drop, &payments));
    assert!(!covered_by_metric_rule(
        &metric_rule(
            "Drop",
            None,
            Some(CHECKOUT),
            json!([{"checkOn": "Metric Name", "conditionType": "Matches Regex", "value": ".+@.+"}]),
        ),
        &metric_finding("name", "email-address"),
    ));
    // A Drop rule drops metrics alone.
    assert!(!covered_by_metric_rule(
        &metric_rule("Drop", None, None, json!([])),
        &finding(kind::TELEMETRY_LOGS, "body", "email-address"),
    ));
}

const PATTERN_TYPES: [(&str, &str); 7] = [
    ("email", "email-address"),
    ("creditCard", "credit-card-number"),
    ("ssn", "us-ssn"),
    ("phoneNumber", "phone-number"),
    ("ipAddress", "ip-address"),
    ("postalCode", "postal-code"),
    ("coordinates", "geolocation"),
];

#[test]
fn every_built_in_pattern_type_finds_its_own_data_type() {
    for (pattern_type, data_type) in PATTERN_TYPES {
        assert_eq!(data_type_of_pattern_type(pattern_type), Some(data_type));
        assert!(SCRUB_PATTERN_TYPES.contains(&pattern_type));
    }
    assert_eq!(data_type_of_pattern_type("Email"), None);
}

#[test]
fn a_built_in_pattern_type_covers_its_type_and_no_other_on_the_records_it_scrubs() {
    for (pattern_type, data_type) in PATTERN_TYPES {
        let log_rule = rule(ScrubRuleSignal::Log, pattern_type, "both");
        let trace_rule = rule(ScrubRuleSignal::Trace, pattern_type, "all");
        let other_type = if data_type == "email-address" {
            "phone-number"
        } else {
            "email-address"
        };
        // A log rule: logs and a RUM application's logs, never spans.
        assert!(covered(&log_rule, kind::TELEMETRY_LOGS, "body", data_type));
        assert!(covered(
            &log_rule,
            kind::TELEMETRY_LOGS,
            "attributes.x",
            data_type
        ));
        assert!(covered(
            &log_rule,
            kind::TELEMETRY_SESSION_REPLAYS,
            "logs.attributes.x",
            data_type
        ));
        assert!(!covered(
            &log_rule,
            kind::TELEMETRY_LOGS,
            "body",
            other_type
        ));
        for (store_kind, location) in [
            (kind::TELEMETRY_TRACES, "attributes.x"),
            (kind::TELEMETRY_EXCEPTIONS, "message"),
            (kind::TELEMETRY_AI_CONVERSATIONS, "gen_ai.input.messages"),
            (kind::TELEMETRY_SESSION_REPLAYS, "spans.attributes.x"),
        ] {
            assert!(
                !covered(&log_rule, store_kind, location, data_type),
                "{pattern_type} {location}"
            );
            assert!(
                covered(&trace_rule, store_kind, location, data_type),
                "{pattern_type} {location}"
            );
            assert!(
                !covered(&trace_rule, store_kind, location, other_type),
                "{pattern_type} {location}"
            );
        }
        assert!(!covered(
            &trace_rule,
            kind::TELEMETRY_LOGS,
            "body",
            data_type
        ));
        assert!(!covered(
            &trace_rule,
            kind::TELEMETRY_SESSION_REPLAYS,
            "logs.attributes.x",
            data_type
        ));
    }
}

#[test]
fn a_rules_fields_to_scrub() {
    let log_cases = [
        ("both", kind::TELEMETRY_LOGS, "body", true),
        ("both", kind::TELEMETRY_LOGS, "attributes.user.email", true),
        ("body", kind::TELEMETRY_LOGS, "body", true),
        ("body", kind::TELEMETRY_LOGS, "attributes.user.email", false),
        ("attributes", kind::TELEMETRY_LOGS, "body", false),
        (
            "attributes",
            kind::TELEMETRY_LOGS,
            "attributes.user.email",
            true,
        ),
        (
            "attributes",
            kind::TELEMETRY_SESSION_REPLAYS,
            "logs.attributes.email",
            true,
        ),
        (
            "body",
            kind::TELEMETRY_SESSION_REPLAYS,
            "logs.attributes.email",
            false,
        ),
        // A value ingest does not know scrubs no field.
        ("everything", kind::TELEMETRY_LOGS, "body", false),
    ];
    for (fields, store_kind, location, expected) in log_cases {
        assert_eq!(
            covered(
                &rule(ScrubRuleSignal::Log, "email", fields),
                store_kind,
                location,
                "email-address"
            ),
            expected,
            "log {fields} {store_kind} {location}"
        );
    }
    let trace_cases = [
        ("all", kind::TELEMETRY_TRACES, "attributes.user.email", true),
        ("all", kind::TELEMETRY_TRACES, "events.login.email", true),
        ("all", kind::TELEMETRY_TRACES, "name", true),
        (
            "attributes",
            kind::TELEMETRY_TRACES,
            "attributes.user.email",
            true,
        ),
        (
            "attributes",
            kind::TELEMETRY_TRACES,
            "events.login.email",
            false,
        ),
        ("attributes", kind::TELEMETRY_TRACES, "name", false),
        (
            "events",
            kind::TELEMETRY_TRACES,
            "attributes.user.email",
            false,
        ),
        ("events", kind::TELEMETRY_TRACES, "events.login.email", true),
        ("name", kind::TELEMETRY_TRACES, "name", true),
        (
            "name",
            kind::TELEMETRY_TRACES,
            "attributes.user.email",
            false,
        ),
        // An exception is its span's exception event.
        ("all", kind::TELEMETRY_EXCEPTIONS, "message", true),
        ("events", kind::TELEMETRY_EXCEPTIONS, "message", true),
        ("events", kind::TELEMETRY_EXCEPTIONS, "stackTrace", true),
        (
            "events",
            kind::TELEMETRY_EXCEPTIONS,
            "attributes.user.email",
            true,
        ),
        ("attributes", kind::TELEMETRY_EXCEPTIONS, "message", false),
        (
            "attributes",
            kind::TELEMETRY_EXCEPTIONS,
            "attributes.user.email",
            false,
        ),
        ("name", kind::TELEMETRY_EXCEPTIONS, "stackTrace", false),
        // A prompt is a span attribute; a prompt event, an event.
        (
            "attributes",
            kind::TELEMETRY_AI_CONVERSATIONS,
            "gen_ai.input.messages",
            true,
        ),
        (
            "attributes",
            kind::TELEMETRY_AI_CONVERSATIONS,
            "gen_ai.prompt[].content",
            true,
        ),
        (
            "attributes",
            kind::TELEMETRY_AI_CONVERSATIONS,
            "attributes.user.email",
            true,
        ),
        (
            "events",
            kind::TELEMETRY_AI_CONVERSATIONS,
            "gen_ai.input.messages",
            false,
        ),
        (
            "events",
            kind::TELEMETRY_AI_CONVERSATIONS,
            "events.gen_ai.user.message.content",
            true,
        ),
        (
            "attributes",
            kind::TELEMETRY_AI_CONVERSATIONS,
            "events.gen_ai.user.message.content",
            false,
        ),
        (
            "attributes",
            kind::TELEMETRY_SESSION_REPLAYS,
            "spans.attributes.email",
            true,
        ),
        (
            "events",
            kind::TELEMETRY_SESSION_REPLAYS,
            "spans.attributes.email",
            false,
        ),
        (
            "all",
            kind::TELEMETRY_SESSION_REPLAYS,
            "sessions.attributes.email",
            false,
        ),
        (
            "everything",
            kind::TELEMETRY_TRACES,
            "attributes.user.email",
            false,
        ),
    ];
    for (fields, store_kind, location, expected) in trace_cases {
        assert_eq!(
            covered(
                &rule(ScrubRuleSignal::Trace, "email", fields),
                store_kind,
                location,
                "email-address"
            ),
            expected,
            "trace {fields} {store_kind} {location}"
        );
    }
}

#[test]
fn a_sensitive_keys_rule_hides_a_secret_keys_whole_value_wherever_ingest_reads_keys() {
    use ScrubRuleSignal::{Log, Trace};
    let cases = [
        (Log, kind::TELEMETRY_LOGS, "attributes.db.password", true),
        (
            Log,
            kind::TELEMETRY_LOGS,
            "attributes.http.request.header.authorization",
            true,
        ),
        (Log, kind::TELEMETRY_LOGS, "attributes.user.email", false),
        // A body, and an attribute holding a JSON text, have keys the rule reads, but a finding
        // names the whole field, of which the rule hides only what is under a secret key.
        (Log, kind::TELEMETRY_LOGS, "body", false),
        (
            Log,
            kind::TELEMETRY_LOGS,
            "attributes.http.request.body",
            false,
        ),
        (
            Trace,
            kind::TELEMETRY_TRACES,
            "attributes.http.request.body",
            false,
        ),
        (Trace, kind::TELEMETRY_LOGS, "attributes.db.password", false),
        (Trace, kind::TELEMETRY_TRACES, "attributes.auth_token", true),
        (Trace, kind::TELEMETRY_TRACES, "events.login.api_key", true),
        (
            Trace,
            kind::TELEMETRY_TRACES,
            "events.token.refresh.user",
            false,
        ),
        (Trace, kind::TELEMETRY_TRACES, "name", false),
        (
            Trace,
            kind::TELEMETRY_EXCEPTIONS,
            "attributes.session_id",
            true,
        ),
        (Trace, kind::TELEMETRY_EXCEPTIONS, "message", false),
        // A record's own session or conversation id, which the rule keeps when the attribute
        // holds it. An event's attributes, and any other session key, are hidden as before.
        (Log, kind::TELEMETRY_LOGS, "attributes.session.id", false),
        (
            Log,
            kind::TELEMETRY_LOGS,
            "attributes.resource.session.id",
            false,
        ),
        (
            Trace,
            kind::TELEMETRY_TRACES,
            "attributes.session.id",
            false,
        ),
        (
            Trace,
            kind::TELEMETRY_AI_CONVERSATIONS,
            "attributes.langfuse.session.id",
            false,
        ),
        (
            Trace,
            kind::TELEMETRY_TRACES,
            "events.checkout.session_id",
            true,
        ),
        (
            Trace,
            kind::TELEMETRY_TRACES,
            "attributes.app.session.id",
            true,
        ),
        (
            Trace,
            kind::TELEMETRY_AI_CONVERSATIONS,
            "attributes.client_secret",
            true,
        ),
        (
            Trace,
            kind::TELEMETRY_AI_CONVERSATIONS,
            "gen_ai.input.messages",
            false,
        ),
        (
            Log,
            kind::TELEMETRY_SESSION_REPLAYS,
            "logs.attributes.cookie",
            true,
        ),
        (
            Trace,
            kind::TELEMETRY_SESSION_REPLAYS,
            "spans.attributes.cookie",
            true,
        ),
        (
            Trace,
            kind::TELEMETRY_SESSION_REPLAYS,
            "sessions.attributes.token",
            false,
        ),
    ];
    for (signal, store_kind, location, expected) in cases {
        // Whatever its fields say: ingest runs it on attributes.
        for fields in ["body", "name", "attributes", "all"] {
            assert_eq!(
                covered(
                    &rule(signal, "sensitiveKeys", fields),
                    store_kind,
                    location,
                    "github-token"
                ),
                expected,
                "{signal:?} {fields} {store_kind} {location}"
            );
        }
    }
    let keys_rule = rule(Log, "sensitiveKeys", "attributes");
    for data_type in ["credit-card-number", "us-ssn", "person-name"] {
        assert!(covered(
            &keys_rule,
            kind::TELEMETRY_LOGS,
            "attributes.card_number",
            data_type
        ));
    }
}

#[test]
fn a_named_attributes_rule_hides_the_whole_value_of_an_attribute_it_names() {
    let mut named = rule(ScrubRuleSignal::Log, "namedKeys", "both");
    named.attribute_keys = vec!["customer".to_string()];
    for location in [
        "attributes.customer",
        "attributes.customer.name",
        "attributes.Customer[].name",
    ] {
        assert!(
            covered(&named, kind::TELEMETRY_LOGS, location, "person-name"),
            "{location}"
        );
    }
    for location in ["attributes.customers", "body", "attributes.session.id"] {
        assert!(
            !covered(&named, kind::TELEMETRY_LOGS, location, "person-name"),
            "{location}"
        );
    }
    // What the resource sent is named as it was sent, or alone, as it is stored.
    let mut of_resource = named.clone();
    of_resource.attribute_keys = vec!["resource.customer".to_string()];
    let location = "attributes.resource.customer.name";
    for rule in [&named, &of_resource] {
        assert!(covered(rule, kind::TELEMETRY_LOGS, location, "person-name"));
    }
    let own = "attributes.customer.name";
    assert!(!covered(
        &of_resource,
        kind::TELEMETRY_LOGS,
        own,
        "person-name"
    ));
    // A trace rule reads its own fields' attributes: an event's attribute is the last part of
    // its place, and an event's own name is no attribute.
    let mut events = rule(ScrubRuleSignal::Trace, "namedKeys", "events");
    events.attribute_keys = vec!["customer".to_string()];
    assert!(covered(
        &events,
        kind::TELEMETRY_TRACES,
        "events.checkout.customer",
        "person-name"
    ));
    assert!(!covered(
        &events,
        kind::TELEMETRY_TRACES,
        "events.customer",
        "person-name"
    ));
    assert!(!covered(
        &events,
        kind::TELEMETRY_TRACES,
        "attributes.customer",
        "person-name"
    ));
    // A built-in pattern that names attributes reads only theirs.
    let mut emails = rule(ScrubRuleSignal::Log, "email", "both");
    emails.attribute_keys = vec!["user".to_string()];
    assert!(covered(
        &emails,
        kind::TELEMETRY_LOGS,
        "attributes.user.email",
        "email-address"
    ));
    assert!(!covered(
        &emails,
        kind::TELEMETRY_LOGS,
        "attributes.billing.email",
        "email-address"
    ));
}

#[test]
fn a_pattern_a_person_wrote_is_never_taken_for_one_that_covers() {
    for custom_regex in ["ghp_[A-Za-z0-9]{36}", "[\\s\\S]+"] {
        let mut custom = rule(ScrubRuleSignal::Log, "custom", "both");
        custom.custom_regex = Some(custom_regex.to_string());
        custom.name = "[Data Security] GitHub token in body".to_string();
        assert!(!covered(
            &custom,
            kind::TELEMETRY_LOGS,
            "body",
            "github-token"
        ));
    }
}

#[test]
fn a_rule_for_one_service_hides_nothing_in_anothers_records() {
    let mut emails = rule(ScrubRuleSignal::Log, "email", "both");
    emails.service_id = Some(CHECKOUT.to_string());
    let mut at = finding(kind::TELEMETRY_LOGS, "body", "email-address");
    assert!(!is_finding_scrubbed(
        &ScrubCoverage {
            rules: vec![emails.clone()]
        },
        &at
    ));
    at.service_id = Some(PAYMENTS);
    assert!(!is_finding_scrubbed(
        &ScrubCoverage {
            rules: vec![emails.clone()]
        },
        &at
    ));
    let upper = CHECKOUT.to_uppercase();
    at.service_id = Some(&upper);
    assert!(is_finding_scrubbed(
        &ScrubCoverage {
            rules: vec![emails]
        },
        &at
    ));
}

fn saved(name: &str, pattern_type: &str) -> ScrubRuleRow {
    ScrubRuleRow {
        id: format!("id-{name}"),
        name: Some(name.to_string()),
        pattern_type: Some(pattern_type.to_string()),
        ..ScrubRuleRow::default()
    }
}

#[test]
fn a_projects_coverage_is_its_rules_with_each_rules_default_fields_and_none_that_scrubs_nothing() {
    let log_rules = [
        saved("Emails", "email"),
        ScrubRuleRow {
            custom_regex: Some("(".to_string()),
            ..saved("Broken", "custom")
        },
        saved("Unknown", "Email"),
        ScrubRuleRow {
            fields_to_scrub: Some("everywhere".to_string()),
            ..saved("Nowhere", "ssn")
        },
        // A custom pattern left empty, and a Named Attributes rule that names nothing.
        ScrubRuleRow {
            custom_regex: Some(String::new()),
            ..saved("Empty", "custom")
        },
        ScrubRuleRow {
            attribute_keys: Some(json!([" "])),
            ..saved("No names", "namedKeys")
        },
    ];
    let trace_rules = [ScrubRuleRow {
        fields_to_scrub: Some("name".to_string()),
        ..saved("Keys", "sensitiveKeys")
    }];
    let metric_rules = [
        MetricRuleRow {
            name: Some("Hide checkout's user emails".to_string()),
            ..metric_rule(
                "RedactAttribute",
                Some("user.email"),
                Some(CHECKOUT),
                json!(null),
            )
        },
        // A Drop rule with a person's own filter: read, but it covers no attribute; nor a rule
        // that names no key.
        MetricRuleRow {
            name: Some("Drop debug metrics".to_string()),
            ..metric_rule(
                "Drop",
                None,
                None,
                json!([{"checkOn": "Metric Name", "conditionType": "Starts With", "value": "debug."}]),
            )
        },
        MetricRuleRow {
            name: Some("No key".to_string()),
            ..metric_rule("RemoveAttribute", Some(" "), None, json!([]))
        },
    ];
    let mut rules: Vec<CoveringScrubRule> = log_rules
        .iter()
        .filter_map(|row| to_covering_rule(row, ScrubRuleSignal::Log))
        .collect();
    rules.extend(
        trace_rules
            .iter()
            .filter_map(|row| to_covering_rule(row, ScrubRuleSignal::Trace)),
    );
    rules.extend(metric_rules.iter().filter_map(to_covering_metric_rule));
    assert_eq!(
        rules
            .iter()
            .map(|rule| (
                rule.name.as_str(),
                rule.signal,
                rule.fields_to_scrub.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("Emails", ScrubRuleSignal::Log, "both"),
            ("Keys", ScrubRuleSignal::Trace, "name"),
            (
                "Hide checkout's user emails",
                ScrubRuleSignal::Metric,
                "attributes"
            ),
            ("Drop debug metrics", ScrubRuleSignal::Metric, "name"),
        ]
    );
    let coverage = ScrubCoverage { rules };
    assert!(is_finding_scrubbed(
        &coverage,
        &metric_finding("attributes.user.email", "email-address")
    ));
    let mut payments = metric_finding("attributes.user.email", "email-address");
    payments.service_id = Some(PAYMENTS);
    assert!(!is_finding_scrubbed(&coverage, &payments));
    assert!(is_finding_scrubbed(
        &coverage,
        &finding(
            kind::TELEMETRY_LOGS,
            "attributes.user.email",
            "email-address"
        )
    ));
    assert!(is_finding_scrubbed(
        &coverage,
        &finding(
            kind::TELEMETRY_TRACES,
            "attributes.github.token",
            "github-token"
        )
    ));
    assert!(!is_finding_scrubbed(
        &coverage,
        &finding(
            kind::TELEMETRY_TRACES,
            "attributes.user.email",
            "email-address"
        )
    ));
    assert_eq!(
        find_covering_scrub_rule(
            &coverage,
            &finding(kind::TELEMETRY_LOGS, "body", "email-address")
        )
        .map(|rule| rule.name.as_str()),
        Some("Emails")
    );
}

fn proof(fingerprint: &str) -> Value {
    json!({
        "version": 1,
        "provenAt": "2026-12-01T00:00:00.000Z",
        "fingerprint": fingerprint,
        "places": [
            {"dataTypeId": "person-name", "location": "attributes.customer_name", "kind": "Logs"},
            {"dataTypeId": " ", "location": "attributes.x", "kind": "Logs"},
            "not a place",
        ],
        "findingRecordsRead": 2,
        "recordsRead": 5,
        "valuesWithData": 4,
        "valuesStillWithData": 0,
        "otherValues": 1,
        "otherValuesChanged": 0,
    })
}

#[test]
fn a_proof_is_read_strictly_and_anything_that_is_not_one_is_no_proof() {
    let read = read_scrub_rule_proof(Some(&proof("0123456789abcdef")));
    assert_eq!(
        read,
        Some(ScrubRuleProof {
            fingerprint: "0123456789abcdef".to_string(),
            places: vec![ScrubRuleProofPlace {
                data_type_id: "person-name".to_string(),
                location: "attributes.customer_name".to_string(),
                kind: "Logs".to_string(),
            }],
            values_with_data: 4,
            values_still_with_data: 0,
        })
    );
    // The version as JSON writes 1 either way.
    let mut one = proof("0123456789abcdef");
    one["version"] = json!(1.0);
    assert!(read_scrub_rule_proof(Some(&one)).is_some());
    for (key, value) in [
        ("version", json!(2)),
        ("version", json!("1")),
        ("fingerprint", json!("0123456789ABCDEF")),
        ("fingerprint", json!("0123456789abcde")),
        ("fingerprint", json!(12)),
        ("valuesWithData", json!(-1)),
        ("valuesWithData", json!(1.5)),
        ("otherValues", json!("3")),
        ("recordsRead", json!(null)),
    ] {
        let mut broken = proof("0123456789abcdef");
        broken[key] = value.clone();
        assert_eq!(read_scrub_rule_proof(Some(&broken)), None, "{key} {value}");
    }
    assert_eq!(
        read_scrub_rule_proof(Some(&json!([proof("0123456789abcdef")]))),
        None
    );
    assert_eq!(read_scrub_rule_proof(Some(&json!("proof"))), None);
    assert_eq!(read_scrub_rule_proof(None), None);
}

#[test]
fn a_rules_fingerprint_is_what_decides_what_it_hides_and_where_as_node_works_it_out() {
    let keys = json!(["Customer_Name", " a.b "]);
    let named = ScrubRuleFingerprintInput {
        signal: ScrubRuleSignal::Log,
        pattern_type: "namedKeys",
        custom_regex: Some("ignored for a rule that is not custom"),
        attribute_keys: Some(&keys),
        scrub_action: Some(" redact "),
        fields_to_scrub: Some("attributes"),
        service_id: CHECKOUT,
    };
    // Node's getScrubRuleFingerprint of the same rule.
    assert_eq!(scrub_rule_fingerprint(&named), "54fbfd8cd4d3e7f2");
    let custom = ScrubRuleFingerprintInput {
        signal: ScrubRuleSignal::Trace,
        pattern_type: "custom",
        custom_regex: Some("ghp_[A-Za-z0-9]{36}"),
        attribute_keys: None,
        scrub_action: None,
        fields_to_scrub: None,
        service_id: "",
    };
    assert_eq!(scrub_rule_fingerprint(&custom), "8fb30b21904908f3");
    let proven = read_scrub_rule_proof(Some(&proof("54fbfd8cd4d3e7f2")));
    assert!(proven
        .as_ref()
        .is_some_and(|proof| is_scrub_rule_proven(&named, proof)));
    assert!(!proven
        .as_ref()
        .is_some_and(|proof| is_scrub_rule_proven(&custom, proof)));
    // A proof that the data was left somewhere, or that never saw it, proves nothing.
    for (key, value) in [("valuesStillWithData", 1), ("valuesWithData", 0)] {
        let mut left = proof("54fbfd8cd4d3e7f2");
        left[key] = json!(value);
        let read = read_scrub_rule_proof(Some(&left));
        assert!(
            !read
                .as_ref()
                .is_some_and(|proof| is_scrub_rule_proven(&named, proof)),
            "{key}"
        );
    }
}

#[test]
fn a_rule_proven_on_the_findings_place_covers_it_and_no_other_place() {
    let row = ScrubRuleRow {
        id: "proven".to_string(),
        name: Some("Customer names".to_string()),
        pattern_type: Some("namedKeys".to_string()),
        fields_to_scrub: Some("attributes".to_string()),
        service_id: Some(CHECKOUT.to_uppercase()),
        attribute_keys: Some(json!(["Customer_Name", " a.b "])),
        scrub_action: Some(" redact ".to_string()),
        proof: Some(proof("54fbfd8cd4d3e7f2")),
        custom_regex: None,
    };
    let covering = to_covering_rule(&row, ScrubRuleSignal::Log);
    assert_eq!(
        covering.as_ref().map(|rule| rule.proven_places.len()),
        Some(1),
        "the rule as saved is the rule proven"
    );
    // A custom rule, which its pattern alone never makes covering, covers where it is proven.
    let custom_row = ScrubRuleRow {
        id: "custom".to_string(),
        name: Some("Tokens".to_string()),
        pattern_type: Some("custom".to_string()),
        custom_regex: Some("ghp_[A-Za-z0-9]{36}".to_string()),
        proof: Some(json!({
            "version": 1,
            "fingerprint": "8fb30b21904908f3",
            "places": [{"dataTypeId": "github-token", "location": "events.login.token", "kind": "Traces"}],
            "findingRecordsRead": 1, "recordsRead": 1, "valuesWithData": 1, "valuesStillWithData": 0,
            "otherValues": 0, "otherValuesChanged": 0,
        })),
        ..ScrubRuleRow::default()
    };
    let coverage = ScrubCoverage {
        rules: to_covering_rule(&custom_row, ScrubRuleSignal::Trace)
            .into_iter()
            .collect(),
    };
    assert!(is_finding_scrubbed(
        &coverage,
        &finding(kind::TELEMETRY_TRACES, "events.login.token", "github-token")
    ));
    for (store_kind, location, data_type) in [
        (
            kind::TELEMETRY_TRACES,
            "events.login.secret",
            "github-token",
        ),
        (kind::TELEMETRY_TRACES, "events.login.token", "gitlab-token"),
        (
            kind::TELEMETRY_EXCEPTIONS,
            "events.login.token",
            "github-token",
        ),
    ] {
        assert!(
            !is_finding_scrubbed(&coverage, &finding(store_kind, location, data_type)),
            "{store_kind} {location} {data_type}"
        );
    }
    // Changed since it was proven - another pattern - its proof is no longer its own.
    let changed = ScrubRuleRow {
        custom_regex: Some("ghp_[A-Za-z0-9]{30}".to_string()),
        ..custom_row
    };
    assert_eq!(
        to_covering_rule(&changed, ScrubRuleSignal::Trace).map(|rule| rule.proven_places.len()),
        Some(0)
    );
}

/// A Custom Regex rule of the pattern "Scrub it" makes for `data_type_id`, on log bodies and
/// attributes.
fn custom_regex_rule(data_type_id: &str) -> CoveringScrubRule {
    let mut custom = rule(ScrubRuleSignal::Log, "custom", "both");
    custom.name = format!("Data Security: {data_type_id}");
    custom.custom_regex = build_scrub_pattern_for_data_type(data_type_id);
    custom
}

/// A finding of `data_type_id` in a log's body, found as `found_by` says.
fn log_finding(
    data_type_id: &str,
    found_by: (Option<bool>, Option<bool>),
) -> TelemetryFindingReference<'_> {
    TelemetryFindingReference {
        is_found_by_context: found_by.0,
        is_found_by_model: found_by.1,
        ..finding(kind::TELEMETRY_LOGS, "body", data_type_id)
    }
}

fn covers(rule: &CoveringScrubRule, finding: &TelemetryFindingReference<'_>) -> bool {
    is_finding_scrubbed(
        &ScrubCoverage {
            rules: vec![rule.clone()],
        },
        finding,
    )
}

/// The types a Custom Regex rule of Scrub It's is made for that can be found by context
/// (`CONTEXT_PATTERN_TYPES`): their rules count only for a finding their shapes found whole.
const CONTEXT_PATTERN_TYPES: [&str; 8] = [
    "postal-address",
    "us-itin",
    "in-aadhaar",
    "card-verification-code",
    "card-expiration-date",
    "generic-secret",
    // Their rules are built-in now; the Custom Regex ones made before still exist.
    "postal-code",
    "geolocation",
];

#[test]
fn a_custom_rule_counts_when_its_pattern_is_the_one_scrub_it_makes_for_the_type() {
    let mut made_by_scrub_it = custom_regex_rule("github-token");
    made_by_scrub_it.fields_to_scrub = "attributes".to_string();
    assert!(made_by_scrub_it.custom_regex.is_some());
    assert!(covered(
        &made_by_scrub_it,
        kind::TELEMETRY_LOGS,
        "attributes.config.github",
        "github-token"
    ));
    // Not another type, and not a field it does not scrub.
    assert!(!covered(
        &made_by_scrub_it,
        kind::TELEMETRY_LOGS,
        "attributes.config.gitlab",
        "gitlab-token"
    ));
    assert!(!covered(
        &made_by_scrub_it,
        kind::TELEMETRY_LOGS,
        "body",
        "github-token"
    ));
    // Its pattern edited, named as Scrub It names its rules: a person's.
    let mut edited = custom_regex_rule("github-token");
    edited.custom_regex = made_by_scrub_it
        .custom_regex
        .as_ref()
        .map(|pattern| format!("{pattern}|x"));
    assert!(!covered(
        &edited,
        kind::TELEMETRY_LOGS,
        "body",
        "github-token"
    ));
}

#[test]
fn a_custom_rule_of_a_types_pattern_covers_only_a_finding_its_shapes_found_whole() {
    for data_type_id in CONTEXT_PATTERN_TYPES {
        let custom = custom_regex_rule(data_type_id);
        assert!(
            covers(&custom, &log_finding(data_type_id, (Some(false), None))),
            "{data_type_id}"
        );
        // By its words or key, not known (a finding written before it was kept), or the model.
        for found_by in [(Some(true), None), (None, None), (Some(false), Some(true))] {
            assert!(
                !covers(&custom, &log_finding(data_type_id, found_by)),
                "{data_type_id} {found_by:?}"
            );
        }
    }
    // A type never found by context: covered whatever the finding says of it, but not by the
    // model.
    for data_type_id in ["iban", "github-token", "authorization-header"] {
        let custom = custom_regex_rule(data_type_id);
        for is_found_by_context in [Some(true), Some(false), None] {
            assert!(
                covers(
                    &custom,
                    &log_finding(data_type_id, (is_found_by_context, None))
                ),
                "{data_type_id} {is_found_by_context:?}"
            );
        }
        assert!(!covers(
            &custom,
            &log_finding(data_type_id, (None, Some(true)))
        ));
    }
    // Another pattern, or the pattern of another type, never covers.
    let mut iban_pattern = custom_regex_rule("us-itin");
    iban_pattern.custom_regex = build_scrub_pattern_for_data_type("iban");
    assert!(!covers(
        &iban_pattern,
        &log_finding("us-itin", (Some(false), None))
    ));
    let mut written = custom_regex_rule("us-itin");
    written.custom_regex = Some("[0-9]{9}".to_string());
    assert!(!covers(
        &written,
        &log_finding("us-itin", (Some(false), None))
    ));
}

#[test]
fn the_built_in_postal_code_and_coordinates_rules_cover_every_finding_of_their_types() {
    for (pattern_type, data_type_id) in [
        ("postalCode", "postal-code"),
        ("coordinates", "geolocation"),
    ] {
        let built_in = rule(ScrubRuleSignal::Log, pattern_type, "both");
        for is_found_by_context in [Some(true), Some(false), None] {
            assert!(covers(
                &built_in,
                &log_finding(data_type_id, (is_found_by_context, None))
            ));
            assert!(covers(
                &built_in,
                &TelemetryFindingReference {
                    location: "attributes.address.zip",
                    ..log_finding(data_type_id, (is_found_by_context, None))
                }
            ));
        }
        assert!(!covers(
            &built_in,
            &log_finding("iban", (Some(false), None))
        ));
    }
}

#[test]
fn hidden_by_a_types_pattern_only_where_it_is_whole_and_the_shapes_found_it_all() {
    let found = |data_type_id: &'static str, is_found_by_context: Option<bool>| {
        log_finding(data_type_id, (is_found_by_context, None))
    };
    assert!(is_finding_hidden_by_type_pattern(&found(
        "us-itin",
        Some(false)
    )));
    assert!(!is_finding_hidden_by_type_pattern(&found(
        "us-itin",
        Some(true)
    )));
    // A card's pattern leaves out its grouped detectors: never whole.
    assert!(!is_finding_hidden_by_type_pattern(&found(
        "credit-card-number",
        Some(false)
    )));
    // But a card found by its shapes alone is so, for a metric's name.
    assert!(is_found_by_shape_alone(&found(
        "credit-card-number",
        Some(false)
    )));
    // A type with no pattern at all.
    assert!(!is_finding_hidden_by_type_pattern(&found(
        "date-of-birth",
        Some(false)
    )));
}

#[test]
fn a_metric_rule_of_a_types_pattern_covers_a_finding_of_its_shapes_and_one_of_no_filter_every_one()
{
    let pattern = build_scrub_pattern_for_data_type("us-itin").unwrap_or_default();
    let filters = json!([{
        "checkOn": "Attribute",
        "attributeKey": "taxpayer.itin",
        "conditionType": "Matches Regex",
        "value": pattern,
    }]);
    let with_pattern = metric_rule("RedactAttribute", Some("taxpayer.itin"), None, filters);
    let every_value = metric_rule("RedactAttribute", Some("taxpayer.itin"), None, json!([]));
    let itin = |is_found_by_context: Option<bool>| TelemetryFindingReference {
        is_found_by_context,
        ..metric_finding("attributes.taxpayer.itin", "us-itin")
    };
    assert!(covered_by_metric_rule(&with_pattern, &itin(Some(false))));
    assert!(!covered_by_metric_rule(&with_pattern, &itin(Some(true))));
    assert!(!covered_by_metric_rule(&with_pattern, &itin(None)));
    for is_found_by_context in [Some(true), Some(false), None] {
        assert!(covered_by_metric_rule(
            &every_value,
            &itin(is_found_by_context)
        ));
    }
    // A rule of the frozen postal-code pattern no longer counts: Scrub It's filter is the
    // pattern type.
    let frozen = metric_rule(
        "RedactAttribute",
        Some("address.zip"),
        None,
        json!([{
            "checkOn": "Attribute",
            "attributeKey": "address.zip",
            "conditionType": "Matches Regex",
            "value": build_scrub_pattern_for_data_type("postal-code").unwrap_or_default(),
        }]),
    );
    let zip = TelemetryFindingReference {
        is_found_by_context: Some(false),
        ..metric_finding("attributes.address.zip", "postal-code")
    };
    assert!(!covered_by_metric_rule(&frozen, &zip));
    let moved = metric_rule(
        "RedactAttribute",
        Some("address.zip"),
        None,
        json!([{
            "checkOn": "Attribute",
            "attributeKey": "address.zip",
            "conditionType": "Matches Pattern Type",
            "value": "postalCode",
        }]),
    );
    assert!(covered_by_metric_rule(&moved, &zip));
    assert!(covered_by_metric_rule(
        &moved,
        &TelemetryFindingReference {
            is_found_by_context: Some(true),
            ..zip
        }
    ));
}

#[test]
fn a_drop_rule_of_the_names_pattern_covers_a_finding_its_shapes_found_and_one_of_no_filter_every_one(
) {
    let name_filter = json!([{
        "checkOn": "Metric Name",
        "conditionType": "Matches Regex",
        "value": build_scrub_pattern_for_data_type("postal-code").unwrap_or_default(),
    }]);
    let drop_of_pattern = metric_rule("Drop", None, Some(CHECKOUT), name_filter);
    let drop_all = metric_rule("Drop", None, Some(CHECKOUT), json!([]));
    let in_name =
        |data_type_id: &'static str, is_found_by_context: Option<bool>| TelemetryFindingReference {
            is_found_by_context,
            ..metric_finding("name", data_type_id)
        };
    assert!(covered_by_metric_rule(
        &drop_of_pattern,
        &in_name("postal-code", Some(false))
    ));
    for is_found_by_context in [Some(true), None] {
        assert!(!covered_by_metric_rule(
            &drop_of_pattern,
            &in_name("postal-code", is_found_by_context)
        ));
    }
    for is_found_by_context in [Some(true), Some(false), None] {
        assert!(covered_by_metric_rule(
            &drop_all,
            &in_name("postal-code", is_found_by_context)
        ));
    }
    // The name's filter of one type is not another's, and it covers a finding in the name alone.
    assert!(!covered_by_metric_rule(
        &drop_of_pattern,
        &in_name("iban", Some(false))
    ));
    assert!(!covered_by_metric_rule(
        &drop_of_pattern,
        &TelemetryFindingReference {
            is_found_by_context: Some(false),
            ..metric_finding("attributes.address.zip", "postal-code")
        }
    ));
}
