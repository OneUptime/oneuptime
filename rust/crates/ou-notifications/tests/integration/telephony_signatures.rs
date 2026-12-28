//! How calls, texts and their callbacks are signed and checked:
//! Twilio's `X-Twilio-Signature`, Plivo's V3 signature and the SMS and call gateway's
//! dual-lock status callbacks.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::router::verify_sinch_voice_callback_signature;
use ou_notifications::{
    compute_twilio_signature, mask_twilio_account_sid, rewrite_twilio_public_path,
    verify_gateway_status_callback, verify_plivo_v3_signature, verify_twilio_webhook_signature,
    with_twilio_callback_retry_fragment,
};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn params(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    pairs
        .iter()
        .map(|(k, vs)| {
            (
                (*k).to_owned(),
                vs.iter().map(|v| (*v).to_owned()).collect(),
            )
        })
        .collect()
}

fn hmac_sha256_base64(key: &str, data: &str) -> Result<String, hmac::digest::InvalidLength> {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes())?;
    mac.update(data.as_bytes());
    Ok(STANDARD.encode(mac.finalize().into_bytes()))
}

// ---------------------------------------------------------------- Twilio

#[test]
fn twilio_signature_is_hmac_sha1_of_url_and_sorted_parameters() -> TestResult {
    // Parameters sorted by name, each name + value, a name's values in order.
    let form = params(&[
        ("To", &["+1555"]),
        ("CallSid", &["CA1"]),
        ("Digits", &["1", "2"]),
    ]);
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(b"token")?;
    mac.update(
        b"https://oneuptime.example/notification/twilio/voiceCallSidCA1Digits1Digits2To+1555",
    );
    assert_eq!(
        compute_twilio_signature(
            "token",
            "https://oneuptime.example/notification/twilio/voice",
            &form
        ),
        STANDARD.encode(mac.finalize().into_bytes())
    );
    Ok(())
}

#[test]
fn twilio_signature_verifies_against_any_candidate_url() {
    let form = params(&[("CallStatus", &["completed"])]);
    let public = "https://status.example/notification/twilio/call-status".to_owned();
    let signature = compute_twilio_signature("token", &public, &form);
    let candidates = vec!["https://internal/api/notification/x".to_owned(), public];
    assert!(verify_twilio_webhook_signature(
        "token",
        &format!("  {signature} "),
        &candidates,
        &form,
        None,
        None
    ));
    assert!(!verify_twilio_webhook_signature(
        "token",
        &signature,
        &candidates[..1],
        &form,
        None,
        None
    ));
    assert!(!verify_twilio_webhook_signature(
        "other-token",
        &signature,
        &candidates,
        &form,
        None,
        None
    ));
}

#[test]
fn twilio_signature_needs_a_token_and_a_header() {
    let form = BTreeMap::new();
    let url = vec!["https://a.example/cb".to_owned()];
    let signature = compute_twilio_signature("", &url[0], &form);
    assert!(!verify_twilio_webhook_signature(
        "", &signature, &url, &form, None, None
    ));
    assert!(!verify_twilio_webhook_signature(
        "token", "   ", &url, &form, None, None
    ));
}

#[test]
fn twilio_dual_lock_needs_the_url_token_as_well() {
    let form = BTreeMap::new();
    let url = vec!["https://a.example/cb/tok".to_owned()];
    let signature = compute_twilio_signature("token", &url[0], &form);
    let verify = |expected: Option<&str>, presented: Option<&str>| {
        verify_twilio_webhook_signature("token", &signature, &url, &form, expected, presented)
    };
    assert!(verify(Some("tok"), Some("tok")));
    assert!(!verify(Some("tok"), Some("other")));
    assert!(!verify(Some("tok"), None));
    // An empty expected token is a misconfiguration: it never verifies.
    assert!(!verify(Some(""), Some("")));
}

#[test]
fn twilio_account_sid_is_masked_to_its_prefix_and_last_four() {
    // concat! keeps GitHub's secret scanning from reading these test values as real account SIDs.
    assert_eq!(
        mask_twilio_account_sid(concat!("AC", "0123456789abcdef0123456789ab1234")),
        "AC…1234"
    );
    assert_eq!(
        mask_twilio_account_sid(concat!(" AC", "0123456789abcdef0123456789ab1234\n")),
        "AC…1234"
    );
    assert_eq!(
        mask_twilio_account_sid("AC123"),
        "invalid Twilio account SID"
    );
}

#[test]
fn internal_notification_paths_are_rewritten_to_public_ones() {
    assert_eq!(
        rewrite_twilio_public_path("/api/notification"),
        "/notification"
    );
    assert_eq!(
        rewrite_twilio_public_path("/api/notification/twilio/voice"),
        "/notification/twilio/voice"
    );
    assert_eq!(
        rewrite_twilio_public_path("/api/notification?x=1"),
        "/notification?x=1"
    );
    assert_eq!(rewrite_twilio_public_path("/api/other"), "/api/other");
}

#[test]
fn status_callbacks_ask_twilio_to_retry_unless_a_fragment_is_set() {
    assert_eq!(
        with_twilio_callback_retry_fragment("https://a.example/cb"),
        "https://a.example/cb#rc=3&rp=ct,5xx"
    );
    assert_eq!(
        with_twilio_callback_retry_fragment("https://a.example/cb#rc=1"),
        "https://a.example/cb#rc=1"
    );
}

// ---------------------------------------------------------------- Plivo V3

#[test]
fn plivo_v3_signs_origin_path_sorted_query_and_nonce() -> TestResult {
    // Node PlivoWebhookSignature.ts: the query sorted by key then value, "k=v" joined by "&".
    let url = "https://Hooks.Example.com:443/plivo/status?b=2&a=9&a=1";
    let expected = hmac_sha256_base64(
        "token",
        "https://hooks.example.com/plivo/status?a=1&a=9&b=2.n-1",
    )?;
    assert!(verify_plivo_v3_signature(
        "token",
        url,
        &BTreeMap::new(),
        "n-1",
        &expected
    ));
    Ok(())
}

#[test]
fn plivo_v3_signs_a_posts_sorted_parameters() -> TestResult {
    // Each key + value, a key's values sorted, keys sorted, no separator.
    let form = params(&[
        ("To", &["+1555"]),
        ("CallUUID", &["u-1"]),
        ("Digits", &["9", "1"]),
    ]);
    let expected = hmac_sha256_base64(
        "token",
        "https://a.example/plivo/answer?CallUUIDu-1Digits1Digits9To+1555.nonce",
    )?;
    assert!(verify_plivo_v3_signature(
        "token",
        "https://a.example/plivo/answer",
        &form,
        "nonce",
        &expected
    ));
    // A parameter with no values adds nothing.
    let with_empty = params(&[("Empty", &[]), ("To", &["+1555"])]);
    let expected_empty =
        hmac_sha256_base64("token", "https://a.example/plivo/answer?To+1555.nonce")?;
    assert!(verify_plivo_v3_signature(
        "token",
        "https://a.example/plivo/answer",
        &with_empty,
        "nonce",
        &expected_empty
    ));
    Ok(())
}

/// The examples Plivo tests its own SDK with (`plivo-python`'s `test_signature.py`).
#[test]
fn plivo_v3_signatures_are_the_ones_plivo_makes() {
    let form = params(&[("CallUUID", &["abc"]), ("From", &["14155550100"])]);
    for (url, form, signature) in [
        (
            "https://example.com/answer?b=2&a=1",
            &BTreeMap::new(),
            "HluExHgAFlS85zbkyPGdu74LyNEfFDqs60mE34TFbdQ=",
        ),
        (
            "https://example.com/answer?b=2&a=1",
            &form,
            "ZzLkHpmvSRaYNUSnpb5wXY5X9Y+RD572Fu5BPX8nVsM=",
        ),
        (
            "http://example.com/answer",
            &form,
            "Fu/TqrInsE+jdOWvNgZVOs71Yq4gJ/JCzPUoDNA4pF8=",
        ),
    ] {
        assert!(
            verify_plivo_v3_signature(
                "test-auth-token",
                url,
                form,
                "12345678901234567890",
                signature
            ),
            "{url} with {} parameters",
            form.len()
        );
    }
}

#[test]
fn plivo_v3_header_may_hold_several_signatures() -> TestResult {
    let expected = hmac_sha256_base64("token", "https://a.example/cb.nonce")?;
    let header = format!("old-signature, {expected} ,");
    assert!(verify_plivo_v3_signature(
        "token",
        "https://a.example/cb",
        &BTreeMap::new(),
        "nonce",
        &header
    ));
    assert!(!verify_plivo_v3_signature(
        "token",
        "https://a.example/cb",
        &BTreeMap::new(),
        "nonce",
        "old-signature, other"
    ));
    Ok(())
}

#[test]
fn plivo_v3_trims_and_needs_a_token_nonce_signature_and_url() -> TestResult {
    let expected = hmac_sha256_base64("token", "https://a.example/cb.nonce")?;
    let verify = |token: &str, url: &str, nonce: &str, header: &str| {
        verify_plivo_v3_signature(token, url, &BTreeMap::new(), nonce, header)
    };
    assert!(verify(
        " token ",
        "https://a.example/cb",
        " nonce ",
        &format!(" {expected} ")
    ));
    assert!(!verify("", "https://a.example/cb", "nonce", &expected));
    assert!(!verify("token", "https://a.example/cb", " ", &expected));
    assert!(!verify("token", "https://a.example/cb", "nonce", ""));
    assert!(!verify("token", "not a url", "nonce", &expected));
    Ok(())
}

// ---------------------------------------------------------------- gateway callbacks

/// The signed request Sinch's documentation shows, whose scheme it writes in small letters.
#[test]
fn a_callback_signed_as_sinch_signs_it_is_taken() {
    let body = r#"{"event":"ace","callid":"822aa4b7-05b4-4d83-87c7-1f835ee0b6f6_257","timestamp":"2014-09-24T10:59:41Z","version":1}"#;
    let is_sinch_s = |body: &str, authorization: &str| {
        verify_sinch_voice_callback_signature(
            "POST",
            "/sinch/callback/ace",
            body,
            "application/json",
            Some("2014-09-24T10:59:41Z"),
            Some(authorization),
            "669E367E-6BBA-48AB-AF15-266871C28135",
            "BeIukql3pTKJ8RGL5zo0DA==",
        )
    };
    let signed =
        "669E367E-6BBA-48AB-AF15-266871C28135:Tg6fMyo8mj9pYfWQ9ssbx3Tc1BNC87IEygAfLbJqZb4=";
    assert!(is_sinch_s(body, &format!("application {signed}")));
    assert!(is_sinch_s(body, &format!("Application {signed}")));
    assert!(!is_sinch_s(body, &format!("Bearer {signed}")));
    assert!(!is_sinch_s(body, signed));
    assert!(!is_sinch_s("{}", &format!("application {signed}")));
}

#[test]
fn gateway_status_callback_needs_both_the_url_token_and_the_signature() {
    let body = br#"{"id":"m-1","status":"delivered"}"#;
    let signature = sign_oneuptime_webhook("gateway-secret", body);
    assert!(verify_gateway_status_callback(
        "gateway-secret",
        &signature,
        body,
        "url-token",
        "url-token"
    ));
    assert!(!verify_gateway_status_callback(
        "gateway-secret",
        &signature,
        body,
        "url-token",
        "other"
    ));
    assert!(!verify_gateway_status_callback(
        "gateway-secret",
        &signature,
        body,
        "",
        ""
    ));
    assert!(!verify_gateway_status_callback(
        "other-secret",
        &signature,
        body,
        "url-token",
        "url-token"
    ));
}
