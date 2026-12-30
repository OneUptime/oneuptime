//! End-to-end regression suite for Issue #14444:
//! - Real RFC 8555 ACME v2 HTTP-01 and DNS-01 issuance against a local mock ACME v2 CA
//! - Live PostgreSQL `"AcmeChallenge"` / `"AcmeCertificate"` persistence & cleanup (`PgAcmeStorage`)
//! - External Account Binding (EAB) verification and `badNonce` automatic retry
//! - Why an order failed: the CA's problem, or how the request that got no answer went
//! - Uploaded custom domain certificate & key validation (`UploadedCertificate`)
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
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Timelike, Utc};
use ou_admin::certificate_order_failures::{CertificateOrderError, CertificateOrderFailureCause};
use ou_admin::certificates::{
    CertificateRows, EncryptionSecrets, PgCertificateRows, ACME_ACCOUNT_KEY_RECORD_DOMAIN,
};
use ou_frontend_host::acme::{
    build_p256_csr_der, generate_p256_key_pair_pem, validate_uploaded_custom_domain_certificate,
    AcmeOrderError, AcmeOrderExecutor, AcmeOrderOptions, AcmeProblemDetails, AcmeStorage,
    InMemoryAcmeStorage, PgAcmeStorage, ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE,
    ACCOUNT_KEY_UNDECRYPTABLE_MESSAGE, ACCOUNT_KEY_UNREADABLE_MESSAGE,
    ACME_ACCOUNT_KEY_RECORD_CERTIFICATE, UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
    UPLOADED_CERTIFICATE_MISSING_MESSAGE, UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE,
    UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE, UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
    UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE, UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE,
};
use ou_frontend_host::acme_order_error::{describe, OrderErrorFacts};
use ou_frontend_host::acme_testing::{
    executor_for, executor_proving_with, ChallengeCheck, MockAcmeServer,
};
use ou_frontend_host::dns01::{AcmeDnsProvider, AcmeDnsRecord};
use ou_frontend_host::testing::{lets_encrypt_account_key_setting, Pages, Store};
use ou_frontend_host::tls::{
    certificate_covers_host, compile_certified_key, generate_self_signed_with_window,
    normalize_hostname, parse_pem_blocks, parse_x509_der, AcmeChallengeStore, AcmeConfig,
    ParsedX509Info, TlsError,
};
use ou_http_kit::ProxyConfig;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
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
    /// How many newOrder requests it still refuses for their nonce, good as each is.
    nonces_to_refuse: AtomicUsize,
    /// The nonce of every newOrder request, in order.
    order_nonces: Mutex<Vec<String>>,
    seen_eab: Mutex<Option<Value>>,
    forced_challenge_problem: Mutex<Option<AcmeProblemDetails>>,
    /// Clock used by the CA when stamping issued certificates' `notBefore`/`notAfter`.
    ca_now: Mutex<DateTime<Utc>>,
    cert_lifetime: Mutex<ChronoDuration>,
    /// Optional verifier checking HTTP-01 challenge in live PG / memory store.
    http01_store: Option<Arc<AcmeChallengeStore>>,
    /// The TXT records the test's DNS provider added, by name, which a DNS-01 challenge is
    /// checked against.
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
    /// What it is too busy for: a path's beginning, the status it answers once in place of what
    /// is asked there, and its `Retry-After`.
    busy: Mutex<Vec<(&'static str, StatusCode, Option<&'static str>)>>,
}

/// Answers a request the server is too busy for ([`MockAcmeState::busy`]), each once.
async fn mock_busy(State(st): State<Arc<MockAcmeState>>, request: Request, next: Next) -> Response {
    let refusal = {
        let mut busy = st.busy.lock();
        busy.iter()
            .position(|(path, ..)| request.uri().path().starts_with(path))
            .map(|found| busy.remove(found))
    };
    let Some((_, status, retry_after)) = refusal else {
        return next.run(request).await;
    };
    let mut headers = HeaderMap::new();
    if let Some(retry_after) = retry_after {
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static(retry_after));
    }
    let problem = json!({
        "type": "urn:ietf:params:acme:error:rateLimited",
        "detail": "Service busy; retry later.",
        "status": status.as_u16(),
    });
    (status, headers, Json(problem)).into_response()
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
    decode_jws_part(body, "payload")
}

/// The JSON of a JWS's `part`, null for none.
fn decode_jws_part(body: &Value, part: &str) -> Value {
    let b64 = body[part].as_str().unwrap_or("");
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
    let nonce = decode_jws_part(&body, "protected")["nonce"].to_string();
    st.order_nonces.lock().push(nonce);
    let refuses = st
        .nonces_to_refuse
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
            left.checked_sub(1)
        });
    if refuses.is_ok() {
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

/// What the TXT record of a DNS-01 challenge must hold (RFC 8555 8.4), for the P-256 account
/// key `jwk`.
fn expected_txt_value(jwk: &Value, token: &str) -> String {
    let text = |name: &str| jwk[name].as_str().unwrap_or_default();
    let canonical = format!(
        r#"{{"crv":"{}","kty":"{}","x":"{}","y":"{}"}}"#,
        text("crv"),
        text("kty"),
        text("x"),
        text("y")
    );
    let thumbprint = BASE64_URL.encode(Sha256::digest(canonical.as_bytes()));
    BASE64_URL.encode(Sha256::digest(format!("{token}.{thumbprint}").as_bytes()))
}

async fn mock_challenge(
    State(st): State<Arc<MockAcmeState>>,
    AxumPath((id, kind)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let account = match st.verified_signer(&body, false) {
        Ok(account) => account,
        Err(refusal) => return refusal,
    };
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
                subproblems: Vec::new(),
            });
        }
    } else if kind == "dns-01" {
        let found = st
            .dns01_records
            .lock()
            .get(&format!("_acme-challenge.{}", ord.domain))
            .cloned();
        if found == Some(expected_txt_value(&account, &ord.token)) {
            ord.authz_status = "valid".to_string();
            ord.order_status = "ready".to_string();
        } else {
            ord.authz_status = "invalid".to_string();
            ord.challenge_error = Some(AcmeProblemDetails {
                problem_type: "urn:ietf:params:acme:error:dns".to_string(),
                detail: "DNS problem: NXDOMAIN looking up TXT".to_string(),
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
        nonces_to_refuse: AtomicUsize::new(0),
        order_nonces: Mutex::new(Vec::new()),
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
        busy: Mutex::new(Vec::new()),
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
        .layer(from_fn_with_state(Arc::clone(&state), mock_busy))
        .with_state(Arc::clone(&state));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base_url, state))
}

/// A DNS provider that keeps the records it is asked to add where the mock CA reads them.
#[derive(Debug, Default)]
struct RecordingDns {
    records: Arc<Mutex<HashMap<String, String>>>,
    removed: Mutex<Vec<AcmeDnsRecord>>,
    /// What it refuses to add a record with.
    refusing: Mutex<Option<String>>,
}

#[async_trait::async_trait]
impl AcmeDnsProvider for RecordingDns {
    fn title(&self) -> &'static str {
        "Recording DNS"
    }

    async fn add_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String> {
        if let Some(refusal) = self.refusing.lock().clone() {
            return Err(refusal);
        }
        self.records
            .lock()
            .insert(record.name.clone(), record.value.clone());
        Ok(())
    }

    async fn remove_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String> {
        self.records.lock().remove(&record.name);
        self.removed.lock().push(record.clone());
        Ok(())
    }
}

// ============================================================================
// Tests
// ============================================================================

#[tokio::test]
async fn live_pg_http01_issuance_cleanup_and_renewal() -> TestResult {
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
    // Its first newOrder's nonce is refused: the order goes on with the next.
    ca.nonces_to_refuse.store(1, Ordering::SeqCst);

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

    // 1. Initial issuance via HTTP-01 (with badNonce retry + EAB JWS verified by mock CA).
    let cert1 = executor
        .issue_certificate(domain, storage.as_ref(), &opts)
        .await?;
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 1);
    assert!(
        ca.seen_eab.lock().is_some(),
        "EAB JWS must be submitted to newAccount"
    );
    // Issued cert and private key compile cleanly.
    let compiled = compile_certified_key(&cert1.certificate_pem, &cert1.private_key_pem)?;
    assert!(!compiled.cert.is_empty());

    // Account key persisted cleanly.
    let acct_key = storage
        .load_account_key()
        .await?
        .ok_or("account key should be stored")?;
    assert!(acct_key.contains("BEGIN PRIVATE KEY"));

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

    // 2. Ordered again 65 days later, as a renewal is: the new one takes its place.
    *ca.ca_now.lock() = t0 + ChronoDuration::days(65);
    let cert2 = executor
        .issue_certificate(domain, storage.as_ref(), &opts)
        .await?;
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

/// A name with a DNS provider is proved with its TXT record alone, which is removed again: no
/// HTTP-01 challenge is kept anywhere. One the provider does not add fails the order with its
/// words, before the CA is asked to look.
#[tokio::test]
async fn a_name_is_proved_over_dns_and_its_record_is_removed() -> TestResult {
    let challenges = Arc::new(AcmeChallengeStore::new());
    let dns_records = Arc::new(Mutex::new(HashMap::new()));
    let dns = Arc::new(RecordingDns {
        records: Arc::clone(&dns_records),
        ..RecordingDns::default()
    });
    // The CA would find no HTTP-01 challenge.
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::clone(&dns_records),
        Utc::now(),
        ChronoDuration::hours(24),
    )
    .await?;
    let executor = AcmeOrderExecutor::with_custom_client(
        mock_config(&base_url),
        reqwest::Client::new(),
        (*challenges).clone(),
        Some(dns.clone()),
    );
    let storage = InMemoryAcmeStorage::new();
    let issued = executor
        .issue_certificate("internal.corp.example", &storage, &fast_options())
        .await?;
    compile_certified_key(&issued.certificate_pem, &issued.private_key_pem)?;
    assert!(dns_records.lock().is_empty());
    let removed = dns.removed.lock().clone();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].name, "_acme-challenge.internal.corp.example");

    *dns.refusing.lock() = Some("Recording DNS refused to add the TXT record.".to_string());
    let refused = executor
        .issue_certificate("internal.corp.example", &storage, &fast_options())
        .await
        .err()
        .ok_or("an order without its record")?;
    assert!(
        matches!(refused, AcmeOrderError::NotOrdered(_)),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "Recording DNS refused to add the TXT record."
    );
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 2);
    assert_eq!(dns.removed.lock().len(), 2);
    Ok(())
}

/// What `error` says of `status.example.com`, ordered from `config`'s ACME server by a
/// self-hosted installation.
fn said_of(error: &AcmeOrderError, config: &AcmeConfig) -> CertificateOrderError {
    describe(
        error,
        &OrderErrorFacts {
            domain: "status.example.com",
            is_primary_host: false,
            is_billing_enabled: false,
            config,
            proxy: &ProxyConfig::default(),
            dns_challenge_provider: None,
        },
    )
}

#[tokio::test]
async fn a_failed_order_keeps_the_acme_servers_problem_or_how_the_request_went() -> TestResult {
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
    let order = |directory_url: String| {
        let executor = AcmeOrderExecutor::with_custom_client(
            AcmeConfig {
                directory_url,
                ..AcmeConfig::default()
            },
            reqwest::Client::new(),
            (*challenges).clone(),
            None,
        );
        async move {
            executor
                .issue_certificate(
                    "status.example.com",
                    &InMemoryAcmeStorage::new(),
                    &fast_options(),
                )
                .await
                .err()
                .ok_or("the order did not fail")
        }
    };

    // The problem of the challenge the CA found invalid, as it was said.
    *ca.forced_challenge_problem.lock() = Some(AcmeProblemDetails {
        problem_type: "urn:ietf:params:acme:error:caa".to_string(),
        detail: "CAA record for status.example.com prevents issuance".to_string(),
        subproblems: Vec::new(),
    });
    let refused = order(format!("{base_url}/directory")).await?;
    let AcmeOrderError::Refused { problem, .. } = &refused else {
        return Err(format!("expected the CA's problem, got {refused:?}").into());
    };
    assert_eq!(problem.problem_type, "urn:ietf:params:acme:error:caa");
    let said = said_of(&refused, &AcmeConfig::default());
    assert_eq!(said.cause, CertificateOrderFailureCause::Caa);
    assert_eq!(
        said.message,
        "Let's Encrypt refused the certificate for status.example.com: CAA record for status.example.com prevents issuance. Add letsencrypt.org to that CAA record (0 issue \"letsencrypt.org\"), or remove the record."
    );

    // An address that is no directory, and one nobody answers at.
    let elsewhere = order(format!("{base_url}/nowhere")).await?;
    assert!(
        matches!(elsewhere, AcmeOrderError::NoDirectory { status: Some(404) }),
        "{elsewhere:?}"
    );
    let closed = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        listener.local_addr()?
    };
    let directory_url = format!("http://{closed}/directory");
    let unreached = order(directory_url.clone()).await?;
    let AcmeOrderError::Unanswered(request) = &unreached else {
        return Err(format!("expected no answer, got {unreached:?}").into());
    };
    assert_eq!(request.url, directory_url);
    assert_eq!(request.code.as_deref(), Some("ECONNREFUSED"));
    let said = said_of(
        &unreached,
        &AcmeConfig {
            directory_url: directory_url.clone(),
            ..AcmeConfig::default()
        },
    );
    assert_eq!(
        said.cause,
        CertificateOrderFailureCause::LetsEncryptUnreachable
    );
    assert_eq!(
        said.message,
        format!("OneUptime could not reach the ACME server 127.0.0.1 directly, without a proxy: the connection was refused (ECONNREFUSED). Check ACME_DIRECTORY_URL ({directory_url}), and let this server make HTTPS requests to 127.0.0.1.")
    );
    Ok(())
}

/// A server too busy for a request is asked again twice, as Node asked it, with a nonce of its
/// own each time: an order goes through a busy moment. One that stays busy fails the order, and
/// one that says to come back much later is a rate limit, said at once.
#[tokio::test]
async fn a_server_busy_for_a_moment_is_asked_again() -> TestResult {
    let challenges = Arc::new(AcmeChallengeStore::new());
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::default(),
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
    let storage = InMemoryAcmeStorage::new();
    let busy = StatusCode::SERVICE_UNAVAILABLE;
    let order = || async {
        executor
            .issue_certificate("status.example.com", &storage, &fast_options())
            .await
    };

    *ca.busy.lock() = vec![
        ("/directory", busy, None),
        ("/directory", StatusCode::BAD_GATEWAY, None),
        ("/new-nonce", busy, None),
        ("/new-order", busy, None),
        ("/new-order", StatusCode::TOO_MANY_REQUESTS, Some("0")),
        ("/finalize", busy, None),
    ];
    order().await?;
    assert!(ca.busy.lock().is_empty());
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 1);
    assert_eq!(ca.refused_jws.load(Ordering::SeqCst), 0);

    *ca.busy.lock() = vec![("/new-order", busy, None); 3];
    let given_up = order().await.err().ok_or("the server stayed busy")?;
    assert!(
        matches!(&given_up, AcmeOrderError::Refused { problem, .. } if problem.detail == "Service busy; retry later."),
        "{given_up:?}"
    );
    assert!(ca.busy.lock().is_empty());

    let limit = ("/new-order", StatusCode::TOO_MANY_REQUESTS, Some("3600"));
    *ca.busy.lock() = vec![limit; 2];
    let limited = order().await.err().ok_or("the account's rate limit")?;
    let AcmeOrderError::Refused { retry_after, .. } = &limited else {
        return Err(format!("expected the rate limit, got {limited:?}").into());
    };
    let wait = retry_after.ok_or("when to come back")? - Utc::now();
    assert!(wait > ChronoDuration::minutes(59), "{wait}");
    assert_eq!(ca.busy.lock().len(), 1);
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 1);
    Ok(())
}

/// A server may refuse any nonce it handed out (RFC 8555 6.5): a request is signed again with the
/// next, up to five times as acme-client did for Node, and then the order fails with the refusal.
#[tokio::test]
async fn a_request_is_signed_again_for_every_nonce_refused_up_to_five() -> TestResult {
    let challenges = Arc::new(AcmeChallengeStore::new());
    let (base_url, ca) = spawn_mock_acme_server(
        Some(Arc::clone(&challenges)),
        Arc::default(),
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
    for (refused, asked, is_ordered) in [(0, 1, true), (2, 3, true), (5, 6, true), (6, 6, false)] {
        ca.order_nonces.lock().clear();
        ca.nonces_to_refuse.store(refused, Ordering::SeqCst);
        let outcome = executor
            .issue_certificate(
                "status.example.com",
                &InMemoryAcmeStorage::new(),
                &fast_options(),
            )
            .await;
        match &outcome {
            Ok(_) => assert!(is_ordered, "{refused} refused"),
            Err(AcmeOrderError::Refused { problem, .. }) => {
                assert!(!is_ordered, "{refused} refused: {problem:?}");
                assert_eq!(problem.problem_type, "urn:ietf:params:acme:error:badNonce");
            }
            Err(error) => return Err(format!("{refused} refused: {error:?}").into()),
        }
        // Each time with a nonce it had not used.
        let nonces = ca.order_nonces.lock().clone();
        let distinct: HashSet<&String> = nonces.iter().collect();
        assert_eq!((nonces.len(), distinct.len()), (asked, asked), "{nonces:?}");
    }
    Ok(())
}

/// A public CA offers a name every way to prove it there is, some with fields of their own and
/// without a token. The order takes the one it answers, over HTTP and over DNS.
#[tokio::test]
async fn an_order_finds_its_challenge_among_all_a_ca_offers() -> TestResult {
    let ca = MockAcmeServer::start(ChallengeCheck::AlwaysValid).await?;
    let storage = InMemoryAcmeStorage::new();
    ca.executor()
        .issue_certificate("status.example.com", &storage, &fast_options())
        .await?;

    let records = Arc::default();
    let dns_ca = MockAcmeServer::start(ChallengeCheck::Dns(Arc::clone(&records))).await?;
    let dns = Arc::new(RecordingDns {
        records,
        ..RecordingDns::default()
    });
    executor_proving_with(&dns_ca.directory_url(), Some(dns))
        .issue_certificate("internal.example.com", &storage, &fast_options())
        .await?;
    assert_eq!(dns_ca.validated_domains(), ["internal.example.com"]);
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
    // Reversed chain (other cert first, leaf second): the first is the one judged, by its name
    // and then by its key.
    for (first, refusal) in [
        (&other_pair, UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE),
        (&wildcard_pair, UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE),
    ] {
        let reversed_chain = format!("{}\n{}", first.certificate_pem, valid_pair.certificate_pem);
        assert_eq!(
            validate_uploaded_custom_domain_certificate(
                "status.example.com",
                Some(&reversed_chain),
                Some(&valid_pair.private_key_pem),
                now
            )
            .err()
            .map(|e| e.message),
            Some(refusal)
        );
    }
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

    // Regression for #21737: indented, single-line, blank-line, tabbed, or key-only indented PEM
    // pastes are canonicalized to 64-char RFC 7468 PEM so nginx/OpenSSL can always load them.
    let clean = validate_uploaded_custom_domain_certificate(
        "status.example.com",
        Some(&valid_pair.certificate_pem),
        Some(&valid_pair.private_key_pem),
        now,
    )?;
    let indent = |pem: &str| {
        pem.lines()
            .map(|line| format!("    {line}\n"))
            .collect::<String>()
    };
    let variants = [
        (
            "four-space indented",
            indent(&valid_pair.certificate_pem),
            indent(&valid_pair.private_key_pem),
        ),
        (
            "one-line space-separated",
            valid_pair.certificate_pem.replace('\n', " "),
            valid_pair.private_key_pem.replace('\n', " "),
        ),
        (
            "blank lines between lines",
            valid_pair.certificate_pem.replace('\n', "\n\n"),
            valid_pair.private_key_pem.replace('\n', "\n\n"),
        ),
        (
            "tab-indented",
            valid_pair
                .certificate_pem
                .lines()
                .map(|line| format!("\t{line}\n"))
                .collect::<String>(),
            valid_pair
                .private_key_pem
                .lines()
                .map(|line| format!("\t{line}\n"))
                .collect::<String>(),
        ),
        (
            "only key indented",
            valid_pair.certificate_pem.clone(),
            indent(&valid_pair.private_key_pem),
        ),
    ];
    for (label, cert_in, key_in) in variants {
        let out = validate_uploaded_custom_domain_certificate(
            "status.example.com",
            Some(&cert_in),
            Some(&key_in),
            now,
        )?;
        assert_eq!(
            out.certificate_pem, clean.certificate_pem,
            "{label}: certificate PEM must be canonical RFC 7468"
        );
        assert_eq!(
            out.private_key_pem, clean.private_key_pem,
            "{label}: private key PEM must be canonical RFC 7468"
        );
        assert!(
            out.certificate_pem.lines().all(|l| !l.starts_with(' ')
                && !l.starts_with('\t')
                && !l.is_empty()
                && l.len() <= 64),
            "{label}: certificate lines must be canonical"
        );
        assert!(
            out.private_key_pem.lines().all(|l| !l.starts_with(' ')
                && !l.starts_with('\t')
                && !l.is_empty()
                && l.len() <= 64),
            "{label}: key lines must be canonical"
        );
    }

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
    assert_eq!(refused.to_string(), ACCOUNT_KEY_UNDECRYPTABLE_MESSAGE);
    assert_eq!(ca.account_jwks.lock().len(), 2);
    assert_eq!(account_key_records(&pool).await?, before);
    assert_eq!(ca.order_count.load(Ordering::SeqCst), 2);
    Ok(())
}

/// Keys stored before they were kept encrypted - a certificate's and the account's, in plaintext
/// until the `EncryptLetsEncryptKeys` migration reaches them - read as themselves, and stay so;
/// and a certificate whose key cannot be decrypted is still renewed.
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
    // hold up the certificate's renewal, as Node renewed without reading the key: the renewal's
    // key is stored encrypted under this server's secret.
    let due = generate_self_signed_with_window(
        "due.customer.example",
        &["due.customer.example"],
        now - ChronoDuration::days(80),
        now + ChronoDuration::days(5),
    )?;
    // `EncryptionSecrets::decrypt` falls back to crypto-js's lenient CBC unpadding, where a random
    // wrong-key ciphertext has a ~1-in-250 chance of truncating to 1-3 valid UTF-8 garbage bytes.
    // Pick a fresh `"another-secret"` ciphertext that this server's `secrets` genuinely rejects so
    // the test deterministically exercises the unreadable-key renewal path.
    let foreign_secrets = EncryptionSecrets::new("another-secret", None);
    let foreign_encrypted_key = (0..16)
        .map(|_| foreign_secrets.encrypt(&due.private_key_pem))
        .find(|ct| secrets.decrypt(Some(ct.clone())).is_err())
        .ok_or("could not produce a foreign ciphertext rejected by ENCRYPTION_SECRET")?;
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate"
           ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt",
            "version", "createdAt", "updatedAt")
           VALUES ($1, 'due.customer.example', $2, $3, $4, $5, 1, $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&due.certificate_pem)
    .bind(&foreign_encrypted_key)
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
        .issue_certificate("due.customer.example", &storage, &fast_options())
        .await?;
    let stored_key = stored_certificate_key(&pool, "due.customer.example").await?;
    assert_eq!(
        secrets.decrypt(Some(stored_key))?.as_deref(),
        Some(renewed.private_key_pem.as_str())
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
    assert_eq!(refused.to_string(), ACCOUNT_KEY_UNREADABLE_MESSAGE);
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

#[test]
fn tls_x509_der_pem_san_key_and_acme_config_edge_cases() -> TestResult {
    // 1. ParsedX509Info::issuer_display and covered_names fallbacks
    let now = Utc::now();
    let info_cn = ParsedX509Info {
        not_before: now,
        not_after: now + ChronoDuration::days(10),
        issuer_org: Some(String::new()),
        issuer_cn: Some("Fallback Issuer CN".to_string()),
        subject_cn: Some("cn-only.example.com".to_string()),
        san_dns_names: Vec::new(),
        san_ip_addrs: Vec::new(),
    };
    assert_eq!(info_cn.issuer_display(), "Fallback Issuer CN");
    assert_eq!(info_cn.covered_names(), vec!["cn-only.example.com"]);
    assert!(certificate_covers_host(&info_cn, "cn-only.example.com"));
    assert!(!certificate_covers_host(&info_cn, ""));

    let info_unnamed = ParsedX509Info {
        not_before: now,
        not_after: now + ChronoDuration::days(10),
        issuer_org: None,
        issuer_cn: None,
        subject_cn: None,
        san_dns_names: vec!["*.example.com".to_string(), "*.com".to_string()],
        san_ip_addrs: vec!["127.0.0.1".parse()?, "::1".parse()?],
    };
    assert_eq!(info_unnamed.issuer_display(), "an unnamed issuer");
    assert_eq!(
        info_unnamed.covered_names(),
        vec!["*.example.com", "*.com", "127.0.0.1", "::1"]
    );
    assert!(certificate_covers_host(&info_unnamed, "[::1]"));
    assert!(!certificate_covers_host(&info_unnamed, "foo.com"));
    assert!(!certificate_covers_host(&info_unnamed, "a.b.example.com"));
    assert_eq!(normalize_hostname("[::1"), "[::1");

    // 2. parse_pem_blocks edge cases: missing end of BEGIN, missing END marker, bad base64
    assert!(parse_pem_blocks("-----BEGIN UNCLOSED").is_empty());
    assert!(parse_pem_blocks("-----BEGIN CERTIFICATE-----\nAAAA").is_empty());
    let bad_b64 = parse_pem_blocks("-----BEGIN CERTIFICATE-----\n@@@\n-----END CERTIFICATE-----");
    assert_eq!(bad_b64.len(), 1);
    assert!(bad_b64[0].1.is_err());

    // 3. DER TLV and X.509 parsing errors + GeneralizedTime + 19xx UTCTime + IPv6 SAN + critical SAN
    assert!(parse_x509_der(&[]).is_err());
    assert!(parse_x509_der(&[0x30]).is_err());
    assert!(parse_x509_der(&[0x30, 0x80, 0x00]).is_err());
    assert!(parse_x509_der(&[0x30, 0x85, 0x01, 0x02, 0x03, 0x04, 0x05]).is_err());
    assert!(parse_x509_der(&[0x30, 0x05, 0x01, 0x02]).is_err());
    assert!(parse_x509_der(&[0x31, 0x00]).is_err());
    assert!(parse_x509_der(&[0x30, 0x00, 0x00]).is_err());
    // Single SEQUENCE with non-SEQUENCE TBS or no trailing signature after TBS
    assert!(parse_x509_der(&[0x30, 0x02, 0x30, 0x00]).is_err());
    assert!(parse_x509_der(&[0x30, 0x04, 0x02, 0x01, 0x01, 0x00]).is_err());

    let tlv = |tag: u8, body: &[u8]| -> Vec<u8> {
        let mut v = vec![tag];
        if body.len() < 0x80 {
            v.push(body.len() as u8);
        } else if body.len() <= 0xff {
            v.push(0x81);
            v.push(body.len() as u8);
        } else {
            v.push(0x82);
            v.push((body.len() >> 8) as u8);
            v.push((body.len() & 0xff) as u8);
        }
        v.extend_from_slice(body);
        v
    };
    let seq = |parts: &[Vec<u8>]| -> Vec<u8> {
        let mut body = Vec::new();
        for p in parts {
            body.extend_from_slice(p);
        }
        tlv(0x30, &body)
    };
    let wrap_cert = |tbs: Vec<u8>| seq(&[tbs, tlv(0x30, &[]), tlv(0x03, &[0x00])]);

    // Missing serial, sig, issuer, validity, subject, spki
    assert!(parse_x509_der(&wrap_cert(seq(&[tlv(0x05, &[])]))).is_err());
    assert!(parse_x509_der(&wrap_cert(seq(&[tlv(0x02, &[1]), tlv(0x05, &[])]))).is_err());
    assert!(parse_x509_der(&wrap_cert(seq(&[
        tlv(0x02, &[1]),
        tlv(0x30, &[]),
        tlv(0x05, &[]),
    ])))
    .is_err());
    assert!(parse_x509_der(&wrap_cert(seq(&[
        tlv(0x02, &[1]),
        tlv(0x30, &[]),
        tlv(0x30, &[]),
        tlv(0x05, &[]),
    ])))
    .is_err());
    // Invalid ASN.1 time tag & invalid calendar date (month 13)
    assert!(parse_x509_der(&wrap_cert(seq(&[
        tlv(0x02, &[1]),
        tlv(0x30, &[]),
        tlv(0x30, &[]),
        seq(&[tlv(0x05, b"260101000000Z"), tlv(0x17, b"260101000000Z")]),
    ])))
    .is_err());
    assert!(parse_x509_der(&wrap_cert(seq(&[
        tlv(0x02, &[1]),
        tlv(0x30, &[]),
        tlv(0x30, &[]),
        seq(&[tlv(0x17, b"261301000000Z"), tlv(0x17, b"260101000000Z")]),
    ])))
    .is_err());
    // Missing subject and missing spki
    let good_val = seq(&[tlv(0x17, b"990101000000Z"), tlv(0x18, b"20550101000000Z")]);
    assert!(parse_x509_der(&wrap_cert(seq(&[
        tlv(0x02, &[1]),
        tlv(0x30, &[]),
        tlv(0x30, &[]),
        good_val.clone(),
        tlv(0x05, &[]),
    ])))
    .is_err());
    assert!(parse_x509_der(&wrap_cert(seq(&[
        tlv(0x02, &[1]),
        tlv(0x30, &[]),
        tlv(0x30, &[]),
        good_val.clone(),
        tlv(0x30, &[]),
        tlv(0x05, &[]),
    ])))
    .is_err());

    // Valid synthetic X.509 exercising: no v3 tag, 1999 UTCTime, 2055 GeneralizedTime,
    // malformed RDN entries, critical SAN with IPv6 + unknown tag, non-OCTET SAN, bad ext seq
    let weird_issuer = tlv(
        0x30,
        &[
            tlv(0x05, &[]), // non-SET skipped
            tlv(
                0x31,
                &[
                    tlv(0x05, &[]), // non-SEQ inside SET skipped
                    seq(&[tlv(0x06, &[0x55, 0x04, 0x03]), tlv(0x0c, b"Synth CA")]),
                ]
                .concat(),
            ),
            vec![0x31, 0x80], // truncated RDN causes break
        ]
        .concat(),
    );
    let san_body = seq(&[
        tlv(0x82, b"synth.example.com"),
        tlv(0x87, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        tlv(0x81, b"ignored@example.com"),
    ]);
    let san_ext_critical = seq(&[
        tlv(0x06, &[0x55, 0x1d, 0x11]),
        tlv(0x01, &[0xff]),
        tlv(0x04, &san_body),
    ]);
    let san_ext_bad_after_bool = seq(&[
        tlv(0x06, &[0x55, 0x1d, 0x11]),
        tlv(0x01, &[0xff]),
        tlv(0x05, &[]),
    ]);
    let san_ext_bad_tag = seq(&[tlv(0x06, &[0x55, 0x1d, 0x11]), tlv(0x05, &[])]);
    let bad_ext_item = tlv(0x05, &[]);
    let exts = tlv(
        0xa3,
        &seq(&[
            bad_ext_item,
            san_ext_bad_after_bool,
            san_ext_bad_tag,
            san_ext_critical,
        ]),
    );
    let non_seq_exts = tlv(0xa3, &tlv(0x05, &[]));
    let synth = wrap_cert(seq(&[
        tlv(0x02, &[1]),
        tlv(0x30, &[]),
        weird_issuer,
        good_val,
        tlv(0x30, &[]),
        tlv(0x30, &[]),
        exts,
        non_seq_exts,
    ]));
    let parsed_synth = parse_x509_der(&synth)?;
    assert_eq!(parsed_synth.issuer_display(), "Synth CA");
    assert_eq!(parsed_synth.not_before.year(), 1999);
    assert_eq!(parsed_synth.not_after.year(), 2055);
    assert!(certificate_covers_host(&parsed_synth, "synth.example.com"));
    assert!(certificate_covers_host(&parsed_synth, "::1"));

    // 4. compile_certified_key & parse_private_key_pem errors + generate_self_signed GeneralizedTime & IPv6
    let future_pair = generate_self_signed_with_window(
        "future.example.com",
        &["future.example.com", "2001:db8::1"],
        Utc.with_ymd_and_hms(2050, 1, 1, 0, 0, 0)
            .single()
            .ok_or("date")?,
        Utc.with_ymd_and_hms(2051, 1, 1, 0, 0, 0)
            .single()
            .ok_or("date")?,
    )?;
    let other_pair = generate_self_signed_with_window(
        "other.example.com",
        &["other.example.com"],
        now - ChronoDuration::hours(1),
        now + ChronoDuration::days(10),
    )?;
    assert!(compile_certified_key("no cert here", &future_pair.private_key_pem).is_err());
    assert!(compile_certified_key(
        &future_pair.certificate_pem,
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAA==\n-----END ENCRYPTED PRIVATE KEY-----",
    )
    .is_err());
    assert!(compile_certified_key(&future_pair.certificate_pem, "no key here").is_err());
    assert!(compile_certified_key(
        &future_pair.certificate_pem,
        "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n-----BEGIN PRIVATE KEY-----\n@@@\n-----END PRIVATE KEY-----",
    )
    .is_err());
    assert!(compile_certified_key(
        &future_pair.certificate_pem,
        "-----BEGIN UNKNOWN PRIVATE KEY-----\nAA==\n-----END UNKNOWN PRIVATE KEY-----",
    )
    .is_err());
    assert!(compile_certified_key(
        &future_pair.certificate_pem,
        "-----BEGIN EC PRIVATE KEY-----\nAA==\n-----END EC PRIVATE KEY-----",
    )
    .is_err());
    assert!(compile_certified_key(
        &future_pair.certificate_pem,
        "-----BEGIN RSA PRIVATE KEY-----\nAA==\n-----END RSA PRIVATE KEY-----",
    )
    .is_err());
    assert!(
        compile_certified_key(&future_pair.certificate_pem, &other_pair.private_key_pem).is_err()
    );

    // 5. AcmeConfig::validate edge cases (not a URL, hmac without kid)
    let mut cfg = AcmeConfig {
        directory_url: "not a url".to_string(),
        ..AcmeConfig::default()
    };
    assert!(matches!(cfg.validate(), Err(TlsError::Acme(_))));
    cfg.directory_url = "https://ca.internal/dir".to_string();
    cfg.eab_hmac_key = Some("secret".to_string());
    assert!(matches!(cfg.validate(), Err(TlsError::Acme(_))));

    // 6. validate_uploaded_custom_domain_certificate Debug & key/cert error branches
    let valid_cert = generate_self_signed_with_window(
        "upload.example.com",
        &["upload.example.com"],
        now - ChronoDuration::hours(1),
        now + ChronoDuration::days(10),
    )?;
    let validated = validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some(&format!(
            "-----BEGIN COMMENT-----\nAA==\n-----END COMMENT-----\n{}",
            valid_cert.certificate_pem
        )),
        Some(&valid_cert.private_key_pem),
        now,
    )?;
    let dbg_val = format!("{validated:?}");
    assert!(dbg_val.contains("[REDACTED]"));
    assert!(!dbg_val.contains(&valid_cert.private_key_pem));

    let rsa = rsa_account_key()?;
    assert!(validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some("-----BEGIN CERTIFICATE-----\n@@@\n-----END CERTIFICATE-----"),
        Some(&valid_cert.private_key_pem),
        now,
    )
    .is_err());
    assert!(validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some("-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----"),
        Some(&valid_cert.private_key_pem),
        now,
    )
    .is_err());
    assert!(validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some(&valid_cert.certificate_pem),
        Some("-----BEGIN COMMENT-----\nAA==\n-----END COMMENT-----\n-----BEGIN PRIVATE KEY-----\n@@@\n-----END PRIVATE KEY-----"),
        now,
    )
    .is_err());
    assert!(validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some(&valid_cert.certificate_pem),
        Some("-----BEGIN EC PRIVATE KEY-----\nAA==\n-----END EC PRIVATE KEY-----"),
        now,
    )
    .is_err());
    assert!(validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some(&valid_cert.certificate_pem),
        Some(&pem_of("RSA PRIVATE KEY", &rsa.pkcs1)),
        now,
    )
    .is_err());
    assert!(validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some(&valid_cert.certificate_pem),
        Some("-----BEGIN UNKNOWN PRIVATE KEY-----\nAA==\n-----END UNKNOWN PRIVATE KEY-----"),
        now,
    )
    .is_err());
    assert!(validate_uploaded_custom_domain_certificate(
        "upload.example.com",
        Some(&valid_cert.certificate_pem),
        Some("no private key"),
        now,
    )
    .is_err());

    // AcmeOrderExecutor::new production validation & Debug redaction
    let prod_exec = AcmeOrderExecutor::new(AcmeConfig::default(), AcmeChallengeStore::new(), None)?
        .with_account_key_setting(Some(&valid_cert.private_key_pem))?;
    assert!(format!("{prod_exec:?}").contains("[REDACTED]"));

    Ok(())
}

#[tokio::test]
async fn acme_testing_mock_server_and_executor_error_and_polling_paths() -> TestResult {
    ou_testkit::trace_everything();
    let opts = AcmeOrderOptions {
        poll_interval: Duration::from_millis(5),
        max_poll_attempts: 2,
    };

    // 1. MockAcmeServer: AlwaysValid + RSA key + issue_for + ordered/validated_domains + Debug
    let mock = MockAcmeServer::start(ChallengeCheck::AlwaysValid).await?;
    assert_eq!(format!("{:?}", ChallengeCheck::AlwaysValid), "AlwaysValid");
    assert_eq!(
        format!(
            "{:?}",
            ChallengeCheck::Dns(Arc::new(Mutex::new(HashMap::new())))
        ),
        "Dns"
    );
    mock.issue_for(ChronoDuration::days(45));
    let rsa = rsa_account_key()?;
    let rsa_exec = mock
        .executor()
        .with_account_key_setting(Some(&pem_of("PRIVATE KEY", &rsa.pkcs8)))?;
    let mem = InMemoryAcmeStorage::new();
    let stored = rsa_exec
        .issue_certificate("mock-valid.example.com", &mem, &opts)
        .await?;
    assert!(format!("{stored:?}").contains("[REDACTED]"));
    assert_eq!(mock.ordered_domains(), vec!["mock-valid.example.com"]);
    assert_eq!(mock.validated_domains(), vec!["mock-valid.example.com"]);

    // MockAcmeServer: failing challenge + missing order 404 endpoints + bad CSR + unready finalize
    mock.fail_challenges_with(Some(AcmeProblemDetails {
        problem_type: "urn:ietf:params:acme:error:caa".to_string(),
        detail: "CAA forbids issuance".to_string(),
        subproblems: Vec::new(),
    }));
    assert!(rsa_exec
        .issue_certificate("mock-caa.example.com", &mem, &opts)
        .await
        .is_err());
    mock.fail_challenges_with(None);

    let dir_url = mock.directory_url();
    let base = dir_url.trim_end_matches("/directory");
    let unnamed = reqwest::Client::new().get(&dir_url).send().await?;
    assert_eq!(unnamed.status(), StatusCode::BAD_REQUEST);
    let http = reqwest::Client::builder().user_agent("OneUptime").build()?;
    for path in [
        "/authz/missing",
        "/chal/missing/http-01",
        "/order/missing",
        "/cert/missing",
    ] {
        let r = http
            .post(format!("{base}{path}"))
            .json(&json!({}))
            .send()
            .await?;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let bad_csr = http
        .post(format!("{base}/finalize/ord-1"))
        .json(&json!({ "payload": BASE64_URL.encode(br#"{"csr":"AAAA"}"#) }))
        .send()
        .await?;
    assert_eq!(bad_csr.status(), StatusCode::BAD_REQUEST);
    let (csr_der, _) = build_p256_csr_der("x.example.com")?;
    let fin_missing = http
        .post(format!("{base}/finalize/missing"))
        .json(&json!({ "payload": BASE64_URL.encode(json!({"csr": BASE64_URL.encode(&csr_der)}).to_string()) }))
        .send()
        .await?;
    assert_eq!(fin_missing.status(), StatusCode::NOT_FOUND);
    let fin_unready = http
        .post(format!("{base}/finalize/ord-2"))
        .json(&json!({ "payload": BASE64_URL.encode(json!({"csr": BASE64_URL.encode(&csr_der)}).to_string()) }))
        .send()
        .await?;
    assert_eq!(fin_unready.status(), StatusCode::FORBIDDEN);
    let ord_read = http
        .post(format!("{base}/order/ord-1"))
        .json(&json!({}))
        .send()
        .await?;
    assert_eq!(ord_read.status(), StatusCode::OK);

    // MockAcmeServer: ChallengeCheck::Dns with missing TXT -> NXDOMAIN error
    let dns_mock =
        MockAcmeServer::start(ChallengeCheck::Dns(Arc::new(Mutex::new(HashMap::new())))).await?;
    #[derive(Debug)]
    struct NoopFailRemoveDns;
    #[async_trait::async_trait]
    impl AcmeDnsProvider for NoopFailRemoveDns {
        fn title(&self) -> &'static str {
            "Noop DNS"
        }
        async fn add_txt_record(&self, _record: &AcmeDnsRecord) -> Result<(), String> {
            Ok(())
        }
        async fn remove_txt_record(&self, _record: &AcmeDnsRecord) -> Result<(), String> {
            Err("cleanup refused.".to_string())
        }
    }
    let dns_exec =
        executor_proving_with(&dns_mock.directory_url(), Some(Arc::new(NoopFailRemoveDns)));
    assert!(dns_exec
        .issue_certificate("missing-txt.example.com", &mem, &opts)
        .await
        .is_err());

    // MockAcmeServer: ChallengeCheck::Postgres with empty table -> unauthorized HTTP-01 + Debug
    if let Some(mut pages) = Pages::new(Store::Postgres).await? {
        if let Some((pool, _)) = pages.project().await? {
            assert_eq!(
                format!("{:?}", ChallengeCheck::Postgres(pool.clone())),
                "Postgres"
            );
            let pg_mock = MockAcmeServer::start(ChallengeCheck::Postgres(pool.clone())).await?;
            // Order using in-memory storage (never writes PG AcmeChallenge) -> fails unauthorized
            assert!(executor_for(&pg_mock.directory_url())
                .issue_certificate("pg-unanswered.example.com", &mem, &opts)
                .await
                .is_err());

            // PgAcmeStorage closed-pool error paths
            let pg_store = PgAcmeStorage::new(
                pool.clone(),
                EncryptionSecrets::new(ENCRYPTION_SECRET, None),
            );
            pool.close().await;
            assert!(pg_store.load_account_key().await.is_err());
            assert!(pg_store.create_account_key("k").await.is_err());
            assert!(pg_store.save_http01_challenge("d", "t", "a").await.is_err());
            assert!(pg_store.delete_http01_challenge("t").await.is_err());
            assert!(pg_store.get_certificate("d").await.is_err());
            assert!(pg_store.upsert_certificate(&stored).await.is_err());
        }
    }

    // 2. Custom fault-injecting ACME server for remaining AcmeOrderExecutor error/retry/poll paths
    let mode = Arc::new(Mutex::new("bad-dir-json".to_string()));
    let polls = Arc::new(AtomicUsize::new(0));
    let fault_listener = TcpListener::bind("127.0.0.1:0").await?;
    let fault_addr = fault_listener.local_addr()?;
    let fault_base = format!("http://{fault_addr}");
    let m_ref = Arc::clone(&mode);
    let p_ref = Arc::clone(&polls);
    let fb = fault_base.clone();
    let app = Router::new()
        .route(
            "/directory",
            get({
                let m = Arc::clone(&m_ref);
                let fb = fb.clone();
                move || {
                    let mode = m.lock().clone();
                    let fb = fb.clone();
                    async move {
                        if mode == "bad-dir-json" {
                            return (StatusCode::OK, "not json").into_response();
                        }
                        Json(json!({
                            "newNonce": format!("{fb}/new-nonce"),
                            "newAccount": format!("{fb}/new-account"),
                            "newOrder": format!("{fb}/new-order"),
                        }))
                        .into_response()
                    }
                }
            }),
        )
        .route(
            "/new-nonce",
            head({
                let m = Arc::clone(&m_ref);
                move || {
                    let mode = m.lock().clone();
                    async move {
                        if mode == "no-nonce" {
                            return StatusCode::OK.into_response();
                        }
                        (StatusCode::OK, [("replay-nonce", "n-1")]).into_response()
                    }
                }
            }),
        )
        .route(
            "/new-account",
            post({
                let m = Arc::clone(&m_ref);
                let p = Arc::clone(&p_ref);
                let fb = fb.clone();
                move || {
                    let mode = m.lock().clone();
                    let attempt = p.fetch_add(1, Ordering::SeqCst);
                    let fb = fb.clone();
                    async move {
                        if mode == "no-location" {
                            return (StatusCode::CREATED, [("replay-nonce", "n-2")], Json(json!({})))
                                .into_response();
                        }
                        if mode == "non-json-err" {
                            return (StatusCode::BAD_REQUEST, [("replay-nonce", "n-2")], "plain error")
                                .into_response();
                        }
                        if mode == "bad-nonce-no-header" && attempt == 0 {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "type": "urn:ietf:params:acme:error:badNonce", "detail": "bad" })),
                            )
                                .into_response();
                        }
                        if mode == "retry-after-429" && attempt == 0 {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [
                                    ("replay-nonce", "n-2"),
                                    ("retry-after", "0"),
                                ],
                                "busy",
                            )
                                .into_response();
                        }
                        if mode == "retry-after-date" && attempt == 0 {
                            let past = "Wed, 01 Jan 2020 00:00:00 GMT";
                            return (
                                StatusCode::BAD_REQUEST,
                                [("retry-after", past)],
                                "busy",
                            )
                                .into_response();
                        }
                        (
                            StatusCode::CREATED,
                            [
                                ("replay-nonce", "n-3"),
                                ("location", &format!("{fb}/acct/1")),
                            ],
                            Json(json!({ "status": "valid" })),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/new-order",
            post({
                let m = Arc::clone(&m_ref);
                let fb = fb.clone();
                move || {
                    let mode = m.lock().clone();
                    let fb = fb.clone();
                    async move {
                        if mode == "bad-order-json" {
                            return (StatusCode::CREATED, [("replay-nonce", "n-4")], "bad-json")
                                .into_response();
                        }
                        (
                            StatusCode::CREATED,
                            [
                                ("replay-nonce", "n-4"),
                                ("location", &format!("{fb}/order/1")),
                            ],
                            Json(json!({
                                "status": "pending",
                                "authorizations": [format!("{fb}/authz/1")],
                                "finalize": format!("{fb}/finalize/1"),
                            })),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/authz/1",
            post({
                let m = Arc::clone(&m_ref);
                let p = Arc::clone(&p_ref);
                let fb = fb.clone();
                move || {
                    let mode = m.lock().clone();
                    let n = p.fetch_add(1, Ordering::SeqCst);
                    let fb = fb.clone();
                    async move {
                        match mode.as_str() {
                            "bad-authz-json" => {
                                (StatusCode::OK, [("replay-nonce", "n-5")], "bad").into_response()
                            }
                            "no-http01" => (
                                StatusCode::OK,
                                [("replay-nonce", "n-5")],
                                Json(json!({ "status": "pending", "challenges": [] })),
                            )
                                .into_response(),
                            "authz-timeout" => (
                                StatusCode::OK,
                                [("replay-nonce", "n-5")],
                                Json(json!({
                                    "status": "pending",
                                    "challenges": [{ "type": "http-01", "url": format!("{fb}/chal/1"), "token": "t1" }]
                                })),
                            )
                                .into_response(),
                            "authz-invalid-no-err" if n >= 2 => (
                                StatusCode::OK,
                                [("replay-nonce", "n-5")],
                                Json(json!({ "status": "invalid", "challenges": [] })),
                            )
                                .into_response(),
                            "authz-poll-bad-json" if n >= 2 => {
                                (StatusCode::OK, [("replay-nonce", "n-5")], "not json")
                                    .into_response()
                            }
                            "authz-invalid-no-err" | "authz-poll-bad-json" => (
                                StatusCode::OK,
                                [("replay-nonce", "n-5")],
                                Json(json!({
                                    "status": "pending",
                                    "challenges": [{ "type": "http-01", "url": format!("{fb}/chal/1"), "token": "t1" }]
                                })),
                            )
                                .into_response(),
                            _ => (
                                StatusCode::OK,
                                [("replay-nonce", "n-5")],
                                Json(json!({ "status": "valid", "challenges": [] })),
                            )
                                .into_response(),
                        }
                    }
                }
            }),
        )
        .route(
            "/chal/1",
            post(|| async { (StatusCode::OK, [("replay-nonce", "n-6")], Json(json!({}))) }),
        )
        .route(
            "/finalize/1",
            post({
                let m = Arc::clone(&m_ref);
                let fb = fb.clone();
                move || {
                    let mode = m.lock().clone();
                    let fb = fb.clone();
                    async move {
                        match mode.as_str() {
                            "bad-finalize-json" => {
                                (StatusCode::OK, [("replay-nonce", "n-7")], "bad").into_response()
                            }
                            "order-invalid" => (
                                StatusCode::OK,
                                [("replay-nonce", "n-7")],
                                Json(json!({ "status": "invalid", "authorizations": [], "finalize": format!("{fb}/finalize/1") })),
                            )
                                .into_response(),
                            "order-timeout" | "order-poll-bad-json" => (
                                StatusCode::OK,
                                [("replay-nonce", "n-7")],
                                Json(json!({ "status": "processing", "authorizations": [], "finalize": format!("{fb}/finalize/1") })),
                            )
                                .into_response(),
                            "bad-cert-pem" => (
                                StatusCode::OK,
                                [("replay-nonce", "n-7")],
                                Json(json!({
                                    "status": "valid",
                                    "authorizations": [],
                                    "finalize": format!("{fb}/finalize/1"),
                                    "certificate": format!("{fb}/cert/1"),
                                })),
                            )
                                .into_response(),
                            _ => (
                                StatusCode::OK,
                                [("replay-nonce", "n-7")],
                                Json(json!({ "status": "invalid", "authorizations": [], "finalize": format!("{fb}/finalize/1") })),
                            )
                                .into_response(),
                        }
                    }
                }
            }),
        )
        .route(
            "/order/1",
            post({
                let m = Arc::clone(&m_ref);
                let fb = fb.clone();
                move || {
                    let mode = m.lock().clone();
                    let fb = fb.clone();
                    async move {
                        if mode == "order-poll-bad-json" {
                            return (StatusCode::OK, [("replay-nonce", "n-8")], "not json")
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            [("replay-nonce", "n-8")],
                            Json(json!({ "status": "processing", "authorizations": [], "finalize": format!("{fb}/finalize/1") })),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/cert/1",
            post(|| async { (StatusCode::OK, [("replay-nonce", "n-9")], "not a pem cert") }),
        );
    let fault_server = tokio::spawn(async move {
        let _ = axum::serve(fault_listener, app).await;
    });

    let fault_exec = AcmeOrderExecutor::with_custom_client(
        AcmeConfig {
            directory_url: format!("{fault_base}/directory"),
            contact_email: Some("mailto:ops@example.com".to_string()),
            eab_kid: None,
            eab_hmac_key: None,
        },
        reqwest::Client::new(),
        AcmeChallengeStore::new(),
        None,
    );

    // Empty domain
    assert!(fault_exec
        .issue_certificate("   ", &mem, &opts)
        .await
        .is_err());

    for case in [
        "bad-dir-json",
        "no-nonce",
        "no-location",
        "non-json-err",
        "bad-nonce-no-header",
        "retry-after-429",
        "retry-after-date",
        "bad-order-json",
        "bad-authz-json",
        "no-http01",
        "authz-timeout",
        "authz-invalid-no-err",
        "authz-poll-bad-json",
        "bad-finalize-json",
        "order-invalid",
        "order-timeout",
        "order-poll-bad-json",
        "bad-cert-pem",
    ] {
        *mode.lock() = case.to_string();
        polls.store(0, Ordering::SeqCst);
        let res = fault_exec
            .issue_certificate("fault.example.com", &mem, &opts)
            .await;
        assert!(res.is_err(), "expected fault case {case} to fail");
    }
    fault_server.abort();

    // 3. Remaining build_p256_csr_der, compile_certified_key, and acme_order_error branches
    assert!(ou_frontend_host::acme::build_p256_csr_der("   ").is_err());
    let sample_pair = generate_self_signed_with_window(
        "ok.example.com",
        &[],
        Utc::now() - ChronoDuration::days(1),
        Utc::now() + ChronoDuration::days(30),
    )?;
    assert!(compile_certified_key(&sample_pair.certificate_pem, "no pem markers").is_err());

    let le_cfg = AcmeConfig::default();
    let custom_cfg = AcmeConfig {
        directory_url: "https://ca.internal.test/acme/directory".to_string(),
        ..AcmeConfig::default()
    };
    let mut proxy_env = std::collections::BTreeMap::new();
    proxy_env.insert(
        "HTTPS_PROXY".to_string(),
        "http://proxy.internal".to_string(),
    );
    let proxy_no_port = ou_http_kit::ProxyConfig::from_map(&proxy_env);
    let facts_le = OrderErrorFacts {
        domain: "status.example.com",
        is_primary_host: false,
        is_billing_enabled: false,
        config: &le_cfg,
        proxy: &proxy_no_port,
        dns_challenge_provider: None,
    };
    let facts_custom = OrderErrorFacts {
        config: &custom_cfg,
        ..facts_le
    };
    let rate_limit_err = |detail: &str| AcmeOrderError::Refused {
        problem: Box::new(ou_frontend_host::acme::AcmeProblemDetails {
            problem_type: "urn:ietf:params:acme:error:rateLimited".to_string(),
            detail: detail.to_string(),
            subproblems: Vec::new(),
        }),
        retry_after: None,
    };
    let name_rl = describe(
        &rate_limit_err("too many certificates already issued for status.example.com"),
        &facts_le,
    );
    assert_eq!(name_rl.cause, CertificateOrderFailureCause::NameRateLimit);
    let acct_rl_le = describe(
        &rate_limit_err("too many new orders recently for this account"),
        &facts_le,
    );
    assert_eq!(
        acct_rl_le.cause,
        CertificateOrderFailureCause::AccountRateLimit
    );
    let acct_rl_custom = describe(
        &rate_limit_err("too many new orders recently for this account"),
        &facts_custom,
    );
    assert_eq!(
        acct_rl_custom.cause,
        CertificateOrderFailureCause::AccountRateLimit
    );
    for (code, msg) in [
        (Some("ECONNRESET"), "reset"),
        (Some("EHOSTUNREACH"), "no route"),
        (Some("EOTHER"), ""),
    ] {
        let described = describe(
            &AcmeOrderError::Unanswered(ou_frontend_host::acme::UnansweredRequest {
                url: "https://acme-v02.api.letsencrypt.org/directory".to_string(),
                code: code.map(str::to_string),
                message: msg.to_string(),
            }),
            &facts_le,
        );
        assert!(
            described.message.contains("proxy.internal"),
            "{}",
            described.message
        );
    }

    Ok(())
}
