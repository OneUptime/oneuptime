//! Unit tests for `types/mod.rs`, `types/evidence.rs`, `types/sentence_words.rs`,
//! `helpers/mod.rs`, `checks/mod.rs`, and `evidence/address_requests.rs` pure helpers.

use super::{dt, empty_target, prev_check, sample_detection};
use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_step_checks::checks::{
    after_grace, cannot_see_address, get_address_window, is_proxy_address, read_failed,
    ADDRESS_WINDOW_MAX_DAYS, BLOCK_GRACE_MINUTES, READ_FAILED_RECHECK_MINUTES,
    STILL_READING_RECHECK_MINUTES,
};
use crate::security_case_step_checks::evidence::address_requests::{
    add_source_readings, get_address_coverage, get_address_request_spellings, get_catch_up_reads,
    get_counted_bucket_starts, get_log_json_client_needles, plan_address_requests_read,
    read_bucket, sum_buckets, AddressRequestsBucket, AddressRequestsSourceReading,
    ADDRESS_REQUESTS_BUCKET_MS, ADDRESS_REQUESTS_SETTLE_MINUTES,
};
use crate::security_case_step_checks::evidence::blocks::get_aws_waf_console_url;
use crate::security_case_step_checks::helpers::{
    get_proxy_kind, get_proxy_of_addresses, get_route_attack_scope, get_route_match, get_url_path,
    is_address_in_range, is_path_on_route, read_security_log_resource, ProxyKind, RouteMatch,
    RouteMatchKind,
};
use crate::security_case_step_checks::response_plan::{
    get_response_step_key, ResponseTask, RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{
    format_english_number, get_case_next_step_check_at, get_done_since, get_next_check_at,
    get_read_failures, is_step_check_fact_mark_under_line, read_response_link,
    read_step_check_evidence, read_step_check_sentence, render_english_template, sentence,
    word_step_check_sentence_english_utc, words, AddressCoverage, AddressCoverageReading,
    EvidenceReadError, ResponseLink, SecurityCaseStepCheckState, SentenceExtras, SentenceTemplate,
    StepCheckFactMark, READ_FAILURES_LAPSE_MINUTES,
};
use crate::security_cloud_waf::types::{AwsWafArn, AwsWafScope};
use chrono::Duration;
use serde_json::{json, Map};
use std::collections::BTreeMap;
use uuid::Uuid;

#[test]
fn types_states_links_and_evidence_sanitization_cover_all_variants() -> Result<(), &'static str> {
    let t0 = dt(2026, 4, 10, 12, 0, 0)?;

    // SecurityCaseStepCheckState parse / is_done / is_holding
    for state in [
        SecurityCaseStepCheckState::Verified,
        SecurityCaseStepCheckState::LooksDone,
        SecurityCaseStepCheckState::NotDone,
        SecurityCaseStepCheckState::CannotTell,
        SecurityCaseStepCheckState::Regressed,
        SecurityCaseStepCheckState::NotNeeded,
    ] {
        assert_eq!(
            SecurityCaseStepCheckState::parse(state.as_str()),
            Some(state)
        );
    }
    assert_eq!(SecurityCaseStepCheckState::parse("Bogus"), None);
    assert!(SecurityCaseStepCheckState::Verified.is_done());
    assert!(SecurityCaseStepCheckState::NotNeeded.is_done());
    assert!(!SecurityCaseStepCheckState::LooksDone.is_done());
    assert!(SecurityCaseStepCheckState::Verified.is_holding());
    assert!(SecurityCaseStepCheckState::LooksDone.is_holding());
    assert!(!SecurityCaseStepCheckState::NotDone.is_holding());

    // StepCheckFactMark parse & under-line
    for mark in [
        StepCheckFactMark::Done,
        StepCheckFactMark::NotDone,
        StepCheckFactMark::Confirm,
        StepCheckFactMark::HowToCheck,
        StepCheckFactMark::Exposed,
    ] {
        let name = serde_json::to_value(mark)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .ok_or("mark serde")?;
        assert_eq!(StepCheckFactMark::parse(&name), Some(mark));
    }
    assert_eq!(StepCheckFactMark::parse("Other"), None);
    assert!(is_step_check_fact_mark_under_line(None));
    assert!(is_step_check_fact_mark_under_line(Some(
        StepCheckFactMark::Exposed
    )));
    assert!(!is_step_check_fact_mark_under_line(Some(
        StepCheckFactMark::Done
    )));

    // read_response_link all 7 kinds + rejections
    let traces = read_response_link(Some(&json!({
        "kind": "OpenTraces",
        "traceIds": ["t1", "t1", "t2", ""],
        "startTime": "2026-04-10T10:00:00Z",
        "endTime": "2026-04-10T12:00:00Z"
    })));
    assert!(matches!(
        traces,
        Some(ResponseLink::OpenTraces { trace_ids, start_time: Some(_), end_time: Some(_) })
            if trace_ids == vec!["t1", "t2"]
    ));
    // Partial window timestamps -> both dropped
    let traces_partial = read_response_link(Some(&json!({
        "kind": "OpenTraces",
        "traceIds": ["t1"],
        "startTime": "2026-04-10T10:00:00Z"
    })));
    assert!(matches!(
        traces_partial,
        Some(ResponseLink::OpenTraces {
            start_time: None,
            end_time: None,
            ..
        })
    ));
    assert!(read_response_link(Some(&json!({ "kind": "OpenTraces", "traceIds": [] }))).is_none());

    assert!(matches!(
        read_response_link(Some(&json!({
            "kind": "OpenEvents",
            "observable": "198.51.100.7",
            "startTime": "2026-04-10T10:00:00Z",
            "endTime": "2026-04-10T12:00:00Z"
        }))),
        Some(ResponseLink::OpenEvents { .. })
    ));
    assert!(read_response_link(Some(&json!({
        "kind": "OpenEvents",
        "observable": "",
        "startTime": "2026-04-10T10:00:00Z",
        "endTime": "2026-04-10T12:00:00Z"
    })))
    .is_none());

    assert!(matches!(
        read_response_link(Some(&json!({
            "kind": "OpenProvider",
            "provider": "Okta",
            "url": "https://acme.okta.com/u/1"
        }))),
        Some(ResponseLink::OpenProvider { .. })
    ));
    assert!(read_response_link(Some(&json!({
        "kind": "OpenProvider",
        "provider": "Okta",
        "url": "http://insecure.example"
    })))
    .is_none());

    assert!(matches!(
        read_response_link(Some(&json!({ "kind": "OpenScrubRules", "signal": "log" }))),
        Some(ResponseLink::OpenScrubRules { signal }) if signal == "log"
    ));
    assert!(read_response_link(Some(
        &json!({ "kind": "OpenScrubRules", "signal": "metric" })
    ))
    .is_none());

    assert!(matches!(
        read_response_link(Some(
            &json!({ "kind": "OpenBlocklist", "value": "198.51.100.0/24" })
        )),
        Some(ResponseLink::OpenBlocklist { .. })
    ));
    assert!(read_response_link(Some(
        &json!({ "kind": "OpenBlocklist", "value": "bad host!" })
    ))
    .is_none());
    assert!(read_response_link(Some(
        &json!({ "kind": "OpenBlocklist", "value": "1.2.3.4/9999" })
    ))
    .is_none());

    let cid = Uuid::new_v4();
    assert!(matches!(
        read_response_link(Some(
            &json!({ "kind": "OpenCloudConnection", "connectionId": cid.to_string() })
        )),
        Some(ResponseLink::OpenCloudConnection {
            connection_id: Some(_)
        })
    ));
    assert!(matches!(
        read_response_link(Some(
            &json!({ "kind": "OpenSecurityEventConnection", "connectionId": "not-uuid" })
        )),
        Some(ResponseLink::OpenSecurityEventConnection {
            connection_id: None
        })
    ));
    assert!(read_response_link(Some(&json!({ "kind": "Unknown" }))).is_none());

    // read_step_check_sentence & read_step_check_evidence
    let ev = read_step_check_evidence(Some(&json!({
        "sentence": {
            "template": { "one": "1 item {{x}}", "other": "{{count}} items {{x}}" },
            "values": { "x": "ok" },
            "numbers": { "n": 1234.5 },
            "times": { "since": "2026-04-10T12:00:00Z", "bad": "nope" },
            "count": 3,
            "mark": "Done",
            "link": { "kind": "OpenBlocklist", "value": "2001:db8::1/64" }
        },
        "facts": [{ "template": "Fact line", "values": {} }],
        "links": [{ "kind": "OpenScrubRules", "signal": "trace" }],
        "docsPath": "/telemetry/security-cases#how-oneuptime-checks-a-step",
        "data": { "ok": true, "n": 42, "s": "v", "nil": null, "ignoredObj": {} }
    })))
    .ok_or("expected sanitized evidence")?;
    assert_eq!(ev.facts.len(), 1);
    assert_eq!(ev.links.len(), 1);
    assert!(ev.docs_path.is_some());
    assert_eq!(ev.data.len(), 4);
    assert!(!ev.data.contains_key("ignoredObj"));
    assert!(read_step_check_sentence(Some(&json!({ "template": "   " }))).is_none());
    assert!(
        read_step_check_sentence(Some(&json!({ "template": { "one": "", "other": "x" } })))
            .is_none()
    );

    // get_done_since, get_next_check_at (1h -> 3x, 24h -> 6x, recheck clamp), get_read_failures lapse
    let mut target = empty_target("k", "v");
    target.previous = Some(prev_check(
        "k",
        SecurityCaseStepCheckState::Regressed,
        t0,
        BTreeMap::new(),
    ));
    assert_eq!(get_done_since(&target), None);
    target.task = Some(ResponseTask {
        id: "t1".to_string(),
        response_step_key: "k".to_string(),
        is_done: true,
        done_at: Some(t0 + Duration::minutes(5)),
        done_by_name: None,
    });
    assert_eq!(get_done_since(&target), Some(t0 + Duration::minutes(5)));

    assert_eq!(
        get_next_check_at(
            SecurityCaseStepCheckState::Verified,
            t0 - Duration::hours(2),
            t0,
            5,
            None
        ),
        t0 + Duration::minutes(15)
    );
    assert_eq!(
        get_next_check_at(
            SecurityCaseStepCheckState::NotNeeded,
            t0 - Duration::hours(25),
            t0,
            5,
            None
        ),
        t0 + Duration::minutes(30)
    );
    assert_eq!(
        get_next_check_at(
            SecurityCaseStepCheckState::Verified,
            t0 - Duration::hours(25),
            t0,
            5,
            Some(2)
        ),
        t0 + Duration::minutes(2)
    );

    let lapsed_prev = prev_check(
        "k",
        SecurityCaseStepCheckState::CannotTell,
        t0 - Duration::minutes(READ_FAILURES_LAPSE_MINUTES + 10),
        BTreeMap::from([("readFailures".to_string(), json!(4))]),
    );
    assert_eq!(get_read_failures(Some(&lapsed_prev), t0), 0);
    assert_eq!(
        get_case_next_step_check_at(&[t0 - Duration::minutes(5)], t0),
        t0 + Duration::minutes(1)
    );

    // EvidenceReadError Display & AddressCoverage::as_str
    let sr = EvidenceReadError::StillReading {
        uncounted: 4,
        kept: 2,
    };
    assert!(sr.is_still_reading_progressing());
    assert!(sr.to_string().contains("4 quarter hours"));
    let fe = EvidenceReadError::Failed("boom".to_string());
    assert!(!fe.is_still_reading_progressing());
    assert_eq!(fe.to_string(), "boom");
    assert_eq!(AddressCoverage::NoTelemetry.as_str(), "NoTelemetry");
    assert_eq!(AddressCoverage::NoClientAddress.as_str(), "NoClientAddress");
    assert_eq!(AddressCoverage::ProxyAddresses.as_str(), "ProxyAddresses");
    assert_eq!(
        AddressCoverage::LoadBalancerAddresses.as_str(),
        "LoadBalancerAddresses"
    );
    assert_eq!(
        get_response_step_key(RESPONSE_STEP_KINDS.fix_public_app, None),
        "fix:public-app"
    );
    Ok(())
}

#[test]
fn sentence_wording_number_formatting_and_aws_waf_console_url() -> Result<(), &'static str> {
    let t0 = dt(2026, 11, 27, 14, 25, 0)?;
    assert_eq!(format_english_number(f64::NAN), "0");
    assert_eq!(format_english_number(-1_234_567.0), "-1,234,567");
    assert_eq!(format_english_number(12.5), "12.5");

    let vals = BTreeMap::from([("a".to_string(), "hi".to_string())]);
    assert_eq!(
        render_english_template("{{a}} {{missing}} {{unclosed", &vals),
        "hi {{missing}} {{unclosed"
    );

    // Post-#10622 sentence with since, until, and generic timestamp + numbers + plural one/other
    let s_one = sentence(
        SentenceTemplate::plural(
            "Only {{count}} item {{since}} {{until}} {{at}} ({{n}}).",
            "Many {{count}} items {{since}} {{until}} {{at}} ({{n}}).",
        ),
        Vec::<(&str, &str)>::new(),
        SentenceExtras {
            numbers: BTreeMap::from([("n".to_string(), 1500.0)]),
            times: BTreeMap::from([
                ("since".to_string(), Some(t0)),
                ("until".to_string(), Some(t0)),
                ("at".to_string(), Some(t0)),
            ]),
            count: Some(1),
            ..SentenceExtras::default()
        },
    );
    let rendered = word_step_check_sentence_english_utc(&s_one);
    assert!(rendered.contains("Only 1 item since Nov 27, 2026 at 14:25 UTC"));
    assert!(rendered.contains("until Nov 27, 2026 at 14:25 UTC"));
    assert!(rendered.contains("on Nov 27, 2026 at 14:25 UTC"));
    assert!(rendered.contains("(1,500)"));

    // Pre-#10622 sentence uses `written.whole`
    let pre = sentence(
        "No request from {{address}} has reached your app since {{since}}.",
        [("address", "198.51.100.7")],
        SentenceExtras {
            times: BTreeMap::from([("since".to_string(), Some(t0))]),
            ..SentenceExtras::default()
        },
    );
    assert_eq!(
        word_step_check_sentence_english_utc(&pre),
        "No request from 198.51.100.7 has reached your app since Nov 27, 2026, 14:25 UTC."
    );

    // AWS WAF console URLs (CloudFront vs Regional)
    let cf_arn = AwsWafArn {
        arn: "arn:aws:wafv2:us-east-1:111122223333:global/webacl/edge%20acl/acl-1".to_string(),
        partition: "aws".to_string(),
        account_id: "111122223333".to_string(),
        region: "us-east-1".to_string(),
        scope: AwsWafScope::CloudFront,
        resource_type: "webacl".to_string(),
        name: "edge acl".to_string(),
        id: "acl-1".to_string(),
    };
    assert!(get_aws_waf_console_url(&cf_arn).contains("region=global"));
    assert!(get_aws_waf_console_url(&cf_arn).contains("edge%20acl"));
    let reg_arn = AwsWafArn {
        scope: AwsWafScope::Regional,
        region: "eu-west-1".to_string(),
        ..cf_arn
    };
    assert!(get_aws_waf_console_url(&reg_arn).contains("region=eu-west-1"));
    Ok(())
}

#[test]
fn proxy_route_scope_address_buckets_and_coverage_helpers() -> Result<(), &'static str> {
    // IPv6 Cloudflare CIDR & invalid range edges
    assert!(is_address_in_range("2400:cb00::1", "2400:cb00::/32"));
    assert!(!is_address_in_range("198.51.100.7", "2400:cb00::/32"));
    assert!(!is_address_in_range("198.51.100.7", "no-slash"));
    assert!(!is_address_in_range("not-an-ip", "10.0.0.0/8"));
    assert!(!is_address_in_range("10.0.0.1", "10.0.0.0/abc"));
    assert!(!is_address_in_range("10.0.0.1", "10.0.0.0/99"));
    assert_eq!(get_proxy_kind("2400:cb00::1"), Some(ProxyKind::Cloudflare));
    assert!(is_proxy_address("104.16.1.1"));
    assert_eq!(get_proxy_of_addresses(&[]), None);
    assert_eq!(
        get_proxy_of_addresses(&["104.16.1.1".to_string(), "10.0.0.1".to_string()]),
        None
    );

    // URL path & route scope edge cases (scheme, query, fragment, traversal at root, truncated …)
    assert_eq!(get_url_path("https://example.com/a/b?q=1#f"), "/a/b");
    assert_eq!(get_url_path("https://example.com"), "/");
    let root_trav = get_route_match("/../etc/passwd");
    assert_eq!(root_trav.kind, RouteMatchKind::Exact);
    assert!(!is_path_on_route(
        "",
        &RouteMatch {
            kind: RouteMatchKind::Exact,
            path: "/a".to_string()
        }
    ));

    let empty_attrs = Map::new();
    assert_eq!(read_security_log_resource(&empty_attrs), None);

    let matches = SecurityCaseMatchesJson {
        detections: vec![sample_detection(
            vec![json!({
                "attributes": {
                    "url.original": "https://api.acme.com/v1/long/path/sub?x=1",
                    "web.attack.kind": "xss"
                }
            })],
            BTreeMap::new(),
        )],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    assert!(get_route_attack_scope(Some(&matches), "   ").is_none());
    let trunc_scope = get_route_attack_scope(Some(&matches), "/v1/long/…").ok_or("trunc scope")?;
    assert_eq!(trunc_scope.rule.kind, RouteMatchKind::Prefix);
    assert_eq!(trunc_scope.rule.path, "/v1/long/");
    assert_eq!(trunc_scope.kinds, vec!["xss".to_string()]);

    // checks/mod.rs helpers: get_address_window, after_grace, read_failed, cannot_see_address
    let now = dt(2026, 4, 10, 12, 0, 0)?;
    let (w_start, w_end) = get_address_window(Some(now - Duration::days(10)), now, now);
    assert_eq!(w_start, now - Duration::days(ADDRESS_WINDOW_MAX_DAYS));
    assert_eq!(w_end, now);
    assert_eq!(
        after_grace(Some(now)),
        Some(now + Duration::minutes(BLOCK_GRACE_MINUTES))
    );

    let rf_prog = read_failed(Some(&EvidenceReadError::StillReading {
        uncounted: 3,
        kept: 1,
    }));
    assert_eq!(
        rf_prog.recheck_in_minutes,
        Some(STILL_READING_RECHECK_MINUTES)
    );
    assert_eq!(
        rf_prog.evidence.data.get("isStillReading"),
        Some(&json!(true))
    );
    let rf_hard = read_failed(Some(&EvidenceReadError::Failed("err".to_string())));
    assert_eq!(
        rf_hard.recheck_in_minutes,
        Some(READ_FAILED_RECHECK_MINUTES)
    );

    for (cov, expected_tmpl) in [
        (
            AddressCoverage::NoTelemetry,
            words::CHECK_CANNOT_NO_TELEMETRY,
        ),
        (
            AddressCoverage::NoClientAddress,
            words::CHECK_CANNOT_NO_CLIENT_ADDRESS,
        ),
        (
            AddressCoverage::ProxyAddresses,
            words::CHECK_CANNOT_PROXY_ADDRESSES,
        ),
        (
            AddressCoverage::LoadBalancerAddresses,
            words::CHECK_CANNOT_LOAD_BALANCER_ADDRESSES,
        ),
        (AddressCoverage::Sees, words::CHECK_CANNOT_NO_TRAFFIC),
    ] {
        let r = cannot_see_address(
            "198.51.100.7",
            &AddressCoverageReading {
                coverage: Some(cov),
                top_addresses: vec!["10.0.0.1".to_string()],
                address_count: 2,
            },
            words::CHECK_CANNOT_NO_TRAFFIC,
        );
        assert_eq!(r.state, SecurityCaseStepCheckState::CannotTell);
        assert_eq!(r.evidence.sentence.template, expected_tmpl.into());
        assert_eq!(r.evidence.facts.is_empty(), cov == AddressCoverage::Sees);
    }

    // address_requests pure helpers
    let start = dt(2026, 4, 10, 8, 5, 0)?;
    let recent_since = now - Duration::minutes(30);
    let bucket_starts = get_counted_bucket_starts(start, now, now, recent_since);
    assert!(!bucket_starts.is_empty());
    let settled_cutoff = now - Duration::minutes(ADDRESS_REQUESTS_SETTLE_MINUTES);
    assert!(bucket_starts
        .iter()
        .all(|b| *b + Duration::milliseconds(ADDRESS_REQUESTS_BUCKET_MS) <= settled_cutoff));

    // Catch-up reads split >4 buckets and gaps
    let mut discont = bucket_starts[..5].to_vec();
    discont.push(bucket_starts[bucket_starts.len() - 1]);
    let catchup = get_catch_up_reads(&discont);
    assert!(catchup.len() >= 2);

    // plan_address_requests_read with split bucket vs clean buckets + sum_buckets + add_source_readings
    let b0_start = bucket_starts[0];
    let b1_start = bucket_starts[1];
    let b0 = AddressRequestsBucket {
        start: b0_start,
        total: 4,
        first_seen_at: Some(b0_start + Duration::minutes(1)),
        last_seen_at: Some(b0_start + Duration::minutes(10)),
        rejected: 3,
        through: 1,
        unknown: 0,
        first_through_at: Some(b0_start + Duration::minutes(5)),
        through_trace_ids: vec!["tr-a".to_string()],
    };
    let b1 = AddressRequestsBucket {
        start: b1_start,
        total: 2,
        first_seen_at: Some(b1_start + Duration::minutes(2)),
        last_seen_at: Some(b1_start + Duration::minutes(8)),
        rejected: 1,
        through: 1,
        unknown: 0,
        first_through_at: Some(b1_start + Duration::minutes(3)),
        through_trace_ids: vec!["tr-b".to_string()],
    };
    // since right in the middle of b0 -> b0 is Split (excluded from counted), b1 is All (kept)
    let since_mid = b0_start + Duration::minutes(5);
    let plan =
        plan_address_requests_read(start, now, Some(since_mid), vec![b0.clone(), b1.clone()]);
    assert_eq!(plan.counted.len(), 1);
    assert_eq!(plan.counted[0].start, b1_start);
    assert_eq!(plan.ranges.len(), 2);

    let summed = sum_buckets(&[b0, b1], Some(since_mid), 10);
    assert_eq!(summed.total, 6);
    assert_eq!(summed.after_since, 2);
    assert_eq!(summed.through_trace_ids.len(), 2);

    let added = add_source_readings(
        &summed,
        &AddressRequestsSourceReading {
            total: 1,
            through: 1,
            through_trace_ids: vec!["tr-c".to_string()],
            ..AddressRequestsSourceReading::default()
        },
    );
    assert_eq!(added.total, 7);
    assert_eq!(added.through_trace_ids.len(), 3);

    // Invalid bucket JSON
    assert!(read_bucket(Some("not-json"), b0_start).is_none());
    assert!(read_bucket(Some(r#"{"t":5}"#), b0_start).is_none());

    // Coverage classifications
    assert_eq!(
        get_address_coverage(0, 0, &[], 0),
        AddressCoverage::NoTelemetry
    );
    assert_eq!(get_address_coverage(0, 0, &[], 5), AddressCoverage::Sees);
    assert_eq!(
        get_address_coverage(10, 0, &[], 0),
        AddressCoverage::NoClientAddress
    );
    assert_eq!(
        get_address_coverage(10, 10, &["104.16.1.1".to_string()], 0),
        AddressCoverage::ProxyAddresses
    );
    assert_eq!(
        get_address_coverage(10, 10, &["10.0.0.1".to_string()], 0),
        AddressCoverage::LoadBalancerAddresses
    );
    assert_eq!(
        get_address_coverage(10, 10, &["198.51.100.7".to_string()], 0),
        AddressCoverage::Sees
    );
    assert!(!get_address_request_spellings("not-an-ip").is_empty());
    assert!(!get_log_json_client_needles("198.51.100.7").is_empty());
    Ok(())
}
