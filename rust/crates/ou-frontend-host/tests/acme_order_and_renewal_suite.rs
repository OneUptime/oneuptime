//! End-to-end regression suite for Issue #14444:
//! - Real RFC 8555 ACME v2 HTTP-01 and DNS-01 issuance against a local mock ACME v2 CA
//! - Live PostgreSQL `"AcmeChallenge"` / `"AcmeCertificate"` persistence & cleanup (`PgAcmeStorage`)
//! - External Account Binding (EAB) verification and `badNonce` automatic retry
//! - Time-advancing proportional certificate renewal (`CertificateLifetime`: 90d & 24h short-lived)
//! - Structured RFC 7807 error classification & actionable owner-notice gating (no daily DNS blame)
//! - Uploaded custom domain certificate & key validation (`UploadedCertificate`)
//! - `acme-dns` and AWS SigV4 Route53 DNS-01 providers.
//! - Account keys as Node had them: RSA (RS256) as well as P-256 (ES256), from
//!   `LETS_ENCRYPT_ACCOUNT_KEY` in base64 or from the account key record, every request's JWS
//!   checked by the mock CA; private keys stored encrypted with `ENCRYPTION_SECRET`, and the
//!   stored account key never replaced.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, UnparsedPublicKey, VerificationAlgorithm,
    ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING,
    ECDSA_P384_SHA384_FIXED, RSA_PKCS1_2048_8192_SHA256,
};
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};
use ou_admin::certificates::{
    CertificateRows, EncryptionSecrets, PgCertificateRows, ACME_ACCOUNT_KEY_RECORD_DOMAIN,
};
use ou_frontend_host::acme::{
    build_p256_csr_der, certificate_needs_renewal, classify_acme_problem,
    evaluate_owner_certificate_notice, generate_p256_key_pair_pem, proportional_lead_time,
    validate_uploaded_custom_domain_certificate, AcmeDns01Provider, AcmeOrderError,
    AcmeOrderExecutor, AcmeOrderOptions, AcmeProblemDetails, AcmeStorage,
    CertificateOrderFailureCause, CertificateOrderFailureSide, EnsureCertificateOutcome,
    InMemoryAcmeStorage, OwnerCertificateNoticeDecision, PgAcmeStorage,
    ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE, ACCOUNT_KEY_UNDECRYPTABLE_MESSAGE,
    ACCOUNT_KEY_UNREADABLE_MESSAGE, ACME_ACCOUNT_KEY_RECORD_CERTIFICATE, DEFAULT_RENEWAL_LEAD_DAYS,
    UPLOADED_CERTIFICATE_EXPIRED_MESSAGE, UPLOADED_CERTIFICATE_MISSING_MESSAGE,
    UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE, UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
    UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE, UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE,
    UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE,
};
use ou_frontend_host::testing::{lets_encrypt_account_key_setting, Pages, Store};
use ou_frontend_host::tls::{
    acme_dns01_txt_value, compile_certified_key, generate_self_signed_with_window,
    parse_certificate_ndjson, AcmeChallengeStore, AcmeConfig, CertificateSource, Dns01Provider,
    Route53Dns01Provider, SniCertResolver,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The `ENCRYPTION_SECRET` the suite's PostgreSQL store keeps private keys under.
const ENCRYPTION_SECRET: &str = "acme-suite-encryption-secret";

/// How every value OneUptime stores encrypted begins: OpenSSL's `Salted__` header in base64
/// (`ENCRYPTED_VALUE_PREFIX`).
const CIPHERTEXT_PREFIX: &str = "U2FsdGVkX1";

/// `der` in PEM, under `label`.
fn pem_of(label: &str, der: &[u8]) -> String {
    let mut pem = format!("-----BEGIN {label}-----\n");
    for line in BASE64_STD.encode(der).as_bytes().chunks(64) {
        pem.push_str(&String::from_utf8_lossy(line));
        pem.push('\n');
    }
    pem.push_str(&format!("-----END {label}-----\n"));
    pem
}

/// A fresh RSA account key, as Node's were.
struct RsaAccountKey {
    /// Its PKCS#8 DER.
    pkcs8: Vec<u8>,
    /// The PKCS#1 DER (`RSAPrivateKey`) its PKCS#8 holds: acme-client's `createPrivateKey`
    /// wrote PKCS#1.
    pkcs1: Vec<u8>,
    /// Its JWK's `n`.
    n: String,
}

/// Makes an [`RsaAccountKey`].
fn rsa_account_key() -> Result<RsaAccountKey, Box<dyn std::error::Error>> {
    let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let pkcs8: Pkcs8V1Der<'static> = key.as_der()?;
    let pkcs8 = pkcs8.as_ref().to_vec();
    // PrivateKeyInfo ::= SEQUENCE { version, privateKeyAlgorithm, privateKey OCTET STRING }
    let (_, info, _) = read_der_tlv(&pkcs8)?;
    let (_, _, rest) = read_der_tlv(info)?;
    let (_, _, rest) = read_der_tlv(rest)?;
    let (0x04, pkcs1, _) = read_der_tlv(rest)? else {
        return Err("PKCS#8 without its private key".into());
    };
    let pkcs1 = pkcs1.to_vec();
    // RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER }
    let (_, public_key, _) = read_der_tlv(key.public_key().as_ref())?;
    let (_, modulus, _) = read_der_tlv(public_key)?;
    let modulus = modulus.strip_prefix(&[0u8]).unwrap_or(modulus);
    Ok(RsaAccountKey {
        pkcs8,
        pkcs1,
        n: BASE64_URL.encode(modulus),
    })
}

/// A fresh P-256 account key's PEM and its JWK's `x`.
fn p256_account_key() -> Result<(String, String), Box<dyn std::error::Error>> {
    let (der, pem) = generate_p256_key_pair_pem()?;
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der)?;
    Ok((pem, BASE64_URL.encode(&key.public_key().as_ref()[1..33])))
}

/// Writes an account key record as Node wrote it (`persistAcmeAccountKeyToDatabase`), its key
/// `stored` as it is, made at `created_at`.
async fn insert_account_key_record(
    pool: &PgPool,
    stored: &str,
    created_at: DateTime<Utc>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate"
           ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt",
            "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, TIMESTAMPTZ '9999-12-31 23:59:59+00', 1, $5, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(ACME_ACCOUNT_KEY_RECORD_DOMAIN)
    .bind(ACME_ACCOUNT_KEY_RECORD_CERTIFICATE)
    .bind(stored)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Every account key record, oldest first: its id, its key as stored, its version and when it
/// was last written.
async fn account_key_records(
    pool: &PgPool,
) -> Result<Vec<(Uuid, String, i32, DateTime<Utc>)>, Box<dyn std::error::Error>> {
    Ok(sqlx::query_as(
        r#"SELECT "_id", "certificateKey", "version", "updatedAt" FROM "AcmeCertificate"
           WHERE "domain" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(ACME_ACCOUNT_KEY_RECORD_DOMAIN)
    .fetch_all(pool)
    .await?)
}

/// The key of `domain`'s certificate, as `"AcmeCertificate"` stores it.
async fn stored_certificate_key(
    pool: &PgPool,
    domain: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "certificateKey" FROM "AcmeCertificate"
           WHERE "domain" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(domain)
    .fetch_one(pool)
    .await?)
}

/// The mock CA's directory, with no EAB.
fn mock_config(base_url: &str) -> AcmeConfig {
    AcmeConfig {
        directory_url: format!("{base_url}/directory"),
        ..AcmeConfig::default()
    }
}

/// Polling fast enough for the mock CA.
fn fast_options() -> AcmeOrderOptions {
    AcmeOrderOptions {
        poll_interval: Duration::from_millis(10),
        max_poll_attempts: 10,
        is_primary_host: false,
        authority_name: Some("Let's Encrypt".to_string()),
    }
}

// ============================================================================
// Minimal DER / X.509 Signing Helpers for the Local Mock RFC 8555 ACME CA
// ============================================================================

fn read_der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let (&tag, after_tag) = input.split_first().ok_or("eof")?;
    let (&len_byte, after_len0) = after_tag.split_first().ok_or("eof len")?;
    let (len, rest) = if len_byte & 0x80 == 0 {
        (usize::from(len_byte), after_len0)
    } else {
        let n = usize::from(len_byte & 0x7f);
        let mut len = 0usize;
        for &b in &after_len0[..n] {
            len = (len << 8) | usize::from(b);
        }
        (len, &after_len0[n..])
    };
    Ok((tag, &rest[..len], &rest[len..]))
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    }
    out.extend_from_slice(content);
    out
}

fn der_seq(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 1);
    body.push(0x00);
    body.extend_from_slice(bytes);
    der_tlv(0x03, &body)
}

fn der_utc_time(dt: DateTime<Utc>) -> Vec<u8> {
    let s = format!(
        "{:02}{:02}{:02}{:02}{:02}{:02}Z",
        dt.year() % 100,
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    );
    der_tlv(0x17, s.as_bytes())
}

/// Extracts raw DER `SubjectPublicKeyInfo` TLV bytes from a PKCS#10 DER CSR.
fn extract_spki_from_csr(csr_der: &[u8]) -> Result<Vec<u8>, String> {
    let (0x30, req_body, _) = read_der_tlv(csr_der)? else {
        return Err("CSR not a SEQUENCE".to_string());
    };
    let (0x30, cri, _) = read_der_tlv(req_body)? else {
        return Err("CRI not a SEQUENCE".to_string());
    };
    // version INTEGER
    let (_, _, rest) = read_der_tlv(cri)?;
    // subject Name
    let (_, _, rest) = read_der_tlv(rest)?;
    // subjectPublicKeyInfo SEQUENCE
    let (0x30, spki_body, _) = read_der_tlv(rest)? else {
        return Err("SPKI not a SEQUENCE".to_string());
    };
    Ok(der_tlv(0x30, spki_body))
}

/// Signs an X.509v3 leaf certificate for `domain` carrying the CSR's `spki_tlv` and validity
/// `[not_before, not_after]` using a fresh CA key.
fn sign_cert_for_csr(
    domain: &str,
    spki_tlv: &[u8],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
) -> Result<String, String> {
    let rng = SystemRandom::new();
    let ca_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|e| e.to_string())?;
    let ca_key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, ca_pkcs8.as_ref())
        .map_err(|e| e.to_string())?;

    let mut serial = [0u8; 16];
    aws_lc_rs::rand::SecureRandom::fill(&rng, &mut serial).map_err(|e| e.to_string())?;
    serial[0] = (serial[0] & 0x7f).max(1);

    let ecdsa_sha256 = der_seq(&[der_tlv(
        0x06,
        &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02],
    )]);
    let rdn = |oid: &[u8], val: &str| {
        let attr = der_seq(&[der_tlv(0x06, oid), der_tlv(0x0c, val.as_bytes())]);
        der_tlv(0x31, &attr)
    };
    let issuer = der_seq(&[
        rdn(&[0x55, 0x04, 0x0a], "Mock ACME CA"),
        rdn(&[0x55, 0x04, 0x03], "Mock ACME Intermediate"),
    ]);
    let subject = der_seq(&[rdn(&[0x55, 0x04, 0x03], domain)]);
    let validity = der_seq(&[der_utc_time(not_before), der_utc_time(not_after)]);

    let san_seq = der_seq(&[der_tlv(0x82, domain.as_bytes())]);
    let san_ext = der_seq(&[der_tlv(0x06, &[0x55, 0x1d, 0x11]), der_tlv(0x04, &san_seq)]);
    let ext_block = der_tlv(0xa3, &der_seq(&[san_ext]));
    let version_v3 = der_tlv(0xa0, &der_tlv(0x02, &[0x02]));

    let tbs = der_seq(&[
        version_v3,
        der_tlv(0x02, &serial),
        ecdsa_sha256.clone(),
        issuer,
        validity,
        subject,
        spki_tlv.to_vec(),
        ext_block,
    ]);
    let sig = ca_key.sign(&rng, &tbs).map_err(|e| e.to_string())?;
    let cert_der = der_seq(&[tbs, ecdsa_sha256, der_bit_string(sig.as_ref())]);

    let b64 = BASE64_STD.encode(&cert_der);
    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(&String::from_utf8_lossy(chunk));
        pem.push('\n');
    }
    pem.push_str("-----END CERTIFICATE-----\n");
    Ok(pem)
}

// ============================================================================
// Local Mock RFC 8555 ACME v2 Server
// ============================================================================

struct MockOrder {
    domain: String,
    token: String,
    authz_status: String,
    order_status: String,
    cert_pem: Option<String>,
    challenge_error: Option<AcmeProblemDetails>,
}

struct MockAcmeState {
    base_url: String,
    nonce_seq: AtomicUsize,
    order_count: AtomicUsize,
    inject_bad_nonce_once: AtomicBool,
    bad_nonce_injected: AtomicBool,
    seen_eab: Mutex<Option<Value>>,
    forced_challenge_problem: Mutex<Option<AcmeProblemDetails>>,
    /// Clock used by the CA when stamping issued certificates' `notBefore`/`notAfter`.
    ca_now: Mutex<DateTime<Utc>>,
    cert_lifetime: Mutex<ChronoDuration>,
    /// Optional verifier checking HTTP-01 challenge in live PG / memory store.
    http01_store: Option<Arc<AcmeChallengeStore>>,
    /// Optional verifier checking DNS-01 TXT value recorded by mock DNS provider.
    dns01_records: Arc<Mutex<HashMap<String, String>>>,
    orders: Mutex<HashMap<String, MockOrder>>,
    /// Each account's public JWK, by the account's URL (the `kid` of its requests).
    accounts: Mutex<HashMap<String, Value>>,
    /// The JWK of every newAccount request, in order.
    account_jwks: Mutex<Vec<Value>>,
    /// The JWS `alg` of every signed request, in order.
    jws_algs: Mutex<Vec<String>>,
    /// Requests refused because their JWS does not verify.
    refused_jws: AtomicUsize,
}

impl MockAcmeState {
    fn next_nonce(&self) -> HeaderValue {
        let n = self.nonce_seq.fetch_add(1, Ordering::SeqCst);
        HeaderValue::from_str(&format!("nonce-{n}"))
            .unwrap_or_else(|_| HeaderValue::from_static("n"))
    }

    /// The public JWK a request's JWS is signed with, checked as an ACME server checks it
    /// (RFC 8555 6.2): the `jwk` of its protected header on newAccount, else the JWK of the
    /// account its `kid` names, and signed with the `alg` that key signs with. Any other request
    /// is answered `malformed`.
    fn verified_signer(&self, body: &Value, new_account: bool) -> Result<Value, Response> {
        let refuse = |detail: String| {
            self.refused_jws.fetch_add(1, Ordering::SeqCst);
            let mut headers = HeaderMap::new();
            headers.insert("replay-nonce", self.next_nonce());
            (
                StatusCode::BAD_REQUEST,
                headers,
                Json(json!({
                    "type": "urn:ietf:params:acme:error:malformed",
                    "detail": detail,
                    "status": 400
                })),
            )
                .into_response()
        };
        let protected = body["protected"].as_str().unwrap_or("");
        let payload = body["payload"].as_str().unwrap_or("");
        let Some(header) = BASE64_URL
            .decode(protected.as_bytes())
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        else {
            return Err(refuse("unreadable JWS protected header".to_string()));
        };
        let alg = header["alg"].as_str().unwrap_or("").to_string();
        self.jws_algs.lock().push(alg.clone());
        let jwk = if new_account {
            header.get("jwk").filter(|jwk| jwk.is_object()).cloned()
        } else {
            header["kid"]
                .as_str()
                .and_then(|kid| self.accounts.lock().get(kid).cloned())
        };
        let Some(jwk) = jwk else {
            return Err(refuse("no account key to check the JWS with".to_string()));
        };
        let signature = BASE64_URL
            .decode(body["signature"].as_str().unwrap_or("").as_bytes())
            .unwrap_or_default();
        let signing_input = format!("{protected}.{payload}");
        match check_jws_signature(&jwk, &alg, signing_input.as_bytes(), &signature) {
            Ok(()) => Ok(jwk),
            Err(why) => Err(refuse(why)),
        }
    }
}

/// `bytes` as a positive DER INTEGER: a zero byte first when the high bit is set.
fn der_unsigned(bytes: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(bytes.len() + 1);
    if bytes.first().is_some_and(|byte| byte & 0x80 != 0) {
        content.push(0);
    }
    content.extend_from_slice(bytes);
    der_tlv(0x02, &content)
}

/// Whether `signature` is the signature of `message` by the key `jwk` describes, with `alg`,
/// the JWS algorithm such a key signs with: RS256 for RSA, ES256 for P-256, ES384 for P-384.
fn check_jws_signature(
    jwk: &Value,
    alg: &str,
    message: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    let member = |name: &str| -> Result<Vec<u8>, String> {
        let text = jwk[name]
            .as_str()
            .ok_or_else(|| format!("JWK without {name}"))?;
        BASE64_URL
            .decode(text.as_bytes())
            .map_err(|err| err.to_string())
    };
    let point =
        || -> Result<Vec<u8>, String> { Ok([vec![0x04], member("x")?, member("y")?].concat()) };
    let (algorithm, public_key): (&'static dyn VerificationAlgorithm, Vec<u8>) =
        match (jwk["kty"].as_str(), jwk["crv"].as_str(), alg) {
            (Some("RSA"), None, "RS256") => (
                &RSA_PKCS1_2048_8192_SHA256,
                der_seq(&[der_unsigned(&member("n")?), der_unsigned(&member("e")?)]),
            ),
            (Some("EC"), Some("P-256"), "ES256") => (&ECDSA_P256_SHA256_FIXED, point()?),
            (Some("EC"), Some("P-384"), "ES384") => (&ECDSA_P384_SHA384_FIXED, point()?),
            (kty, crv, alg) => {
                return Err(format!(
                    "{alg} is not what a {kty:?} {crv:?} key signs with"
                ))
            }
        };
    UnparsedPublicKey::new(algorithm, public_key)
        .verify(message, signature)
        .map_err(|_| "the JWS signature does not verify".to_string())
}

fn decode_jws_payload(body: &Value) -> Value {
    let b64 = body["payload"].as_str().unwrap_or("");
    if b64.is_empty() {
        return Value::Null;
    }
    let bytes = BASE64_URL.decode(b64.as_bytes()).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn mock_directory(State(st): State<Arc<MockAcmeState>>) -> impl IntoResponse {
    Json(json!({
        "newNonce": format!("{}/new-nonce", st.base_url),
        "newAccount": format!("{}/new-account", st.base_url),
        "newOrder": format!("{}/new-order", st.base_url),
    }))
}

async fn mock_new_nonce(State(st): State<Arc<MockAcmeState>>) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    (StatusCode::OK, headers).into_response()
}

async fn mock_new_account(
    State(st): State<Arc<MockAcmeState>>,
    Json(body): Json<Value>,
) -> Response {
    let jwk = match st.verified_signer(&body, true) {
        Ok(jwk) => jwk,
        Err(refusal) => return refusal,
    };
    let payload = decode_jws_payload(&body);
    if let Some(eab) = payload.get("externalAccountBinding") {
        *st.seen_eab.lock() = Some(eab.clone());
    }
    st.account_jwks.lock().push(jwk.clone());
    // One account per key, as a CA keeps them: a key it knows gets its account back.
    let account_url = {
        let mut accounts = st.accounts.lock();
        let known = accounts
            .iter()
            .find(|(_, known)| **known == jwk)
            .map(|(url, _)| url.clone());
        known.unwrap_or_else(|| {
            let url = format!("{}/acct/{}", st.base_url, accounts.len() + 1);
            accounts.insert(url.clone(), jwk);
            url
        })
    };
    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    if let Ok(loc) = HeaderValue::from_str(&account_url) {
        headers.insert(header::LOCATION, loc);
    }
    (
        StatusCode::CREATED,
        headers,
        Json(json!({ "status": "valid" })),
    )
        .into_response()
}

async fn mock_new_order(State(st): State<Arc<MockAcmeState>>, Json(body): Json<Value>) -> Response {
    if st.inject_bad_nonce_once.load(Ordering::SeqCst)
        && !st.bad_nonce_injected.swap(true, Ordering::SeqCst)
    {
        let mut headers = HeaderMap::new();
        headers.insert("replay-nonce", st.next_nonce());
        return (
            StatusCode::BAD_REQUEST,
            headers,
            Json(json!({
                "type": "urn:ietf:params:acme:error:badNonce",
                "detail": "JWS has an invalid anti-replay nonce",
                "status": 400
            })),
        )
            .into_response();
    }
    if let Err(refusal) = st.verified_signer(&body, false) {
        return refusal;
    }

    let payload = decode_jws_payload(&body);
    let domain = payload["identifiers"][0]["value"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let seq = st.order_count.fetch_add(1, Ordering::SeqCst) + 1;
    let id = format!("ord-{seq}");
    let token = format!("tok-{seq}");
    st.orders.lock().insert(
        id.clone(),
        MockOrder {
            domain,
            token,
            authz_status: "pending".to_string(),
            order_status: "pending".to_string(),
            cert_pem: None,
            challenge_error: None,
        },
    );

    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    if let Ok(loc) = HeaderValue::from_str(&format!("{}/order/{id}", st.base_url)) {
        headers.insert(header::LOCATION, loc);
    }
    (
        StatusCode::CREATED,
        headers,
        Json(json!({
            "status": "pending",
            "authorizations": [format!("{}/authz/{id}", st.base_url)],
            "finalize": format!("{}/finalize/{id}", st.base_url),
        })),
    )
        .into_response()
}

async fn mock_authz(
    State(st): State<Arc<MockAcmeState>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(refusal) = st.verified_signer(&body, false) {
        return refusal;
    }
    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    let orders = st.orders.lock();
    let Some(ord) = orders.get(&id) else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    let mut challenges = vec![
        json!({
            "type": "http-01",
            "url": format!("{}/chal/{id}/http-01", st.base_url),
            "token": ord.token,
            "status": ord.authz_status,
            "error": ord.challenge_error,
        }),
        json!({
            "type": "dns-01",
            "url": format!("{}/chal/{id}/dns-01", st.base_url),
            "token": ord.token,
            "status": ord.authz_status,
            "error": ord.challenge_error,
        }),
    ];
    if ord.challenge_error.is_none() {
        for ch in &mut challenges {
            if let Some(obj) = ch.as_object_mut() {
                obj.remove("error");
            }
        }
    }
    (
        StatusCode::OK,
        headers,
        Json(json!({
            "status": ord.authz_status,
            "challenges": challenges
        })),
    )
        .into_response()
}

async fn mock_challenge(
    State(st): State<Arc<MockAcmeState>>,
    AxumPath((id, kind)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(refusal) = st.verified_signer(&body, false) {
        return refusal;
    }
    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    let forced = st.forced_challenge_problem.lock().clone();
    let mut orders = st.orders.lock();
    let Some(ord) = orders.get_mut(&id) else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    if let Some(problem) = forced {
        ord.authz_status = "invalid".to_string();
        ord.challenge_error = Some(problem);
    } else if kind == "http-01" {
        let present = st
            .http01_store
            .as_ref()
            .is_some_and(|s| s.get(&ord.token).is_some());
        if present {
            ord.authz_status = "valid".to_string();
            ord.order_status = "ready".to_string();
        } else {
            ord.authz_status = "invalid".to_string();
            ord.challenge_error = Some(AcmeProblemDetails {
                problem_type: "urn:ietf:params:acme:error:unauthorized".to_string(),
                detail: "Invalid response from /.well-known/acme-challenge/".to_string(),
                status: Some(403),
                subproblems: Vec::new(),
            });
        }
    } else if kind == "dns-01" {
        let present = st.dns01_records.lock().contains_key(&ord.domain);
        if present {
            ord.authz_status = "valid".to_string();
            ord.order_status = "ready".to_string();
        } else {
            ord.authz_status = "invalid".to_string();
            ord.challenge_error = Some(AcmeProblemDetails {
                problem_type: "urn:ietf:params:acme:error:dns".to_string(),
                detail: "DNS problem: NXDOMAIN looking up TXT".to_string(),
                status: Some(400),
                subproblems: Vec::new(),
            });
        }
    }
    (
        StatusCode::OK,
        headers,
        Json(json!({ "status": ord.authz_status })),
    )
        .into_response()
}

async fn mock_finalize(
    State(st): State<Arc<MockAcmeState>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(refusal) = st.verified_signer(&body, false) {
        return refusal;
    }
    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    let payload = decode_jws_payload(&body);
    let csr_b64 = payload["csr"].as_str().unwrap_or("");
    let Ok(csr_der) = BASE64_URL.decode(csr_b64.as_bytes()) else {
        return (StatusCode::BAD_REQUEST, headers).into_response();
    };
    let Ok(spki) = extract_spki_from_csr(&csr_der) else {
        return (StatusCode::BAD_REQUEST, headers).into_response();
    };
    let now = *st.ca_now.lock();
    let lifetime = *st.cert_lifetime.lock();

    let mut orders = st.orders.lock();
    let Some(ord) = orders.get_mut(&id) else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    let Ok(pem) = sign_cert_for_csr(
        &ord.domain,
        &spki,
        now - ChronoDuration::hours(1),
        now + lifetime,
    ) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, headers).into_response();
    };
    ord.cert_pem = Some(pem);
    ord.order_status = "valid".to_string();
    (
        StatusCode::OK,
        headers,
        Json(json!({
            "status": "valid",
            "authorizations": [format!("{}/authz/{id}", st.base_url)],
            "finalize": format!("{}/finalize/{id}", st.base_url),
            "certificate": format!("{}/cert/{id}", st.base_url),
        })),
    )
        .into_response()
}

async fn mock_order_poll(
    State(st): State<Arc<MockAcmeState>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(refusal) = st.verified_signer(&body, false) {
        return refusal;
    }
    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    let orders = st.orders.lock();
    let Some(ord) = orders.get(&id) else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    (
        StatusCode::OK,
        headers,
        Json(json!({
            "status": ord.order_status,
            "authorizations": [format!("{}/authz/{id}", st.base_url)],
            "finalize": format!("{}/finalize/{id}", st.base_url),
            "certificate": ord.cert_pem.as_ref().map(|_| format!("{}/cert/{id}", st.base_url)),
        })),
    )
        .into_response()
}

async fn mock_cert(
    State(st): State<Arc<MockAcmeState>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(refusal) = st.verified_signer(&body, false) {
        return refusal;
    }
    let mut headers = HeaderMap::new();
    headers.insert("replay-nonce", st.next_nonce());
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pem-certificate-chain"),
    );
    let orders = st.orders.lock();
    let Some(pem) = orders.get(&id).and_then(|o| o.cert_pem.clone()) else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    (StatusCode::OK, headers, pem).into_response()
}

async fn spawn_mock_acme_server(
    http01_store: Option<Arc<AcmeChallengeStore>>,
    dns01_records: Arc<Mutex<HashMap<String, String>>>,
    ca_now: DateTime<Utc>,
    cert_lifetime: ChronoDuration,
) -> Result<(String, Arc<MockAcmeState>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base_url = format!("http://{addr}");
    let state = Arc::new(MockAcmeState {
        base_url: base_url.clone(),
        nonce_seq: AtomicUsize::new(1),
        order_count: AtomicUsize::new(0),
        inject_bad_nonce_once: AtomicBool::new(false),
        bad_nonce_injected: AtomicBool::new(false),
        seen_eab: Mutex::new(None),
        forced_challenge_problem: Mutex::new(None),
        ca_now: Mutex::new(ca_now),
        cert_lifetime: Mutex::new(cert_lifetime),
        http01_store,
        dns01_records,
        orders: Mutex::new(HashMap::new()),
        accounts: Mutex::new(HashMap::new()),
        account_jwks: Mutex::new(Vec::new()),
        jws_algs: Mutex::new(Vec::new()),
        refused_jws: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route("/directory", get(mock_directory))
        .route("/new-nonce", head(mock_new_nonce))
        .route("/new-account", post(mock_new_account))
        .route("/new-order", post(mock_new_order))
        .route("/authz/{id}", post(mock_authz))
        .route("/chal/{id}/{kind}", post(mock_challenge))
        .route("/finalize/{id}", post(mock_finalize))
        .route("/order/{id}", post(mock_order_poll))
        .route("/cert/{id}", post(mock_cert))
        .with_state(Arc::clone(&state));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base_url, state))
}

#[derive(Debug)]
struct RecordingDns01Provider {
    records: Arc<Mutex<HashMap<String, String>>>,
    deleted: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl Dns01Provider for RecordingDns01Provider {
    async fn create_txt_record(
        &self,
        domain: &str,
        txt_value: &str,
    ) -> Result<String, ou_frontend_host::tls::TlsError> {
        self.records
            .lock()
            .insert(domain.to_string(), txt_value.to_string());
        Ok(format!("rec-{domain}"))
    }

    async fn verify_txt_record(
        &self,
        domain: &str,
        txt_value: &str,
    ) -> Result<bool, ou_frontend_host::tls::TlsError> {
        Ok(self.records.lock().get(domain).map(String::as_str) == Some(txt_value))
    }

    async fn delete_txt_record(
        &self,
        domain: &str,
        record_id: &str,
    ) -> Result<(), ou_frontend_host::tls::TlsError> {
        self.records.lock().remove(domain);
        self.deleted.lock().push(record_id.to_string());
        Ok(())
    }
}

// ============================================================================
// Tests
// ============================================================================

#[tokio::test]
async fn live_pg_http01_issuance_cleanup_and_time_advancing_renewal() -> TestResult {
    let t0 = Utc::now();
    let challenges = Arc::new(AcmeChallengeStore::new());
    let dns_records = Arc::new(Mutex::new(HashMap::new()));
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::clone(&dns_records),
        t0,
        ChronoDuration::days(90),
    )
    .await?;
    // Force a badNonce error on the very first newOrder to verify automatic RFC 8555 retry!
    ca.inject_bad_nonce_once.store(true, Ordering::SeqCst);

    let config = AcmeConfig {
        directory_url: format!("{base_url}/directory"),
        contact_email: Some("ssl@example.com".to_string()),
        eab_kid: Some("kid-123".to_string()),
        eab_hmac_key: Some(BASE64_URL.encode(b"super-secret-eab-hmac-key-bytes!")),
    };
    let executor = AcmeOrderExecutor::with_custom_client(
        config,
        reqwest::Client::new(),
        (*challenges).clone(),
        None,
    );
    let opts = AcmeOrderOptions {
        poll_interval: Duration::from_millis(10),
        max_poll_attempts: 10,
        is_primary_host: false,
        authority_name: Some("Let's Encrypt".to_string()),
    };

    // Use live PostgreSQL (`PgAcmeStorage`) when OU_TEST_PG_URL is active, else InMemoryAcmeStorage.
    let secrets = EncryptionSecrets::new(ENCRYPTION_SECRET, None);
    let pg_pages = Pages::new(Store::Postgres).await?;
    let storage: Arc<dyn AcmeStorage> = if let Some(ref pages) = pg_pages {
        let pool = pages.pool().ok_or("missing pg pool")?;
        Arc::new(PgAcmeStorage::new(pool, secrets.clone()))
    } else {
        Arc::new(InMemoryAcmeStorage::new())
    };

    let domain = "status.customer.example";
    let lead = ChronoDuration::days(DEFAULT_RENEWAL_LEAD_DAYS);

    // 1. Initial issuance via HTTP-01 (with badNonce retry + EAB JWS verified by mock CA).
    let outcome1 = executor
        .ensure_certificate_for_domain(domain, storage.as_ref(), lead, false, t0, &opts)
        .await?;
    let cert1 = match outcome1 {
        EnsureCertificateOutcome::Issued(c) => c,
        other => return Err(format!("expected Issued, got {other:?}").into()),
    };
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 1);
    assert!(
        ca.seen_eab.lock().is_some(),
        "EAB JWS must be submitted to newAccount"
    );
    // Issued cert and private key compile cleanly and load into SNI resolver.
    let compiled = compile_certified_key(&cert1.certificate_pem, &cert1.private_key_pem)?;
    assert!(!compiled.cert.is_empty());
    let resolver = SniCertResolver::new("oneuptime.example")?;
    resolver.upsert_domain_cert(
        domain,
        CertificateSource::AcmeCertificate,
        &cert1.certificate_pem,
        &cert1.private_key_pem,
    )?;

    // Account key persisted & excluded from NDJSON / SNI serving!
    let acct_key = storage
        .load_account_key()
        .await?
        .ok_or("account key should be stored")?;
    assert!(acct_key.contains("BEGIN PRIVATE KEY"));
    let ndjson_line = serde_json::json!({
        "domain": ACME_ACCOUNT_KEY_RECORD_DOMAIN,
        "certificate": cert1.certificate_pem,
        "privateKey": acct_key
    });
    assert!(
        parse_certificate_ndjson(&ndjson_line.to_string()).is_empty(),
        "internal ACME account key domain must NEVER be served over TLS"
    );

    // HTTP-01 challenge row cleaned up from PG & memory store after issuance.
    let mut stored_account_key = None;
    if let Some(ref pages) = pg_pages {
        let pool = pages.pool().ok_or("pg pool")?;
        let remaining: (i64,) = sqlx::query_as(r#"SELECT COUNT(*) FROM "AcmeChallenge""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(
            remaining.0, 0,
            "HTTP-01 challenge must be cleaned up after issuance"
        );

        // The certificate's private key is stored encrypted with ENCRYPTION_SECRET, as Node
        // stored it, and decrypts to the key the certificate was issued for.
        let stored_key = stored_certificate_key(&pool, domain).await?;
        assert!(stored_key.starts_with(CIPHERTEXT_PREFIX), "{stored_key}");
        assert!(!stored_key.contains("PRIVATE KEY"));
        let decrypted = secrets
            .decrypt(Some(stored_key))?
            .ok_or("no certificate key")?;
        assert_eq!(decrypted, cert1.private_key_pem);
        compile_certified_key(&cert1.certificate_pem, &decrypted)?;

        // The account key record, as Node made it: encrypted too, and never expiring.
        let records: Vec<(String, String, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "certificate", "certificateKey", "expiresAt" FROM "AcmeCertificate"
               WHERE "domain" = $1"#,
        )
        .bind(ACME_ACCOUNT_KEY_RECORD_DOMAIN)
        .fetch_all(&pool)
        .await?;
        let [(certificate, account_key, expires_at)] = records.as_slice() else {
            return Err(format!("expected one account key record, got {}", records.len()).into());
        };
        assert_eq!(certificate, "ACME_ACCOUNT_KEY");
        assert!(account_key.starts_with(CIPHERTEXT_PREFIX));
        assert_eq!(
            secrets.decrypt(Some(account_key.clone()))?.as_deref(),
            Some(acct_key.as_str())
        );
        assert_eq!(expires_at.to_rfc3339(), "9999-12-31T23:59:59+00:00");
        stored_account_key = Some(account_key.clone());

        // The ingress reads them decrypted, as it reads every Let's Encrypt certificate.
        let ingress = PgCertificateRows::new(pool.clone(), secrets.clone());
        let served = ingress
            .acme_certificate_of(domain)
            .await?
            .ok_or("the ingress reads no certificate")?;
        assert_eq!(served.key.as_deref(), Some(cert1.private_key_pem.as_str()));
        assert_eq!(
            served.certificate.as_deref(),
            Some(cert1.certificate_pem.as_str())
        );
    }

    // 2. Time advances +30 days (60 days left > 30d lead): StillValid, NO new ACME order!
    let t_plus_30d = t0 + ChronoDuration::days(30);
    let outcome2 = executor
        .ensure_certificate_for_domain(domain, storage.as_ref(), lead, false, t_plus_30d, &opts)
        .await?;
    assert!(matches!(outcome2, EnsureCertificateOutcome::StillValid(_)));
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 1);

    // 3. Time advances +65 days (25 days left <= 30d lead): Renewed automatically!
    let t_plus_65d = t0 + ChronoDuration::days(65);
    *ca.ca_now.lock() = t_plus_65d;
    let outcome3 = executor
        .ensure_certificate_for_domain(domain, storage.as_ref(), lead, false, t_plus_65d, &opts)
        .await?;
    let cert2 = match outcome3 {
        EnsureCertificateOutcome::Renewed(c) => c,
        other => return Err(format!("expected Renewed at +65d, got {other:?}").into()),
    };
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 2);
    assert!(
        cert2.expires_at > cert1.expires_at,
        "renewed cert must expire later than original"
    );
    assert_ne!(cert2.certificate_pem, cert1.certificate_pem);

    // Stored DB row now holds the renewed certificate!
    let stored = storage
        .get_certificate(domain)
        .await?
        .ok_or("stored cert missing")?;
    assert_eq!(stored.certificate_pem, cert2.certificate_pem);
    assert_eq!(stored.private_key_pem, cert2.private_key_pem);

    // The renewal is encrypted as the order was, and signed by the same account: the stored
    // key, kept as it was.
    if let Some(ref pages) = pg_pages {
        let pool = pages.pool().ok_or("pg pool")?;
        let stored_key = stored_certificate_key(&pool, domain).await?;
        assert!(stored_key.starts_with(CIPHERTEXT_PREFIX));
        assert_eq!(
            secrets.decrypt(Some(stored_key))?.as_deref(),
            Some(cert2.private_key_pem.as_str())
        );
        let records = account_key_records(&pool).await?;
        assert_eq!(
            records
                .iter()
                .map(|record| Some(record.1.clone()))
                .collect::<Vec<_>>(),
            vec![stored_account_key]
        );
    }
    let accounts = ca.account_jwks.lock().clone();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0], accounts[1]);
    assert_eq!(accounts[0]["kty"], "EC");
    assert!(ca.jws_algs.lock().iter().all(|alg| alg == "ES256"));
    assert_eq!(ca.refused_jws.load(Ordering::SeqCst), 0);

    Ok(())
}

#[tokio::test]
async fn short_lived_certificate_renews_proportionally_and_dns01_cleans_up_txt() -> TestResult {
    let t0 = Utc::now();
    let challenges = Arc::new(AcmeChallengeStore::new());
    let dns_records = Arc::new(Mutex::new(HashMap::new()));
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let dns_provider = Arc::new(RecordingDns01Provider {
        records: Arc::clone(&dns_records),
        deleted: Arc::clone(&deleted),
    });

    // 24-hour short-lived cert (like step-ca): 30d/90d = 1/3 -> proportional lead = 8 hours.
    let (base_url, ca) = spawn_mock_acme_server(
        None,
        Arc::clone(&dns_records),
        t0,
        ChronoDuration::hours(24),
    )
    .await?;

    let executor = AcmeOrderExecutor::with_custom_client(
        AcmeConfig {
            directory_url: format!("{base_url}/directory"),
            ..AcmeConfig::default()
        },
        reqwest::Client::new(),
        (*challenges).clone(),
        Some(dns_provider),
    );
    let storage = InMemoryAcmeStorage::new();
    let opts = AcmeOrderOptions {
        poll_interval: Duration::from_millis(10),
        max_poll_attempts: 10,
        is_primary_host: true,
        authority_name: Some("step-ca".to_string()),
    };
    let lead = ChronoDuration::days(30);

    // Issue via DNS-01 and verify TXT record was deleted after completion.
    let issued = executor
        .ensure_certificate_for_domain("internal.corp.example", &storage, lead, false, t0, &opts)
        .await?;
    assert!(matches!(issued, EnsureCertificateOutcome::Issued(_)));
    assert!(
        dns_records.lock().is_empty(),
        "TXT record must be cleaned up"
    );
    assert_eq!(deleted.lock().len(), 1);

    // At +10h (14h remaining > ~8h proportional lead): still valid.
    let still = executor
        .ensure_certificate_for_domain(
            "internal.corp.example",
            &storage,
            lead,
            false,
            t0 + ChronoDuration::hours(10),
            &opts,
        )
        .await?;
    assert!(matches!(still, EnsureCertificateOutcome::StillValid(_)));

    // At +17h (7h remaining < ~8h proportional lead): renewed!
    let t17 = t0 + ChronoDuration::hours(17);
    *ca.ca_now.lock() = t17;
    let renewed = executor
        .ensure_certificate_for_domain("internal.corp.example", &storage, lead, false, t17, &opts)
        .await?;
    assert!(matches!(renewed, EnsureCertificateOutcome::Renewed(_)));
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 2);

    // Direct unit check on proportional_lead_time math.
    let eff = proportional_lead_time(
        ChronoDuration::days(30),
        Some(t0),
        t0 + ChronoDuration::hours(24),
    );
    assert_eq!(eff, ChronoDuration::hours(8));
    assert!(!certificate_needs_renewal(
        Some(t0),
        t0 + ChronoDuration::hours(24),
        ChronoDuration::days(30),
        t0 + ChronoDuration::hours(12),
    ));
    assert!(certificate_needs_renewal(
        Some(t0),
        t0 + ChronoDuration::hours(24),
        ChronoDuration::days(30),
        t0 + ChronoDuration::hours(16),
    ));

    Ok(())
}

#[tokio::test]
async fn acme_rfc7807_error_classification_reports_real_reasons_and_gates_owner_emails(
) -> TestResult {
    let t0 = Utc::now();
    let challenges = Arc::new(AcmeChallengeStore::new());
    let dns_records = Arc::new(Mutex::new(HashMap::new()));
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::clone(&dns_records),
        t0,
        ChronoDuration::days(90),
    )
    .await?;

    // Inject a CAA error from the mock ACME server and confirm the real reason surfaces.
    *ca.forced_challenge_problem.lock() = Some(AcmeProblemDetails {
        problem_type: "urn:ietf:params:acme:error:caa".to_string(),
        detail: "CAA record for status.example.com prevents issuance".to_string(),
        status: Some(403),
        subproblems: Vec::new(),
    });
    let executor = AcmeOrderExecutor::with_custom_client(
        AcmeConfig {
            directory_url: format!("{base_url}/directory"),
            ..AcmeConfig::default()
        },
        reqwest::Client::new(),
        (*challenges).clone(),
        None,
    );
    let storage = InMemoryAcmeStorage::new();
    let opts = AcmeOrderOptions {
        poll_interval: Duration::from_millis(10),
        max_poll_attempts: 5,
        is_primary_host: false,
        authority_name: Some("Let's Encrypt".to_string()),
    };
    let err = executor
        .issue_certificate("status.example.com", &storage, &opts)
        .await
        .err()
        .ok_or("expected CAA error")?;
    match &err {
        AcmeOrderError::CaProblem { classified, .. } => {
            assert_eq!(classified.cause, CertificateOrderFailureCause::Caa);
            assert_eq!(classified.side, CertificateOrderFailureSide::Customer);
            assert!(classified.reason.contains("CAA"));
            assert!(classified.reason.contains("status.example.com"));
        }
        other => return Err(format!("expected CaProblem, got {other:?}").into()),
    }

    // Account rate-limit and EAB failures belong to Operator -> NEVER email customer owners!
    let acct_rl = classify_acme_problem(
        &AcmeProblemDetails {
            problem_type: "urn:ietf:params:acme:error:rateLimited".to_string(),
            detail: "too many new orders from this account".to_string(),
            status: Some(429),
            subproblems: Vec::new(),
        },
        "status.example.com",
        "Let's Encrypt",
        false,
        Some(t0 + ChronoDuration::hours(1)),
    );
    assert_eq!(
        acct_rl.cause,
        CertificateOrderFailureCause::RateLimitedAccount
    );
    assert_eq!(acct_rl.side, CertificateOrderFailureSide::Operator);
    assert_eq!(
        evaluate_owner_certificate_notice(
            "status.example.com",
            false,
            None,
            Some(&acct_rl),
            ChronoDuration::hours(48),
            t0,
        ),
        OwnerCertificateNoticeDecision::DoNotEmail
    );

    // Customer-actionable failure persists < 24h -> wait before emailing; >= 24h -> email real reason!
    let caa_classified = err.classified().ok_or("missing classified")?;
    assert_eq!(
        evaluate_owner_certificate_notice(
            "status.example.com",
            false,
            None,
            Some(caa_classified),
            ChronoDuration::hours(6),
            t0,
        ),
        OwnerCertificateNoticeDecision::DoNotEmail
    );
    let notice = evaluate_owner_certificate_notice(
        "status.example.com",
        false,
        None,
        Some(caa_classified),
        ChronoDuration::hours(25),
        t0,
    );
    match notice {
        OwnerCertificateNoticeDecision::EmailOwners { reason, .. } => {
            assert!(reason.contains("CAA"));
        }
        OwnerCertificateNoticeDecision::DoNotEmail => {
            return Err("expected owner email for persistent customer CAA failure".into());
        }
    }

    Ok(())
}

#[test]
fn uploaded_custom_domain_certificate_validation_checks_key_domain_chain_and_validity() -> TestResult
{
    let now = Utc::now();
    let valid_pair = generate_self_signed_with_window(
        "status.example.com",
        &["status.example.com"],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(90),
    )?;
    let other_pair = generate_self_signed_with_window(
        "other.example.com",
        &["other.example.com"],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(90),
    )?;
    let wildcard_pair = generate_self_signed_with_window(
        "*.example.com",
        &["*.example.com"],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(90),
    )?;
    let expired_pair = generate_self_signed_with_window(
        "status.example.com",
        &["status.example.com"],
        now - ChronoDuration::days(100),
        now - ChronoDuration::days(1),
    )?;
    let future_pair = generate_self_signed_with_window(
        "status.example.com",
        &["status.example.com"],
        now + ChronoDuration::days(5),
        now + ChronoDuration::days(95),
    )?;

    // Valid exact match & valid single-label wildcard
    let ok = validate_uploaded_custom_domain_certificate(
        "status.example.com",
        Some(&valid_pair.certificate_pem),
        Some(&valid_pair.private_key_pem),
        now,
    )?;
    assert!(ok.expires_at > now + ChronoDuration::days(89));

    let ok_wild = validate_uploaded_custom_domain_certificate(
        "status.example.com",
        Some(&wildcard_pair.certificate_pem),
        Some(&wildcard_pair.private_key_pem),
        now,
    )?;
    assert!(ok_wild.expires_at > now);

    // Missing half
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some(&valid_pair.certificate_pem),
            None,
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_CERTIFICATE_MISSING_MESSAGE)
    );
    // Corrupt cert PEM
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some("not a cert"),
            Some(&valid_pair.private_key_pem),
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE)
    );
    // Passphrase-encrypted key
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some(&valid_pair.certificate_pem),
            Some(
                "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----"
            ),
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE)
    );
    // Mismatched key
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some(&valid_pair.certificate_pem),
            Some(&other_pair.private_key_pem),
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE)
    );
    // Reversed chain (other cert first, leaf second)
    let reversed_chain = format!(
        "{}\n{}",
        other_pair.certificate_pem, valid_pair.certificate_pem
    );
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some(&reversed_chain),
            Some(&valid_pair.private_key_pem),
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE)
    );
    // Expired
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some(&expired_pair.certificate_pem),
            Some(&expired_pair.private_key_pem),
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_CERTIFICATE_EXPIRED_MESSAGE)
    );
    // Not yet valid
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some(&future_pair.certificate_pem),
            Some(&future_pair.private_key_pem),
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE)
    );
    // Wrong domain
    assert_eq!(
        validate_uploaded_custom_domain_certificate(
            "wrong.example.org",
            Some(&valid_pair.certificate_pem),
            Some(&valid_pair.private_key_pem),
            now
        )
        .err()
        .map(|e| e.message),
        Some(UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE)
    );

    // CSR builder produces valid PKCS#10 DER containing an extractable P-256 SPKI.
    let (csr_der, key_pem) = build_p256_csr_der("status.example.com")?;
    assert!(extract_spki_from_csr(&csr_der).is_ok());
    assert!(key_pem.contains("BEGIN PRIVATE KEY"));

    Ok(())
}

#[tokio::test]
async fn acme_dns_and_sigv4_route53_providers_send_expected_requests() -> TestResult {
    let seen_acme_dns = Arc::new(Mutex::new(None::<(String, String, Value)>));
    let seen_r53_headers = Arc::new(Mutex::new(None::<(String, String)>));

    let s1 = Arc::clone(&seen_acme_dns);
    let s2 = Arc::clone(&seen_r53_headers);
    let app = Router::new()
        .route(
            "/update",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let s1 = Arc::clone(&s1);
                async move {
                    let user = headers
                        .get("x-api-user")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let key = headers
                        .get("x-api-key")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    *s1.lock() = Some((user, key, body));
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/2013-04-01/hostedzone/{zone}/rrset/",
            post(move |headers: HeaderMap| {
                let s2 = Arc::clone(&s2);
                async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let date = headers
                        .get("x-amz-date")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    *s2.lock() = Some((auth, date));
                    StatusCode::OK
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. acme-dns provider
    let acme_dns = AcmeDns01Provider::new(&base, "user-uuid", "secret-pass", "sub-1234")?;
    let txt = acme_dns01_txt_value("token.thumbprint");
    acme_dns
        .create_txt_record("status.example.com", &txt)
        .await?;
    assert!(
        acme_dns
            .verify_txt_record("status.example.com", &txt)
            .await?
    );
    acme_dns
        .delete_txt_record("status.example.com", "sub-1234")
        .await?;
    let captured = seen_acme_dns.lock().clone().ok_or("acme-dns not called")?;
    assert_eq!(captured.0, "user-uuid");
    assert_eq!(captured.1, "secret-pass");
    assert_eq!(captured.2["subdomain"], "sub-1234");
    assert_eq!(captured.2["txt"], txt);

    // 2. Route53 SigV4 provider includes SignedHeaders=host;x-amz-date and x-amz-date header
    let r53 = Route53Dns01Provider::new("Z123", "AKIAEXAMPLE", "secretkey", Some(base))?;
    r53.create_txt_record("status.example.com", &txt).await?;
    let (auth, amz_date) = seen_r53_headers
        .lock()
        .clone()
        .ok_or("route53 not called")?;
    assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/"));
    assert!(
        auth.contains("/us-east-1/route53/aws4_request, SignedHeaders=host;x-amz-date, Signature=")
    );
    assert_eq!(amz_date.len(), 16);
    assert!(amz_date.ends_with('Z'));

    Ok(())
}

/// `LETS_ENCRYPT_ACCOUNT_KEY` as `config.example.env` documents it - a private key made with
/// openssl, encoded in base64 - signs every request with its RSA key (RS256), and the mock CA
/// verifies each signature against the JWK it got at newAccount.
#[tokio::test]
async fn an_rsa_lets_encrypt_account_key_in_base64_orders_certificates_signed_rs256() -> TestResult
{
    let challenges = Arc::new(AcmeChallengeStore::new());
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::new(Mutex::new(HashMap::new())),
        Utc::now(),
        ChronoDuration::days(90),
    )
    .await?;
    let RsaAccountKey { pkcs8, pkcs1, n } = rsa_account_key()?;
    let settings = [
        // PKCS#1, as acme-client and `openssl genrsa` (before 3.0) wrote RSA keys.
        lets_encrypt_account_key_setting(&pem_of("RSA PRIVATE KEY", &pkcs1)),
        // PKCS#8 in base64 wrapped as `base64` wraps it.
        lets_encrypt_account_key_setting(&pem_of("PRIVATE KEY", &pkcs8))
            .as_bytes()
            .chunks(76)
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join("\n"),
        // The PEM itself, its line breaks written `\n` as one line of an env file has them.
        pem_of("PRIVATE KEY", &pkcs8)
            .trim_end()
            .replace('\n', "\\n"),
    ];
    for (round, setting) in settings.iter().enumerate() {
        let executor = AcmeOrderExecutor::with_custom_client(
            mock_config(&base_url),
            reqwest::Client::new(),
            (*challenges).clone(),
            None,
        )
        .with_account_key_setting(Some(setting.as_str()))?;
        assert!(format!("{executor:?}").contains("[REDACTED]"));
        let storage = InMemoryAcmeStorage::new();
        let domain = format!("rsa-{round}.customer.example");
        let issued = executor
            .issue_certificate(&domain, &storage, &fast_options())
            .await?;
        compile_certified_key(&issued.certificate_pem, &issued.private_key_pem)?;
        assert_eq!(
            storage
                .get_certificate(&domain)
                .await?
                .map(|cert| cert.certificate_pem),
            Some(issued.certificate_pem)
        );

        // The CA's account is the setting's RSA key, and every request was signed RS256.
        let account = ca
            .account_jwks
            .lock()
            .last()
            .cloned()
            .ok_or("no newAccount")?;
        assert_eq!(account, json!({ "e": "AQAB", "kty": "RSA", "n": n }));
        assert!(ca.jws_algs.lock().iter().all(|alg| alg == "RS256"));
        assert_eq!(ca.refused_jws.load(Ordering::SeqCst), 0);
        // Node used the setting's key as it was, and kept no account key of its own.
        assert_eq!(storage.load_account_key().await?, None);
    }
    assert_eq!(ca.order_count.load(Ordering::SeqCst), settings.len());
    // One key, one account.
    assert_eq!(ca.accounts.lock().len(), 1);

    // No key in it: refused before any order is placed.
    for not_a_key in [
        "bm90IGEga2V5",
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----",
    ] {
        let refused = AcmeOrderExecutor::with_custom_client(
            mock_config(&base_url),
            reqwest::Client::new(),
            (*challenges).clone(),
            None,
        )
        .with_account_key_setting(Some(not_a_key));
        assert_eq!(
            refused.err().map(|err| err.to_string()),
            Some(format!(
                "ACME error: {ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE}"
            ))
        );
    }
    // Blank: the stored key signs.
    let executor = AcmeOrderExecutor::with_custom_client(
        mock_config(&base_url),
        reqwest::Client::new(),
        (*challenges).clone(),
        None,
    )
    .with_account_key_setting(Some("  "))?;
    assert!(format!("{executor:?}").contains("account_key: None"));
    Ok(())
}

/// The account key Node made and kept - RSA, encrypted with ENCRYPTION_SECRET, in the oldest
/// account key record - signs Rust's orders too, and is never replaced: not when a newer record
/// exists, and not when it cannot be read.
#[tokio::test]
async fn the_account_key_node_stored_encrypted_signs_orders_and_is_never_replaced() -> TestResult {
    let Some(pages) = Pages::new(Store::Postgres).await? else {
        return Ok(());
    };
    let pool = pages.pool().ok_or("missing pg pool")?;
    let secrets = EncryptionSecrets::new(ENCRYPTION_SECRET, None);
    let now = Utc::now();
    let RsaAccountKey { pkcs1, n, .. } = rsa_account_key()?;
    insert_account_key_record(
        &pool,
        &secrets.encrypt(&pem_of("RSA PRIVATE KEY", &pkcs1)),
        now - ChronoDuration::days(2),
    )
    .await?;
    let (newer_pem, _) = p256_account_key()?;
    insert_account_key_record(
        &pool,
        &secrets.encrypt(&newer_pem),
        now - ChronoDuration::days(1),
    )
    .await?;
    let before = account_key_records(&pool).await?;

    let challenges = Arc::new(AcmeChallengeStore::new());
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::new(Mutex::new(HashMap::new())),
        now,
        ChronoDuration::days(90),
    )
    .await?;
    let executor = AcmeOrderExecutor::with_custom_client(
        mock_config(&base_url),
        reqwest::Client::new(),
        (*challenges).clone(),
        None,
    );
    let storage = PgAcmeStorage::new(pool.clone(), secrets.clone());
    let issued = executor
        .issue_certificate("reuse.customer.example", &storage, &fast_options())
        .await?;

    // The oldest record's key signed every request: the installation keeps its account.
    let rsa_account = json!({ "e": "AQAB", "kty": "RSA", "n": n });
    assert_eq!(ca.account_jwks.lock().clone(), vec![rsa_account.clone()]);
    assert!(ca.jws_algs.lock().iter().all(|alg| alg == "RS256"));
    assert_eq!(ca.refused_jws.load(Ordering::SeqCst), 0);
    assert_eq!(account_key_records(&pool).await?, before);
    let stored_key = stored_certificate_key(&pool, "reuse.customer.example").await?;
    assert!(stored_key.starts_with(CIPHERTEXT_PREFIX));
    assert_eq!(
        secrets.decrypt(Some(stored_key))?.as_deref(),
        Some(issued.private_key_pem.as_str())
    );

    // During a rotation of ENCRYPTION_SECRET, read with the secret it was stored with.
    let rotating = PgAcmeStorage::new(
        pool.clone(),
        EncryptionSecrets::new("the-next-secret", Some(ENCRYPTION_SECRET.to_string())),
    );
    executor
        .issue_certificate("rotation.customer.example", &rotating, &fast_options())
        .await?;
    assert_eq!(ca.account_jwks.lock().last(), Some(&rsa_account));
    assert_eq!(account_key_records(&pool).await?, before);

    // Under another ENCRYPTION_SECRET it cannot be read: the order fails saying so before any
    // account is asked for, and the record stays as it is.
    let wrong = PgAcmeStorage::new(pool.clone(), EncryptionSecrets::new("another-secret", None));
    let refused = executor
        .issue_certificate("wrong.customer.example", &wrong, &fast_options())
        .await
        .err()
        .ok_or("an order signed with an unreadable account key")?;
    assert_eq!(
        refused.real_reason(),
        format!("ACME error: {ACCOUNT_KEY_UNDECRYPTABLE_MESSAGE}")
    );
    assert_eq!(ca.account_jwks.lock().len(), 2);
    assert_eq!(account_key_records(&pool).await?, before);
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 2);
    Ok(())
}

/// Keys stored before they were kept encrypted - a certificate's and the account's, in plaintext
/// until the `EncryptLetsEncryptKeys` migration reaches them - read as themselves, and stay so;
/// and a certificate whose key cannot be decrypted is still renewed when it is due.
#[tokio::test]
async fn keys_stored_in_plaintext_before_read_as_themselves() -> TestResult {
    let Some(pages) = Pages::new(Store::Postgres).await? else {
        return Ok(());
    };
    let pool = pages.pool().ok_or("missing pg pool")?;
    let secrets = EncryptionSecrets::new(ENCRYPTION_SECRET, None);
    let now = Utc::now();
    let legacy = generate_self_signed_with_window(
        "legacy.customer.example",
        &["legacy.customer.example"],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(80),
    )?;
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate"
           ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt",
            "version", "createdAt", "updatedAt")
           VALUES ($1, 'legacy.customer.example', $2, $3, $4, $5, 1, $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&legacy.certificate_pem)
    .bind(&legacy.private_key_pem)
    .bind(now - ChronoDuration::days(1))
    .bind(now + ChronoDuration::days(80))
    .execute(&pool)
    .await?;
    let (account_pem, x) = p256_account_key()?;
    insert_account_key_record(&pool, &account_pem, now - ChronoDuration::days(3)).await?;
    let before = account_key_records(&pool).await?;

    let storage = PgAcmeStorage::new(pool.clone(), secrets.clone());
    let read = storage
        .get_certificate("legacy.customer.example")
        .await?
        .ok_or("legacy certificate not read")?;
    assert_eq!(read.private_key_pem, legacy.private_key_pem);
    assert_eq!(storage.load_account_key().await?, Some(account_pem.clone()));
    let ingress = PgCertificateRows::new(pool.clone(), secrets.clone());
    assert_eq!(
        ingress
            .acme_certificate_of("legacy.customer.example")
            .await?
            .and_then(|row| row.key),
        Some(legacy.private_key_pem.clone())
    );

    let challenges = Arc::new(AcmeChallengeStore::new());
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::new(Mutex::new(HashMap::new())),
        now,
        ChronoDuration::days(90),
    )
    .await?;
    let executor = AcmeOrderExecutor::with_custom_client(
        mock_config(&base_url),
        reqwest::Client::new(),
        (*challenges).clone(),
        None,
    );
    let lead = ChronoDuration::days(DEFAULT_RENEWAL_LEAD_DAYS);
    let still = executor
        .ensure_certificate_for_domain(
            "legacy.customer.example",
            &storage,
            lead,
            false,
            now,
            &fast_options(),
        )
        .await?;
    assert_eq!(still.certificate().private_key_pem, legacy.private_key_pem);
    assert!(matches!(still, EnsureCertificateOutcome::StillValid(_)));
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 0);

    // The plaintext account key signs a new order and stays as it was stored.
    let issued = executor
        .issue_certificate("fresh.customer.example", &storage, &fast_options())
        .await?;
    let account = ca
        .account_jwks
        .lock()
        .last()
        .cloned()
        .ok_or("no newAccount")?;
    assert_eq!(account["x"], x.as_str());
    assert_eq!(account_key_records(&pool).await?, before);
    // What this server writes is encrypted.
    let stored_key = stored_certificate_key(&pool, "fresh.customer.example").await?;
    assert!(stored_key.starts_with(CIPHERTEXT_PREFIX));
    assert_eq!(
        secrets.decrypt(Some(stored_key))?.as_deref(),
        Some(issued.private_key_pem.as_str())
    );
    assert_eq!(
        stored_certificate_key(&pool, "legacy.customer.example").await?,
        legacy.private_key_pem
    );

    // A key no secret of this server opens (stored under another ENCRYPTION_SECRET) does not
    // hold up the certificate's renewal, as Node renewed without reading the key: it is renewed
    // when due, and the renewal's key is stored encrypted under this server's secret.
    let due = generate_self_signed_with_window(
        "due.customer.example",
        &["due.customer.example"],
        now - ChronoDuration::days(80),
        now + ChronoDuration::days(5),
    )?;
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate"
           ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt",
            "version", "createdAt", "updatedAt")
           VALUES ($1, 'due.customer.example', $2, $3, $4, $5, 1, $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&due.certificate_pem)
    .bind(EncryptionSecrets::new("another-secret", None).encrypt(&due.private_key_pem))
    .bind(now - ChronoDuration::days(80))
    .bind(now + ChronoDuration::days(5))
    .execute(&pool)
    .await?;
    let unreadable = storage
        .get_certificate("due.customer.example")
        .await?
        .ok_or("due certificate not read")?;
    assert_eq!(unreadable.private_key_pem, "");
    assert_eq!(unreadable.certificate_pem, due.certificate_pem);
    let renewed = executor
        .ensure_certificate_for_domain(
            "due.customer.example",
            &storage,
            lead,
            false,
            now,
            &fast_options(),
        )
        .await?;
    assert!(matches!(renewed, EnsureCertificateOutcome::Renewed(_)));
    let stored_key = stored_certificate_key(&pool, "due.customer.example").await?;
    assert_eq!(
        secrets.decrypt(Some(stored_key))?.as_deref(),
        Some(renewed.certificate().private_key_pem.as_str())
    );
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 2);
    Ok(())
}

/// A stored account key is read as Node read it - a PEM, or a PEM in base64
/// (`decodeStoredAccountKeyToBase64`) - and one that is no key fails the order, saying so,
/// and is kept rather than replaced by a new key.
#[tokio::test]
async fn a_stored_account_key_is_read_as_node_read_it_and_one_that_cannot_sign_is_kept(
) -> TestResult {
    let challenges = Arc::new(AcmeChallengeStore::new());
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::new(Mutex::new(HashMap::new())),
        Utc::now(),
        ChronoDuration::days(90),
    )
    .await?;
    let executor = AcmeOrderExecutor::with_custom_client(
        mock_config(&base_url),
        reqwest::Client::new(),
        (*challenges).clone(),
        None,
    );

    let (pem, x) = p256_account_key()?;
    let in_base64 = InMemoryAcmeStorage::new();
    in_base64
        .create_account_key(&lets_encrypt_account_key_setting(&pem))
        .await?;
    executor
        .issue_certificate("base64.customer.example", &in_base64, &fast_options())
        .await?;
    assert_eq!(
        ca.account_jwks.lock().last().map(|jwk| jwk["x"].clone()),
        Some(json!(x))
    );
    // `create_account_key` keeps the key stored first.
    assert_eq!(
        in_base64.create_account_key("another key").await?,
        lets_encrypt_account_key_setting(&pem)
    );

    let not_a_key = InMemoryAcmeStorage::new();
    not_a_key.create_account_key("not a key").await?;
    let refused = executor
        .issue_certificate("refused.customer.example", &not_a_key, &fast_options())
        .await
        .err()
        .ok_or("an order signed with no key")?;
    assert_eq!(
        refused.real_reason(),
        format!("ACME error: {ACCOUNT_KEY_UNREADABLE_MESSAGE}")
    );
    assert_eq!(
        not_a_key.load_account_key().await?.as_deref(),
        Some("not a key")
    );
    assert_eq!(ca.account_jwks.lock().len(), 1);
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 1);
    Ok(())
}

/// The mock CA verifies what it is sent, so the orders above show their signatures are right:
/// a newAccount signed by another key than its `jwk`, and a request of an account it does not
/// know, are refused.
#[tokio::test]
async fn the_mock_ca_refuses_a_request_another_key_signed() -> TestResult {
    let (base_url, ca) = spawn_mock_acme_server(
        None,
        Arc::new(Mutex::new(HashMap::new())),
        Utc::now(),
        ChronoDuration::days(90),
    )
    .await?;
    let rng = SystemRandom::new();
    let keys = [
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)?,
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)?,
    ];
    let [named, signing] = [
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, keys[0].as_ref())?,
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, keys[1].as_ref())?,
    ];
    let point = named.public_key().as_ref();
    let jwk = json!({
        "crv": "P-256",
        "kty": "EC",
        "x": BASE64_URL.encode(&point[1..33]),
        "y": BASE64_URL.encode(&point[33..65]),
    });
    let jws = |header: Value, key: &EcdsaKeyPair| -> Result<Value, Box<dyn std::error::Error>> {
        let protected = BASE64_URL.encode(header.to_string());
        let payload = BASE64_URL.encode(json!({ "termsOfServiceAgreed": true }).to_string());
        let signature = key.sign(&rng, format!("{protected}.{payload}").as_bytes())?;
        Ok(json!({
            "protected": protected,
            "payload": payload,
            "signature": BASE64_URL.encode(signature.as_ref()),
        }))
    };
    let client = reqwest::Client::new();
    let new_account = format!("{base_url}/new-account");
    let header = json!({ "alg": "ES256", "jwk": jwk, "nonce": "n", "url": new_account });

    let forged = client
        .post(&new_account)
        .json(&jws(header.clone(), &signing)?)
        .send()
        .await?;
    assert_eq!(forged.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        forged.json::<Value>().await?["type"],
        "urn:ietf:params:acme:error:malformed"
    );
    // The algorithm another kind of key signs with.
    let mut rs256 = header.clone();
    rs256["alg"] = json!("RS256");
    let wrong_alg = client
        .post(&new_account)
        .json(&jws(rs256, &named)?)
        .send()
        .await?;
    assert_eq!(wrong_alg.status(), StatusCode::BAD_REQUEST);
    let unknown_account = client
        .post(format!("{base_url}/new-order"))
        .json(&jws(
            json!({ "alg": "ES256", "kid": format!("{base_url}/acct/9"), "nonce": "n", "url": "x" }),
            &named,
        )?)
        .send()
        .await?;
    assert_eq!(unknown_account.status(), StatusCode::BAD_REQUEST);
    assert_eq!(ca.refused_jws.load(Ordering::SeqCst), 3);
    assert!(ca.accounts.lock().is_empty());

    let signed = client
        .post(&new_account)
        .json(&jws(header, &named)?)
        .send()
        .await?;
    assert_eq!(signed.status(), StatusCode::CREATED);
    assert_eq!(ca.account_jwks.lock().clone(), vec![jwk]);
    Ok(())
}
