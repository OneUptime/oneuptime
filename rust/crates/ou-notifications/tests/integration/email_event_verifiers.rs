//! The delivery event webhook verifiers refusing what they must: forged or
//! malformed signatures, keys and certificates, and Amazon SNS messages that
//! do not come from Amazon SNS.
use crate::email_support::{certificate_der, der_tlv, pem, TestResult};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, RSA_PKCS1_SHA256,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_notifications::email::{
    extract_spki_bitstring, extract_x509_cert_public_key_bitstring, is_valid_sns_signing_cert_url,
    is_valid_sns_subscribe_url, sns_canonical_string_to_sign, sns_signing_key,
    verify_mailgun_event, verify_postmark_event, verify_sendgrid_event, EmailEventVerification,
    SnsMessage,
};
use serde_json::{json, Value};

fn refusal(verification: &EmailEventVerification) -> &str {
    assert!(!verification.verified);
    verification.message.as_deref().unwrap_or_default()
}

/// An `AlgorithmIdentifier` and a `BIT STRING` holding `key`, in a `SubjectPublicKeyInfo`.
fn spki(key: &[u8]) -> Vec<u8> {
    let mut bits = vec![0u8];
    bits.extend_from_slice(key);
    let mut body = der_tlv(0x30, &der_tlv(0x06, &[0x2a, 0x86, 0x48]));
    body.extend_from_slice(&der_tlv(0x03, &bits));
    der_tlv(0x30, &body)
}

#[test]
fn a_spki_is_read_only_when_well_formed() {
    assert_eq!(
        extract_spki_bitstring(&spki(&[7, 8, 9])),
        Some(&[7u8, 8, 9][..])
    );
    let long_key = vec![5u8; 300];
    assert_eq!(
        extract_spki_bitstring(&spki(&long_key)),
        Some(&long_key[..])
    );
    for (why, der) in [
        ("empty", vec![]),
        ("no length", vec![0x30]),
        ("indefinite length", vec![0x30, 0x80]),
        ("five length bytes", vec![0x30, 0x85, 0, 0, 0, 0, 1, 0]),
        ("length bytes cut short", vec![0x30, 0x82, 0x01]),
        ("body cut short", vec![0x30, 0x05, 0x00]),
        ("not a sequence", der_tlv(0x31, &[])),
        (
            "algorithm not a sequence",
            der_tlv(0x30, &der_tlv(0x02, &[1])),
        ),
        ("no bit string", der_tlv(0x30, &der_tlv(0x30, &[]))),
    ] {
        assert_eq!(extract_spki_bitstring(&der), None, "{why}");
    }
    let mut wrong_bits = der_tlv(0x30, &[]);
    wrong_bits.extend_from_slice(&der_tlv(0x04, &[0, 1]));
    assert_eq!(extract_spki_bitstring(&der_tlv(0x30, &wrong_bits)), None);
    let mut unused_bits = der_tlv(0x30, &[]);
    unused_bits.extend_from_slice(&der_tlv(0x03, &[1, 1]));
    assert_eq!(extract_spki_bitstring(&der_tlv(0x30, &unused_bits)), None);
    let mut no_key = der_tlv(0x30, &[]);
    no_key.extend_from_slice(&der_tlv(0x03, &[0]));
    assert_eq!(extract_spki_bitstring(&der_tlv(0x30, &no_key)), None);
}

#[test]
fn a_certificate_key_is_read_from_v1_and_v3_certificates() {
    let key = spki(&[1, 2, 3]);
    assert_eq!(
        extract_x509_cert_public_key_bitstring(&certificate_der(&key, true)),
        Some(&[1u8, 2, 3][..])
    );
    assert_eq!(
        extract_x509_cert_public_key_bitstring(&certificate_der(&key, false)),
        Some(&[1u8, 2, 3][..])
    );
    assert_eq!(
        extract_x509_cert_public_key_bitstring(&der_tlv(0x31, &der_tlv(0x30, &[]))),
        None
    );
    assert_eq!(
        extract_x509_cert_public_key_bitstring(&der_tlv(0x30, &der_tlv(0x31, &[]))),
        None
    );
    // A TBSCertificate that ends before its key.
    assert_eq!(
        extract_x509_cert_public_key_bitstring(&der_tlv(
            0x30,
            &der_tlv(0x30, &der_tlv(0x02, &[1]))
        )),
        None
    );
}

#[test]
fn sendgrid_refuses_keys_and_signatures_it_cannot_read() -> TestResult {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())?;
    let key = STANDARD.encode(pair.public_key().as_der()?.as_ref());
    let signature = STANDARD.encode(pair.sign(&rng, b"1700000000body")?.as_ref());
    // The key itself verifies, so each refusal below is for what was changed.
    let now = 1_700_000_000i64;
    assert!(
        verify_sendgrid_event(&key, Some(&signature), Some("1700000000"), "body", now).verified
    );
    assert_eq!(
        refusal(&verify_sendgrid_event(
            &key,
            Some(&signature),
            Some("1700000000"),
            "body",
            now + 301
        )),
        "SendGrid webhook timestamp is outside the allowed tolerance window."
    );
    assert_eq!(
        refusal(&verify_sendgrid_event(
            &key,
            Some(&signature),
            Some("not-a-ts"),
            "body",
            now
        )),
        "SendGrid timestamp header is not valid."
    );

    let cases = [
        (
            " ".to_owned(),
            signature.clone(),
            "Invalid SendGrid verification key.",
        ),
        (
            "A".repeat(5_000),
            signature.clone(),
            "Invalid SendGrid verification key.",
        ),
        (
            "-----BEGIN PUBLIC KEY-----\n!!!!\n-----END PUBLIC KEY-----".to_owned(),
            signature.clone(),
            "Invalid SendGrid PEM public key.",
        ),
        (
            "not*base64".to_owned(),
            signature.clone(),
            "Invalid SendGrid base64 public key.",
        ),
        (
            "AAAA".to_owned(),
            signature.clone(),
            "SendGrid verification key is not valid SPKI.",
        ),
        (
            key.clone(),
            "A".repeat(5_000),
            "SendGrid signature header is too long.",
        ),
        (
            key.clone(),
            "***".to_owned(),
            "SendGrid signature is not valid base64.",
        ),
        (
            key.clone(),
            STANDARD.encode(b"forged"),
            "SendGrid ECDSA signature mismatch.",
        ),
    ];
    for (key, signature, expected) in cases {
        let verification =
            verify_sendgrid_event(&key, Some(&signature), Some("1700000000"), "body", now);
        assert_eq!(refusal(&verification), expected);
    }
    assert_eq!(
        refusal(&verify_sendgrid_event(
            &key,
            Some(&signature),
            None,
            "body",
            now
        )),
        "SendGrid signature headers are missing."
    );
    Ok(())
}

#[test]
fn mailgun_refuses_malformed_signatures() {
    let now = 1_700_000_000i64;
    let sig = |timestamp: &str, token: &str, signature: &str| json!({ "signature": { "timestamp": timestamp, "token": token, "signature": signature } });
    assert_eq!(
        refusal(&verify_mailgun_event(
            "key",
            &json!({ "signature": { "timestamp": "1" } }),
            now
        )),
        "Mailgun signature fields missing."
    );
    assert_eq!(
        refusal(&verify_mailgun_event(
            "key",
            &sig(&"1".repeat(4_000), &"t".repeat(100), &"a".repeat(64)),
            now
        )),
        "Malformed Mailgun signature."
    );
    assert_eq!(
        refusal(&verify_mailgun_event("key", &sig("1", "t", "abcd"), now)),
        "Malformed Mailgun signature."
    );
    assert_eq!(
        refusal(&verify_mailgun_event(
            "key",
            &sig("1700000000", "t", &"z".repeat(64)),
            now
        )),
        "Mailgun signature is not valid hex."
    );
    assert_eq!(
        refusal(&verify_mailgun_event(
            "key",
            &sig("1", "t", &"a".repeat(64)),
            now
        )),
        "Mailgun webhook timestamp is outside the allowed tolerance window."
    );
    assert_eq!(
        refusal(&verify_mailgun_event(
            "key",
            &sig("not-a-ts", "t", &"a".repeat(64)),
            now
        )),
        "Mailgun signature timestamp is not valid."
    );
}

#[test]
fn postmark_reads_basic_credentials_strictly() {
    let basic = |raw: &[u8]| format!("Basic {}", STANDARD.encode(raw));
    assert!(
        verify_postmark_event(
            "user",
            "pass",
            Some(&format!("basic {}", STANDARD.encode("user:pass")))
        )
        .verified
    );
    let cases = [
        ("A".repeat(5_000), "Postmark Authorization header too long."),
        (
            "Basic    ".to_owned(),
            "Missing Postmark Basic Authorization header.",
        ),
        (
            "Basic ***".to_owned(),
            "Invalid Basic Authorization base64.",
        ),
        (
            basic(b"\xff\xfe:pass"),
            "Invalid Basic Authorization UTF-8.",
        ),
        (basic(b"userpass"), "Basic Authorization missing colon."),
        (
            basic(b"user:wrong"),
            "Postmark Basic Authorization mismatch.",
        ),
    ];
    for (header, expected) in cases {
        assert_eq!(
            refusal(&verify_postmark_event("user", "pass", Some(&header))),
            expected
        );
    }
}

#[test]
fn sns_signing_certificates_come_only_from_amazon_sns() {
    for url in [
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-abc123.pem",
        "https://sns.cn-north-1.amazonaws.com.cn/SimpleNotificationService-abc.pem",
        "https://sns.us-gov-west-1.amazonaws.com/SimpleNotificationService-abc.pem",
        "https://SNS.EU-WEST-1.AMAZONAWS.COM/SimpleNotificationService-x1.pem",
    ] {
        assert!(is_valid_sns_signing_cert_url(url), "{url}");
    }
    let too_long = format!(
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-{}.pem",
        "a".repeat(2_100)
    );
    for url in [
        too_long.as_str(),
        "not a url",
        "https://user@sns.us-east-1.amazonaws.com/SimpleNotificationService-a.pem",
        "https://:pw@sns.us-east-1.amazonaws.com/SimpleNotificationService-a.pem",
        "https://sns.us-east-1.amazonaws.com:8443/SimpleNotificationService-a.pem",
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-a.pem?x=1",
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-a.pem#x",
        "https://example.com/SimpleNotificationService-a.pem",
        "https://sns.us-east-1.example.com/SimpleNotificationService-a.pem",
        "https://sns.amazonaws.com/SimpleNotificationService-a.pem",
        "https://sns.us_east_1.amazonaws.com/SimpleNotificationService-a.pem",
        // What stands in the place of the region is another service of Amazon's.
        "https://sns.s3.amazonaws.com/SimpleNotificationService-a.pem",
        "https://sns.s3-us-west-2.amazonaws.com/SimpleNotificationService-a.pem",
        "http://sns.us-east-1.amazonaws.com/SimpleNotificationService-a.pem",
        "https://sns.us-east-1.amazonaws.com/other.pem",
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-a.txt",
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-.pem",
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-a-b.pem",
    ] {
        assert!(!is_valid_sns_signing_cert_url(url), "{url}");
    }
}

#[test]
fn sns_subscription_urls_must_confirm_this_topic_at_amazon_sns() {
    let topic = "arn:aws:sns:us-east-1:123456789012:events";
    let good = format!(
        "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn={topic}&Token=t1&Extra=ok"
    );
    assert!(is_valid_sns_subscribe_url(&good, topic));
    let too_long = format!("{good}&Pad={}", "a".repeat(4_100));
    for url in [
        too_long,
        "not a url".to_owned(),
        format!("https://sns.us-east-1.amazonaws.com/x?Action=ConfirmSubscription&TopicArn={topic}&Token=t1"),
        format!("https://evil.example.com/?Action=ConfirmSubscription&TopicArn={topic}&Token=t1"),
        format!("https://sns.us-east-1.amazonaws.com/?Action=Unsubscribe&TopicArn={topic}&Token=t1"),
        "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:other&Token=t1".to_owned(),
        format!("https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn={topic}&Token="),
    ] {
        assert!(!is_valid_sns_subscribe_url(&url, topic), "{url}");
    }
}

#[test]
fn sns_canonical_text_needs_every_signed_field_as_text() {
    let notification = json!({
        "Type": "Notification", "Message": "m", "MessageId": "id", "Timestamp": "t", "TopicArn": "arn"
    });
    // The Subject is signed only when a notification has one.
    assert_eq!(
        sns_canonical_string_to_sign(&notification).as_deref(),
        Some("Message\nm\nMessageId\nid\nTimestamp\nt\nTopicArn\narn\nType\nNotification\n")
    );
    assert_eq!(
        sns_canonical_string_to_sign(&json!({ "Type": "Other" })),
        None
    );
    let mut numeric = notification.clone();
    numeric["MessageId"] = json!(7);
    assert_eq!(sns_canonical_string_to_sign(&numeric), None);
    let unsubscribe = json!({ "Type": "UnsubscribeConfirmation", "Message": "m" });
    assert_eq!(sns_canonical_string_to_sign(&unsubscribe), None);
}

const TOPIC: &str = "arn:aws:sns:us-east-1:123456789012:oneuptime-ses-events";
const CERT_URL: &str = "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-abc123.pem";

/// An RSA key and a notification signed with it (SignatureVersion 2).
struct SignedNotification {
    message: Value,
    public_key_spki: Vec<u8>,
}

fn signed_notification() -> Result<SignedNotification, Box<dyn std::error::Error>> {
    let private = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let pair = RsaKeyPair::from_pkcs8(private.as_der()?.as_ref())?;
    let mut message = json!({
        "Type": "Notification",
        "MessageId": "m-1",
        "TopicArn": TOPIC,
        "Message": "{\"notificationType\":\"Bounce\"}",
        "Timestamp": "2026-01-01T00:00:00.000Z",
        "SignatureVersion": "2",
        "SigningCertURL": CERT_URL,
    });
    let canonical = sns_canonical_string_to_sign(&message).ok_or("canonical text")?;
    let mut signature = vec![0u8; pair.public_modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        canonical.as_bytes(),
        &mut signature,
    )?;
    message["Signature"] = Value::String(STANDARD.encode(&signature));
    Ok(SignedNotification {
        message,
        public_key_spki: private.public_key().as_der()?.as_ref().to_vec(),
    })
}

/// The certificate that Amazon SNS would have signed it with.
fn certificate_of(signed: &SignedNotification) -> String {
    pem(
        "CERTIFICATE",
        &certificate_der(&signed.public_key_spki, false),
    )
}

#[test]
fn an_sns_message_is_checked_with_the_key_of_its_certificate() -> TestResult {
    let (signed, by_another) = (signed_notification()?, signed_notification()?);
    let topics = ["arn:other".to_owned(), TOPIC.to_owned()];
    let message = SnsMessage::read(&signed.message, &topics)?;
    assert_eq!(message.certificate_url, CERT_URL);
    assert_eq!(message.subscribe_url, None);
    let key = sns_signing_key(&certificate_of(&signed)).ok_or("no key")?;
    assert!(message.is_signed_with(&key));
    let key_of_another = sns_signing_key(&certificate_of(&by_another)).ok_or("no key")?;
    assert!(!message.is_signed_with(&key_of_another));

    let mut tampered = signed.message.clone();
    tampered["Message"] = json!("tampered");
    let tampered = SnsMessage::read(&tampered, &topics)?;
    assert!(!tampered.is_signed_with(&key));
    Ok(())
}

#[test]
fn an_sns_message_missing_what_is_signed_is_refused() -> TestResult {
    let signed = signed_notification()?;
    let without = |field: &str| {
        let mut message = signed.message.clone();
        if let Some(object) = message.as_object_mut() {
            object.remove(field);
        }
        message
    };
    let with = |field: &str, value: &str| {
        let mut message = signed.message.clone();
        message[field] = json!(value);
        message
    };
    let cases = [
        (without("TopicArn"), "SNS message missing TopicArn."),
        (
            with("TopicArn", "arn:other"),
            "SNS TopicArn is not allowlisted.",
        ),
        (
            with("Type", "SubscriptionConfirmation"),
            "SNS SubscribeURL is not a valid Amazon SNS confirmation URL for this TopicArn.",
        ),
        (
            without("MessageId"),
            "SNS message missing required signed fields.",
        ),
        (without("Signature"), "SNS message missing Signature."),
        (
            without("SignatureVersion"),
            "SNS message missing SignatureVersion.",
        ),
        (
            with("SignatureVersion", "3"),
            "Unsupported SNS SignatureVersion.",
        ),
        (
            without("SigningCertURL"),
            "SNS message missing SigningCertURL.",
        ),
        (
            with("SigningCertURL", "https://attacker.example/cert.pem"),
            "SNS SigningCertURL is not an Amazon SNS host.",
        ),
        (with("Signature", "***"), "Invalid SNS signature base64."),
    ];
    for (message, expected) in cases {
        let refused = SnsMessage::read(&message, &[TOPIC.to_owned()]).err();
        assert_eq!(refused, Some(expected), "{message}");
    }
    Ok(())
}

#[test]
fn amazons_key_is_read_from_a_certificate_alone() -> TestResult {
    let signed = signed_notification()?;
    let certificate = certificate_of(&signed);
    let after_another = pem("EC PRIVATE KEY", b"not this one") + &certificate;
    let key = extract_spki_bitstring(&signed.public_key_spki).map(<[u8]>::to_vec);
    assert!(key.is_some());
    assert_eq!(sns_signing_key(&certificate), key);
    assert_eq!(sns_signing_key(&after_another), key);
    for unusable in [
        "not a pem".to_owned(),
        "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----".to_owned(),
        pem("CERTIFICATE", &der_tlv(0x30, &[])),
        pem("PUBLIC KEY", &signed.public_key_spki),
    ] {
        assert_eq!(sns_signing_key(&unusable), None, "{unusable}");
    }
    Ok(())
}
