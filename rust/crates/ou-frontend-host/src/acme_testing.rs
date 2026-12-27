//! A certificate authority of a test's own: an in-process RFC 8555 ACME server on a loopback
//! port, so the server's ACME client orders real certificates in tests, and never from Let's
//! Encrypt (`testing` feature).
//!
//! It answers what an order asks (the directory, nonces, the account, the order, its
//! authorization with every challenge a public CA offers, the finalize with the CSR, the
//! certificate chain) and checks an HTTP-01 and a DNS-01 challenge as the CA would: the key
//! authorization the server keeps for the challenge's token (where
//! `/.well-known/acme-challenge/<token>` reads it) must be the token and the thumbprint of the
//! account key the order was signed with, and the TXT record its digest. It issues a certificate
//! for the CSR's key and the order's name, signed by a key of its own. A request that does not
//! say it is OneUptime's is refused, as a CA may refuse one that names nobody.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    EcdsaKeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING,
};
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};
use ou_http_kit::trusting_process_roots;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::acme::{generate_p256_key_pair_pem, AcmeOrderExecutor, AcmeProblemDetails};
use crate::dns01::{record_name_for, AcmeDnsProvider};
use crate::tls::{encode_pem, AcmeChallengeStore, AcmeConfig};

/// The server's ACME client, ordering from the mock at `directory_url` over plain HTTP, which
/// the production client refuses.
pub fn executor_for(directory_url: &str) -> AcmeOrderExecutor {
    executor_proving_with(directory_url, None)
}

/// The same, its names proved over DNS through `dns_provider`.
pub fn executor_proving_with(
    directory_url: &str,
    dns_provider: Option<Arc<dyn AcmeDnsProvider>>,
) -> AcmeOrderExecutor {
    AcmeOrderExecutor::with_custom_client(
        AcmeConfig {
            directory_url: directory_url.to_string(),
            contact_email: None,
            eab_kid: None,
            eab_hmac_key: None,
        },
        trusting_process_roots(reqwest::Client::builder())
            .build()
            .unwrap_or_default(),
        AcmeChallengeStore::new(),
        dns_provider,
    )
}

/// The PEM of a new account key of every kind an installation's may be, with its name: RSA, as a
/// Node release made them, and the two elliptic curves.
pub fn account_key_pems() -> Option<[(&'static str, String); 3]> {
    let rsa: Pkcs8V1Der<'static> = RsaKeyPair::generate(KeySize::Rsa2048).ok()?.as_der().ok()?;
    let p384 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, &SystemRandom::new());
    let (_, p256) = generate_p256_key_pair_pem().ok()?;
    Some([
        ("RSA", encode_pem("PRIVATE KEY", rsa.as_ref())),
        ("P-256", p256),
        ("P-384", encode_pem("PRIVATE KEY", p384.ok()?.as_ref())),
    ])
}

/// TXT records, by name, as a test's DNS provider adds them.
pub type TxtRecords = Arc<Mutex<HashMap<String, String>>>;

/// Where the mock reads the key authorization of a challenge's token.
#[derive(Clone)]
pub enum ChallengeCheck {
    /// In `AcmeChallenge`, where `PgAcmeStorage` writes it and the app's challenge route reads
    /// it: HTTP-01 alone.
    Postgres(PgPool),
    /// In the TXT records a test's DNS provider added: DNS-01 alone.
    Dns(TxtRecords),
    /// Nowhere: every challenge is valid.
    AlwaysValid,
}

impl fmt::Debug for ChallengeCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Postgres(_) => "Postgres",
            Self::Dns(_) => "Dns",
            Self::AlwaysValid => "AlwaysValid",
        })
    }
}

#[derive(Debug, Clone)]
struct Order {
    domain: String,
    token: String,
    authz_status: String,
    order_status: String,
    certificate: Option<String>,
    error: Option<AcmeProblemDetails>,
}

#[derive(Debug)]
struct MockState {
    base_url: String,
    check: ChallengeCheck,
    nonces: AtomicUsize,
    orders_placed: AtomicUsize,
    thumbprint: Mutex<Option<String>>,
    lifetime: Mutex<ChronoDuration>,
    failing_challenge: Mutex<Option<AcmeProblemDetails>>,
    orders: Mutex<HashMap<String, Order>>,
    ordered: Mutex<Vec<String>>,
    validated: Mutex<Vec<String>>,
}

impl MockState {
    fn nonce(&self) -> HeaderMap {
        let next = self.nonces.fetch_add(1, Ordering::SeqCst);
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&format!("nonce-{next}")) {
            headers.insert("replay-nonce", value);
        }
        headers
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}

/// The ACME server, until it is dropped.
#[derive(Debug)]
pub struct MockAcmeServer {
    state: Arc<MockState>,
    task: JoinHandle<()>,
}

impl Drop for MockAcmeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockAcmeServer {
    /// Starts one on a loopback port, checking challenges as `check` says, issuing
    /// certificates that live 90 days.
    ///
    /// # Errors
    ///
    /// When no port can be bound.
    pub async fn start(check: ChallengeCheck) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let state = Arc::new(MockState {
            base_url: format!("http://{address}"),
            check,
            nonces: AtomicUsize::new(1),
            orders_placed: AtomicUsize::new(0),
            thumbprint: Mutex::new(None),
            lifetime: Mutex::new(ChronoDuration::days(90)),
            failing_challenge: Mutex::new(None),
            orders: Mutex::new(HashMap::new()),
            ordered: Mutex::new(Vec::new()),
            validated: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .route("/directory", get(directory))
            .route("/new-nonce", head(new_nonce))
            .route("/new-account", post(new_account))
            .route("/new-order", post(new_order))
            .route("/authz/{id}", post(authorization))
            .route("/chal/{id}/{kind}", post(challenge))
            .route("/finalize/{id}", post(finalize))
            .route("/order/{id}", post(order))
            .route("/cert/{id}", post(certificate))
            .layer(from_fn(refuse_the_unnamed))
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                tracing::debug!("The mock ACME server stopped: {err}");
            }
        });
        Ok(Self { state, task })
    }

    /// Its directory, as `ACME_DIRECTORY_URL` names one.
    pub fn directory_url(&self) -> String {
        self.state.url("/directory")
    }

    /// The server's ACME client, ordering from this mock ([`executor_for`]).
    pub fn executor(&self) -> AcmeOrderExecutor {
        executor_for(&self.directory_url())
    }

    /// Every name an order was placed for, in order.
    pub fn ordered_domains(&self) -> Vec<String> {
        self.state.ordered.lock().clone()
    }

    /// Every name whose challenge it found answered, in order.
    pub fn validated_domains(&self) -> Vec<String> {
        self.state.validated.lock().clone()
    }

    /// Fails every challenge from now on with `problem` (a CAA record, a closed port 80...);
    /// `None` checks them again.
    pub fn fail_challenges_with(&self, problem: Option<AcmeProblemDetails>) {
        *self.state.failing_challenge.lock() = problem;
    }

    /// How long the certificates it issues from now on live.
    pub fn issue_for(&self, lifetime: ChronoDuration) {
        *self.state.lifetime.lock() = lifetime;
    }
}

fn decoded(segment: &str) -> Value {
    BASE64_URL
        .decode(segment.as_bytes())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

fn payload_of(body: &Value) -> Value {
    body.get("payload")
        .and_then(Value::as_str)
        .filter(|segment| !segment.is_empty())
        .map_or(Value::Null, decoded)
}

/// RFC 7638's thumbprint of a JWK, EC or RSA: its required members, in order, no spaces.
fn thumbprint(jwk: &Value) -> Option<String> {
    let text = |name: &str| jwk.get(name).and_then(Value::as_str);
    let canonical = match text("kty")? {
        "EC" => format!(
            r#"{{"crv":"{}","kty":"EC","x":"{}","y":"{}"}}"#,
            text("crv")?,
            text("x")?,
            text("y")?
        ),
        "RSA" => format!(
            r#"{{"e":"{}","kty":"RSA","n":"{}"}}"#,
            text("e")?,
            text("n")?
        ),
        _ => return None,
    };
    Some(BASE64_URL.encode(Sha256::digest(canonical.as_bytes())))
}

/// Refuses a request without OneUptime's name in its `User-Agent` (RFC 8555 6.1).
async fn refuse_the_unnamed(request: Request, next: Next) -> Response {
    let agent = request.headers().get(header::USER_AGENT);
    if agent.is_some_and(|agent| agent.as_bytes().starts_with(b"OneUptime")) {
        return next.run(request).await;
    }
    let problem = json!({
        "type": "urn:ietf:params:acme:error:malformed",
        "detail": "All requests MUST include a User-Agent header",
        "status": 400,
    });
    (StatusCode::BAD_REQUEST, Json(problem)).into_response()
}

async fn directory(State(state): State<Arc<MockState>>) -> Json<Value> {
    Json(json!({
        "newNonce": state.url("/new-nonce"),
        "newAccount": state.url("/new-account"),
        "newOrder": state.url("/new-order"),
    }))
}

async fn new_nonce(State(state): State<Arc<MockState>>) -> Response {
    (StatusCode::OK, state.nonce()).into_response()
}

async fn new_account(State(state): State<Arc<MockState>>, Json(body): Json<Value>) -> Response {
    let protected = body
        .get("protected")
        .and_then(Value::as_str)
        .map_or(Value::Null, decoded);
    if let Some(jwk) = protected.get("jwk") {
        *state.thumbprint.lock() = thumbprint(jwk);
    }
    let mut headers = state.nonce();
    if let Ok(location) = HeaderValue::from_str(&state.url("/acct/1")) {
        headers.insert(header::LOCATION, location);
    }
    (
        StatusCode::CREATED,
        headers,
        Json(json!({ "status": "valid" })),
    )
        .into_response()
}

async fn new_order(State(state): State<Arc<MockState>>, Json(body): Json<Value>) -> Response {
    let payload = payload_of(&body);
    let domain = payload
        .pointer("/identifiers/0/value")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let seq = state.orders_placed.fetch_add(1, Ordering::SeqCst) + 1;
    let id = format!("ord-{seq}");
    state.ordered.lock().push(domain.clone());
    state.orders.lock().insert(
        id.clone(),
        Order {
            domain,
            token: format!("token-{seq}-{}", uuid::Uuid::new_v4().simple()),
            authz_status: "pending".to_string(),
            order_status: "pending".to_string(),
            certificate: None,
            error: None,
        },
    );
    let mut headers = state.nonce();
    if let Ok(location) = HeaderValue::from_str(&state.url(&format!("/order/{id}"))) {
        headers.insert(header::LOCATION, location);
    }
    (
        StatusCode::CREATED,
        headers,
        Json(json!({
            "status": "pending",
            "authorizations": [state.url(&format!("/authz/{id}"))],
            "finalize": state.url(&format!("/finalize/{id}")),
        })),
    )
        .into_response()
}

/// The challenge whose TXT record is kept for good, for every order of the account: it has no
/// token, and names the account and the CA instead.
const DNS_PERSIST_01: &str = "dns-persist-01";

/// Every challenge Let's Encrypt and other public CAs offer for a name.
const CHALLENGES: [&str; 5] = [
    DNS_PERSIST_01,
    "tls-alpn-01",
    "http-01",
    "dns-account-01",
    "dns-01",
];

async fn authorization(State(state): State<Arc<MockState>>, Path(id): Path<String>) -> Response {
    let headers = state.nonce();
    let Some(order) = state.orders.lock().get(&id).cloned() else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    let challenges = CHALLENGES.map(|kind| {
        let mut challenge = json!({
            "type": kind,
            "url": state.url(&format!("/chal/{id}/{kind}")),
            "status": order.authz_status,
        });
        if kind == DNS_PERSIST_01 {
            challenge["accounturi"] = json!(state.url("/acct/1"));
            challenge["issuer-domain-names"] = json!(["ca.example"]);
        } else {
            challenge["token"] = json!(order.token);
        }
        if let Some(error) = &order.error {
            challenge["error"] = json!(error);
        }
        challenge
    });
    (
        StatusCode::OK,
        headers,
        Json(json!({ "status": order.authz_status, "challenges": challenges })),
    )
        .into_response()
}

/// Whether the challenge is answered: the server keeps the right key authorization for its token,
/// where the CA's fetch of `/.well-known/acme-challenge/<token>` would read it, or its digest is
/// the name's TXT record.
async fn is_answered(state: &MockState, order: &Order, kind: &str) -> bool {
    let expected = state
        .thumbprint
        .lock()
        .clone()
        .map(|thumbprint| format!("{}.{thumbprint}", order.token));
    match &state.check {
        ChallengeCheck::AlwaysValid => true,
        ChallengeCheck::Postgres(pool) => {
            let kept: Option<String> = sqlx::query_scalar(
                r#"SELECT "challenge" FROM "AcmeChallenge"
                   WHERE "token" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
            )
            .bind(&order.token)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            kind == "http-01" && kept.is_some() && kept == expected
        }
        ChallengeCheck::Dns(records) => {
            let found = records.lock().get(&record_name_for(&order.domain)).cloned();
            let expected =
                expected.map(|given| BASE64_URL.encode(Sha256::digest(given.as_bytes())));
            kind == "dns-01" && found.is_some() && found == expected
        }
    }
}

async fn challenge(
    State(state): State<Arc<MockState>>,
    Path((id, kind)): Path<(String, String)>,
) -> Response {
    let headers = state.nonce();
    let Some(order) = state.orders.lock().get(&id).cloned() else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    let failing = state.failing_challenge.lock().clone();
    let outcome = match failing {
        Some(problem) => Err(problem),
        None if is_answered(&state, &order, &kind).await => Ok(()),
        None if kind == "dns-01" => Err(AcmeProblemDetails {
            problem_type: "urn:ietf:params:acme:error:dns".to_string(),
            detail: format!(
                "DNS problem: NXDOMAIN looking up TXT for {}",
                record_name_for(&order.domain)
            ),
            subproblems: Vec::new(),
        }),
        None => Err(AcmeProblemDetails {
            problem_type: "urn:ietf:params:acme:error:unauthorized".to_string(),
            detail: format!(
                "Invalid response from http://{}/.well-known/acme-challenge/{}: 404",
                order.domain, order.token
            ),
            subproblems: Vec::new(),
        }),
    };
    let status = {
        let mut orders = state.orders.lock();
        let Some(order) = orders.get_mut(&id) else {
            return (StatusCode::NOT_FOUND, headers).into_response();
        };
        match outcome {
            Ok(()) => {
                order.authz_status = "valid".to_string();
                order.order_status = "ready".to_string();
                state.validated.lock().push(order.domain.clone());
            }
            Err(problem) => {
                order.authz_status = "invalid".to_string();
                order.order_status = "invalid".to_string();
                order.error = Some(problem);
            }
        }
        order.authz_status.clone()
    };
    (StatusCode::OK, headers, Json(json!({ "status": status }))).into_response()
}

async fn finalize(
    State(state): State<Arc<MockState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let headers = state.nonce();
    let csr = payload_of(&body)
        .get("csr")
        .and_then(Value::as_str)
        .and_then(|csr| BASE64_URL.decode(csr.as_bytes()).ok());
    let Some(spki) = csr.as_deref().and_then(spki_of_csr) else {
        return (StatusCode::BAD_REQUEST, headers).into_response();
    };
    let lifetime = *state.lifetime.lock();
    let mut orders = state.orders.lock();
    let Some(order) = orders.get_mut(&id) else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    if order.order_status != "ready" {
        return (
            StatusCode::FORBIDDEN,
            headers,
            Json(json!({
                "type": "urn:ietf:params:acme:error:orderNotReady",
                "detail": "The order is not ready to be finalized",
                "status": 403,
            })),
        )
            .into_response();
    }
    let now = Utc::now();
    let Some(pem) = issue(
        &order.domain,
        &spki,
        now - ChronoDuration::hours(1),
        now + lifetime,
    ) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, headers).into_response();
    };
    order.certificate = Some(pem);
    order.order_status = "valid".to_string();
    (
        StatusCode::OK,
        headers,
        Json(json!({
            "status": "valid",
            "authorizations": [state.url(&format!("/authz/{id}"))],
            "finalize": state.url(&format!("/finalize/{id}")),
            "certificate": state.url(&format!("/cert/{id}")),
        })),
    )
        .into_response()
}

async fn order(State(state): State<Arc<MockState>>, Path(id): Path<String>) -> Response {
    let headers = state.nonce();
    let Some(order) = state.orders.lock().get(&id).cloned() else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    (
        StatusCode::OK,
        headers,
        Json(json!({
            "status": order.order_status,
            "authorizations": [state.url(&format!("/authz/{id}"))],
            "finalize": state.url(&format!("/finalize/{id}")),
            "certificate": order.certificate.as_ref().map(|_| state.url(&format!("/cert/{id}"))),
            "error": order.error,
        })),
    )
        .into_response()
}

async fn certificate(State(state): State<Arc<MockState>>, Path(id): Path<String>) -> Response {
    let mut headers = state.nonce();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pem-certificate-chain"),
    );
    let Some(pem) = state
        .orders
        .lock()
        .get(&id)
        .and_then(|order| order.certificate.clone())
    else {
        return (StatusCode::NOT_FOUND, headers).into_response();
    };
    (StatusCode::OK, headers, pem).into_response()
}

// ---------------------------------------------------------------------------------------
// DER: what a CSR holds, and the certificate issued for it
// ---------------------------------------------------------------------------------------

/// The tag, the content and what follows one DER TLV.
fn read_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first & 0x80 == 0 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        let (bytes, rest) = (rest.get(..count)?, rest.get(count..)?);
        let length = bytes
            .iter()
            .fold(0usize, |length, byte| (length << 8) | usize::from(*byte));
        (length, rest)
    };
    Some((tag, rest.get(..length)?, rest.get(length..)?))
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let length = content.len();
    if length < 0x80 {
        out.push(u8::try_from(length).unwrap_or(0));
    } else {
        let bytes: Vec<u8> = length
            .to_be_bytes()
            .into_iter()
            .skip_while(|byte| *byte == 0)
            .collect();
        out.push(0x80 | u8::try_from(bytes.len()).unwrap_or(0));
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

fn utc_time(at: DateTime<Utc>) -> Vec<u8> {
    let text = format!(
        "{:02}{:02}{:02}{:02}{:02}{:02}Z",
        at.year() % 100,
        at.month(),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    );
    tlv(0x17, text.as_bytes())
}

/// A PKCS#10 CSR's `SubjectPublicKeyInfo`, whole.
fn spki_of_csr(csr: &[u8]) -> Option<Vec<u8>> {
    let (0x30, request, _) = read_tlv(csr)? else {
        return None;
    };
    let (0x30, info, _) = read_tlv(request)? else {
        return None;
    };
    let (_, _, after_version) = read_tlv(info)?;
    let (_, _, after_subject) = read_tlv(after_version)?;
    let (0x30, spki, _) = read_tlv(after_subject)? else {
        return None;
    };
    Some(tlv(0x30, spki))
}

/// An X.509 v3 certificate for `domain` (its CN and its one DNS name) and the key `spki` holds,
/// valid from `not_before` to `not_after`, signed by a key made for it, as PEM.
fn issue(
    domain: &str,
    spki: &[u8],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
) -> Option<String> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).ok()?;
    let signer = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref()).ok()?;
    let mut serial = [0u8; 16];
    rng.fill(&mut serial).ok()?;
    serial[0] = (serial[0] & 0x7f).max(1);
    let ecdsa_with_sha256 =
        sequence(&[tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02])]);
    let name = |oid: &[u8], value: &str| {
        tlv(
            0x31,
            &sequence(&[tlv(0x06, oid), tlv(0x0c, value.as_bytes())]),
        )
    };
    let issuer = sequence(&[
        name(&[0x55, 0x04, 0x0a], "OneUptime Test CA"),
        name(&[0x55, 0x04, 0x03], "OneUptime Test CA R1"),
    ]);
    let subject = sequence(&[name(&[0x55, 0x04, 0x03], domain)]);
    let validity = sequence(&[utc_time(not_before), utc_time(not_after)]);
    let names = sequence(&[tlv(0x82, domain.as_bytes())]);
    let subject_alt_name = sequence(&[tlv(0x06, &[0x55, 0x1d, 0x11]), tlv(0x04, &names)]);
    let extensions = tlv(0xa3, &sequence(&[subject_alt_name]));
    let to_be_signed = sequence(&[
        tlv(0xa0, &tlv(0x02, &[0x02])),
        tlv(0x02, &serial),
        ecdsa_with_sha256.clone(),
        issuer,
        validity,
        subject,
        spki.to_vec(),
        extensions,
    ]);
    let signature = signer.sign(&rng, &to_be_signed).ok()?;
    let mut bit_string = vec![0x00];
    bit_string.extend_from_slice(signature.as_ref());
    let der = sequence(&[to_be_signed, ecdsa_with_sha256, tlv(0x03, &bit_string)]);
    Some(encode_pem("CERTIFICATE", &der))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acme_testing_helpers_handle_malformed_csr_and_unknown_jwk_kty() {
        assert!(thumbprint(&json!({"kty": "OKP"})).is_none());
        assert!(spki_of_csr(&[0x01, 0x00]).is_none());
        let bad_inner = tlv(0x30, &[0x01, 0x00]);
        assert!(spki_of_csr(&bad_inner).is_none());
        let bad_spki = tlv(
            0x30,
            &tlv(0x30, &[0x02, 0x01, 0x00, 0x30, 0x00, 0x04, 0x00]),
        );
        assert!(spki_of_csr(&bad_spki).is_none());
    }
}
