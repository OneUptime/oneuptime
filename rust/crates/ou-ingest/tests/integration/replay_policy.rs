//! Session replay's readers held to what Node's own code makes of the same
//! input: the frustration, page and property settings of a `RumApplication`
//! row, retention, sampling, the recorder's manifest and content hash, the
//! encodings a browser takes, a recorder's user reference and its target's
//! key, and when a browser's copy of a file is current. Node's answers were
//! printed by ts-node from `Common/Types/Rum`, `SessionSampling`,
//! `SessionReplayTargeting`, `PrecompressedFiles`, the BrowserRecorder's
//! `Manifest` and the `fresh` package Express sends files with.
use crate::logged::Logged;
use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use chrono::{TimeZone, Utc};
use ou_ingest::replay_artifacts::{
    accepted_encodings, derive_recorder_content_hash, is_fresh, is_immutable_recorder_hash,
    js_number, requested_recorder_hash, validate_manifest,
};
use ou_ingest::replay_liveness::{with_jitter, LAST_SEEN_THROTTLE_SECONDS};
use ou_ingest::replay_policy::{
    frustration_signals_config, is_origin_allowed, is_sampled, new_application_view,
    normalize_frustration_settings, policy_of, read_nullable_number, read_number, read_page_rules,
    PolicyReadError, ProjectReplay, RumApplicationRow, SessionReplayGate,
    SessionReplayPolicyRefusal, SessionReplayPolicySource,
};
use ou_ingest::replay_valkey::{
    consume_target, daily_project_byte_key, decode_uri_component, is_usable_user_ref,
    monthly_application_byte_key, parse_counter_value, target_key, ValkeyReplay,
};
use ou_model_hooks::rum_application::normalize_user_property_keys;
use ou_model_hooks::rum_application::replay_settings::parse_masking_mode;
use ou_telemetry::ttl_cache::ManualClock;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What Node's code printed for each case.
const NODE: &str = include_str!("../fixtures/node_session_replay.json");

/// The secret the targets' keys were signed with when Node printed them.
const TARGET_SECRET: &str = concat!("replay-target-", "test-secret");

fn node() -> Result<Value, serde_json::Error> {
    serde_json::from_str(NODE)
}

/// The cases of one section of Node's output.
fn cases(name: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    Ok(node()?
        .get(name)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("no {name} in the fixture"))?
        .clone())
}

fn text<'a>(case: &'a Value, field: &str) -> Result<&'a str, String> {
    case.get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{field} is not text in {case}"))
}

/// A number as the fixture writes it: NaN and the infinities by name.
fn number_of(value: &Value) -> Result<f64, String> {
    match value {
        Value::Number(n) => n.as_f64().ok_or_else(|| format!("{n}")),
        Value::String(name) if name == "NaN" => Ok(f64::NAN),
        Value::String(name) if name == "Infinity" => Ok(f64::INFINITY),
        Value::String(name) if name == "-Infinity" => Ok(f64::NEG_INFINITY),
        other => Err(format!("not a number: {other}")),
    }
}

#[test]
fn frustration_settings_are_read_as_node_reads_them() -> TestResult {
    for case in cases("frustration")? {
        let config = frustration_signals_config(&normalize_frustration_settings(case.get("input")));
        assert_eq!(
            serde_json::to_value(&config)?,
            case["config"],
            "{}",
            case["input"]
        );
    }
    let defaults = frustration_signals_config(&normalize_frustration_settings(None));
    assert_eq!(
        serde_json::to_value(&defaults)?,
        node()?["defaultFrustration"]
    );
    Ok(())
}

#[test]
fn page_rules_and_property_keys_are_read_as_node_reads_them() -> TestResult {
    let missing = json!("<missing>");
    let given = |value: &Value| -> Option<Value> { (*value != missing).then(|| value.clone()) };
    for case in cases("pageRules")? {
        let record_only = given(&case["recordOnly"]);
        let never_record = given(&case["neverRecord"]);
        let rules = read_page_rules(record_only.as_ref(), never_record.as_ref());
        assert_eq!(serde_json::to_value(&rules)?, case["rules"], "{case}");
    }
    for case in cases("propertyKeys")? {
        let keys = normalize_user_property_keys(case.get("input"));
        assert_eq!(json!(keys), case["keys"], "{}", case["input"]);
    }
    for case in cases("maskingModes")? {
        assert_eq!(
            parse_masking_mode(case.get("input").and_then(Value::as_str)),
            text(&case, "mode")?,
            "{}",
            case["input"]
        );
    }
    Ok(())
}

/// The settings hold a list to 50 paths. What reads it does not rely on that.
#[test]
fn a_long_list_of_pages_is_read_in_a_time_that_grows_with_it() {
    let paths: Vec<String> = (0..300_000)
        .map(|page| format!("/orders/{page:06}"))
        .collect();
    let listed: Vec<&str> = paths.iter().chain(&paths).map(String::as_str).collect();
    let started = Instant::now();
    let rules = read_page_rules(Some(&json!(listed)), None);
    assert!(rules.record_only == paths);
    assert!(rules.never_record.is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn sessions_are_sampled_as_node_samples_them() -> TestResult {
    let all = cases("sampling")?;
    assert!(all.len() > 40);
    for case in all {
        let session_id = text(&case, "sessionId")?;
        let percentage = number_of(&case["percentage"])?;
        assert_eq!(
            json!(is_sampled(session_id, percentage)),
            case["sampled"],
            "{session_id} at {percentage}"
        );
    }
    // A percentage that is no number samples nothing.
    assert!(!is_sampled("session-1", f64::NAN));
    Ok(())
}

#[test]
fn numbers_and_counters_are_read_as_javascript_reads_them() -> TestResult {
    for case in cases("numbers")? {
        let read = js_number(text(&case, "text")?);
        let expected = number_of(&case["number"])?;
        assert!(
            read == expected || (read.is_nan() && expected.is_nan()),
            "{case}: {read}"
        );
    }
    for case in cases("counters")? {
        let read = parse_counter_value(case["text"].as_str());
        assert_eq!(json!(read), case["counter"], "{case}");
    }
    // A counter past what an i64 holds is as large as one can be.
    assert_eq!(parse_counter_value(Some("99999999999999999999")), i64::MAX);

    // Numbers a column may hold as text, as `readNumber` reads them.
    assert_eq!(read_number(Some(&json!("12")), 1.0), 12.0);
    assert_eq!(read_number(Some(&json!("Infinity")), 1.0), 1.0);
    assert_eq!(read_number(Some(&json!(true)), 1.0), 1.0);
    assert_eq!(read_number(None, 1.0), 1.0);
    assert_eq!(read_nullable_number(Some(&Value::Null)), None);
    assert_eq!(read_nullable_number(Some(&json!(2.5))), Some(2.5));
    Ok(())
}

/// What was saved before it was checked (#17862). A setting that hides something hides as much
/// as it can have meant.
#[test]
fn a_privacy_setting_that_cannot_be_read_records_less_and_not_more() {
    let policy = |settings: Value| {
        let mut view = new_application_view();
        view.extend(settings.as_object().cloned().unwrap_or_default());
        let id = "app-1".to_string();
        let app = RumApplicationRow {
            id,
            updated_at_ms: None,
            view,
        };
        policy_of("project-1", &app)
    };
    let new = policy(json!({}));
    assert_eq!(new.masking_mode, "MaskSensitiveInputsOnly");
    assert_eq!(new.consent_mode, "NotRequired");
    assert!(new.page_rules.never_record.is_empty());

    // A single text is a list of one, and a text may hold the list.
    let texts = policy(json!({
        "sessionReplayMaskSelectors": " .customer-name ",
        "sessionReplayBlockSelectors": "[\".id-document\", \"iframe.payment\"]",
        "sessionReplayIgnoreErrorPatterns": "ResizeObserver loop",
    }));
    assert_eq!(texts.mask_selectors, [".customer-name"]);
    assert_eq!(texts.block_selectors, [".id-document", "iframe.payment"]);
    assert_eq!(texts.ignore_error_patterns, ["ResizeObserver loop"]);
    assert_eq!(texts.masking_mode, new.masking_mode);
    assert_eq!(texts.page_rules, new.page_rules);

    for unreadable in [json!(5), json!({"selector": ".a"}), json!([".a", 5])] {
        let masked = policy(json!({ "sessionReplayMaskSelectors": unreadable }));
        assert_eq!(masked.masking_mode, "MaskAllText", "{unreadable}");
        assert_eq!(masked.mask_selectors, ["*"], "{unreadable}");
        assert_eq!(masked.page_rules, new.page_rules);
        let blocked = policy(json!({
            "sessionReplayBlockSelectors": unreadable,
            "sessionReplayRecordOnlyPages": ["/checkout"],
        }));
        assert_eq!(blocked.page_rules.never_record, ["*"], "{unreadable}");
        assert!(blocked.page_rules.record_only.is_empty());
        assert_eq!(blocked.masking_mode, new.masking_mode);
    }

    let asks = policy(json!({"sessionReplayConsentMode": "Required"}));
    assert_eq!(asks.consent_mode, "RequireExplicit");

    let shop = Some("https://shop.example.com");
    let other = Some("https://other.example.com");
    let one = policy(json!({ "sessionReplayAllowedOrigins": shop }));
    assert!(is_origin_allowed(&one, shop) && !is_origin_allowed(&one, other));
    let none = policy(json!({"sessionReplayAllowedOrigins": { "origin": shop }}));
    assert!(!is_origin_allowed(&none, shop) && !is_origin_allowed(&none, other));
}

#[test]
fn recorder_manifests_and_hashes_are_read_as_node_reads_them() -> TestResult {
    for case in cases("manifests")? {
        assert_eq!(
            json!(validate_manifest(&case["manifest"]).is_some()),
            case["valid"],
            "{}",
            case["manifest"]
        );
    }
    for case in cases("contentHashes")? {
        let hash = derive_recorder_content_hash(text(&case, "integrity")?);
        assert_eq!(json!(hash), case["hash"], "{case}");
    }
    // The hash a request names, as Express's `recorder.:hash.js` reads it.
    assert_eq!(requested_recorder_hash("recorder.abc.js"), Some("abc"));
    for refused in [
        "recorder.js",
        "recorder..js",
        "recorder.a.b.js",
        "loader.abc.js",
        "recorder.abc",
    ] {
        assert_eq!(requested_recorder_hash(refused), None, "{refused}");
    }
    assert!(is_immutable_recorder_hash("AAAAAAAAAA-_bbbb"));
    assert!(!is_immutable_recorder_hash("short"));
    assert!(!is_immutable_recorder_hash("AAAAAAAAAAAA+bbb"));
    assert!(!is_immutable_recorder_hash(&"a".repeat(65)));
    Ok(())
}

#[test]
fn encodings_and_fresh_copies_are_judged_as_node_judges_them() -> TestResult {
    for case in cases("acceptedEncodings")? {
        let encodings = accepted_encodings(case["header"].as_str());
        assert_eq!(json!(encodings), case["encodings"], "{}", case["header"]);
    }
    for case in cases("fresh")? {
        let mut headers = HeaderMap::new();
        for (name, value) in case["headers"].as_object().ok_or("no headers")? {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes())?,
                HeaderValue::from_str(value.as_str().ok_or("not text")?)?,
            );
        }
        let fresh = is_fresh(&headers, text(&case, "etag")?, text(&case, "lastModified")?);
        assert_eq!(json!(fresh), case["fresh"], "{}", case["headers"]);
    }
    // A day's name that is wrong is not read, as `Date.parse` does not.
    let mut headers = HeaderMap::new();
    headers.insert(
        "if-modified-since",
        HeaderValue::from_static("Fri, 13 Dec 2023 10:00:00 GMT"),
    );
    assert!(is_fresh(
        &headers,
        "W/\"1-1\"",
        "Tue, 12 Dec 2023 10:00:00 GMT"
    ));
    Ok(())
}

#[test]
fn user_references_and_targets_are_read_as_node_reads_them() -> TestResult {
    for case in cases("userRefs")? {
        let decoded = decode_uri_component(text(&case, "raw")?);
        assert_eq!(json!(decoded), case["decoded"], "{case}");
    }
    for case in cases("usableUserRefs")? {
        assert_eq!(
            json!(is_usable_user_ref(text(&case, "userRef")?)),
            case["usable"],
            "{case}"
        );
    }
    for case in cases("targetKeys")? {
        let key = target_key(
            TARGET_SECRET,
            text(&case, "projectId")?,
            text(&case, "appIdentifier")?,
            text(&case, "userRef")?,
        );
        assert_eq!(key, text(&case, "key")?, "{case}");
    }
    Ok(())
}

#[test]
fn keys_and_refusals_are_named_as_node_names_them() -> TestResult {
    let at = Utc
        .with_ymd_and_hms(2026, 1, 5, 23, 59, 59)
        .single()
        .ok_or("no such time")?;
    assert_eq!(
        daily_project_byte_key("p1", at),
        "replay:rate:bytes:p1:2026-01-05"
    );
    assert_eq!(
        monthly_application_byte_key("p1", "a1", at),
        "replay:rate:bytes-month:p1:a1:2026-01"
    );
    for (refusal, said) in [
        (
            SessionReplayPolicyRefusal::ProjectNotAllowed,
            "project-not-allowed",
        ),
        (
            SessionReplayPolicyRefusal::ApplicationNotEnabled,
            "application-not-enabled",
        ),
        (
            SessionReplayPolicyRefusal::ApplicationUnknown,
            "application-unknown",
        ),
        (
            SessionReplayPolicyRefusal::PlanNotIncluded,
            "plan-not-included",
        ),
        (
            SessionReplayPolicyRefusal::IdentifierMissing,
            "app-identifier-missing",
        ),
    ] {
        assert_eq!(refusal.as_str(), said);
    }
    // `withJitter`: up to a quarter longer, rounded up.
    for _ in 0..200 {
        let ttl = with_jitter(LAST_SEEN_THROTTLE_SECONDS);
        assert!((60..=75).contains(&ttl), "{ttl}");
    }
    Ok(())
}

/// Policies whose application, once made, is not found again.
#[derive(Debug)]
struct MadeButNotFound;

#[async_trait]
impl SessionReplayPolicySource for MadeButNotFound {
    async fn project_replay(&self, _: &str) -> Result<Option<ProjectReplay>, PolicyReadError> {
        Ok(Some(ProjectReplay {
            is_allowed: true,
            is_in_plan: true,
        }))
    }

    async fn find_application(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<RumApplicationRow>, PolicyReadError> {
        Ok(None)
    }

    async fn create_application(&self, _: &str, _: &str) -> Result<(), PolicyReadError> {
        Ok(())
    }
}

#[tokio::test]
async fn an_application_not_found_once_made_is_unknown_as_node_says() -> TestResult {
    let gate = SessionReplayGate::new(Arc::new(MadeButNotFound), None, ManualClock::new());
    let resolution = gate.resolve_policy("p1", "shop").await?;
    assert!(resolution.policy.is_none());
    assert_eq!(
        resolution.refusal,
        Some(SessionReplayPolicyRefusal::ApplicationUnknown)
    );
    Ok(())
}

#[tokio::test]
async fn a_target_that_cannot_be_consumed_is_not_one_as_node_says() -> TestResult {
    // A client that never connected: Node answers as it does without one.
    let valkey = ValkeyReplay::new(fred::prelude::Builder::default_centralized().build()?);
    assert_eq!(format!("{valkey:?}"), "ValkeyReplay { .. }");
    let (logged, _guard) = Logged::start();
    assert!(!consume_target(Some(&valkey), TARGET_SECRET, "p1", "shop", "user-1").await);
    assert_eq!(
        logged
            .with("SessionReplayTargeting: consumeTarget failed: Valkey is not connected")
            .len(),
        1
    );
    Ok(())
}
