//! The answer a custom domain's readiness check looks for (Node's
//! `CustomDomainServerReadiness` and its two `StatusPageAPI` routes).
//!
//! Before a custom domain is offered a certificate, the check sends a proof
//! through the domain to `/status-page-api/custom-domain-readiness/{proof}`
//! and reads the answer: a request that reached OneUptime is answered with
//! its own proof and what it arrived with, one a proxy in front answered
//! itself is not. A proof is `{nonce}.{signature}`: 32 lowercase hex digits,
//! the first 12 the milliseconds it was made at, and the hex HMAC-SHA256 of
//! `custom-domain-readiness:{nonce}` under a key derived from the
//! installation's token signing key (`TokenSigningKey.deriveKey`), so a
//! proof made by any server of the installation, Node's or this one, is
//! checked by every other.

use crate::request_transport::{request_hostname_of, request_is_secure};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ou_wire::ExceptionCode;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use subtle::ConstantTimeEq;

/// The label the proofs' key is derived under (`PROOF_KEY_LABEL`).
pub const PROOF_KEY_LABEL: &str = "custom-domain-readiness-proof";

/// How long a proof may be sent with a body after it is made
/// (`PROOF_FRESH_FOR_IN_MS`): a check runs for seconds, not hours.
pub const PROOF_FRESH_FOR_MS: i64 = 15 * 60 * 1000;

/// How far ahead of this server's clock a proof may say it was made: the
/// clocks of an installation's servers drift apart a little.
const PROOF_CLOCK_SKEW_MS: i64 = 60 * 1000;

/// The hex digits of a nonce that say when it was made (`NONCE_TIME_LENGTH`).
const NONCE_TIME_LENGTH: usize = 12;

/// The hex digits of a nonce.
const NONCE_LENGTH: usize = 32;

/// The longest proof looked at.
const MAX_PROOF_LENGTH: usize = 200;

/// The most of a `Via` header an answer repeats.
const MAX_VIA_LENGTH: usize = 200;

/// What the check's body may be (`LARGE_REQUEST_BODY_BYTES`): what OneUptime
/// takes in one request.
pub const LARGE_REQUEST_BODY_BYTES: usize = 50 * 1024 * 1024;

/// The proxy headers an answer says the request arrived with
/// (`ADDRESS_CHECK_PROXY_HEADERS`).
pub const ADDRESS_CHECK_PROXY_HEADERS: [&str; 13] = [
    "cf-ray",
    "cf-connecting-ip",
    "x-amzn-trace-id",
    "x-cloud-trace-context",
    "via",
    "x-forwarded-server",
    "x-forwarded-port",
    "x-forwarded-host",
    "x-scheme",
    "x-forwarded-scheme",
    "x-original-forwarded-for",
    "x-envoy-external-address",
    "x-envoy-expected-rq-timeout-ms",
];

const INVALID_PROOF: &str = "Invalid proof.";

const TOO_LARGE: &str = "What was sent is larger than the 50 MB OneUptime takes in one request.";

/// SHA-256's block, the length an HMAC key is padded to.
const SHA256_BLOCK_LENGTH: usize = 64;

/// The hex signature of `nonce` (`CustomDomainServerReadiness.sign`):
/// HMAC-SHA256 (RFC 2104) under the proofs' derived key, which is shorter
/// than a block and so is padded, not hashed.
fn sign(token_signing_key: &str, nonce: &str) -> String {
    let key = ou_crypto::derive_purpose_key(token_signing_key, PROOF_KEY_LABEL);
    let mut inner_pad = [0x36u8; SHA256_BLOCK_LENGTH];
    let mut outer_pad = [0x5cu8; SHA256_BLOCK_LENGTH];
    for (i, byte) in key.iter().enumerate() {
        inner_pad[i] ^= byte;
        outer_pad[i] ^= byte;
    }
    let inner = Sha256::new()
        .chain_update(inner_pad)
        .chain_update(format!("custom-domain-readiness:{nonce}"))
        .finalize();
    let outer = Sha256::new()
        .chain_update(outer_pad)
        .chain_update(inner)
        .finalize();
    hex::encode(outer)
}

/// A new proof, made at `now` (`createProof`).
pub fn create_proof(token_signing_key: &str, now: DateTime<Utc>) -> String {
    let made_at = format!("{:012x}", now.timestamp_millis().max(0));
    let made_at = &made_at[made_at.len() - NONCE_TIME_LENGTH..];
    let mut random = [0u8; (NONCE_LENGTH - NONCE_TIME_LENGTH) / 2];
    rand::rngs::OsRng.fill_bytes(&mut random);
    let nonce = format!("{made_at}{}", hex::encode(random));
    let signature = sign(token_signing_key, &nonce);
    format!("{nonce}.{signature}")
}

/// Whether `proof` was made by this installation (`isValidProof`): a nonce
/// of 32 lowercase hex digits and its signature, compared in constant time.
pub fn is_valid_proof(token_signing_key: &str, proof: &str) -> bool {
    if proof.is_empty() || proof.encode_utf16().count() > MAX_PROOF_LENGTH {
        return false;
    }
    let mut parts = proof.split('.');
    let (Some(nonce), Some(given), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let is_nonce = nonce.len() == NONCE_LENGTH
        && nonce
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !is_nonce {
        return false;
    }
    let expected = sign(token_signing_key, nonce);
    expected.len() == given.len() && bool::from(expected.as_bytes().ct_eq(given.as_bytes()))
}

/// Whether `proof` is valid and was made in the last fifteen minutes, by a
/// clock at most a minute ahead of this one (`isFreshProof`).
pub fn is_fresh_proof(token_signing_key: &str, proof: &str, now: DateTime<Utc>) -> bool {
    if !is_valid_proof(token_signing_key, proof) {
        return false;
    }
    // A valid proof's nonce starts with 12 hex digits: they always read.
    let made_at = i64::from_str_radix(&proof[..NONCE_TIME_LENGTH], 16).unwrap_or_default();
    let at = now.timestamp_millis();
    made_at <= at + PROOF_CLOCK_SKEW_MS && at - made_at <= PROOF_FRESH_FOR_MS
}

/// A header's lines as Node reads them: each byte a character (latin1), and
/// lines given more than once joined with `, `.
fn joined_header(headers: &HeaderMap, name: &str) -> Option<String> {
    let lines: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|value| value.as_bytes().iter().map(|b| char::from(*b)).collect())
        .collect();
    (!lines.is_empty()).then(|| lines.join(", "))
}

/// What a request with a valid proof is answered with (`answerTo`): the
/// proof, and the host, transport and proxies it arrived with.
pub fn answer_to(proof: &str, headers: &HeaderMap, trusted_proxy_hops: usize) -> Value {
    let forwarded_for = joined_header(headers, "x-forwarded-for").map_or(0, |value| {
        value
            .split(',')
            .filter(|entry| !entry.trim().is_empty())
            .count()
    });
    let proxy_headers: Vec<&str> = ADDRESS_CHECK_PROXY_HEADERS
        .iter()
        .copied()
        .filter(|name| headers.contains_key(*name))
        .collect();
    let via = joined_header(headers, "via")
        .map(|via| via.chars().take(MAX_VIA_LENGTH).collect::<String>());
    json!({
        "proof": proof,
        "request": {
            "host": request_hostname_of(headers),
            "isHttps": request_is_secure(headers, trusted_proxy_hops),
            "forwardedFor": forwarded_for,
            "proxyHeaders": proxy_headers,
            "via": via,
        },
    })
}

/// `body` as JSON, with Node's `Response.setNoCacheHeaders`.
pub(crate) fn no_cache_json(body: Value) -> Response {
    let mut response = Json(body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    response
}

/// A refusal after which the connection is closed, so the rest of a body
/// nobody reads is not waited for (`stopReadingRequestBody`).
fn refused_closing(error: PlatformError) -> Response {
    let mut response = error.into_response();
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// `GET /status-page/custom-domain-readiness/{proof}`: a valid proof is
/// answered with what its request arrived with.
pub async fn readiness_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(proof): Path<String>,
) -> Response {
    if !is_valid_proof(&state.config.token_signing_key, &proof) {
        return PlatformError::BadData(INVALID_PROOF.to_string()).into_response();
    }
    no_cache_json(answer_to(
        &proof,
        &headers,
        state.config.client_ip.trusted_proxy_hops,
    ))
}

/// `POST /status-page/custom-domain-readiness/{proof}`: with a fresh proof,
/// counts what was sent, up to the 50 MB OneUptime takes, and says how much
/// arrived - what a proxy in front lets through.
pub async fn readiness_post(
    State(state): State<Arc<PlatformDomainState>>,
    Path(proof): Path<String>,
    body: Body,
) -> Response {
    if !is_fresh_proof(&state.config.token_signing_key, &proof, state.config.now()) {
        return refused_closing(PlatformError::BadData(INVALID_PROOF.to_string()));
    }
    let mut body = body;
    let mut received: usize = 0;
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            return refused_closing(too_large());
        };
        // Trailers carry no body bytes.
        received += frame.data_ref().map_or(0, |data| data.len());
        if received > LARGE_REQUEST_BODY_BYTES {
            return refused_closing(too_large());
        }
    }
    no_cache_json(json!({ "proof": proof, "received": received }))
}

fn too_large() -> PlatformError {
    PlatformError::Refused {
        code: ExceptionCode::PayloadTooLargeException,
        message: TOO_LARGE.to_string(),
    }
}
