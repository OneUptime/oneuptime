//! A request signed with one of its project's incoming request secrets
//! (`IncomingRequestSignature`, #8500), for a sender that cannot set a
//! header of its own and signs what it sends instead: GitHub's webhooks,
//! Slack's and Stripe's, and a sender of the project's own with
//! `X-OneUptime-Signature`.
//!
//! A signature is an HMAC-SHA256 of the body as it came, and of the time
//! for a scheme that has one, made with the secret. Every signature is
//! tried with every secret and every digest compared in constant time. A
//! signature with a time is checked only within
//! [`SIGNATURE_TOLERANCE_SECONDS`] of the clock, and only exact shapes are
//! read: a header that is not one is no signature.

use hmac::{Hmac, Mac};
use ou_config::js::trim as js_trim;
use sha2::{Digest, Sha256};
use std::fmt;
use std::time::Duration;

/// How far from the clock a signature's time may be
/// (`INCOMING_REQUEST_SIGNATURE_TOLERANCE_SECONDS`).
pub const SIGNATURE_TOLERANCE_SECONDS: i64 = 5 * 60;
/// For how long a signature without a time is remembered once accepted
/// (`INCOMING_REQUEST_UNTIMED_SIGNATURE_MEMORY_SECONDS`).
pub const UNTIMED_SIGNATURE_MEMORY: Duration = Duration::from_secs(24 * 60 * 60);
/// At most this many signatures are read from one header
/// (`MAX_DIGESTS_PER_SIGNATURE`).
pub const MAX_DIGESTS_PER_SIGNATURE: usize = 5;
/// Where an accepted signature is remembered (`SEEN_NAMESPACE`).
pub const SEEN_NAMESPACE: &str = "incoming-request-signature-seen";

/// Who signs a request, and so how (`IncomingRequestSignatureScheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureScheme {
    OneUptime,
    GitHub,
    Slack,
    Stripe,
}

impl SignatureScheme {
    /// The scheme as Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OneUptime => "OneUptime",
            Self::GitHub => "GitHub",
            Self::Slack => "Slack",
            Self::Stripe => "Stripe",
        }
    }

    /// Whether its signatures carry the time they were made at.
    pub fn has_timestamp(self) -> bool {
        !matches!(self, Self::GitHub)
    }
}

/// A scheme's header, and the header of its time when that comes apart
/// (`INCOMING_REQUEST_SIGNATURE_FORMATS`), in the order they are read.
const SIGNATURE_FORMATS: [(SignatureScheme, &str, Option<&str>); 4] = [
    (SignatureScheme::OneUptime, "x-oneuptime-signature", None),
    (SignatureScheme::GitHub, "x-hub-signature-256", None),
    (
        SignatureScheme::Slack,
        "x-slack-signature",
        Some("x-slack-request-timestamp"),
    ),
    (SignatureScheme::Stripe, "stripe-signature", None),
];

/// A signature a request presents (`PresentedSignature`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedSignature {
    pub scheme: SignatureScheme,
    /// Its time, in seconds since 1970, for a scheme that has one.
    pub timestamp_seconds: Option<i64>,
    /// The signatures presented, in lower-case hex: one for each secret
    /// signed with.
    pub digests: Vec<String>,
}

/// One of the project's secrets, to check signatures with (`SigningSecret`).
#[derive(Clone, PartialEq, Eq)]
pub struct SigningSecret {
    pub secret_id: String,
    pub value: String,
}

/// The value is a secret: never printed.
impl fmt::Debug for SigningSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningSecret")
            .field("secret_id", &self.secret_id)
            .finish_non_exhaustive()
    }
}

/// Why no signature was accepted (`SignatureProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureProblem {
    /// Its time is too far from the clock: nothing was checked.
    Expired,
    /// No secret of the project made it.
    NoMatch,
}

/// The signature a secret made: what is remembered of it once accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedSignature {
    pub scheme: SignatureScheme,
    pub digest: String,
    pub has_timestamp: bool,
}

/// Which secret made one of a request's signatures (`SignatureVerification`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignatureVerification {
    pub matched_secret_id: Option<String>,
    pub matched_signature: Option<MatchedSignature>,
    /// Why none was accepted, when none was.
    pub problem: Option<SignatureProblem>,
    /// Every presented signature no secret made: the wrong guesses.
    pub wrong_digests: Vec<String>,
}

/// `^\d{1,12}$`: whole seconds since 1970.
fn unix_seconds(value: &str) -> Option<i64> {
    let is_seconds = (1..=12).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit());
    is_seconds.then(|| value.bytes().fold(0, |n, b| n * 10 + i64::from(b - b'0')))
}

/// `^[0-9a-f]{64}$`, in any case.
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The digest of `<prefix><hex>`, the prefix in any case, in lower case.
fn digest_after(value: &str, prefix: &str) -> Option<String> {
    let head = value.get(..prefix.len())?;
    let digest = value.get(prefix.len()..)?;
    (head.eq_ignore_ascii_case(prefix) && is_sha256_hex(digest))
        .then(|| digest.to_ascii_lowercase())
}

/// `t=<seconds>,v1=<hex>[,v1=<hex>]` (`parseTimedList`): one time and a
/// signature for each secret signed with; other keys are left alone.
fn parse_timed_list(scheme: SignatureScheme, value: &str) -> Option<PresentedSignature> {
    let mut timestamp_seconds = None;
    let mut digests: Vec<String> = Vec::new();
    for part in value.split(',') {
        let separator = part.find('=').filter(|at| *at >= 1)?;
        let key = js_trim(&part[..separator]);
        let part_value = js_trim(&part[separator + 1..]);
        match key {
            "t" if timestamp_seconds.is_none() => {
                timestamp_seconds = Some(unix_seconds(part_value)?)
            }
            "t" => return None,
            "v1" if is_sha256_hex(part_value) => {
                let digest = part_value.to_ascii_lowercase();
                if digests.len() < MAX_DIGESTS_PER_SIGNATURE && !digests.contains(&digest) {
                    digests.push(digest);
                }
            }
            "v1" => return None,
            _ => {}
        }
    }
    let timestamp_seconds = timestamp_seconds.filter(|_| !digests.is_empty())?;
    Some(PresentedSignature {
        scheme,
        timestamp_seconds: Some(timestamp_seconds),
        digests,
    })
}

fn parse(
    scheme: SignatureScheme,
    value: &str,
    timestamp: Option<&str>,
) -> Option<PresentedSignature> {
    let value = js_trim(value);
    match scheme {
        SignatureScheme::GitHub => Some(PresentedSignature {
            scheme,
            timestamp_seconds: None,
            digests: vec![digest_after(value, "sha256=")?],
        }),
        SignatureScheme::Slack => {
            let digest = digest_after(value, "v0=")?;
            let timestamp = unix_seconds(js_trim(timestamp.unwrap_or("")))?;
            Some(PresentedSignature {
                scheme,
                timestamp_seconds: Some(timestamp),
                digests: vec![digest],
            })
        }
        SignatureScheme::OneUptime | SignatureScheme::Stripe => parse_timed_list(scheme, value),
    }
}

/// The signatures a request presents, in the shapes OneUptime checks
/// (`readPresentedSignatures`); `header` answers a header's value by its
/// lower-case name.
pub fn read_presented_signatures(
    header: impl Fn(&str) -> Option<String>,
) -> Vec<PresentedSignature> {
    SIGNATURE_FORMATS
        .iter()
        .filter_map(|(scheme, name, timestamp_name)| {
            let value = header(name)?;
            let timestamp = timestamp_name.and_then(&header);
            parse(*scheme, &value, timestamp.as_deref())
        })
        .collect()
}

/// What a signature of this scheme is made over (`getSignedPayload`).
pub fn signed_payload(
    scheme: SignatureScheme,
    timestamp_seconds: Option<i64>,
    body: &[u8],
) -> Vec<u8> {
    let timestamp = timestamp_seconds.map(|t| t.to_string()).unwrap_or_default();
    let prefix = match scheme {
        SignatureScheme::GitHub => String::new(),
        SignatureScheme::Slack => format!("v0:{timestamp}:"),
        SignatureScheme::OneUptime | SignatureScheme::Stripe => format!("{timestamp}."),
    };
    [prefix.as_bytes(), body].concat()
}

/// The lower-case hex HMAC-SHA256 of `payload` keyed by `key`. An HMAC
/// takes a key of any length, so there is no path for one it refuses.
fn hmac_sha256_hex(key: &str, payload: &[u8]) -> String {
    Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .map(|mac| {
            mac.chain_update(payload)
                .finalize()
                .into_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        })
        .unwrap_or_default()
}

/// Which of the secrets made one of the presented signatures (`verify`),
/// at `now_seconds`. Every signature is tried with every secret, and every
/// digest compared in constant time, whatever matched first.
pub fn verify(
    signatures: &[PresentedSignature],
    body: &[u8],
    secrets: &[SigningSecret],
    now_seconds: i64,
) -> SignatureVerification {
    let mut matched: Option<SignatureVerification> = None;
    let mut is_any_checked = false;
    let mut wrong_digests = Vec::new();
    for signature in signatures {
        let has_timestamp = signature.scheme.has_timestamp();
        let is_in_time = signature
            .timestamp_seconds
            .is_some_and(|t| (now_seconds - t).abs() <= SIGNATURE_TOLERANCE_SECONDS);
        if has_timestamp && !is_in_time {
            continue;
        }
        is_any_checked = true;
        let payload = signed_payload(signature.scheme, signature.timestamp_seconds, body);
        let mut digest_matched = vec![false; signature.digests.len()];
        for secret in secrets.iter().filter(|secret| !secret.value.is_empty()) {
            let expected = hmac_sha256_hex(&secret.value, &payload);
            for (index, digest) in signature.digests.iter().enumerate() {
                if !ou_crypto::timing_safe_equal(digest, &expected) {
                    continue;
                }
                digest_matched[index] = true;
                matched.get_or_insert_with(|| SignatureVerification {
                    matched_secret_id: Some(secret.secret_id.clone()),
                    matched_signature: Some(MatchedSignature {
                        scheme: signature.scheme,
                        digest: digest.clone(),
                        has_timestamp,
                    }),
                    problem: None,
                    wrong_digests: Vec::new(),
                });
            }
        }
        for (digest, was_matched) in signature.digests.iter().zip(digest_matched) {
            if !was_matched {
                wrong_digests.push(digest.clone());
            }
        }
    }
    if let Some(matched) = matched {
        return matched;
    }
    if signatures.is_empty() {
        return SignatureVerification::default();
    }
    SignatureVerification {
        problem: Some(if is_any_checked {
            SignatureProblem::NoMatch
        } else {
            SignatureProblem::Expired
        }),
        wrong_digests,
        ..SignatureVerification::default()
    }
}

/// A signature as a sender makes it (`sign`); `timestamp_seconds` is
/// needed for every scheme but GitHub's.
pub fn sign(
    scheme: SignatureScheme,
    secret: &str,
    body: &[u8],
    timestamp_seconds: Option<i64>,
) -> String {
    let digest = hmac_sha256_hex(secret, &signed_payload(scheme, timestamp_seconds, body));
    match scheme {
        SignatureScheme::GitHub => format!("sha256={digest}"),
        SignatureScheme::Slack => format!("v0={digest}"),
        SignatureScheme::OneUptime | SignatureScheme::Stripe => {
            let timestamp = timestamp_seconds.map(|t| t.to_string()).unwrap_or_default();
            format!("t={timestamp},v1={digest}")
        }
    }
}

/// The Valkey key an accepted signature is remembered under
/// (`rememberAccepted`): a hash of it, never the request.
pub fn seen_key(signature: &MatchedSignature) -> String {
    let seen = format!(
        "{}:{}",
        signature.scheme.as_str(),
        signature.digest.to_lowercase()
    );
    format!("{SEEN_NAMESPACE}-{:x}", Sha256::digest(seen.as_bytes()))
}

/// For how long an accepted signature is remembered: while it could be
/// accepted again, twice the tolerance for one with a time.
pub fn seen_for(signature: &MatchedSignature) -> Duration {
    if signature.has_timestamp {
        Duration::from_secs(2 * SIGNATURE_TOLERANCE_SECONDS.unsigned_abs())
    } else {
        UNTIMED_SIGNATURE_MEMORY
    }
}
