//! Browser Web Push and UnifiedPush: the subscriptions taken, the RFC 8291 / RFC 8188
//! `aes128gcm` encryption a device can read, the VAPID authorization, and how push
//! services' answers are read — against local fake push services.
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use crate::support::{refused_url, Answer, FakeServer, TestResult};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
use aws_lc_rs::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, ECDH_P256};
use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    self, EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_markdown::TRUNCATED_TEXT_NOTE;
use ou_notifications::push_support::{
    send_push_to_device, DevicePushMessage, VapidKeyPair, DEFAULT_WEB_PUSH_BADGE,
    DEFAULT_WEB_PUSH_ICON,
};
use ou_notifications::{
    build_vapid_authorization, encrypt_rfc8291_aes128gcm, is_allowed_web_push_endpoint,
    parse_unified_push_subscription, send_unified_push, send_web_push, ExpoPushClient,
    MessagingError, PushDeliveryLevel, PushEndpointOutcome, UnifiedPushDeviceKeys,
    UnifiedPushSubscription,
};
use serde_json::{json, Value};

/// Whom the push services are told sends.
const VAPID_SUBJECT: &str = "https://oneuptime.example.com";

type BoxError = Box<dyn std::error::Error>;

fn vapid_key() -> Result<Vec<u8>, BoxError> {
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())?;
    Ok(pkcs8.as_ref().to_vec())
}

fn is_validation(result: &Result<impl std::fmt::Debug, MessagingError>, words: &str) -> bool {
    matches!(result, Err(MessagingError::Validation(m)) if m.contains(words))
}

fn is_crypto(result: &Result<impl std::fmt::Debug, MessagingError>) -> bool {
    matches!(result, Err(MessagingError::Crypto(_)))
}

// ---------------------------------------------------------------- RFC 8291 records

fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let prk = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, salt), ikm);
    let mut expand = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, prk.as_ref()));
    expand.update(info);
    expand.update(&[1]);
    expand.sign().as_ref()[..len].to_vec()
}

/// An RFC 8291 message for `device` whose one record is `record` as it is: padding,
/// delimiter and all.
fn encrypt_record(device: &UnifiedPushDeviceKeys, record: &[u8]) -> Result<Vec<u8>, BoxError> {
    let ephemeral = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new())?;
    let as_pub = ephemeral.compute_public_key()?.as_ref().to_vec();
    let ecdh_secret = agree_ephemeral(
        ephemeral,
        UnparsedPublicKey::new(&ECDH_P256, &device.public_key),
        aws_lc_rs::error::Unspecified,
        |shared| Ok(shared.to_vec()),
    )?;
    let salt = [7u8; 16];
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(&device.public_key);
    key_info.extend_from_slice(&as_pub);
    let ikm = hkdf(&device.auth_secret, &ecdh_secret, &key_info, 32);
    let cek = hkdf(&salt, &ikm, b"Content-Encoding: aes128gcm\0", 16);
    let nonce =
        <[u8; 12]>::try_from(hkdf(&salt, &ikm, b"Content-Encoding: nonce\0", 12).as_slice())?;
    let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &cek)?);
    let mut sealed = record.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut sealed,
    )?;
    let mut wire = salt.to_vec();
    wire.extend_from_slice(&4096u32.to_be_bytes());
    wire.push(65);
    wire.extend_from_slice(&as_pub);
    wire.extend_from_slice(&sealed);
    Ok(wire)
}

#[test]
fn device_keys_are_a_p256_point_and_a_16_byte_secret() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    assert_eq!(device.public_key.len(), 65);
    assert_eq!(device.public_key[0], 0x04);
    assert_eq!(URL_SAFE_NO_PAD.decode(&device.p256dh)?, device.public_key);
    assert_eq!(URL_SAFE_NO_PAD.decode(&device.auth)?, device.auth_secret);
    Ok(())
}

#[test]
fn encrypted_payload_is_read_by_its_device_only() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let other = UnifiedPushDeviceKeys::generate()?;
    let wire = encrypt_rfc8291_aes128gcm(b"page: API down", &device.p256dh, &device.auth, None)?;
    assert_eq!(device.decrypt_rfc8291_aes128gcm(&wire)?, b"page: API down");
    assert!(is_crypto(&other.decrypt_rfc8291_aes128gcm(&wire)));
    Ok(())
}

#[test]
fn encryption_header_is_salt_record_size_and_sender_key() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let wire = encrypt_rfc8291_aes128gcm(b"hello", &device.p256dh, &device.auth, Some([9u8; 16]))?;
    assert_eq!(&wire[..16], &[9u8; 16]);
    assert_eq!(&wire[16..20], &4096u32.to_be_bytes());
    assert_eq!(wire[20], 65);
    assert_eq!(wire[21], 0x04);
    assert_eq!(wire.len(), 86 + 5 + 1 + 16);
    Ok(())
}

#[test]
fn a_payload_over_one_4096_byte_record_has_a_record_size_to_fit_it() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let payload = vec![b'x'; 5_000];
    let wire = encrypt_rfc8291_aes128gcm(&payload, &device.p256dh, &device.auth, None)?;
    assert_eq!(&wire[16..20], &(5_000u32 + 1 + 16).to_be_bytes());
    assert_eq!(device.decrypt_rfc8291_aes128gcm(&wire)?, payload);
    Ok(())
}

#[test]
fn record_padding_after_the_delimiter_is_dropped() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let wire = encrypt_record(&device, b"padded\x02\x00\x00\x00")?;
    assert_eq!(device.decrypt_rfc8291_aes128gcm(&wire)?, b"padded");
    Ok(())
}

#[test]
fn a_record_without_its_last_record_delimiter_is_refused() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    for record in [&b"no delimiter\x01"[..], &b"\x00\x00\x00"[..]] {
        let wire = encrypt_record(&device, record)?;
        assert!(matches!(
            device.decrypt_rfc8291_aes128gcm(&wire),
            Err(MessagingError::Crypto(m)) if m.contains("delimiter")
        ));
    }
    Ok(())
}

#[test]
fn a_truncated_or_malformed_message_is_refused() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let wire = encrypt_rfc8291_aes128gcm(b"hello", &device.p256dh, &device.auth, None)?;
    assert!(is_validation(
        &device.decrypt_rfc8291_aes128gcm(&wire[..102]),
        "truncated"
    ));
    let mut wrong_key_length = wire.clone();
    wrong_key_length[20] = 33;
    assert!(is_validation(
        &device.decrypt_rfc8291_aes128gcm(&wrong_key_length),
        "65-byte"
    ));
    let mut tampered = wire.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(is_crypto(&device.decrypt_rfc8291_aes128gcm(&tampered)));
    let mut off_curve = wire;
    off_curve[22..86].fill(0);
    assert!(matches!(
        device.decrypt_rfc8291_aes128gcm(&off_curve),
        Err(MessagingError::Crypto(m)) if m.contains("ECDH")
    ));
    Ok(())
}

#[test]
fn encryption_needs_a_device_key_and_secret_that_are_one() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let short_key = URL_SAFE_NO_PAD.encode([4u8; 33]);
    let off_curve = URL_SAFE_NO_PAD.encode({
        let mut point = [0u8; 65];
        point[0] = 4;
        point
    });
    let short_auth = URL_SAFE_NO_PAD.encode([1u8; 8]);
    let encrypt = |p256dh: &str, auth: &str| encrypt_rfc8291_aes128gcm(b"x", p256dh, auth, None);
    assert!(is_validation(
        &encrypt(" ", &device.auth),
        "must not be empty"
    ));
    assert!(is_validation(
        &encrypt("not*base64", &device.auth),
        "base64url"
    ));
    assert!(is_validation(&encrypt(&short_key, &device.auth), "65-byte"));
    assert!(is_validation(
        &encrypt(&device.p256dh, &short_auth),
        "16 bytes"
    ));
    assert!(matches!(
        encrypt(&off_curve, &device.auth),
        Err(MessagingError::Crypto(m)) if m.contains("ECDH")
    ));
    // Padding a base64url value with '=' is taken.
    assert!(encrypt(&format!("{}=", device.p256dh), &device.auth).is_ok());
    Ok(())
}

// ---------------------------------------------------------------- UnifiedPush subscriptions

fn subscription_json(endpoint: &str, device: &UnifiedPushDeviceKeys) -> Value {
    json!({ "endpoint": endpoint, "keys": { "p256dh": device.p256dh, "auth": device.auth } })
}

#[test]
fn unified_push_subscription_is_read_and_checked() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let mut raw = subscription_json(" https://ntfy.example/up/abc ", &device);
    raw["distributor"] = json!(" ntfy ");
    raw["keys"]["p256dh"] = json!(format!(" {} ", device.p256dh));
    let subscription = parse_unified_push_subscription(&raw.to_string())?;
    assert_eq!(
        subscription,
        UnifiedPushSubscription {
            endpoint: "https://ntfy.example/up/abc".to_owned(),
            p256dh: device.p256dh.clone(),
            auth: device.auth.clone(),
            distributor: Some("ntfy".to_owned()),
        }
    );
    raw["distributor"] = json!("  ");
    assert_eq!(
        parse_unified_push_subscription(&raw.to_string())?.distributor,
        None
    );
    Ok(())
}

#[test]
fn unified_push_subscription_refuses_what_cannot_be_pushed_to() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let good = subscription_json("http://10.0.0.5:8080/up", &device);
    assert!(parse_unified_push_subscription(&good.to_string()).is_ok());
    let with = |pointer: &str, value: Value| -> String {
        let mut raw = good.clone();
        if let Some(slot) = raw.pointer_mut(pointer) {
            *slot = value;
        }
        raw.to_string()
    };
    let mut off_curve = [0u8; 65];
    off_curve[0] = 4;
    let cases = [
        ("{".to_owned(), "valid JSON"),
        (with("/endpoint", json!("  ")), "missing endpoint"),
        (with("/endpoint", json!(42)), "missing endpoint"),
        (with("/endpoint", json!("not a url")), "not a valid URL"),
        (
            with("/endpoint", json!("ftp://up.example/x")),
            "http or https",
        ),
        (
            with("/endpoint", json!("https://u:p@up.example/x")),
            "credentials",
        ),
        (
            with("/endpoint", json!("https://u@up.example/x")),
            "credentials",
        ),
        (with("/keys/p256dh", Value::Null), "keys.p256dh"),
        (with("/keys/auth", Value::Null), "keys.auth"),
        (with("/keys/p256dh", json!("")), "must not be empty"),
        (
            with("/keys/p256dh", json!(URL_SAFE_NO_PAD.encode([4u8; 64]))),
            "65-byte",
        ),
        (
            with("/keys/p256dh", json!(URL_SAFE_NO_PAD.encode([5u8; 65]))),
            "65-byte",
        ),
        (
            with("/keys/p256dh", json!(URL_SAFE_NO_PAD.encode(off_curve))),
            "curve point",
        ),
        (with("/keys/auth", json!("@@")), "base64url"),
        (
            with("/keys/auth", json!(URL_SAFE_NO_PAD.encode([1u8; 15]))),
            "16 bytes",
        ),
    ];
    for (raw, words) in cases {
        let parsed = parse_unified_push_subscription(&raw);
        assert!(is_validation(&parsed, words), "{raw}: {parsed:?}");
    }
    Ok(())
}

// ---------------------------------------------------------------- Web Push allowlist and VAPID

#[test]
fn web_push_goes_only_to_the_browsers_push_services() {
    for allowed in [
        "https://fcm.googleapis.com/fcm/send/abc",
        "https://updates.push.services.mozilla.com/wpush/v2/abc",
        "https://android.googleapis.com/gcm/send/abc",
        "https://jmt17.google.com/fcm/send/abc",
        "https://wns2-par02p.notify.windows.com/w/?token=abc",
        "https://web.push.apple.com/abc",
        "https://web.push.apple.com./abc",
        " https://FCM.googleapis.com/fcm/send/abc ",
    ] {
        assert!(is_allowed_web_push_endpoint(allowed), "{allowed}");
    }
    for refused in [
        "not a url",
        "http://fcm.googleapis.com/fcm/send/abc",
        "https://fcm.googleapis.com:8443/fcm/send/abc",
        "https://user:pw@fcm.googleapis.com/fcm/send/abc",
        "https://evil.example/fcm.googleapis.com",
        "https://notfcm.googleapis.com.evil.example/x",
        "https://eviljmt17.google.com/fcm/send/x",
        "https://jmt17.google.com.attacker.example/fcm/send/x",
        "https://xpush.apple.com/abc",
    ] {
        assert!(!is_allowed_web_push_endpoint(refused), "{refused}");
    }
}

#[test]
fn vapid_authorization_is_an_es256_jwt_for_the_push_services_origin() -> TestResult {
    let key = vapid_key()?;
    let header = build_vapid_authorization(
        "https://fcm.googleapis.com/fcm/send/abc",
        "mailto:ops@oneuptime.example",
        &key,
        1_700_000_000,
    )?;
    let (jwt, public_key) = header
        .strip_prefix("vapid t=")
        .and_then(|rest| rest.split_once(", k="))
        .ok_or("vapid t=…, k=…")?;
    let public_key = URL_SAFE_NO_PAD.decode(public_key)?;
    assert_eq!(
        public_key,
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &key)?
            .public_key()
            .as_ref()
    );
    let (signing_input, signature_b64) = jwt.rsplit_once('.').ok_or("signed JWT")?;
    signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public_key).verify(
        signing_input.as_bytes(),
        &URL_SAFE_NO_PAD.decode(signature_b64)?,
    )?;
    let (head, claims) = signing_input.split_once('.').ok_or("header.claims")?;
    let head: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(head)?)?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims)?)?;
    assert_eq!(head, json!({ "typ": "JWT", "alg": "ES256" }));
    assert_eq!(
        claims,
        json!({
            "aud": "https://fcm.googleapis.com",
            "exp": 1_700_000_000 + 12 * 3_600,
            "sub": "mailto:ops@oneuptime.example"
        })
    );
    Ok(())
}

#[test]
fn vapid_needs_an_endpoint_url_and_a_p256_key() -> TestResult {
    let key = vapid_key()?;
    assert!(is_validation(
        &build_vapid_authorization("not a url", "mailto:a@b.c", &key, 0),
        ""
    ));
    assert!(matches!(
        build_vapid_authorization("https://fcm.googleapis.com/x", "mailto:a@b.c", b"not a key", 0),
        Err(MessagingError::Crypto(m)) if m.contains("VAPID")
    ));
    Ok(())
}

// ---------------------------------------------------------------- sending

#[tokio::test]
async fn web_push_is_encrypted_for_the_browser_and_authorized_by_vapid() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(201, "")]).await?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let outcome = send_web_push(
        &format!("{}/push/abc", server.base),
        &device.p256dh,
        &device.auth,
        br#"{"title":"Incident #7"}"#,
        "mailto:ops@oneuptime.example",
        &vapid_key()?,
        false,
        "high",
    )
    .await?;
    assert_eq!(outcome, PushEndpointOutcome::Delivered);
    let request = server.request(0)?;
    assert_eq!(request.path, "/push/abc");
    assert!(request.header("authorization").starts_with("vapid t="));
    assert_eq!(request.header("content-encoding"), "aes128gcm");
    assert_eq!(request.header("content-type"), "application/octet-stream");
    assert_eq!(request.header("ttl"), "86400");
    assert_eq!(request.header("urgency"), "high");
    assert_eq!(
        device.decrypt_rfc8291_aes128gcm(&request.body)?,
        br#"{"title":"Incident #7"}"#
    );
    Ok(())
}

#[tokio::test]
async fn a_gone_browser_subscription_is_to_be_removed() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let key = vapid_key()?;
    for status in [404, 410] {
        let server = FakeServer::start(vec![Answer::new(status, "")]).await?;
        let outcome = send_web_push(
            &server.base,
            &device.p256dh,
            &device.auth,
            b"x",
            "mailto:a@b.c",
            &key,
            false,
            "normal",
        )
        .await?;
        assert_eq!(
            outcome,
            PushEndpointOutcome::UnverifySubscription(status),
            "HTTP {status}"
        );
    }
    let server = FakeServer::start(vec![
        Answer::json(413, &json!({ "message": "Payload Too Large" })),
        Answer::json(400, &json!({ "reason": "BadDeviceToken" })),
        Answer::new(400, "<html>Bad Request</html>"),
        Answer::json(400, &json!({ "errno": 104 })),
    ])
    .await?;
    let send = || {
        send_web_push(
            &server.base,
            &device.p256dh,
            &device.auth,
            b"x",
            "mailto:a@b.c",
            &key,
            false,
            "normal",
        )
    };
    let refused = send().await;
    assert!(
        matches!(
            &refused,
            Err(MessagingError::Provider { provider, status_code: 413, tries: 1, message, .. })
                if provider == "WebPush" && message == "Payload Too Large"
        ),
        "{refused:?}"
    );
    let reason = send().await.err().ok_or("reason refusal")?;
    assert_eq!(
        reason.to_string(),
        "WebPush returned HTTP 400: BadDeviceToken"
    );
    let html = send().await.err().ok_or("html refusal")?;
    assert_eq!(html.to_string(), "WebPush returned HTTP 400.");
    let no_words = send().await.err().ok_or("json without words")?;
    assert_eq!(no_words.to_string(), "WebPush returned HTTP 400.");
    Ok(())
}

#[tokio::test]
async fn web_push_is_refused_before_sending_what_cannot_be_sent() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(201, "")]).await?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let key = vapid_key()?;
    let not_allowed = send_web_push(
        &server.base,
        &device.p256dh,
        &device.auth,
        b"x",
        "mailto:a@b.c",
        &key,
        true,
        "normal",
    )
    .await;
    assert!(is_validation(
        &not_allowed,
        "not on an allowed browser push service"
    ));
    let bad_device = send_web_push(
        &server.base,
        "",
        &device.auth,
        b"x",
        "mailto:a@b.c",
        &key,
        false,
        "normal",
    )
    .await;
    assert!(is_validation(&bad_device, "p256dh"));
    let bad_vapid = send_web_push(
        &server.base,
        &device.p256dh,
        &device.auth,
        b"x",
        "mailto:a@b.c",
        b"nope",
        false,
        "normal",
    )
    .await;
    assert!(matches!(bad_vapid, Err(MessagingError::Crypto(_))));
    assert_eq!(server.hits(), 0);
    let unreachable = send_web_push(
        &refused_url().await?,
        &device.p256dh,
        &device.auth,
        b"x",
        "mailto:a@b.c",
        &key,
        false,
        "normal",
    )
    .await;
    assert!(matches!(unreachable, Err(MessagingError::NotReached(_))));
    Ok(())
}

fn loopback_unified_push_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1")
            .into_iter()
            .chain(AllowlistEntry::parse("localhost"))
            .chain(AllowlistEntry::parse("distributor.pinned.test"))
            .collect(),
        ..SsrfPolicy::default()
    }
}

#[tokio::test]
async fn unified_push_is_encrypted_for_the_device_with_its_urgency() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(201, "")]).await?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let subscription = parse_unified_push_subscription(
        &subscription_json(&format!("{}/up/abc", server.base), &device).to_string(),
    )?;
    let policy = loopback_unified_push_policy();
    let outcome = send_unified_push(
        &policy,
        &subscription,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        b"page: API down",
        "high",
    )
    .await?;
    assert_eq!(outcome, PushEndpointOutcome::Delivered);
    let request = server.request(0)?;
    assert_eq!(request.path, "/up/abc");
    assert_eq!(request.header("urgency"), "high");
    assert_eq!(request.header("ttl"), "86400");
    assert_eq!(request.header("content-encoding"), "aes128gcm");
    assert_eq!(
        device.decrypt_rfc8291_aes128gcm(&request.body)?,
        b"page: API down"
    );
    Ok(())
}

#[tokio::test]
async fn unified_push_answers_are_read_as_web_pushs() -> TestResult {
    let device = UnifiedPushDeviceKeys::generate()?;
    let policy = loopback_unified_push_policy();
    let loopback = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let subscription_at = |endpoint: String| UnifiedPushSubscription {
        endpoint,
        p256dh: device.p256dh.clone(),
        auth: device.auth.clone(),
        distributor: None,
    };
    let gone = FakeServer::start(vec![Answer::new(410, "")]).await?;
    assert_eq!(
        send_unified_push(
            &policy,
            &subscription_at(gone.base.clone()),
            loopback.clone(),
            b"x",
            "normal",
        )
        .await?,
        PushEndpointOutcome::UnverifySubscription(410)
    );
    let failing = FakeServer::start(vec![
        Answer::json(400, &json!({ "message": "internal host 10.0.0.7" })),
        Answer::new(500, "distributor down"),
    ])
    .await?;
    let refused_json = send_unified_push(
        &policy,
        &subscription_at(failing.base.clone()),
        loopback.clone(),
        b"x",
        "normal",
    )
    .await
    .err()
    .ok_or("unified push refusal")?;
    assert_eq!(refused_json.to_string(), "UnifiedPush returned HTTP 400.");
    let refused_500 = send_unified_push(
        &policy,
        &subscription_at(failing.base.clone()),
        loopback.clone(),
        b"x",
        "normal",
    )
    .await;
    assert!(
        matches!(
            &refused_500,
            Err(MessagingError::Provider { provider, status_code: 500, message, .. })
                if provider == "UnifiedPush" && message.is_empty()
        ),
        "{refused_500:?}"
    );
    assert!(matches!(
        send_unified_push(
            &policy,
            &subscription_at(refused_url().await?.to_string()),
            loopback.clone(),
            b"x",
            "normal",
        )
        .await,
        Err(MessagingError::NotReached(_))
    ));
    let mut broken = subscription_at(gone.base.clone());
    broken.auth = "short".to_owned();
    assert!(
        send_unified_push(&policy, &broken, loopback, b"x", "normal")
            .await
            .is_err()
    );
    assert_eq!(gone.hits(), 1);
    Ok(())
}

/// A user-chosen UnifiedPush server's refusal body is read up to a megabyte and never repeated.
#[tokio::test]
async fn unified_push_reads_no_more_than_the_first_megabyte_of_an_answer() -> TestResult {
    let megabyte = 1024 * 1024;
    let server = FakeServer::start(vec![Answer::new(400, "x".repeat(2 * megabyte))]).await?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let subscription = parse_unified_push_subscription(
        &subscription_json(&format!("{}/up/abc", server.base), &device).to_string(),
    )?;
    let refused = send_unified_push(
        &loopback_unified_push_policy(),
        &subscription,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        b"page: API down",
        "high",
    )
    .await;
    let Err(MessagingError::Provider {
        provider,
        status_code: 400,
        message,
        ..
    }) = refused
    else {
        return Err("the distributor's refusal was not told".into());
    };
    assert_eq!(provider, "UnifiedPush");
    assert!(message.is_empty(), "{message}");
    Ok(())
}

#[tokio::test]
async fn unified_push_enforces_ssrf_and_pins_dns_to_validated_ips() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(201, ""),
        Answer::new(302, "").with_header("location", "http://169.254.169.254/latest/meta-data"),
    ])
    .await?;
    let port = url::Url::parse(&server.base)?
        .port()
        .ok_or("missing fake server port")?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let pinned_sub = UnifiedPushSubscription {
        endpoint: format!("http://distributor.pinned.test:{port}/up/pinned"),
        p256dh: device.p256dh.clone(),
        auth: device.auth.clone(),
        distributor: None,
    };

    // Default SSRF policy rejects loopback and cloud metadata IPs before connecting.
    let strict = SsrfPolicy::default();
    for ips in [
        vec![],
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
    ] {
        let err = send_unified_push(&strict, &pinned_sub, ips.clone(), b"blocked", "high").await;
        assert!(
            matches!(err, Err(MessagingError::SsrfBlocked(_))),
            "expected SsrfBlocked for ips {ips:?}, got {err:?}"
        );
    }
    assert_eq!(server.hits(), 0);

    // Even under an allowlisted policy, an empty IP list for a domain must be refused.
    let allowlisted = loopback_unified_push_policy();
    let empty_err = send_unified_push(&allowlisted, &pinned_sub, vec![], b"blocked", "high").await;
    assert!(
        matches!(empty_err, Err(MessagingError::SsrfBlocked(_))),
        "expected SsrfBlocked for empty domain IPs, got {empty_err:?}"
    );
    assert_eq!(server.hits(), 0);

    // Unresolvable `.test` domain pinned to `127.0.0.1` connects strictly to the pinned IP!
    let outcome = send_unified_push(
        &allowlisted,
        &pinned_sub,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        b"pinned-payload",
        "high",
    )
    .await?;
    assert_eq!(outcome, PushEndpointOutcome::Delivered);
    let req = server.request(0)?;
    assert_eq!(req.path, "/up/pinned");
    assert_eq!(
        device.decrypt_rfc8291_aes128gcm(&req.body)?,
        b"pinned-payload"
    );

    // Redirects (302) are never followed.
    let redirect_err = send_unified_push(
        &allowlisted,
        &pinned_sub,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        b"redirect-test",
        "normal",
    )
    .await;
    assert!(
        matches!(
            redirect_err,
            Err(MessagingError::Provider {
                status_code: 302,
                ..
            })
        ),
        "expected non-redirected 302 provider error, got {redirect_err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn web_push_carries_tag_icon_badge_and_require_interaction() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(201, ""), Answer::new(201, "")]).await?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let vapid_pkcs8 = vapid_key()?;
    let vapid_pair = VapidKeyPair {
        public_key: String::new(),
        private_key: String::new(),
        pkcs8_der: vapid_pkcs8,
    };
    let expo = ExpoPushClient::new(
        "http://127.0.0.1:9/send",
        "http://127.0.0.1:9/receipts",
        None,
    );
    let local_ssrf = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };

    let web_sub = json!({
        "endpoint": format!("{}/web/push", server.base),
        "keys": { "p256dh": device.p256dh, "auth": device.auth },
    })
    .to_string();

    // 1. Web Push with explicit tag, custom icon/badge, and requireInteraction=true.
    let explicit_web = send_push_to_device(
        &DevicePushMessage {
            device_token: &web_sub,
            device_type: Some("web"),
            title: "New Incident #7: DB down",
            body: "A new incident has been created.",
            url: Some("https://oneuptime.example.com/dashboard/p/incidents/i"),
            level: PushDeliveryLevel::Critical,
            sound_name: None,
            volume: None,
            category_id: None,
            data: BTreeMap::from([("type".to_owned(), "incident-created".to_owned())]),
            tag: Some("incident-created"),
            icon: Some("/custom/icon.png"),
            badge: Some("/custom/badge.png"),
            require_interaction: true,
        },
        &expo,
        Some(&vapid_pair),
        VAPID_SUBJECT,
        false,
        &local_ssrf,
    )
    .await;
    assert!(explicit_web.accepted, "{explicit_web:?}");
    let web_body_0: Value =
        serde_json::from_slice(&device.decrypt_rfc8291_aes128gcm(&server.request(0)?.body)?)?;
    assert_eq!(web_body_0["title"], "New Incident #7: DB down");
    assert_eq!(web_body_0["tag"], "incident-created");
    assert_eq!(web_body_0["icon"], "/custom/icon.png");
    assert_eq!(web_body_0["badge"], "/custom/badge.png");
    assert_eq!(web_body_0["requireInteraction"], true);
    assert_eq!(web_body_0["actions"], json!([]));
    assert_eq!(
        web_body_0["url"],
        "https://oneuptime.example.com/dashboard/p/incidents/i"
    );

    // 2. Web Push with defaults (Node PushNotificationUtil.applyDefaults + sendWebPushNotification).
    let default_web = send_push_to_device(
        &DevicePushMessage {
            device_token: &web_sub,
            device_type: Some("web"),
            title: "Added as Owner",
            body: "You own this.",
            url: None,
            level: PushDeliveryLevel::Standard,
            sound_name: None,
            volume: None,
            category_id: None,
            data: BTreeMap::new(),
            tag: None,
            icon: None,
            badge: None,
            require_interaction: false,
        },
        &expo,
        Some(&vapid_pair),
        VAPID_SUBJECT,
        false,
        &local_ssrf,
    )
    .await;
    assert!(default_web.accepted, "{default_web:?}");
    let web_body_1: Value =
        serde_json::from_slice(&device.decrypt_rfc8291_aes128gcm(&server.request(1)?.body)?)?;
    // A push without a tag takes no other's place but one with the same title.
    assert_eq!(web_body_1["tag"], web_body_1["title"]);
    assert_eq!(web_body_1["icon"], DEFAULT_WEB_PUSH_ICON);
    assert_eq!(web_body_1["badge"], DEFAULT_WEB_PUSH_BADGE);
    assert_eq!(web_body_1["requireInteraction"], false);
    assert_eq!(web_body_1["actions"], json!([]));
    Ok(())
}

/// A push to a phone with a push app, as the app reads it once it is decrypted, and how many bytes
/// its push app was given.
async fn as_the_app_reads_it(message: DevicePushMessage<'_>) -> Result<(Value, usize), BoxError> {
    let server = FakeServer::start(vec![Answer::new(201, "")]).await?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let subscription = subscription_json(&format!("{}/up/push", server.base), &device).to_string();
    let sent = send_push_to_device(
        &DevicePushMessage {
            device_token: &subscription,
            device_type: Some("unifiedpush"),
            ..message
        },
        &ExpoPushClient::new("http://127.0.0.1:1", "http://127.0.0.1:1", None),
        None,
        VAPID_SUBJECT,
        false,
        &loopback_unified_push_policy(),
    )
    .await;
    assert!(sent.accepted, "{sent:?}");
    let taken = server.request(0)?.body;
    let read = serde_json::from_slice(&device.decrypt_rfc8291_aes128gcm(&taken)?)?;
    Ok((read, taken.len()))
}

/// A critical on-call page, for a person who chose the klaxon.
fn critical_page<'a>(title: &'a str, body: &'a str, url: &'a str) -> DevicePushMessage<'a> {
    DevicePushMessage {
        device_token: "",
        device_type: None,
        title,
        body,
        url: Some(url),
        level: PushDeliveryLevel::Critical,
        sound_name: Some("klaxon"),
        volume: None,
        category_id: Some("ON_CALL_PAGE"),
        data: BTreeMap::from([("type".to_owned(), "on-call-page".to_owned())]),
        tag: None,
        icon: None,
        badge: None,
        require_interaction: true,
    }
}

#[tokio::test]
async fn unified_push_says_how_a_page_rings_and_what_can_be_done_with_it() -> TestResult {
    let url = "https://oneuptime.example.com/dashboard/p/incidents/i";
    let page = critical_page("Incident #7: DB down", "Acknowledge it.", url);
    let ordinary = DevicePushMessage {
        level: PushDeliveryLevel::Standard,
        category_id: None,
        ..page.clone()
    };
    let (page, _) = as_the_app_reads_it(page).await?;
    assert_eq!(
        page,
        json!({
            "title": "Incident #7: DB down",
            "body": "Acknowledge it.",
            "data": { "type": "on-call-page", "url": url },
            "channelId": "oncall_critical_klaxon",
            "categoryId": "ON_CALL_PAGE",
        })
    );
    let (ordinary, _) = as_the_app_reads_it(ordinary).await?;
    assert_eq!(ordinary["channelId"], "oncall_high");
    assert_eq!(ordinary.get("categoryId"), None);
    Ok(())
}

/// A push app need not take more than 4,096 bytes, and ntfy cuts what is longer without a word: the
/// phone could not decrypt the page.
#[tokio::test]
async fn a_long_page_fits_what_a_push_app_takes() -> TestResult {
    let url = format!("https://oneuptime.example.com/{}", "a/".repeat(150));
    let long = "\"Диск\"\n".repeat(2_000);
    let (page, taken) = as_the_app_reads_it(critical_page(&long, &long, &url)).await?;
    assert!(taken <= 4_096, "{taken}");
    let body = page["body"].as_str().unwrap_or_default();
    assert!(body.starts_with("\"Диск\"\n"), "{body}");
    assert!(body.ends_with(TRUNCATED_TEXT_NOTE), "{body}");
    assert_eq!(page["data"]["url"], url);
    Ok(())
}

#[tokio::test]
async fn web_push_and_unified_push_send_high_urgency_for_on_call_pages_and_normal_for_others(
) -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(201, ""),
        Answer::new(201, ""),
        Answer::new(201, ""),
        Answer::new(201, ""),
        Answer::new(201, ""),
        Answer::new(201, ""),
    ])
    .await?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let vapid_pair = VapidKeyPair {
        public_key: String::new(),
        private_key: String::new(),
        pkcs8_der: vapid_key()?,
    };
    let expo = ExpoPushClient::new("http://127.0.0.1:1", "http://127.0.0.1:1", None);
    let local_ssrf = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let web_sub = json!({
        "endpoint": format!("{}/web/push", server.base),
        "keys": { "p256dh": device.p256dh, "auth": device.auth },
    })
    .to_string();
    let up_sub = subscription_json(&format!("{}/up/push", server.base), &device).to_string();

    // Even with level = Standard (critical-alert switch OFF), on-call page categories send Urgency: high.
    let cases = [
        (
            web_sub.as_str(),
            "web",
            Some("ON_CALL_PAGE"),
            PushDeliveryLevel::Standard,
            "high",
        ),
        (
            web_sub.as_str(),
            "web",
            Some("ON_CALL_OBSERVER_PAGE"),
            PushDeliveryLevel::Standard,
            "high",
        ),
        (
            web_sub.as_str(),
            "web",
            Some("ON_CALL_TEST_PAGE"),
            PushDeliveryLevel::Standard,
            "high",
        ),
        (
            web_sub.as_str(),
            "web",
            None,
            PushDeliveryLevel::Standard,
            "normal",
        ),
        (
            up_sub.as_str(),
            "unifiedpush",
            Some("ON_CALL_PAGE"),
            PushDeliveryLevel::Standard,
            "high",
        ),
        (
            up_sub.as_str(),
            "unifiedpush",
            None,
            PushDeliveryLevel::Standard,
            "normal",
        ),
    ];
    for (idx, (token, device_type, category_id, level, expected_urgency)) in
        cases.into_iter().enumerate()
    {
        let sent = send_push_to_device(
            &DevicePushMessage {
                device_token: token,
                device_type: Some(device_type),
                title: "Page",
                body: "Body",
                url: None,
                level,
                sound_name: None,
                volume: None,
                category_id,
                data: BTreeMap::new(),
                tag: None,
                icon: None,
                badge: None,
                require_interaction: true,
            },
            &expo,
            Some(&vapid_pair),
            VAPID_SUBJECT,
            false,
            &local_ssrf,
        )
        .await;
        assert!(sent.accepted, "{sent:?}");
        assert_eq!(
            server.request(idx)?.header("urgency"),
            expected_urgency,
            "request {idx} expected Urgency: {expected_urgency}"
        );
    }
    Ok(())
}
