//! A request signed with one of its project's incoming request secrets
//! (`IncomingRequestSignature`, #8500), for a sender that cannot set a
//! header of its own and signs what it sends instead: GitHub's webhooks,
//! Slack's and Stripe's, and a sender of the project's own with
//! `X-OneUptime-Signature`.
//!
//! A signature is an HMAC-SHA256 of the body as it came, and of the time
//! for a scheme that has one, made with the secret. A signature is tried
//! with one secret after the other, as many as
//! [`HASHED_FOR_A_SIGNATURE`] allows, and every digest compared in constant
//! time. One with a time is checked only within
//! [`SIGNATURE_TOLERANCE_SECONDS`] of the clock, whichever header it comes
//! in, and only exact shapes are read: a header that is not one is no
//! signature.

use ou_config::js::trim as js_trim;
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
/// How many bytes are hashed to find the secret that made a signature. Each secret takes the whole
/// body, and a project may have any number of them: this does for ten with the largest body, and
/// for five hundred with one of 1 MB.
const HASHED_FOR_A_SIGNATURE: usize = 512 * 1024 * 1024;
/// What a secret takes beside the body.
const HASHED_BESIDE_THE_BODY: usize = 256;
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

impl PresentedSignature {
    /// How it was made, and when. GitHub signs the body alone: what its header brings is the
    /// signature of another scheme when the body begins with a time as that scheme signs it
    /// ([`signed_payload`]).
    fn made_as(&self, body: &[u8]) -> (SignatureScheme, Option<i64>) {
        let as_presented = (self.scheme, self.timestamp_seconds);
        if self.scheme != SignatureScheme::GitHub {
            return as_presented;
        }
        let (scheme, rest, end) = match body.strip_prefix(b"v0:") {
            Some(rest) => (SignatureScheme::Slack, rest, b':'),
            None => (SignatureScheme::OneUptime, body, b'.'),
        };
        // Ten digits, as every time from 2001 to 2286 has.
        let time = rest.split_at_checked(10);
        let time = time.filter(|(_, rest)| rest.first() == Some(&end));
        let seconds = time.and_then(|(time, _)| unix_seconds(std::str::from_utf8(time).ok()?));
        let seconds = seconds.filter(|seconds| *seconds >= 1_000_000_000);
        seconds.map_or(as_presented, |seconds| (scheme, Some(seconds)))
    }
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
    /// None of those made it that were tried, and the body is too large to try the rest.
    TooMuchToTry,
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
    /// Every signature a secret made, each once.
    pub matched_signatures: Vec<MatchedSignature>,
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

/// The lower-case hex HMAC-SHA256 of `payload` keyed by `key`.
fn hmac_sha256_hex(key: &str, payload: &[u8]) -> String {
    ou_crypto::hmac_sha256_hex(key.as_bytes(), payload)
}

/// How many bytes [`verify`] goes over at most.
pub fn bytes_to_verify(
    signatures: &[PresentedSignature],
    body: &[u8],
    secrets: &[SigningSecret],
) -> usize {
    let of_one = body.len().saturating_mul(secrets.len());
    of_one
        .min(HASHED_FOR_A_SIGNATURE)
        .saturating_mul(signatures.len())
}

/// Which of the secrets made one of the presented signatures (`verify`),
/// at `now_seconds`. Every signature is tried, whatever matched first, with
/// the secrets in their order, and every digest compared in constant time.
pub fn verify(
    signatures: &[PresentedSignature],
    body: &[u8],
    secrets: &[SigningSecret],
    now_seconds: i64,
) -> SignatureVerification {
    verify_within(
        HASHED_FOR_A_SIGNATURE,
        signatures,
        body,
        secrets,
        now_seconds,
    )
}

/// [`verify`], with at most `most_hashed` bytes hashed for each signature.
fn verify_within(
    most_hashed: usize,
    signatures: &[PresentedSignature],
    body: &[u8],
    secrets: &[SigningSecret],
    now_seconds: i64,
) -> SignatureVerification {
    let mut verification = SignatureVerification::default();
    let mut wrong_digests = Vec::new();
    let mut problem = signatures.first().map(|_| SignatureProblem::Expired);
    for signature in signatures {
        let (scheme, made_at) = signature.made_as(body);
        let has_timestamp = scheme.has_timestamp();
        let is_in_time =
            made_at.is_some_and(|t| (now_seconds - t).abs() <= SIGNATURE_TOLERANCE_SECONDS);
        if has_timestamp && !is_in_time {
            continue;
        }
        let payload = signed_payload(signature.scheme, signature.timestamp_seconds, body);
        let for_a_secret = payload.len() + HASHED_BESIDE_THE_BODY;
        let mut secrets = secrets.iter().filter(|secret| !secret.value.is_empty());
        let mut unknown: Vec<&String> = signature.digests.iter().collect();
        for secret in secrets.by_ref().take(most_hashed / for_a_secret) {
            if unknown.is_empty() {
                break;
            }
            let expected = hmac_sha256_hex(&secret.value, &payload);
            unknown.retain(|digest| {
                let is_made_with_it = ou_crypto::timing_safe_equal(digest, &expected);
                if is_made_with_it {
                    let secret_id = &mut verification.matched_secret_id;
                    secret_id.get_or_insert_with(|| secret.secret_id.clone());
                    verification.add(MatchedSignature {
                        scheme,
                        digest: digest.to_string(),
                        has_timestamp,
                    });
                }
                !is_made_with_it
            });
        }
        if secrets.next().is_some() && !unknown.is_empty() {
            problem = Some(SignatureProblem::TooMuchToTry);
            continue;
        }
        if problem == Some(SignatureProblem::Expired) {
            problem = Some(SignatureProblem::NoMatch);
        }
        wrong_digests.extend(unknown.into_iter().cloned());
    }
    if verification.matched_secret_id.is_none() {
        verification.problem = problem;
        verification.wrong_digests = wrong_digests;
    }
    verification
}

impl SignatureVerification {
    /// Adds one that a secret made, unless the request has it in another header as well.
    fn add(&mut self, signature: MatchedSignature) {
        let key = seen_key(&signature);
        if self
            .matched_signatures
            .iter()
            .all(|known| seen_key(known) != key)
        {
            self.matched_signatures.push(signature);
        }
    }
}

/// A signature as a sender makes it (`sign`); `timestamp_seconds` is
/// needed for every scheme but GitHub's.
#[cfg(any(test, feature = "testkit"))]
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
/// (`rememberAccepted`): a hash of it, never the request. Stripe signs as
/// OneUptime does, so a signature is one and the same in the header of either.
pub fn seen_key(signature: &MatchedSignature) -> String {
    let scheme = match signature.scheme {
        SignatureScheme::Stripe => SignatureScheme::OneUptime,
        scheme => scheme,
    };
    let seen = format!("{}:{}", scheme.as_str(), signature.digest.to_lowercase());
    format!(
        "{SEEN_NAMESPACE}-{}",
        ou_crypto::sha256_hex(seen.as_bytes())
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_750_000_000;

    fn in_githubs_header(digest: String) -> [PresentedSignature; 1] {
        [PresentedSignature {
            scheme: SignatureScheme::GitHub,
            timestamp_seconds: None,
            digests: vec![digest],
        }]
    }

    #[test]
    fn a_body_that_begins_with_a_time_as_another_scheme_signs_it_is_held_to_it() {
        let [signature] = in_githubs_header(String::new());
        let made_as = |body: &str| signature.made_as(body.as_bytes());
        for (body, scheme) in [
            ("1750000000.{}", SignatureScheme::OneUptime),
            ("1750000000.", SignatureScheme::OneUptime),
            ("v0:1750000000:{}", SignatureScheme::Slack),
        ] {
            assert_eq!(made_as(body), (scheme, Some(NOW)), "{body:?}");
        }
        for body in [
            "",
            "{}",
            "v0:",
            "v0:{}",
            "1750000000",
            "1750000000:{}",
            "v0:1750000000.{}",
            "v1:1750000000:{}",
            "175000000.0",
            "17500000000.0",
            "0000000001.0",
            "175000000\u{e9}.0",
            " 1750000000.0",
        ] {
            assert_eq!(made_as(body), (SignatureScheme::GitHub, None), "{body:?}");
        }
    }

    #[test]
    fn a_body_is_tried_with_as_many_secrets_as_its_length_allows() {
        let secrets: Vec<SigningSecret> = (0..6)
            .map(|number| SigningSecret {
                secret_id: number.to_string(),
                value: format!("secret-{number}"),
            })
            .collect();
        let body = [b'x'; 1_000 - HASHED_BESIDE_THE_BODY];
        let tried = |thousands: usize, made_with: &str| {
            let signatures = in_githubs_header(hmac_sha256_hex(made_with, &body));
            let found = verify_within(thousands * 1_000, &signatures, &body, &secrets, NOW);
            let wrong = found.wrong_digests.len();
            (found.matched_secret_id, found.problem, wrong)
        };
        assert_eq!(tried(3, "secret-2"), (Some("2".to_string()), None, 0));
        // It may be one of those that were not tried: nobody is told that it is wrong.
        let not_tried = (None, Some(SignatureProblem::TooMuchToTry), 0);
        assert_eq!(tried(2, "secret-2"), not_tried);
        assert_eq!(tried(5, "secret-9"), not_tried);
        let wrong = (None, Some(SignatureProblem::NoMatch), 1);
        assert_eq!(tried(6, "secret-9"), wrong);
    }
}
