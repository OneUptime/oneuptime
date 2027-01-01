use super::cbor_and_mobile::*;
use super::webauthn::*;
use super::*;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, Ed25519KeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use ou_cache::LocalCacheBackend;

/// Helper: encodes a CBOR COSE_Key map for testing.
fn encode_cbor_uint(major: u8, val: u64, out: &mut Vec<u8>) {
    if val <= 23 {
        out.push((major << 5) | (val as u8));
    } else if val <= 0xff {
        out.push((major << 5) | 24);
        out.push(val as u8);
    } else {
        out.push((major << 5) | 25);
        out.extend_from_slice(&(val as u16).to_be_bytes());
    }
}

fn encode_cbor_int(val: i64, out: &mut Vec<u8>) {
    if val >= 0 {
        encode_cbor_uint(0, val as u64, out);
    } else {
        encode_cbor_uint(1, (-1 - val) as u64, out);
    }
}

fn encode_cbor_bytes(b: &[u8], out: &mut Vec<u8>) {
    encode_cbor_uint(2, b.len() as u64, out);
    out.extend_from_slice(b);
}

fn encode_es256_cose_key(uncompressed: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_cbor_uint(5, 5, &mut out);
    encode_cbor_int(1, &mut out);
    encode_cbor_int(2, &mut out);
    encode_cbor_int(3, &mut out);
    encode_cbor_int(-7, &mut out);
    encode_cbor_int(-1, &mut out);
    encode_cbor_int(1, &mut out);
    encode_cbor_int(-2, &mut out);
    encode_cbor_bytes(&uncompressed[1..33], &mut out);
    encode_cbor_int(-3, &mut out);
    encode_cbor_bytes(&uncompressed[33..65], &mut out);
    out
}

fn encode_ed25519_cose_key(pub_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_cbor_uint(5, 4, &mut out);
    encode_cbor_int(1, &mut out);
    encode_cbor_int(1, &mut out);
    encode_cbor_int(3, &mut out);
    encode_cbor_int(-8, &mut out);
    encode_cbor_int(-1, &mut out);
    encode_cbor_int(6, &mut out);
    encode_cbor_int(-2, &mut out);
    encode_cbor_bytes(pub_bytes, &mut out);
    out
}

fn encode_cbor_text(text: &str, out: &mut Vec<u8>) {
    encode_cbor_uint(3, text.len() as u64, out);
    out.extend_from_slice(text.as_bytes());
}

/// A CBOR attestation object: `fmt`, the CBOR `statement`, and
/// `auth_data`.
fn attestation_object(fmt: &str, statement: &[u8], auth_data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_cbor_uint(5, 3, &mut out);
    encode_cbor_text("fmt", &mut out);
    encode_cbor_text(fmt, &mut out);
    encode_cbor_text("attStmt", &mut out);
    out.extend_from_slice(statement);
    encode_cbor_text("authData", &mut out);
    encode_cbor_bytes(auth_data, &mut out);
    out
}

/// `WebAuthn.register`'s answer around `client_data` and
/// `attestation_object`.
fn browser_registration(client_data: &Value, attestation_object: &[u8]) -> Value {
    json!({
        "id": "a2V5",
        "rawId": "a2V5",
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data.to_string()),
            "attestationObject": URL_SAFE_NO_PAD.encode(attestation_object),
            "transports": ["usb", 7, "nfc"],
        },
    })
}

/// `credential` with the value at `pointer` replaced by `value`.
fn with(credential: &Value, pointer: &str, value: Value) -> Value {
    let mut changed = credential.clone();
    let mut nowhere = Value::Null;
    *changed.pointer_mut(pointer).unwrap_or(&mut nowhere) = value;
    changed
}

fn build_auth_data(
    rp_id: &str,
    flags: u8,
    sign_count: u32,
    attested: Option<(&[u8], &[u8])>,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&Sha256::digest(rp_id.as_bytes()));
    out.push(flags);
    out.extend_from_slice(&sign_count.to_be_bytes());
    if let Some((cred_id, cose_key)) = attested {
        out.extend_from_slice(&[0u8; 16]); // AAGUID
        out.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
        out.extend_from_slice(cred_id);
        out.extend_from_slice(cose_key);
    }
    out
}

#[test]
fn relying_party_strips_port_and_brackets_and_checks_origin(
) -> Result<(), Box<dyn std::error::Error>> {
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com:8443")?;
    assert_eq!(rp.rp_name, "OneUptime");
    assert_eq!(rp.rp_id, "oneuptime.example.com");
    assert_eq!(rp.origin, "https://oneuptime.example.com:8443");

    let v6 = RelyingPartyConfig::from_host(HttpProtocol::Https, "[::1]:8443")?;
    assert_eq!(v6.rp_id, "::1");
    assert_eq!(v6.origin, "https://[::1]:8443");

    assert!(assert_passkey_origin(Some(&rp.origin), &rp.origin).is_ok());
    assert!(assert_passkey_origin(Some("https://evil.com"), &rp.origin).is_err());
    assert!(assert_passkey_origin(None, &rp.origin).is_err());

    let cookie = build_passkey_login_cookie("chal-1", false, HttpProtocol::Https);
    let hdr = cookie.to_header_value();
    assert!(hdr.starts_with("oneuptime-passkey-login=chal-1;"));
    assert!(hdr.contains("HttpOnly; Secure; SameSite=Strict"));
    Ok(())
}

#[tokio::test]
async fn webauthn_es256_and_ed25519_registration_and_login_end_to_end(
) -> Result<(), Box<dyn std::error::Error>> {
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
    let cache = Arc::new(LocalCacheBackend::new(1000));
    let store = CacheChallengeStore::new(cache);
    let _ = format!("{store:?}");

    let user_id = Uuid::new_v4().to_string();
    let rng = SystemRandom::new();
    let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng).map_err(|_| "ecdsa gen")?;
    let key_pair = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref()).map_err(|_| "ecdsa parse")?;
    let cose_key = encode_es256_cose_key(key_pair.public_key().as_ref());
    let cred_id_raw = b"cred-es256-0001";
    let cred_id_b64 = URL_SAFE_NO_PAD.encode(cred_id_raw);

    // 1. Register discoverable passkey
    let (reg_opts, reg_chal) = generate_registration_options(
        &store,
        &rp,
        &user_id,
        "alice@example.com",
        "Alice",
        true,
        &[],
    )
    .await?;
    assert_eq!(reg_opts["rp"]["id"], "oneuptime.example.com");
    assert_eq!(
        reg_opts["authenticatorSelection"]["userVerification"],
        "required"
    );

    let reg_cd = serde_json::to_vec(&json!({
        "type": "webauthn.create",
        "challenge": reg_chal,
        "origin": rp.origin,
    }))?;
    let reg_ad = build_auth_data(
        &rp.rp_id,
        0x01 | 0x04 | 0x40,
        1,
        Some((cred_id_raw, &cose_key)),
    );
    let (got_id, got_cose, got_cnt, is_pk) = verify_registration_response(
        &store,
        &rp,
        &user_id,
        &RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&reg_cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&reg_ad),
            attestation_object_b64: None,
            transports: vec!["internal".to_string()],
        },
    )
    .await?;
    assert_eq!(got_id, cred_id_raw);
    assert_eq!(got_cose, cose_key);
    assert_eq!(got_cnt, 1);
    assert!(is_pk);

    // Challenge is single-use (replay fails!)
    assert!(verify_registration_response(
        &store,
        &rp,
        &user_id,
        &RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&reg_cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&reg_ad),
            attestation_object_b64: None,
            transports: vec![],
        },
    )
    .await
    .is_err());

    let stored_cred = StoredWebAuthnCredential {
        id: Uuid::new_v4().to_string(),
        user_id: user_id.clone(),
        credential_id: cred_id_b64.clone(),
        public_key_cose_b64: URL_SAFE_NO_PAD.encode(&cose_key),
        counter: 1,
        is_passkey: Some(true),
        name: "MacBook Touch ID".to_string(),
        transports: vec!["internal".to_string()],
    };

    // 2. Discoverable passkey login (requires UV=1 and userHandle == base64url(userId))
    let (pk_opts, chal_id) = generate_passkey_authentication_options(&store, &rp).await?;
    let pk_chal = pk_opts["challenge"]
        .as_str()
        .ok_or("challenge")?
        .to_string();
    let taken_chal = store
        .take(&challenge_keys::passkey_login(&chal_id))
        .await?
        .ok_or("taken")?;
    assert_eq!(taken_chal, pk_chal);

    let auth_cd = serde_json::to_vec(&json!({
        "type": "webauthn.get",
        "challenge": pk_chal,
        "origin": rp.origin,
    }))?;
    let auth_ad = build_auth_data(&rp.rp_id, 0x01 | 0x04, 2, None);
    let mut signed_msg = auth_ad.clone();
    signed_msg.extend_from_slice(&Sha256::digest(&auth_cd));
    let sig = key_pair.sign(&rng, &signed_msg).map_err(|_| "sign")?;

    let assertion = AuthenticationAssertionPayload {
        id: cred_id_b64.clone(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&auth_cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_ad),
        signature_b64: URL_SAFE_NO_PAD.encode(sig.as_ref()),
        user_handle_b64: Some(URL_SAFE_NO_PAD.encode(user_id.as_bytes())),
    };
    let new_cnt = verify_authentication_assertion(
        &rp,
        &pk_chal,
        UserVerificationPolicy::Required,
        &stored_cred,
        &assertion,
        true,
    )?;
    assert_eq!(new_cnt, 2);

    // Wrong userHandle fails for discoverable passkey
    let mut wrong_handle = assertion.clone();
    wrong_handle.user_handle_b64 = Some(URL_SAFE_NO_PAD.encode(b"someone-else"));
    assert!(verify_authentication_assertion(
        &rp,
        &pk_chal,
        UserVerificationPolicy::Required,
        &stored_cred,
        &wrong_handle,
        true,
    )
    .is_err());

    // Cloned counter (<= stored counter) fails!
    let mut stale_cred = stored_cred.clone();
    stale_cred.counter = 2;
    assert!(verify_authentication_assertion(
        &rp,
        &pk_chal,
        UserVerificationPolicy::Required,
        &stale_cred,
        &assertion,
        true,
    )
    .is_err());

    // 3. 2FA security key login (preferred UV -> accepts UV=0, e.g. clamshell laptop / plain USB key)
    let (_, sk_chal) = generate_security_key_authentication_options(
        &store,
        &rp,
        &user_id,
        std::slice::from_ref(&stored_cred),
    )
    .await?;
    let sk_cd = serde_json::to_vec(&json!({
        "type": "webauthn.get",
        "challenge": sk_chal,
        "origin": rp.origin,
    }))?;
    let sk_ad = build_auth_data(&rp.rp_id, 0x01, 5, None); // UP=1, UV=0
    let mut sk_msg = sk_ad.clone();
    sk_msg.extend_from_slice(&Sha256::digest(&sk_cd));
    let sk_sig = key_pair.sign(&rng, &sk_msg).map_err(|_| "sign")?;
    let sk_assertion = AuthenticationAssertionPayload {
        id: cred_id_b64,
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&sk_cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&sk_ad),
        signature_b64: URL_SAFE_NO_PAD.encode(sk_sig.as_ref()),
        user_handle_b64: None,
    };
    assert_eq!(
        verify_authentication_assertion(
            &rp,
            &sk_chal,
            UserVerificationPolicy::Preferred,
            &stored_cred,
            &sk_assertion,
            false,
        )?,
        5
    );
    // Same UV=0 assertion fails when UV is Required!
    assert!(verify_authentication_assertion(
        &rp,
        &sk_chal,
        UserVerificationPolicy::Required,
        &stored_cred,
        &sk_assertion,
        false,
    )
    .is_err());

    // 4. Ed25519 COSE key verification + reauthentication options
    let ed_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "ed gen")?;
    let ed_kp = Ed25519KeyPair::from_pkcs8(ed_pkcs8.as_ref()).map_err(|_| "ed parse")?;
    let ed_cose = encode_ed25519_cose_key(ed_kp.public_key().as_ref());
    let ed_key = parse_cose_public_key(&ed_cose)?;
    let ed_sig = ed_kp.sign(b"test-payload");
    verify_cose_signature(&ed_key, b"test-payload", ed_sig.as_ref())?;
    assert!(verify_cose_signature(&ed_key, b"tampered", ed_sig.as_ref()).is_err());

    Ok(())
}

#[tokio::test]
async fn mobile_passkey_pkce_handoff_and_failing_store() -> Result<(), Box<dyn std::error::Error>> {
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
    let http_rp = RelyingPartyConfig::from_host(HttpProtocol::Http, "localhost:3000")?;
    let store = InMemoryChallengeStore::new();

    let verifier = "v".repeat(64);
    let challenge = challenge_keys::sha256_b64url(&verifier);
    let state = "s".repeat(48);

    // Plain HTTP rejected for mobile passkey hand-off
    let req = MobilePasskeyRequest {
        code_challenge: challenge.clone(),
        code_challenge_method: "S256".to_string(),
        state: state.clone(),
    };
    assert!(MobilePasskeyLogin::validate_request(&req, &http_rp).is_err());

    let ctx = MobilePasskeyLogin::validate_request(&req, &rp)?;
    let challenge_id = generate_webauthn_challenge();
    MobilePasskeyLogin::store_challenge_context(&store, &challenge_id, &ctx).await?;
    // Duplicate challenge_id rejected (NX)
    assert!(
        MobilePasskeyLogin::store_challenge_context(&store, &challenge_id, &ctx)
            .await
            .is_err()
    );

    let consumed = MobilePasskeyLogin::consume_challenge_context(&store, &challenge_id, &rp)
        .await?
        .ok_or("expected context")?;
    assert_eq!(consumed, ctx);
    assert!(
        MobilePasskeyLogin::consume_challenge_context(&store, &challenge_id, &rp)
            .await?
            .is_none()
    );

    let user_id = Uuid::new_v4().to_string();
    let signed_in = (user_id.as_str(), "the-passkey");
    let (code, deep_link) =
        MobilePasskeyLogin::create_authorization_code(&store, signed_in, &consumed, &rp).await?;
    assert!(deep_link.starts_with("oneuptime://passkey?"));
    assert!(deep_link.contains(&code));

    // Wrong verifier fails AND does NOT burn the code!
    assert!(MobilePasskeyLogin::exchange_authorization_code(
        &store,
        &MobilePasskeyExchangeRequest {
            code: code.clone(),
            code_verifier: "w".repeat(64),
            state: state.clone(),
        },
        &rp,
    )
    .await
    .is_err());

    // Legitimate app still succeeds with the right verifier
    let (redeemed_user_id, passkey_id) = MobilePasskeyLogin::exchange_authorization_code(
        &store,
        &MobilePasskeyExchangeRequest {
            code: code.clone(),
            code_verifier: verifier.clone(),
            state: state.clone(),
        },
        &rp,
    )
    .await?;
    assert_eq!((redeemed_user_id.as_str(), passkey_id.as_str()), signed_in);

    // Second redemption fails (one-time use)
    assert!(MobilePasskeyLogin::exchange_authorization_code(
        &store,
        &MobilePasskeyExchangeRequest {
            code,
            code_verifier: verifier,
            state,
        },
        &rp,
    )
    .await
    .is_err());

    // FailingChallengeStore fails closed with 503
    let failing = FailingChallengeStore;
    assert_eq!(
        failing
            .set_nx("k", "v".to_string(), Duration::from_secs(10))
            .await
            .err()
            .map(|e| e.status_code()),
        Some(http::StatusCode::SERVICE_UNAVAILABLE)
    );
    assert!(failing
        .set("k", "v".to_string(), Duration::from_secs(10))
        .await
        .is_err());
    assert!(failing.take("k").await.is_err());
    assert!(failing.take_if_json_matches("k", &[]).await.is_err());
    assert!(failing.get("k").await.is_err());
    assert!(failing.take_if_equals("k", "v").await.is_err());
    Ok(())
}

#[tokio::test]
async fn passkeys_rs256_cose_cache_store_expiry_and_error_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};

    // CacheChallengeStore set_nx & take_if_json_matches
    let cache_store = CacheChallengeStore::new(Arc::new(LocalCacheBackend::new(100)));
    assert!(
        cache_store
            .set_nx("nx1", r#"{"a":"1"}"#.to_string(), Duration::from_secs(10))
            .await?
    );
    assert!(
        !cache_store
            .set_nx("nx1", r#"{"a":"2"}"#.to_string(), Duration::from_secs(10))
            .await?
    );
    assert!(cache_store
        .take_if_json_matches("nx1", &[("a", "wrong")])
        .await?
        .is_none());
    assert!(cache_store
        .take_if_json_matches("nx1", &[("a", "1")])
        .await?
        .is_some());
    assert!(cache_store
        .take_if_json_matches("missing", &[("a", "1")])
        .await?
        .is_none());

    // CacheChallengeStore get leaves the entry; take_if_equals takes only its own value
    let held = Duration::from_secs(10);
    cache_store.set("fence", "1:ours".to_string(), held).await?;
    assert_eq!(cache_store.get("fence").await?.as_deref(), Some("1:ours"));
    assert_eq!(cache_store.get("fence").await?.as_deref(), Some("1:ours"));
    assert!(!cache_store.take_if_equals("fence", "1:theirs").await?);
    assert!(cache_store.take_if_equals("fence", "1:ours").await?);
    assert_eq!(cache_store.get("fence").await?, None);
    assert!(!cache_store.take_if_equals("fence", "1:ours").await?);

    // InMemoryChallengeStore expiry on take, set_nx, take_if_json_matches
    let mem = InMemoryChallengeStore::new();
    mem.set("exp1", r#"{"k":"v"}"#.to_string(), Duration::from_millis(5))
        .await?;
    mem.set("exp2", r#"{"k":"v"}"#.to_string(), Duration::from_millis(5))
        .await?;
    mem.set("exp3", "not-json".to_string(), Duration::from_secs(10))
        .await?;
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert!(mem.take("exp1").await?.is_none());
    assert!(mem
        .take_if_json_matches("exp2", &[("k", "v")])
        .await?
        .is_none());
    assert!(
        mem.set_nx("exp1", "fresh".to_string(), Duration::from_secs(10))
            .await?
    );
    assert!(mem
        .take_if_json_matches("exp3", &[("k", "v")])
        .await?
        .is_none());

    // InMemoryChallengeStore get leaves the entry; take_if_equals takes only its own,
    // live value
    mem.set("fence", "1:ours".to_string(), Duration::from_secs(10))
        .await?;
    assert_eq!(mem.get("fence").await?.as_deref(), Some("1:ours"));
    assert_eq!(mem.get("fence").await?.as_deref(), Some("1:ours"));
    assert!(!mem.take_if_equals("fence", "1:theirs").await?);
    assert!(mem.take_if_equals("fence", "1:ours").await?);
    assert_eq!(mem.get("fence").await?, None);
    mem.set("gone", "1:ours".to_string(), Duration::from_millis(5))
        .await?;
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert_eq!(mem.get("gone").await?, None);
    assert!(!mem.take_if_equals("gone", "1:ours").await?);

    // RS256 COSE key parsing & signature verification
    let rsa_kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
    let der = rsa_kp.public_key().as_ref();
    // Extract n and e from PKCS#1 DER via simple TLV scan
    // A 2048-bit key's SEQUENCE length is in the long form.
    let mut p = 0;
    assert_eq!(der[p], 0x30);
    p += 1;
    assert!(der[p] >= 0x80);
    let nb = usize::from(der[p] & 0x7f);
    p += 1 + nb;
    let read_int = |buf: &[u8], idx: &mut usize| -> Vec<u8> {
        *idx += 1; // 0x02
        let b = buf[*idx];
        *idx += 1;
        let len = if b < 0x80 {
            usize::from(b)
        } else {
            let nb = usize::from(b & 0x7f);
            let mut l = 0usize;
            for _ in 0..nb {
                l = (l << 8) | usize::from(buf[*idx]);
                *idx += 1;
            }
            l
        };
        let v = buf[*idx..*idx + len].to_vec();
        *idx += len;
        if v.first() == Some(&0) && v.len() > 1 {
            v[1..].to_vec()
        } else {
            v
        }
    };
    let n_bytes = read_int(der, &mut p);
    let e_bytes = read_int(der, &mut p);

    let mut rsa_cose = Vec::new();
    encode_cbor_uint(5, 4, &mut rsa_cose);
    encode_cbor_int(1, &mut rsa_cose);
    encode_cbor_int(3, &mut rsa_cose);
    encode_cbor_int(3, &mut rsa_cose);
    encode_cbor_int(-257, &mut rsa_cose);
    encode_cbor_int(-1, &mut rsa_cose);
    encode_cbor_bytes(&n_bytes, &mut rsa_cose);
    encode_cbor_int(-2, &mut rsa_cose);
    encode_cbor_bytes(&e_bytes, &mut rsa_cose);

    let parsed_rsa = parse_cose_public_key(&rsa_cose)?;
    let mut rsa_sig = vec![0u8; rsa_kp.public_modulus_len()];
    let rng = SystemRandom::new();
    let signed = rsa_kp.sign(&RSA_PKCS1_SHA256, &rng, b"webauthn-rsa", &mut rsa_sig);
    signed.map_err(|_| "rsa sign")?;
    verify_cose_signature(&parsed_rsa, b"webauthn-rsa", &rsa_sig)?;

    // Invalid COSE keys & CBOR edge cases
    assert!(parse_cose_public_key(&[]).is_err());
    assert!(parse_cose_public_key(&[0x01]).is_err()); // not map
    assert!(parse_cose_public_key(&[0xa0]).is_err()); // empty map missing kty
    assert!(parse_cose_public_key(&[0xb9, 0x00, 0x64]).is_err()); // map > 64
    assert!(parse_cose_public_key(&[0x58]).is_err()); // truncated uint8
    assert!(parse_cose_public_key(&[0x59, 0x00]).is_err()); // truncated uint16
    assert!(parse_cose_public_key(&[0x5a, 0x00, 0x01]).is_err()); // truncated uint32
    assert!(parse_cose_public_key(&[0x5b]).is_err()); // unsupported ai
    assert!(parse_cose_public_key(&[0x61, b'a']).is_err()); // text major type

    // ClientDataJSON & AuthenticatorData & empty credentials error branches
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
    assert!(RelyingPartyConfig::from_host(HttpProtocol::Https, "").is_err());
    assert!(
        generate_security_key_authentication_options(&mem, &rp, "u1", &[])
            .await
            .is_err()
    );

    assert!(verify_client_data_json(b"{bad", "webauthn.get", "c", &rp.origin).is_err());
    assert!(verify_client_data_json(
        br#"{"type":"webauthn.create","challenge":"c","origin":"https://oneuptime.example.com"}"#,
        "webauthn.get",
        "c",
        &rp.origin
    )
    .is_err());
    assert!(verify_client_data_json(
        br#"{"type":"webauthn.get","challenge":"wrong","origin":"https://oneuptime.example.com"}"#,
        "webauthn.get",
        "c",
        &rp.origin
    )
    .is_err());
    assert!(verify_client_data_json(
        br#"{"type":"webauthn.get","challenge":"c","origin":"https://evil.com"}"#,
        "webauthn.get",
        "c",
        &rp.origin
    )
    .is_err());
    // Taken from another site's frame too, as simplewebauthn takes it.
    let framed = verify_client_data_json(
        br#"{"type":"webauthn.get","challenge":"c","origin":"https://oneuptime.example.com","crossOrigin":true}"#,
        "webauthn.get",
        "c",
        &rp.origin,
    )?;
    assert_eq!(framed.cross_origin, Some(true));

    assert!(parse_authenticator_data(&[0u8; 10]).is_err());
    assert!(parse_authenticator_data(&build_auth_data(&rp.rp_id, 0x41, 0, None)).is_err()); // AT set but truncated
    let bad_rp_ad = parse_authenticator_data(&build_auth_data("other.com", 0x01, 0, None))?;
    assert!(verify_auth_data_flags(&bad_rp_ad, &rp.rp_id, false).is_err());
    let no_up_ad = parse_authenticator_data(&build_auth_data(&rp.rp_id, 0x00, 0, None))?;
    assert!(verify_auth_data_flags(&no_up_ad, &rp.rp_id, false).is_err());

    // Security-key registration (is_passkey = false) with transports + registration error paths
    let cred_with_transports = StoredWebAuthnCredential {
        id: "rec-1".to_string(),
        name: "YubiKey".to_string(),
        credential_id: "cid".to_string(),
        user_id: "u1".to_string(),
        public_key_cose_b64: "!!!bad!!!".to_string(),
        counter: 0,
        transports: vec!["usb".to_string()],
        is_passkey: Some(false),
    };
    let (reg_opts, _) = generate_registration_options(
        &mem,
        &rp,
        "u-sec",
        "sec@example.com",
        "Sec",
        false,
        std::slice::from_ref(&cred_with_transports),
    )
    .await?;
    assert_eq!(reg_opts["excludeCredentials"][0]["transports"][0], "usb");
    let (sk_opts, _) = generate_security_key_authentication_options(
        &mem,
        &rp,
        "u-sec",
        std::slice::from_ref(&cred_with_transports),
    )
    .await?;
    assert_eq!(sk_opts["allowCredentials"][0]["transports"][0], "usb");

    // Bad stored registration JSON / missing challenge / bad b64 / missing AT / mismatched cred id
    mem.set(
        &challenge_keys::registration("u-bad1"),
        "{bad".to_string(),
        Duration::from_secs(10),
    )
    .await?;
    assert!(verify_registration_response(
        &mem,
        &rp,
        "u-bad1",
        &RegistrationResponsePayload {
            id: "x".to_string(),
            client_data_json_b64: "x".to_string(),
            authenticator_data_b64: "x".to_string(),
            attestation_object_b64: None,
            transports: vec![],
        }
    )
    .await
    .is_err());

    mem.set(
        &challenge_keys::registration("u-bad2"),
        "{}".to_string(),
        Duration::from_secs(10),
    )
    .await?;
    assert!(verify_registration_response(
        &mem,
        &rp,
        "u-bad2",
        &RegistrationResponsePayload {
            id: "x".to_string(),
            client_data_json_b64: "x".to_string(),
            authenticator_data_b64: "x".to_string(),
            attestation_object_b64: None,
            transports: vec![],
        }
    )
    .await
    .is_err());

    let valid_reg_chal =
        json!({"challenge":"c1","requireUserVerification":false,"isPasskey":false}).to_string();
    mem.set(
        &challenge_keys::registration("u-bad3"),
        valid_reg_chal.clone(),
        Duration::from_secs(10),
    )
    .await?;
    assert!(verify_registration_response(
        &mem,
        &rp,
        "u-bad3",
        &RegistrationResponsePayload {
            id: "x".to_string(),
            client_data_json_b64: "!!!".to_string(),
            authenticator_data_b64: "x".to_string(),
            attestation_object_b64: None,
            transports: vec![],
        }
    )
    .await
    .is_err());

    let reg_cd = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
        &json!({"type":"webauthn.create","challenge":"c1","origin":rp.origin}),
    )?);
    mem.set(
        &challenge_keys::registration("u-bad4"),
        valid_reg_chal.clone(),
        Duration::from_secs(10),
    )
    .await?;
    assert!(verify_registration_response(
        &mem,
        &rp,
        "u-bad4",
        &RegistrationResponsePayload {
            id: "x".to_string(),
            client_data_json_b64: reg_cd.clone(),
            authenticator_data_b64: "!!!".to_string(),
            attestation_object_b64: None,
            transports: vec![],
        }
    )
    .await
    .is_err());

    // Valid UP=1 but NO AT flag -> missing attested credential ID
    let no_at = URL_SAFE_NO_PAD.encode(build_auth_data(&rp.rp_id, 0x01, 0, None));
    mem.set(
        &challenge_keys::registration("u-bad5"),
        valid_reg_chal.clone(),
        Duration::from_secs(10),
    )
    .await?;
    assert!(verify_registration_response(
        &mem,
        &rp,
        "u-bad5",
        &RegistrationResponsePayload {
            id: "x".to_string(),
            client_data_json_b64: reg_cd.clone(),
            authenticator_data_b64: no_at,
            attestation_object_b64: None,
            transports: vec![],
        }
    )
    .await
    .is_err());

    // Valid AT + COSE key but payload.id doesn't match attested credential ID
    let ed_pk8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "ed")?;
    let ed_kp = Ed25519KeyPair::from_pkcs8(ed_pk8.as_ref()).map_err(|_| "ed")?;
    let ed_cose = encode_ed25519_cose_key(ed_kp.public_key().as_ref());
    let with_at = URL_SAFE_NO_PAD.encode(build_auth_data(
        &rp.rp_id,
        0x41,
        0,
        Some((b"real-id", &ed_cose)),
    ));
    mem.set(
        &challenge_keys::registration("u-bad6"),
        valid_reg_chal,
        Duration::from_secs(10),
    )
    .await?;
    assert!(verify_registration_response(
        &mem,
        &rp,
        "u-bad6",
        &RegistrationResponsePayload {
            id: "wrong-id".to_string(),
            client_data_json_b64: reg_cd,
            authenticator_data_b64: with_at,
            attestation_object_b64: None,
            transports: vec![],
        }
    )
    .await
    .is_err());

    // Authentication assertion error branches: id mismatch, missing userHandle, bad b64s, bad stored COSE b64, bad sig b64
    let auth_cd = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
        &json!({"type":"webauthn.get","challenge":"ch","origin":rp.origin}),
    )?);
    let auth_ad = URL_SAFE_NO_PAD.encode(build_auth_data(&rp.rp_id, 0x05, 1, None));
    assert!(verify_authentication_assertion(
        &rp,
        "ch",
        UserVerificationPolicy::Preferred,
        &cred_with_transports,
        &AuthenticationAssertionPayload {
            id: "other".to_string(),
            client_data_json_b64: auth_cd.clone(),
            authenticator_data_b64: auth_ad.clone(),
            signature_b64: "AA".to_string(),
            user_handle_b64: None,
        },
        false
    )
    .is_err());
    assert!(verify_authentication_assertion(
        &rp,
        "ch",
        UserVerificationPolicy::Required,
        &cred_with_transports,
        &AuthenticationAssertionPayload {
            id: "cid".to_string(),
            client_data_json_b64: auth_cd.clone(),
            authenticator_data_b64: auth_ad.clone(),
            signature_b64: "AA".to_string(),
            user_handle_b64: None,
        },
        true
    )
    .is_err());
    assert!(verify_authentication_assertion(
        &rp,
        "ch",
        UserVerificationPolicy::Preferred,
        &cred_with_transports,
        &AuthenticationAssertionPayload {
            id: "cid".to_string(),
            client_data_json_b64: "!!!".to_string(),
            authenticator_data_b64: auth_ad.clone(),
            signature_b64: "AA".to_string(),
            user_handle_b64: None,
        },
        false
    )
    .is_err());
    assert!(verify_authentication_assertion(
        &rp,
        "ch",
        UserVerificationPolicy::Preferred,
        &cred_with_transports,
        &AuthenticationAssertionPayload {
            id: "cid".to_string(),
            client_data_json_b64: auth_cd.clone(),
            authenticator_data_b64: "!!!".to_string(),
            signature_b64: "AA".to_string(),
            user_handle_b64: None,
        },
        false
    )
    .is_err());
    assert!(verify_authentication_assertion(
        &rp,
        "ch",
        UserVerificationPolicy::Preferred,
        &cred_with_transports,
        &AuthenticationAssertionPayload {
            id: "cid".to_string(),
            client_data_json_b64: auth_cd.clone(),
            authenticator_data_b64: auth_ad.clone(),
            signature_b64: "AA".to_string(),
            user_handle_b64: None,
        },
        false
    )
    .is_err());
    let mut cred_valid_cose = cred_with_transports.clone();
    cred_valid_cose.public_key_cose_b64 = URL_SAFE_NO_PAD.encode(&ed_cose);
    assert!(verify_authentication_assertion(
        &rp,
        "ch",
        UserVerificationPolicy::Preferred,
        &cred_valid_cose,
        &AuthenticationAssertionPayload {
            id: "cid".to_string(),
            client_data_json_b64: auth_cd,
            authenticator_data_b64: auth_ad,
            signature_b64: "!!!".to_string(),
            user_handle_b64: None,
        },
        false
    )
    .is_err());

    // parse_authenticator_data: cred_len == 0 with AT set
    let mut zero_cred = build_auth_data(&rp.rp_id, 0x41, 0, None);
    zero_cred.extend_from_slice(&[0u8; 18]);
    assert!(parse_authenticator_data(&zero_cred).is_err());

    // COSE key detailed error branches + CBOR uint32 + truncated bytes
    let encode_map = |pairs: &[(i64, Result<i64, &[u8]>)]| -> Vec<u8> {
        let mut b = Vec::new();
        encode_cbor_uint(5, pairs.len() as u64, &mut b);
        for (k, v) in pairs {
            encode_cbor_int(*k, &mut b);
            match v {
                Ok(iv) => encode_cbor_int(*iv, &mut b),
                Err(bv) => encode_cbor_bytes(bv, &mut b),
            }
        }
        b
    };
    assert!(parse_cose_public_key(&encode_map(&[(1, Ok(2)), (3, Ok(-7)), (-1, Ok(2))])).is_err()); // wrong EC curve
    assert!(parse_cose_public_key(&encode_map(&[(1, Ok(2)), (3, Ok(-7)), (-1, Ok(1))])).is_err()); // missing x
    assert!(parse_cose_public_key(&encode_map(&[
        (1, Ok(2)),
        (3, Ok(-7)),
        (-1, Ok(1)),
        (-2, Err(&[0u8; 32]))
    ]))
    .is_err()); // missing y
    assert!(parse_cose_public_key(&encode_map(&[
        (1, Ok(2)),
        (3, Ok(-7)),
        (-1, Ok(1)),
        (-2, Err(&[0u8; 16])),
        (-3, Err(&[0u8; 32]))
    ]))
    .is_err()); // bad coord len
    assert!(parse_cose_public_key(&encode_map(&[(1, Ok(3)), (3, Ok(-257))])).is_err()); // RSA missing n
    assert!(parse_cose_public_key(&encode_map(&[
        (1, Ok(3)),
        (3, Ok(-257)),
        (-1, Err(&[1, 2]))
    ]))
    .is_err()); // RSA missing e
    assert!(parse_cose_public_key(&encode_map(&[(1, Ok(1)), (3, Ok(-8)), (-1, Ok(7))])).is_err()); // OKP bad curve
    assert!(parse_cose_public_key(&encode_map(&[(1, Ok(1)), (3, Ok(-8)), (-1, Ok(6))])).is_err()); // OKP missing x
    assert!(parse_cose_public_key(&encode_map(&[
        (1, Ok(1)),
        (3, Ok(-8)),
        (-1, Ok(6)),
        (-2, Err(&[0u8; 16]))
    ]))
    .is_err()); // OKP bad len
    assert!(parse_cose_public_key(&encode_map(&[(1, Ok(99)), (3, Ok(-99))])).is_err()); // unsupported kty/alg
    assert!(parse_cose_public_key(&[0x5a, 0x00, 0x00, 0x00, 0x10, 0x01]).is_err()); // uint32 truncated bytes

    // push_der_len medium branch (0x80..=0xff)
    let mut der_buf = Vec::new();
    push_der_len(&mut der_buf, 140);
    assert_eq!(der_buf, vec![0x81, 140]);

    // MobilePasskeyLogin edge errors
    let bad_req = MobilePasskeyRequest {
        code_challenge: "short".to_string(),
        code_challenge_method: "plain".to_string(),
        state: "short".to_string(),
    };
    assert!(MobilePasskeyLogin::validate_request(&bad_req, &rp).is_err());
    let http_rp = RelyingPartyConfig::from_host(HttpProtocol::Http, "oneuptime.example.com")?;
    let other_rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "other.example.com")?;
    let valid_v = "v".repeat(64);
    let valid_ctx = MobilePasskeyContext {
        code_challenge: challenge_keys::sha256_b64url(&valid_v),
        code_challenge_method: "S256".to_string(),
        state: "s".repeat(48),
        server_origin: rp.origin.clone(),
    };
    mem.set(
        &challenge_keys::mobile_passkey_challenge("bad-json"),
        "{bad".to_string(),
        Duration::from_secs(10),
    )
    .await?;
    assert!(
        MobilePasskeyLogin::consume_challenge_context(&mem, "bad-json", &rp)
            .await
            .is_err()
    );
    MobilePasskeyLogin::store_challenge_context(&mem, "wrong-origin", &valid_ctx).await?;
    assert!(
        MobilePasskeyLogin::consume_challenge_context(&mem, "wrong-origin", &other_rp)
            .await
            .is_err()
    );
    assert!(MobilePasskeyLogin::create_authorization_code(
        &mem,
        (&Uuid::new_v4().to_string(), "the-passkey"),
        &valid_ctx,
        &http_rp
    )
    .await
    .is_err());
    assert!(MobilePasskeyLogin::create_authorization_code(
        &mem,
        (&Uuid::new_v4().to_string(), "the-passkey"),
        &valid_ctx,
        &other_rp
    )
    .await
    .is_err());
    assert!(MobilePasskeyLogin::exchange_authorization_code(
        &mem,
        &MobilePasskeyExchangeRequest {
            code: "short".to_string(),
            code_verifier: valid_v.clone(),
            state: "s".repeat(48),
        },
        &rp
    )
    .await
    .is_err());

    // Stored code with non-UUID userId fails cleanly
    let fake_code = generate_webauthn_challenge();
    mem.set(
        &challenge_keys::mobile_passkey_code(&fake_code),
        json!({
            "codeChallenge": valid_ctx.code_challenge,
            "codeChallengeMethod": "S256",
            "state": valid_ctx.state,
            "serverOrigin": rp.origin,
            "userId": "not-a-uuid",
            "passkeyId": "the-passkey",
        })
        .to_string(),
        Duration::from_secs(60),
    )
    .await?;
    assert!(MobilePasskeyLogin::exchange_authorization_code(
        &mem,
        &MobilePasskeyExchangeRequest {
            code: fake_code,
            code_verifier: valid_v,
            state: valid_ctx.state,
        },
        &rp,
    )
    .await
    .is_err());

    Ok(())
}

#[test]
fn a_browser_registration_is_read_as_simplewebauthn_reads_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let origin = "https://oneuptime.example.com";
    let client_data = json!({ "type": "webauthn.create", "challenge": "c", "origin": origin });
    let auth_data = build_auth_data("oneuptime.example.com", 0x45, 0, Some((b"key", &[0xa0])));
    let none = attestation_object("none", &[0xa0], &auth_data);
    let good = browser_registration(&client_data, &none);
    let read = RegistrationResponsePayload::from_browser_json(&good).ok_or("read")?;
    let expected = RegistrationResponsePayload {
        id: "a2V5".to_string(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(client_data.to_string()),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&none)),
        transports: vec!["usb".to_string(), "nfc".to_string()],
    };
    assert_eq!(read, expected);
    let without_transports = with(&good, "/response/transports", json!(null));
    let read = RegistrationResponsePayload::from_browser_json(&without_transports);
    assert_eq!(read.map(|r| r.transports), Some(Vec::new()));

    // A statement holding a list, as `packed` with certificates does,
    // is read; what it attests is the attestation check's to judge.
    let mut packed = Vec::new();
    encode_cbor_uint(5, 2, &mut packed);
    encode_cbor_text("sig", &mut packed);
    encode_cbor_bytes(b"signature", &mut packed);
    encode_cbor_text("x5c", &mut packed);
    encode_cbor_uint(4, 1, &mut packed);
    encode_cbor_bytes(b"certificate", &mut packed);
    let packed = attestation_object("packed", &packed, &auth_data);
    let read = RegistrationResponsePayload::from_browser_json(&browser_registration(
        &client_data,
        &packed,
    ));
    assert_eq!(
        read.map(|r| r.authenticator_data_b64),
        Some(expected.authenticator_data_b64)
    );

    let refused =
        |credential: Value| RegistrationResponsePayload::from_browser_json(&credential).is_none();
    assert!(refused(json!("unreadable")));
    assert!(refused(with(&good, "/id", json!(""))));
    assert!(refused(with(&good, "/rawId", json!("b3RoZXI"))));
    assert!(refused(with(&good, "/type", json!("password"))));
    assert!(refused(with(&good, "/response/clientDataJSON", json!(7))));
    assert!(refused(with(
        &good,
        "/response/attestationObject",
        json!(7)
    )));
    assert!(refused(with(
        &good,
        "/response/attestationObject",
        json!("!!")
    )));
    let number = URL_SAFE_NO_PAD.encode([0x01]);
    assert!(refused(with(
        &good,
        "/response/attestationObject",
        json!(number)
    )));
    let mut text_auth_data = Vec::new();
    encode_cbor_uint(5, 1, &mut text_auth_data);
    encode_cbor_text("authData", &mut text_auth_data);
    encode_cbor_text("not bytes", &mut text_auth_data);
    let text_auth_data = URL_SAFE_NO_PAD.encode(text_auth_data);
    assert!(refused(with(
        &good,
        "/response/attestationObject",
        json!(text_auth_data)
    )));

    // simplewebauthn's token binding statuses for a registration.
    for (status, is_read) in [
        (json!({ "status": "present" }), true),
        (json!({ "status": "supported" }), true),
        (json!({ "status": "not-supported" }), true),
        (json!({ "status": "notSupported" }), false),
        (json!("present"), false),
    ] {
        let bound = json!({
            "type": "webauthn.create",
            "challenge": "c",
            "origin": origin,
            "tokenBinding": status,
        });
        let read =
            RegistrationResponsePayload::from_browser_json(&browser_registration(&bound, &none));
        assert_eq!(read.is_some(), is_read, "{bound}");
    }

    // `parseBackupFlags`: backed up (BS) only when it can be (BE).
    for (flags, is_read) in [(0x45 | 0x10, false), (0x45 | 0x18, true)] {
        let auth_data = build_auth_data("oneuptime.example.com", flags, 0, Some((b"key", &[0xa0])));
        let object = attestation_object("none", &[0xa0], &auth_data);
        let read = RegistrationResponsePayload::from_browser_json(&browser_registration(
            &client_data,
            &object,
        ));
        assert_eq!(read.is_some(), is_read, "{flags:#x}");
    }
    Ok(())
}

#[test]
fn a_browser_assertion_is_read_as_simplewebauthn_reads_it() -> Result<(), Box<dyn std::error::Error>>
{
    let client_data = |binding: Value| {
        let data = json!({
            "type": "webauthn.get",
            "challenge": "c",
            "origin": "https://oneuptime.example.com",
            "tokenBinding": binding,
        });
        URL_SAFE_NO_PAD.encode(data.to_string())
    };
    let assertion = |user_handle: Value| {
        json!({
            "id": "a2V5",
            "rawId": "a2V5",
            "type": "public-key",
            "response": {
                "clientDataJSON": client_data(json!(null)),
                "authenticatorData": "AAAA=",
                "signature": "c2ln",
                "userHandle": user_handle,
            },
        })
    };
    let read = AuthenticationAssertionPayload::from_browser_json(&assertion(json!("dXNlcg")))
        .ok_or("read")?;
    assert_eq!(read.user_handle_b64.as_deref(), Some("dXNlcg"));
    assert_eq!(read.authenticator_data_b64, "AAAA");
    assert_eq!(read.signature_b64, "c2ln");
    for none in [json!(null), json!(false), json!(0), json!("")] {
        let read = AuthenticationAssertionPayload::from_browser_json(&assertion(none.clone()));
        assert_eq!(read.map(|r| r.user_handle_b64), Some(None), "{none}");
    }
    for refused in [json!(true), json!(5), json!([]), json!({})] {
        let read = AuthenticationAssertionPayload::from_browser_json(&assertion(refused.clone()));
        assert!(read.is_none(), "{refused}");
    }
    let good = assertion(json!(null));
    for pointer in ["/response/authenticatorData", "/response/signature"] {
        let read =
            AuthenticationAssertionPayload::from_browser_json(&with(&good, pointer, json!(1)));
        assert!(read.is_none(), "{pointer}");
    }

    // simplewebauthn's token binding statuses for an assertion.
    for (status, is_read) in [("notSupported", true), ("not-supported", false)] {
        let bound = with(
            &good,
            "/response/clientDataJSON",
            json!(client_data(json!({ "status": status }))),
        );
        let read = AuthenticationAssertionPayload::from_browser_json(&bound);
        assert_eq!(read.is_some(), is_read, "{status}");
    }

    // `parseBackupFlags`, on the data the assertion carries.
    let mut backed_up = vec![0u8; 37];
    backed_up[32] = 0x01 | 0x10;
    let backed_up = URL_SAFE_NO_PAD.encode(backed_up);
    let read = AuthenticationAssertionPayload::from_browser_json(&with(
        &good,
        "/response/authenticatorData",
        json!(backed_up),
    ));
    assert!(read.is_none());
    Ok(())
}

#[test]
fn cbor_reads_text_and_lists_and_refuses_what_no_webauthn_item_is() {
    let decodes = |bytes: &[u8]| decode_cbor(bytes, &mut 0).is_ok();
    assert!(decodes(&[0x62, b'o', b'k']));
    assert!(!decodes(&[0x62, 0xff, 0xfe])); // text that is not UTF-8
    assert!(!decodes(&[0x62, b'o'])); // truncated text
    assert!(!decodes(&[0x98, 65])); // a list of more than 64
    assert!(!decodes(&[0x82, 0x01])); // a list missing an item
    assert!(!decodes(&[0xf5])); // a simple value, no WebAuthn item's

    // Nesting: eight lists deep is read, nine is refused.
    assert!(decodes(&[vec![0x81; 8], vec![0x01]].concat()));
    assert!(!decodes(&[vec![0x81; 9], vec![0x01]].concat()));
    // A tower of maps as tall as a request body could make is refused,
    // not followed down until the stack runs out.
    let tower: Vec<u8> = std::iter::repeat_n([0xa1, 0x01], 1_000_000)
        .flatten()
        .collect();
    assert!(!decodes(&tower));
}

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.push(tag);
    if body.len() < 0x80 {
        out.push(body.len() as u8);
    } else if body.len() <= 0xff {
        out.push(0x81);
        out.push(body.len() as u8);
    } else {
        out.push(0x82);
        out.push(((body.len() >> 8) & 0xff) as u8);
        out.push((body.len() & 0xff) as u8);
    }
    out.extend_from_slice(body);
    out
}

fn build_self_signed_p256_cert_der(
    kp: &EcdsaKeyPair,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    // ecdsa-with-SHA256 OID: 1.2.840.10045.4.3.2
    const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    const OID_EC_PUB: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    const OID_CN: &[u8] = &[0x55, 0x04, 0x03];

    let sig_alg = der_tlv(0x30, &der_tlv(0x06, OID_ECDSA_SHA256));
    let name = {
        let mut atv = der_tlv(0x06, OID_CN);
        atv.extend_from_slice(&der_tlv(0x0c, b"Test Attestation CA"));
        der_tlv(0x30, &der_tlv(0x31, &der_tlv(0x30, &atv)))
    };
    let validity = {
        let mut b = der_tlv(0x17, b"250101000000Z");
        b.extend_from_slice(&der_tlv(0x17, b"350101000000Z"));
        der_tlv(0x30, &b)
    };
    let spki = {
        let mut alg = der_tlv(0x06, OID_EC_PUB);
        alg.extend_from_slice(&der_tlv(0x06, OID_P256));
        let mut bits = Vec::with_capacity(1 + kp.public_key().as_ref().len());
        bits.push(0x00);
        bits.extend_from_slice(kp.public_key().as_ref());
        let mut body = der_tlv(0x30, &alg);
        body.extend_from_slice(&der_tlv(0x03, &bits));
        der_tlv(0x30, &body)
    };
    let mut tbs_body = Vec::new();
    tbs_body.extend_from_slice(&der_tlv(0xa0, &der_tlv(0x02, &[0x02])));
    tbs_body.extend_from_slice(&der_tlv(0x02, &[0x01]));
    tbs_body.extend_from_slice(&sig_alg);
    tbs_body.extend_from_slice(&name);
    tbs_body.extend_from_slice(&validity);
    tbs_body.extend_from_slice(&name);
    tbs_body.extend_from_slice(&spki);
    let tbs = der_tlv(0x30, &tbs_body);

    let sig = kp
        .sign(&SystemRandom::new(), &tbs)
        .map_err(|_| "sign cert")?;
    let mut sig_bits = Vec::with_capacity(1 + sig.as_ref().len());
    sig_bits.push(0x00);
    sig_bits.extend_from_slice(sig.as_ref());

    let mut cert_body = Vec::new();
    cert_body.extend_from_slice(&tbs);
    cert_body.extend_from_slice(&sig_alg);
    cert_body.extend_from_slice(&der_tlv(0x03, &sig_bits));
    Ok(der_tlv(0x30, &cert_body))
}

#[tokio::test]
async fn webauthn_registration_verifies_none_packed_self_packed_x5c_and_fido_u2f_attestation(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = InMemoryChallengeStore::new();
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
    let user_id = Uuid::new_v4().to_string();
    let rng = SystemRandom::new();

    // Credential key pair (ES256 P-256)
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| "gen cred key")?;
    let cred_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(|_| "parse cred key")?;
    let pub_bytes = cred_kp.public_key().as_ref();
    let cose_key = encode_es256_cose_key(pub_bytes);
    let cred_id = b"att-test-cred-id";
    let cred_id_b64 = URL_SAFE_NO_PAD.encode(cred_id);
    let auth_data = build_auth_data(&rp.rp_id, 0x45, 1, Some((cred_id, &cose_key)));

    // Attestation CA key pair (ES256 P-256) + DER X.509 certificate
    let att_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| "gen att key")?;
    let att_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, att_pkcs8.as_ref())
        .map_err(|_| "parse att key")?;
    let att_cert_der = build_self_signed_p256_cert_der(&att_kp)?;

    let make_cd = |challenge: &str| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        Ok(serde_json::to_vec(&json!({
            "type": "webauthn.create",
            "challenge": challenge,
            "origin": rp.origin,
        }))?)
    };

    // 1. `none` with empty attStmt -> OK
    let (_, ch) =
        generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
    let cd = make_cd(&ch)?;
    let none_ok = attestation_object("none", &[0xa0], &auth_data);
    let payload = RegistrationResponsePayload {
        id: cred_id_b64.clone(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&none_ok)),
        transports: vec![],
    };
    assert!(
        verify_registration_response(&store, &rp, &user_id, &payload)
            .await
            .is_ok()
    );

    // 2. `none` with non-empty attStmt -> REJECTED
    let (_, ch) =
        generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
    let cd = make_cd(&ch)?;
    let mut non_empty = Vec::new();
    encode_cbor_uint(5, 1, &mut non_empty);
    encode_cbor_text("sig", &mut non_empty);
    encode_cbor_bytes(b"bogus", &mut non_empty);
    let none_bad = attestation_object("none", &non_empty, &auth_data);
    let payload = RegistrationResponsePayload {
        id: cred_id_b64.clone(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&none_bad)),
        transports: vec![],
    };
    assert!(
        verify_registration_response(&store, &rp, &user_id, &payload)
            .await
            .is_err()
    );

    // 3. `packed` self-attestation -> OK when valid, REJECTED when tampered or wrong alg
    let (_, ch) =
        generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
    let cd = make_cd(&ch)?;
    let mut signed = auth_data.clone();
    signed.extend_from_slice(&Sha256::digest(&cd));
    let self_sig = cred_kp.sign(&rng, &signed).map_err(|_| "self sign")?;
    let mut packed_self_stmt = Vec::new();
    encode_cbor_uint(5, 2, &mut packed_self_stmt);
    encode_cbor_text("alg", &mut packed_self_stmt);
    encode_cbor_int(-7, &mut packed_self_stmt);
    encode_cbor_text("sig", &mut packed_self_stmt);
    encode_cbor_bytes(self_sig.as_ref(), &mut packed_self_stmt);
    let packed_self = attestation_object("packed", &packed_self_stmt, &auth_data);
    let payload = RegistrationResponsePayload {
        id: cred_id_b64.clone(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&packed_self)),
        transports: vec![],
    };
    assert!(
        verify_registration_response(&store, &rp, &user_id, &payload)
            .await
            .is_ok()
    );

    // Tampered packed self-attestation signature -> REJECTED
    let (_, ch) =
        generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
    let cd = make_cd(&ch)?;
    let mut bad_stmt = Vec::new();
    encode_cbor_uint(5, 2, &mut bad_stmt);
    encode_cbor_text("alg", &mut bad_stmt);
    encode_cbor_int(-7, &mut bad_stmt);
    encode_cbor_text("sig", &mut bad_stmt);
    encode_cbor_bytes(b"tampered-signature", &mut bad_stmt);
    let packed_bad = attestation_object("packed", &bad_stmt, &auth_data);
    let payload = RegistrationResponsePayload {
        id: cred_id_b64.clone(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&packed_bad)),
        transports: vec![],
    };
    assert!(
        verify_registration_response(&store, &rp, &user_id, &payload)
            .await
            .is_err()
    );

    // 4. `packed` full x5c attestation -> OK when signed by leaf cert, REJECTED when tampered
    let (_, ch) =
        generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
    let cd = make_cd(&ch)?;
    let mut signed = auth_data.clone();
    signed.extend_from_slice(&Sha256::digest(&cd));
    let x5c_sig = att_kp.sign(&rng, &signed).map_err(|_| "x5c sign")?;
    let mut x5c_stmt = Vec::new();
    encode_cbor_uint(5, 3, &mut x5c_stmt);
    encode_cbor_text("alg", &mut x5c_stmt);
    encode_cbor_int(-7, &mut x5c_stmt);
    encode_cbor_text("sig", &mut x5c_stmt);
    encode_cbor_bytes(x5c_sig.as_ref(), &mut x5c_stmt);
    encode_cbor_text("x5c", &mut x5c_stmt);
    encode_cbor_uint(4, 1, &mut x5c_stmt);
    encode_cbor_bytes(&att_cert_der, &mut x5c_stmt);
    let packed_x5c = attestation_object("packed", &x5c_stmt, &auth_data);
    let payload = RegistrationResponsePayload {
        id: cred_id_b64.clone(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&packed_x5c)),
        transports: vec![],
    };
    assert!(
        verify_registration_response(&store, &rp, &user_id, &payload)
            .await
            .is_ok()
    );

    // 5. `fido-u2f` attestation -> OK when valid, REJECTED when tampered
    let (_, ch) =
        generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
    let cd = make_cd(&ch)?;
    let mut u2f_signed = Vec::new();
    u2f_signed.push(0x00);
    u2f_signed.extend_from_slice(&Sha256::digest(rp.rp_id.as_bytes()));
    u2f_signed.extend_from_slice(&Sha256::digest(&cd));
    u2f_signed.extend_from_slice(cred_id);
    u2f_signed.extend_from_slice(pub_bytes);
    let u2f_sig = att_kp.sign(&rng, &u2f_signed).map_err(|_| "u2f sign")?;
    let mut u2f_stmt = Vec::new();
    encode_cbor_uint(5, 2, &mut u2f_stmt);
    encode_cbor_text("sig", &mut u2f_stmt);
    encode_cbor_bytes(u2f_sig.as_ref(), &mut u2f_stmt);
    encode_cbor_text("x5c", &mut u2f_stmt);
    encode_cbor_uint(4, 1, &mut u2f_stmt);
    encode_cbor_bytes(&att_cert_der, &mut u2f_stmt);
    let u2f_ok = attestation_object("fido-u2f", &u2f_stmt, &auth_data);
    let payload = RegistrationResponsePayload {
        id: cred_id_b64.clone(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&u2f_ok)),
        transports: vec![],
    };
    assert!(
        verify_registration_response(&store, &rp, &user_id, &payload)
            .await
            .is_ok()
    );

    // 6. Unknown attestation format -> REJECTED
    let (_, ch) =
        generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
    let cd = make_cd(&ch)?;
    let unknown_fmt = attestation_object("bogus-fmt", &[0xa0], &auth_data);
    let payload = RegistrationResponsePayload {
        id: cred_id_b64,
        client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
        attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&unknown_fmt)),
        transports: vec![],
    };
    assert!(
        verify_registration_response(&store, &rp, &user_id, &payload)
            .await
            .is_err()
    );

    Ok(())
}

#[test]
fn attestation_object_and_packed_u2f_error_paths_are_rejected_cleanly(
) -> Result<(), Box<dyn std::error::Error>> {
    let auth_data = vec![0x11_u8; 40];
    let client_data = br#"{"type":"webauthn.create"}"#;
    let rp_id_hash = [0x22_u8; 32];
    let cred_id = b"cred-1";
    let es256_key = CosePublicKey::Es256 {
        uncompressed_point: {
            let mut pt = vec![0x04_u8];
            pt.extend_from_slice(&[0x33_u8; 64]);
            pt
        },
    };
    let rs256_key = CosePublicKey::Rs256 {
        pkcs1_der: vec![0x30, 0x05],
    };
    let ed_key = CosePublicKey::Ed25519 {
        public_key: vec![0x44_u8; 32],
    };

    // 1. Non-map CBOR & trailing bytes after CBOR map.
    let mut arr_cbor = Vec::new();
    encode_cbor_uint(4, 0, &mut arr_cbor);
    assert!(verify_attestation_object(
        &arr_cbor,
        &auth_data,
        client_data,
        &rp_id_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    let mut trailing = attestation_object("none", &[0xa0], &auth_data);
    trailing.push(0x00);
    assert!(verify_attestation_object(
        &trailing,
        &auth_data,
        client_data,
        &rp_id_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    // 2. Missing fmt / attStmt / authData / mismatched authData / extra ignored key.
    let mut missing_fmt = Vec::new();
    encode_cbor_uint(5, 3, &mut missing_fmt);
    encode_cbor_text("extra", &mut missing_fmt);
    encode_cbor_uint(0, 1, &mut missing_fmt);
    encode_cbor_text("attStmt", &mut missing_fmt);
    missing_fmt.push(0xa0);
    encode_cbor_text("authData", &mut missing_fmt);
    encode_cbor_bytes(&auth_data, &mut missing_fmt);
    assert!(verify_attestation_object(
        &missing_fmt,
        &auth_data,
        client_data,
        &rp_id_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    let mut missing_stmt = Vec::new();
    encode_cbor_uint(5, 2, &mut missing_stmt);
    encode_cbor_text("fmt", &mut missing_stmt);
    encode_cbor_text("none", &mut missing_stmt);
    encode_cbor_text("authData", &mut missing_stmt);
    encode_cbor_bytes(&auth_data, &mut missing_stmt);
    assert!(verify_attestation_object(
        &missing_stmt,
        &auth_data,
        client_data,
        &rp_id_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    let mut missing_ad = Vec::new();
    encode_cbor_uint(5, 2, &mut missing_ad);
    encode_cbor_text("fmt", &mut missing_ad);
    encode_cbor_text("none", &mut missing_ad);
    encode_cbor_text("attStmt", &mut missing_ad);
    missing_ad.push(0xa0);
    assert!(verify_attestation_object(
        &missing_ad,
        &auth_data,
        client_data,
        &rp_id_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    let wrong_ad = attestation_object("none", &[0xa0], b"different-auth-data");
    assert!(verify_attestation_object(
        &wrong_ad,
        &auth_data,
        client_data,
        &rp_id_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    // 3. Packed attestation rejections: ecdaaKeyId, missing alg, missing sig, bad x5c shapes,
    //    alg mismatch on self-attestation, and bad x5c signatures across P-384 / Ed25519 / RSA / unknown alg.
    let cd_hash = Sha256::digest(client_data);
    let ecdaa = vec![(
        CborItem::Text("ecdaaKeyId".into()),
        CborItem::Bytes(vec![1]),
    )];
    assert!(verify_packed_attestation(&ecdaa, &auth_data, &cd_hash, &es256_key).is_err());
    assert!(verify_packed_attestation(&[], &auth_data, &cd_hash, &es256_key).is_err());

    let no_sig = vec![(CborItem::Text("alg".into()), CborItem::Int(-7))];
    assert!(verify_packed_attestation(&no_sig, &auth_data, &cd_hash, &es256_key).is_err());

    let bad_x5c_not_arr = vec![
        (CborItem::Text("alg".into()), CborItem::Int(-7)),
        (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
        (CborItem::Text("x5c".into()), CborItem::Int(0)),
    ];
    assert!(verify_packed_attestation(&bad_x5c_not_arr, &auth_data, &cd_hash, &es256_key).is_err());

    let empty_x5c = vec![
        (CborItem::Text("alg".into()), CborItem::Int(-7)),
        (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
        (CborItem::Text("x5c".into()), CborItem::Array(vec![])),
    ];
    assert!(verify_packed_attestation(&empty_x5c, &auth_data, &cd_hash, &es256_key).is_err());

    let malformed_second_cert = vec![
        (CborItem::Text("alg".into()), CborItem::Int(-7)),
        (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
        (
            CborItem::Text("x5c".into()),
            CborItem::Array(vec![CborItem::Bytes(vec![1]), CborItem::Bytes(vec![])]),
        ),
    ];
    assert!(
        verify_packed_attestation(&malformed_second_cert, &auth_data, &cd_hash, &es256_key)
            .is_err()
    );

    // Self-attestation algorithm mismatch for ES256 / RS256 / Ed25519.
    let wrong_alg_es256 = vec![
        (CborItem::Text("alg".into()), CborItem::Int(-8)),
        (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
    ];
    assert!(verify_packed_attestation(&wrong_alg_es256, &auth_data, &cd_hash, &es256_key).is_err());
    assert!(verify_packed_attestation(&wrong_alg_es256, &auth_data, &cd_hash, &rs256_key).is_err());
    let wrong_alg_ed = vec![
        (CborItem::Text("alg".into()), CborItem::Int(-7)),
        (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
    ];
    assert!(verify_packed_attestation(&wrong_alg_ed, &auth_data, &cd_hash, &ed_key).is_err());

    // Helper building a minimal DER X.509 cert carrying any SubjectPublicKeyInfo bytes.
    let cert_with_spki = |spki: Vec<u8>| -> Vec<u8> {
        let sig_alg = der_tlv(
            0x30,
            &der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
        );
        let name = der_tlv(0x30, &[]);
        let validity = {
            let mut b = der_tlv(0x17, b"250101000000Z");
            b.extend_from_slice(&der_tlv(0x17, b"350101000000Z"));
            der_tlv(0x30, &b)
        };
        let mut tbs_body = Vec::new();
        tbs_body.extend_from_slice(&der_tlv(0xa0, &der_tlv(0x02, &[0x02])));
        tbs_body.extend_from_slice(&der_tlv(0x02, &[0x01]));
        tbs_body.extend_from_slice(&sig_alg);
        tbs_body.extend_from_slice(&name);
        tbs_body.extend_from_slice(&validity);
        tbs_body.extend_from_slice(&name);
        tbs_body.extend_from_slice(&spki);
        let mut cert = der_tlv(0x30, &tbs_body);
        cert.extend_from_slice(&sig_alg);
        cert.extend_from_slice(&der_tlv(0x03, &[0x00, 0x01]));
        der_tlv(0x30, &cert)
    };
    let ed_spki = {
        let alg = der_tlv(0x30, &der_tlv(0x06, &[0x2b, 0x65, 0x70]));
        let mut bits = vec![0x00_u8];
        bits.extend_from_slice(&[0x55_u8; 32]);
        let mut body = alg;
        body.extend_from_slice(&der_tlv(0x03, &bits));
        der_tlv(0x30, &body)
    };
    let p384_spki = {
        let mut alg_inner = der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
        alg_inner.extend_from_slice(&der_tlv(0x06, &[0x2b, 0x81, 0x04, 0x00, 0x22]));
        let mut bits = vec![0x00_u8, 0x04];
        bits.extend_from_slice(&[0x66_u8; 96]);
        let mut body = der_tlv(0x30, &alg_inner);
        body.extend_from_slice(&der_tlv(0x03, &bits));
        der_tlv(0x30, &body)
    };
    let rsa_spki = {
        let mut alg_inner = der_tlv(
            0x06,
            &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
        );
        alg_inner.extend_from_slice(&[0x05, 0x00]);
        let mut bits = vec![0x00_u8];
        bits.extend_from_slice(&der_tlv(0x30, &der_tlv(0x02, &[0x01])));
        let mut body = der_tlv(0x30, &alg_inner);
        body.extend_from_slice(&der_tlv(0x03, &bits));
        der_tlv(0x30, &body)
    };
    let ed_cert_der = cert_with_spki(ed_spki);
    let p384_cert_der = cert_with_spki(p384_spki);
    let rsa_cert_der = cert_with_spki(rsa_spki);

    // x5c signature failure with Ed25519, P-384, RSA, and mismatched alg certificates.
    for (alg, cert_der) in [
        (-8, &ed_cert_der),
        (-35, &p384_cert_der),
        (-257, &rsa_cert_der),
        (-999, &ed_cert_der),
    ] {
        let x5c = vec![
            (CborItem::Text("alg".into()), CborItem::Int(alg)),
            (
                CborItem::Text("sig".into()),
                CborItem::Bytes(vec![0xaa; 64]),
            ),
            (
                CborItem::Text("x5c".into()),
                CborItem::Array(vec![CborItem::Bytes(cert_der.clone())]),
            ),
        ];
        assert!(verify_packed_attestation(&x5c, &auth_data, &cd_hash, &es256_key).is_err());
    }

    // 4. fido-u2f attestation rejections: non-ES256 key, malformed point, missing sig, bad x5c,
    //    non-P256 cert, and bad signature.
    assert!(verify_fido_u2f_attestation(&[], &rp_id_hash, &cd_hash, cred_id, &ed_key).is_err());
    let bad_pt = CosePublicKey::Es256 {
        uncompressed_point: vec![0x02; 33],
    };
    assert!(verify_fido_u2f_attestation(&[], &rp_id_hash, &cd_hash, cred_id, &bad_pt).is_err());
    assert!(verify_fido_u2f_attestation(&[], &rp_id_hash, &cd_hash, cred_id, &es256_key).is_err());

    let u2f_no_x5c = vec![(CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2]))];
    assert!(
        verify_fido_u2f_attestation(&u2f_no_x5c, &rp_id_hash, &cd_hash, cred_id, &es256_key)
            .is_err()
    );

    let u2f_empty_cert = vec![
        (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
        (
            CborItem::Text("x5c".into()),
            CborItem::Array(vec![CborItem::Bytes(vec![])]),
        ),
    ];
    assert!(verify_fido_u2f_attestation(
        &u2f_empty_cert,
        &rp_id_hash,
        &cd_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    // Non-P256 cert (Ed25519) rejected for fido-u2f.
    let u2f_wrong_cert = vec![
        (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
        (
            CborItem::Text("x5c".into()),
            CborItem::Array(vec![CborItem::Bytes(ed_cert_der)]),
        ),
    ];
    assert!(verify_fido_u2f_attestation(
        &u2f_wrong_cert,
        &rp_id_hash,
        &cd_hash,
        cred_id,
        &es256_key
    )
    .is_err());

    // Valid P-256 cert with bad signature rejected for fido-u2f.
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| "gen p256")?;
    let p256_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(|_| "parse p256")?;
    let p256_cert_der = build_self_signed_p256_cert_der(&p256_kp)?;
    let u2f_bad_sig = vec![
        (
            CborItem::Text("sig".into()),
            CborItem::Bytes(vec![0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01]),
        ),
        (
            CborItem::Text("x5c".into()),
            CborItem::Array(vec![CborItem::Bytes(p256_cert_der)]),
        ),
    ];
    assert!(
        verify_fido_u2f_attestation(&u2f_bad_sig, &rp_id_hash, &cd_hash, cred_id, &es256_key)
            .is_err()
    );

    Ok(())
}
