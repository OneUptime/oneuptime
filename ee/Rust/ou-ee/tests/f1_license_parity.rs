//! How a stored or declared Enterprise license is classified, pinned against
//! `ee/Server/License/LicenseToken.ts` and `LicenseInputs.ts`.

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_ee::license::{
    classify_license, compute_ed25519_jwk_thumbprint, encode_ed25519_spki_pem,
    parse_ed25519_spki_pem, pick_better_license, verify_license_token, EnterpriseFeature,
    LicenseEnvironment, LicenseError, LicenseInputs, LicenseSnapshot, LicenseStatus,
    LicenseTokenSource, LicenseVerification, TrustedLicenseKeyRing, LICENSE_TOKEN_AUDIENCE,
    LICENSE_TOKEN_ISSUER,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Signer {
    key_pair: Ed25519KeyPair,
    kid: String,
    ring: TrustedLicenseKeyRing,
}

fn signer() -> Result<Signer, Box<dyn std::error::Error>> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "pkcs8")?;
    let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "key pair")?;
    let raw: [u8; 32] = key_pair.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &encode_ed25519_spki_pem(&raw))?;
    Ok(Signer {
        key_pair,
        kid,
        ring,
    })
}

fn segment(value: &Value) -> String {
    BASE64_URL.encode(value.to_string())
}

/// A compact token over `header` and `payload`, signed by `key_pair`.
fn signed(key_pair: &Ed25519KeyPair, header: &Value, payload: &Value) -> String {
    let input = format!("{}.{}", segment(header), segment(payload));
    let signature = key_pair.sign(input.as_bytes());
    format!("{input}.{}", BASE64_URL.encode(signature.as_ref()))
}

/// A token with `header` and `payload` and a signature of `signature_len` bytes nobody made.
fn unsigned(header: &Value, payload: &Value, signature_len: usize) -> String {
    format!(
        "{}.{}.{}",
        segment(header),
        segment(payload),
        BASE64_URL.encode(vec![7u8; signature_len])
    )
}

fn claims(exp: i64, instance_id: Option<&str>) -> Value {
    let mut claims = json!({
        "iss": LICENSE_TOKEN_ISSUER,
        "aud": LICENSE_TOKEN_AUDIENCE,
        "sub": "license-1",
        "licenseKey": "KEY-1",
        "companyName": "Acme",
        "userLimit": 25,
        "isEvaluation": false,
        "features": ["scim"],
        "exp": exp,
    });
    if let (Some(id), Some(object)) = (instance_id, claims.as_object_mut()) {
        object.insert("instanceId".to_string(), json!(id));
    }
    claims
}

fn at(seconds: i64) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::from_timestamp(seconds, 0).ok_or("timestamp")?)
}

fn stored(token: String, accept_unverified: bool, now: DateTime<Utc>) -> LicenseInputs {
    LicenseInputs {
        db_token: Some(token),
        accept_unverified_legacy: accept_unverified,
        db_legacy_expires_at: Some(now + ChronoDuration::days(5)),
        db_legacy_company_name: Some("Legacy Co".to_string()),
        db_legacy_user_limit: Some(40),
        ..Default::default()
    }
}

fn invalid_because(snapshot: &LicenseSnapshot, reason: &str) -> bool {
    snapshot.status == LicenseStatus::Invalid && snapshot.reason.as_deref() == Some(reason)
}

/// A real legacy license: an HS256 JWT, whose signature is a 32-byte HMAC.
fn legacy_hs256_token() -> String {
    unsigned(
        &json!({"alg": "HS256", "typ": "JWT"}),
        &json!({"licenseKey": "KEY-1", "companyName": "Legacy Co"}),
        32,
    )
}

#[test]
fn a_legacy_hs256_license_is_recognised_by_its_header() -> TestResult {
    let s = signer()?;
    let now = Utc::now();

    // Accepted, as Node accepts it, from the stored expiry and columns.
    let accepted = classify_license(&stored(legacy_hs256_token(), true, now), &s.ring, now);
    assert_eq!(accepted.status, LicenseStatus::Valid);
    assert_eq!(accepted.verification, LicenseVerification::UnverifiedLegacy);
    assert_eq!(accepted.reason.as_deref(), Some("unverified"));
    assert_eq!(accepted.company_name.as_deref(), Some("Legacy Co"));
    assert_eq!(accepted.user_limit, Some(40));

    // Refused while unverified licenses are not accepted, and always when declared.
    let refused = classify_license(&stored(legacy_hs256_token(), false, now), &s.ring, now);
    assert!(invalid_because(&refused, "unverified-not-accepted"));
    assert_eq!(refused.verification, LicenseVerification::UnverifiedLegacy);
    let declared = LicenseInputs {
        env_token: Some(legacy_hs256_token()),
        ..stored(String::new(), true, now)
    };
    let declared = classify_license(&declared, &s.ring, now);
    assert_eq!(declared.source, LicenseTokenSource::Env);
    assert!(invalid_because(&declared, "unverified-not-accepted"));

    assert_eq!(
        verify_license_token(&legacy_hs256_token(), &s.ring, None),
        Err(LicenseError::UnsupportedAlgorithm("HS256".to_string()))
    );
    Ok(())
}

#[test]
fn only_hs256_and_unknown_keys_are_unverified() -> TestResult {
    let s = signer()?;
    let stranger = signer()?;
    let now = Utc::now();
    let exp = (now + ChronoDuration::days(30)).timestamp();
    let judge = |token: String| classify_license(&stored(token, true, now), &s.ring, now);

    // Signed by a key this build does not know: unverified, so accepted.
    let unknown_key = signed(
        &stranger.key_pair,
        &json!({"alg": "EdDSA", "kid": stranger.kid}),
        &claims(exp, None),
    );
    assert_eq!(
        judge(unknown_key).verification,
        LicenseVerification::UnverifiedLegacy
    );

    // Any other algorithm is not a license this build accepts at all.
    for alg in ["none", "RS256", "HS512"] {
        let token = unsigned(&json!({"alg": alg, "kid": "k"}), &claims(exp, None), 64);
        assert!(invalid_because(&judge(token), "unsupported-algorithm"));
    }

    // An EdDSA token is parsed in full before its key is looked up: a header
    // pointing elsewhere, a missing kid or a payload that is not a JSON
    // object makes it malformed, never unverified.
    let malformed = [
        unsigned(
            &json!({"alg": "EdDSA", "kid": "unknown", "jku": "https://evil.example"}),
            &claims(exp, None),
            64,
        ),
        unsigned(&json!({"alg": "EdDSA"}), &claims(exp, None), 64),
        unsigned(&json!({"alg": "EdDSA", "kid": ""}), &claims(exp, None), 64),
        unsigned(
            &json!({"alg": "EdDSA", "kid": "unknown"}),
            &json!([1, 2]),
            64,
        ),
        format!(
            "{}.{}.{}",
            segment(&json!({"alg": "EdDSA", "kid": "unknown"})),
            BASE64_URL.encode("not json"),
            BASE64_URL.encode([0u8; 64])
        ),
        unsigned(
            &json!({"alg": "EdDSA", "kid": "unknown"}),
            &claims(exp, None),
            32,
        ),
        unsigned(&json!({"kid": "unknown"}), &claims(exp, None), 64),
        unsigned(&json!({"alg": 5}), &claims(exp, None), 64),
        format!(
            "{}.{}.",
            segment(&json!({"alg": "EdDSA"})),
            segment(&claims(exp, None))
        ),
    ];
    for token in malformed {
        let snapshot = judge(token);
        assert!(invalid_because(&snapshot, "malformed"), "{snapshot:?}");
        assert_eq!(snapshot.verification, LicenseVerification::None);
    }

    // A kid is matched exactly, as Node matches it: padded, it names no key.
    let padded = signed(
        &s.key_pair,
        &json!({"alg": "EdDSA", "kid": format!(" {}", s.kid)}),
        &claims(exp, None),
    );
    assert_eq!(
        verify_license_token(&padded, &s.ring, None),
        Err(LicenseError::UnknownKeyId(format!(" {}", s.kid)))
    );
    Ok(())
}

#[test]
fn a_trusted_token_that_fails_names_why() -> TestResult {
    let s = signer()?;
    let now = Utc::now();
    let exp = (now + ChronoDuration::days(30)).timestamp();
    let header = json!({"alg": "EdDSA", "kid": s.kid});
    let judge = |token: String, instance: Option<&str>| {
        let inputs = LicenseInputs {
            instance_id: instance.map(str::to_string),
            ..stored(token, true, now)
        };
        classify_license(&inputs, &s.ring, now)
    };

    let good = signed(&s.key_pair, &header, &claims(exp, Some("instance-a")));
    let (signing_input, _) = good.rsplit_once('.').ok_or("no signature")?;
    let other = BASE64_URL.encode(s.key_pair.sign(b"something else").as_ref());
    let bad_signature = judge(format!("{signing_input}.{other}"), Some("instance-a"));
    assert!(invalid_because(&bad_signature, "bad-signature"));
    assert_eq!(bad_signature.verification, LicenseVerification::Verified);

    let no_issuer = signed(
        &s.key_pair,
        &header,
        &json!({"aud": LICENSE_TOKEN_AUDIENCE}),
    );
    let bad_claims = judge(no_issuer, None);
    assert!(invalid_because(&bad_claims, "bad-claims"));
    assert_eq!(bad_claims.verification, LicenseVerification::Verified);

    let elsewhere = judge(good.clone(), Some("instance-b"));
    assert!(invalid_because(&elsewhere, "instance-mismatch"));
    assert_eq!(elsewhere.verification, LicenseVerification::Verified);

    assert_eq!(judge(good, Some("instance-a")).status, LicenseStatus::Valid);
    Ok(())
}

#[test]
fn an_accepted_unverified_license_grants_every_feature() -> TestResult {
    let s = signer()?;
    let now = Utc::now();
    let inputs = LicenseInputs {
        db_legacy_is_evaluation: true,
        ..stored(legacy_hs256_token(), true, now)
    };

    // Nothing unverified can name features: Node grants them all.
    let accepted = classify_license(&inputs, &s.ring, now);
    assert_eq!(accepted.status, LicenseStatus::Valid);
    assert!(accepted.features.contains(&EnterpriseFeature::All));
    assert!(accepted.can_configure_feature(EnterpriseFeature::AuditLogs));
    assert!(accepted.is_evaluation);
    assert!(!accepted.is_white_label_allowed(false));

    // No stored expiry: the unlicensed trial, still the installed license's
    // name and evaluation notice, never its seat limit.
    let no_expiry = LicenseInputs {
        db_legacy_expires_at: None,
        enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(1)),
        ..inputs.clone()
    };
    let in_trial = classify_license(&no_expiry, &s.ring, now);
    assert_eq!(in_trial.status, LicenseStatus::Trial);
    assert_eq!(in_trial.verification, LicenseVerification::UnverifiedLegacy);
    assert_eq!(in_trial.source, LicenseTokenSource::Database);
    assert_eq!(
        in_trial.reason.as_deref(),
        Some("unverified-without-expiry-unlicensed")
    );
    assert_eq!(in_trial.company_name.as_deref(), Some("Legacy Co"));
    assert!(in_trial.is_evaluation);
    assert_eq!(in_trial.user_limit, None);
    assert!(in_trial.can_configure_feature(EnterpriseFeature::Scim));

    let lapsed = classify_license(&no_expiry, &s.ring, now + ChronoDuration::days(30));
    assert_eq!(lapsed.status, LicenseStatus::Missing);
    assert!(lapsed.grace_ends_at.is_some());
    assert!(!lapsed.is_feature_active(EnterpriseFeature::Scim));

    // With no first-run stamp the trial's start is unknown: runtime checks fail open.
    let unknown_start = LicenseInputs {
        enterprise_edition_first_seen_at: None,
        ..no_expiry
    };
    let unknown = classify_license(&unknown_start, &s.ring, now);
    assert_eq!(unknown.status, LicenseStatus::Missing);
    assert_eq!(unknown.grace_ends_at, None);
    assert!(unknown.is_feature_active(EnterpriseFeature::Scim));
    assert!(!unknown.can_configure_feature(EnterpriseFeature::Scim));
    Ok(())
}

#[test]
fn a_license_is_valid_until_its_expiry_instant() -> TestResult {
    let s = signer()?;
    let header = json!({"alg": "EdDSA", "kid": s.kid});
    let exp = 1_900_000_000;
    let expires_at = at(exp)?;
    let ms = ChronoDuration::milliseconds(1);
    let bound = |exp: i64| LicenseInputs {
        instance_id: Some("instance-a".to_string()),
        db_token: Some(signed(
            &s.key_pair,
            &header,
            &claims(exp, Some("instance-a")),
        )),
        ..Default::default()
    };
    let inputs = bound(exp);

    // Valid while now < expiresAt, and the snapshot is reused up to, not past,
    // the instant its verdict changes.
    let last_valid = classify_license(&inputs, &s.ring, expires_at - ms);
    assert_eq!(last_valid.status, LicenseStatus::Valid);
    assert_eq!(last_valid.valid_until_ms, expires_at.timestamp_millis());
    let first_grace = classify_license(&inputs, &s.ring, expires_at);
    assert_eq!(first_grace.status, LicenseStatus::Grace);
    let grace_ends_at = expires_at + ChronoDuration::days(30);
    assert_eq!(first_grace.grace_ends_at, Some(grace_ends_at));
    let last_grace = classify_license(&inputs, &s.ring, grace_ends_at);
    assert_eq!(last_grace.status, LicenseStatus::Grace);
    assert_eq!(
        last_grace.valid_until_ms,
        grace_ends_at.timestamp_millis() + 1
    );
    let expired = classify_license(&inputs, &s.ring, grace_ends_at + ms);
    assert_eq!(expired.status, LicenseStatus::Expired);

    // A stored legacy expiry is judged the same way.
    let legacy = LicenseInputs {
        db_legacy_expires_at: Some(expires_at),
        ..stored(legacy_hs256_token(), true, expires_at)
    };
    assert_eq!(
        classify_license(&legacy, &s.ring, expires_at - ms).status,
        LicenseStatus::Valid
    );
    assert_eq!(
        classify_license(&legacy, &s.ring, expires_at).status,
        LicenseStatus::Grace
    );

    // An expiry past the end of time is expired, as `new Date(exp * 1000)` is,
    // never a fresh grace period; one whose grace would end there is valid.
    let now = Utc::now();
    let beyond = classify_license(&bound(i64::MAX), &s.ring, now);
    assert_eq!(beyond.status, LicenseStatus::Expired);
    assert_eq!((beyond.expires_at, beyond.grace_ends_at), (None, None));
    let near_the_end = classify_license(
        &bound(DateTime::<Utc>::MAX_UTC.timestamp() - 86_400),
        &s.ring,
        now,
    );
    assert_eq!(near_the_end.status, LicenseStatus::Valid);
    assert_eq!(near_the_end.grace_ends_at, None);
    assert_eq!(near_the_end.valid_until_ms, now.timestamp_millis() + 1_000);

    // The unlicensed trial has an end and no expiry.
    let first_seen = now - ChronoDuration::days(14) + ChronoDuration::milliseconds(400);
    let trial = classify_license(
        &LicenseInputs {
            enterprise_edition_first_seen_at: Some(first_seen),
            ..Default::default()
        },
        &s.ring,
        now,
    );
    assert_eq!(trial.status, LicenseStatus::Trial);
    assert_eq!(trial.expires_at, None);
    let trial_ends_at = first_seen + ChronoDuration::days(14);
    assert_eq!(trial.grace_ends_at, Some(trial_ends_at));
    assert_eq!(trial.valid_until_ms, trial_ends_at.timestamp_millis() + 1);
    Ok(())
}

#[test]
fn tokens_are_normalised_as_node_normalises_them() -> TestResult {
    let s = signer()?;
    let now = Utc::now();
    let token = signed(
        &s.key_pair,
        &json!({"alg": "EdDSA", "kid": s.kid}),
        &claims(
            (now + ChronoDuration::days(30)).timestamp(),
            Some("instance-a"),
        ),
    );
    let (head, tail) = token.split_at(20);
    let judge = |inputs: LicenseInputs| {
        classify_license(
            &LicenseInputs {
                instance_id: Some("instance-a".to_string()),
                ..inputs
            },
            &s.ring,
            now,
        )
    };

    // A token file saved with a byte order mark and Windows line endings,
    // named by a padded path: JavaScript's \s strips the mark.
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("license.jwt");
    std::fs::write(&file, format!("\u{feff}{head}\r\n{tail}\r\n"))?;
    let from_file = judge(LicenseInputs {
        token_file_path: Some(format!("\u{feff} {} ", file.display())),
        ..Default::default()
    });
    assert_eq!(from_file.source, LicenseTokenSource::File);
    assert_eq!(from_file.status, LicenseStatus::Valid);

    // Bytes that are not UTF-8 are read, as Node reads them, into a malformed token.
    std::fs::write(&file, [0xff, 0xfe, 0x41])?;
    let not_utf8 = judge(LicenseInputs {
        token_file_path: Some(file.display().to_string()),
        ..Default::default()
    });
    assert!(invalid_because(&not_utf8, "malformed"));

    // \s does not know U+0085, so a declared token holding one is malformed.
    let from_env = |declared: String| {
        judge(LicenseInputs {
            env_token: Some(declared),
            ..Default::default()
        })
    };
    assert_eq!(
        from_env(format!(" {head}\t{tail}\n")).status,
        LicenseStatus::Valid
    );
    assert!(invalid_because(
        &from_env(format!("{head}\u{85}{tail}")),
        "malformed"
    ));

    // A stored token is only trimmed: whitespace inside it is kept, and refused.
    let from_db = |stored: String| {
        judge(LicenseInputs {
            db_token: Some(stored),
            ..Default::default()
        })
    };
    let trimmed = from_db(format!("\u{feff}\n {token} \n"));
    assert_eq!(trimmed.source, LicenseTokenSource::Database);
    assert_eq!(trimmed.status, LicenseStatus::Valid);
    assert!(invalid_because(
        &from_db(format!("{head}\n{tail}")),
        "malformed"
    ));
    Ok(())
}

#[test]
fn the_unlicensed_trial_is_not_an_evaluation_license() -> TestResult {
    let s = signer()?;
    let now = Utc::now();
    let trial = classify_license(
        &LicenseInputs {
            enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(3)),
            ..Default::default()
        },
        &s.ring,
        now,
    );
    assert_eq!(trial.status, LicenseStatus::Trial);
    assert!(trial.features.contains(&EnterpriseFeature::All));
    assert!(!trial.is_evaluation);
    assert_eq!(trial.company_name, None);
    Ok(())
}

#[test]
fn claims_are_judged_by_nodes_rules() -> TestResult {
    let s = signer()?;
    let now = Utc::now();
    let exp = (now + ChronoDuration::days(30)).timestamp();
    let header = json!({"alg": "EdDSA", "kid": s.kid});
    let judge = |edit: &dyn Fn(&mut serde_json::Map<String, Value>)| {
        let mut payload = claims(exp, None);
        if let Some(object) = payload.as_object_mut() {
            edit(object);
        }
        let inputs = LicenseInputs {
            db_token: Some(signed(&s.key_pair, &header, &payload)),
            ..Default::default()
        };
        classify_license(&inputs, &s.ring, now)
    };

    // userLimit is required: null is no limit, a missing one is not a license.
    assert!(invalid_because(
        &judge(&|c| {
            c.remove("userLimit");
        }),
        "bad-claims"
    ));
    let unlimited = judge(&|c| {
        c.insert("userLimit".to_string(), Value::Null);
    });
    assert_eq!(unlimited.status, LicenseStatus::Valid);
    assert_eq!(unlimited.user_limit, None);
    assert!(invalid_because(
        &judge(&|c| {
            c.insert("userLimit".to_string(), json!(-1));
        }),
        "bad-claims"
    ));
    assert!(invalid_because(
        &judge(&|c| {
            c.insert("userLimit".to_string(), json!("25"));
        }),
        "bad-claims"
    ));
    // Any non-negative number is a valid claim; only a whole one limits seats.
    let fractional = judge(&|c| {
        c.insert("userLimit".to_string(), json!(12.5));
    });
    assert_eq!(fractional.status, LicenseStatus::Valid);
    assert_eq!(fractional.user_limit, None);
    let whole = judge(&|c| {
        c.insert("userLimit".to_string(), json!(12.0));
    });
    assert_eq!(whole.user_limit, Some(12));

    // An instanceId present must be a non-empty string: null binds nothing.
    for bad in [Value::Null, json!(""), json!(7)] {
        let snapshot = judge(&|c| {
            c.insert("instanceId".to_string(), bad.clone());
        });
        assert!(invalid_because(&snapshot, "bad-claims"), "{snapshot:?}");
    }

    // Ids are taken as written, as Node takes them.
    let spaced = judge(&|c| {
        c.insert("sub".to_string(), json!(" "));
        c.insert("licenseKey".to_string(), json!(" "));
    });
    assert_eq!(spaced.status, LicenseStatus::Valid);
    for (claim, empty) in [("sub", json!("")), ("licenseKey", json!(""))] {
        let snapshot = judge(&|c| {
            c.insert(claim.to_string(), empty.clone());
        });
        assert!(invalid_because(&snapshot, "bad-claims"), "{claim}");
    }
    Ok(())
}

/// A self-hosted marketplace license whose entitlement ends at `ends_at`.
fn marketplace(
    status: LicenseStatus,
    verification: LicenseVerification,
    ends_at: DateTime<Utc>,
) -> LicenseSnapshot {
    LicenseSnapshot {
        status,
        verification,
        source: LicenseTokenSource::None,
        reason: Some("marketplace".to_string()),
        message: None,
        company_name: None,
        user_limit: None,
        is_evaluation: false,
        features: [EnterpriseFeature::All].into(),
        expires_at: Some(ends_at - ChronoDuration::days(30)),
        grace_ends_at: Some(ends_at),
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms: 0,
    }
}

#[test]
fn a_marketplace_license_overtakes_a_token_as_node_ranks_them() -> TestResult {
    let s = signer()?;
    let now = Utc::now();
    let trial = classify_license(
        &LicenseInputs {
            enterprise_edition_first_seen_at: Some(now),
            ..Default::default()
        },
        &s.ring,
        now,
    );
    let trial_ends = trial.grace_ends_at.ok_or("trial end")?;
    let legacy_without_expiry = classify_license(
        &LicenseInputs {
            db_legacy_expires_at: None,
            enterprise_edition_first_seen_at: Some(now),
            ..stored(legacy_hs256_token(), true, now)
        },
        &s.ring,
        now,
    );
    assert_eq!(legacy_without_expiry.status, LicenseStatus::Trial);
    let winner = |token: &LicenseSnapshot, market: &LicenseSnapshot| {
        pick_better_license(token.clone(), market.clone())
    };

    // Whatever the marketplace snapshot claims, Node's is never verified.
    for label in [LicenseVerification::Verified, LicenseVerification::None] {
        let ends_sooner = marketplace(
            LicenseStatus::Grace,
            label,
            trial_ends - ChronoDuration::days(1),
        );
        let ends_later = marketplace(
            LicenseStatus::Grace,
            label,
            trial_ends + ChronoDuration::days(1),
        );

        // The trial ranks as the grace it is in Node: a marketplace license in
        // grace takes over from the unlicensed trial only by lasting longer...
        assert_eq!(winner(&trial, &ends_sooner), trial);
        assert_eq!(winner(&trial, &ends_later), ends_later);
        // ...and never from a license that is at least unverified.
        assert_eq!(
            winner(&legacy_without_expiry, &ends_later),
            legacy_without_expiry
        );

        // A better status still wins outright, and a worse or missing one never.
        let valid = marketplace(LicenseStatus::Valid, label, trial_ends);
        assert_eq!(winner(&legacy_without_expiry, &valid), valid);
        let expired = marketplace(LicenseStatus::Expired, label, now);
        assert_eq!(winner(&trial, &expired), trial);
        let mut nothing = marketplace(LicenseStatus::Missing, label, now);
        nothing.grace_ends_at = None;
        nothing.expires_at = None;
        let broken = invalid_snapshot_of(&s, now);
        assert_eq!(winner(&broken, &nothing), broken);
        assert_eq!(winner(&broken, &expired), expired);
    }
    Ok(())
}

/// A stored token that fails to verify.
fn invalid_snapshot_of(s: &Signer, now: DateTime<Utc>) -> LicenseSnapshot {
    classify_license(&stored("not-a-token".to_string(), false, now), &s.ring, now)
}

#[test]
fn every_claim_is_checked_as_node_checks_it() -> TestResult {
    let s = signer()?;
    let header = json!({"alg": "EdDSA", "kid": s.kid});
    let exp = (Utc::now() + ChronoDuration::days(1)).timestamp();
    let verify = |edit: &dyn Fn(&mut serde_json::Map<String, Value>)| {
        let mut payload = claims(exp, None);
        if let Some(object) = payload.as_object_mut() {
            edit(object);
        }
        verify_license_token(&signed(&s.key_pair, &header, &payload), &s.ring, None)
    };
    let refusals = [
        (
            "iss",
            json!("https://example.com"),
            "unexpected iss https://example.com",
        ),
        (
            "aud",
            json!("another-product"),
            "unexpected aud another-product",
        ),
        ("aud", json!([LICENSE_TOKEN_AUDIENCE]), "missing aud"),
        ("companyName", json!(7), "missing companyName"),
        ("isEvaluation", json!("no"), "missing boolean isEvaluation"),
        ("features", json!("scim"), "missing features array"),
        ("features", json!(["scim", 7]), "feature must be string"),
        ("exp", json!("tomorrow"), "missing integer exp"),
    ];
    for (claim, value, message) in refusals {
        assert_eq!(
            verify(&|c| {
                c.insert(claim.to_string(), value.clone());
            }),
            Err(LicenseError::InvalidClaims(message.to_string())),
            "{claim}"
        );
    }

    // The environment is read leniently: anything unknown is no environment.
    for (written, read) in [
        (
            json!("non-production"),
            Some(LicenseEnvironment::NonProduction),
        ),
        (json!("production"), Some(LicenseEnvironment::Production)),
        (json!("staging"), None),
    ] {
        let (_, claims) = verify(&|c| {
            c.insert("environment".to_string(), written.clone());
        })?;
        assert_eq!(claims.environment, read);
    }
    Ok(())
}

#[test]
fn a_trusted_key_must_be_an_ed25519_public_key() {
    let pem = |body: &str| format!("-----BEGIN PUBLIC KEY-----\n{body}\n-----END PUBLIC KEY-----");
    assert!(matches!(
        parse_ed25519_spki_pem(&pem("not*base64")),
        Err(LicenseError::InvalidTrustedKey(message)) if message.starts_with("invalid PEM base64")
    ));
    // Well-formed, but three bytes of nothing are no Ed25519 key.
    assert_eq!(
        parse_ed25519_spki_pem(&pem("AAAA")),
        Err(LicenseError::InvalidTrustedKey(
            "DER is not a valid Ed25519 SubjectPublicKeyInfo".to_string()
        ))
    );
}

#[test]
fn a_segment_with_stray_trailing_bits_is_malformed() -> TestResult {
    let s = signer()?;
    let header = segment(&json!({"alg": "EdDSA", "kid": s.kid}));
    let token = signed(
        &s.key_pair,
        &json!({"alg": "EdDSA", "kid": s.kid}),
        &claims(1, None),
    );
    // The last character of an unpadded segment carries bits no byte uses;
    // only the encoding with those bits clear is the segment.
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let last = header.chars().last().ok_or("empty header")?;
    let index = alphabet.find(last).ok_or("not base64url")?;
    let stray = alphabet.chars().nth(index ^ 1).ok_or("alphabet")?;
    let tampered = format!(
        "{}{stray}{}",
        &header[..header.len() - 1],
        &token[header.len()..]
    );
    assert!(
        !header.len().is_multiple_of(4),
        "the header must end mid-byte"
    );
    let outcome = verify_license_token(&tampered, &s.ring, None);
    assert!(
        matches!(&outcome, Err(LicenseError::MalformedToken(m)) if m.starts_with("base64url decode header")),
        "{outcome:?}"
    );
    Ok(())
}

#[test]
fn a_blank_token_source_is_no_source() -> TestResult {
    let s = signer()?;
    let now = Utc::now();
    let blank_file = tempfile::NamedTempFile::new()?;
    std::fs::write(blank_file.path(), " \n\t\u{feff} ")?;
    let path = blank_file.path().to_str().ok_or("path")?.to_string();

    // A declared file holding nothing is a broken declaration, not no license.
    let empty_file = classify_license(
        &LicenseInputs {
            token_file_path: Some(path),
            env_token: Some("ignored".to_string()),
            ..Default::default()
        },
        &s.ring,
        now,
    );
    assert!(invalid_because(&empty_file, "declarative-read-error"));
    assert_eq!(empty_file.source, LicenseTokenSource::File);

    // A blank path, a blank variable and a blank stored token each defer to
    // the next source, down to none at all.
    let token = signed(
        &s.key_pair,
        &json!({"alg": "EdDSA", "kid": s.kid}),
        &claims((now + ChronoDuration::days(1)).timestamp(), Some("i-1")),
    );
    let from_env = classify_license(
        &LicenseInputs {
            token_file_path: Some(" \t".to_string()),
            env_token: Some(token.clone()),
            instance_id: Some("i-1".to_string()),
            ..Default::default()
        },
        &s.ring,
        now,
    );
    assert_eq!(from_env.source, LicenseTokenSource::Env);
    assert_eq!(from_env.status, LicenseStatus::Valid);
    let from_db = classify_license(
        &LicenseInputs {
            env_token: Some("\n ".to_string()),
            db_token: Some(token),
            instance_id: Some("i-1".to_string()),
            ..Default::default()
        },
        &s.ring,
        now,
    );
    assert_eq!(from_db.source, LicenseTokenSource::Database);
    let from_nowhere = classify_license(
        &LicenseInputs {
            db_token: Some(" \u{3000}".to_string()),
            ..Default::default()
        },
        &s.ring,
        now,
    );
    assert_eq!(from_nowhere.source, LicenseTokenSource::None);
    assert_eq!(from_nowhere.status, LicenseStatus::Missing);
    Ok(())
}
