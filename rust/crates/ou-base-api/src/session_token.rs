//! A dashboard session's access token and an SSO sign-in, read exactly as Node reads them
//! (`Common/Server/Utils/JsonWebToken.ts` on `jsonwebtoken` 9), so that a person signed in on
//! the Node app stays signed in on the Rust one, and the other way round.
//!
//! The key is `TokenSigningKey.get()`: `ENCRYPTION_SECRET` as it is set, when it is one of
//! the operator's own, or the installation's key (`crate::signing_key`). A token verifies as
//! `jsonwebtoken`'s `verify` verifies one with a shared secret and no options:
//!
//! - three parts, each of the characters `jws` takes, the signature not empty;
//! - a header that is JSON (read as Latin-1, as `jws` reads it) naming `HS256`, `HS384` or
//!   `HS512`; with `"typ": "JWT"` the payload must be JSON too;
//! - the signature, the canonical base64url of the HMAC of the first two parts, compared as
//!   text in constant time;
//! - `nbf` and `exp`, when present, numbers: refused before `nbf` and from the second `exp`
//!   names on;
//! - claims that are a JSON object.
//!
//! Then the claims must be a token for the use asked (`JSONWebToken.isFor`), and their address
//! one `Email` takes, or the token is refused as one that does not verify.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::digest::KeyInit;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha2::{Sha256, Sha384, Sha512};
use subtle::ConstantTimeEq;

/// `JsonWebTokenPurpose.UserSession`.
pub const USER_SESSION_PURPOSE: &str = "user-session";
/// `JsonWebTokenPurpose.SsoSignIn`.
pub const SSO_SIGN_IN_PURPOSE: &str = "sso-sign-in";
/// `SsoProviderType`, every kind.
pub const SSO_PROVIDER_TYPES: [&str; 4] = ["ProjectSSO", "ProjectOIDC", "GlobalSSO", "GlobalOIDC"];
/// `EARLIER_RELEASE_ACCESS_TOKEN_LIFETIME_IN_SECONDS`: the most an access token signed before
/// tokens said what they are for may live and still be taken as a session.
const EARLIER_RELEASE_ACCESS_TOKEN_LIFETIME_IN_SECONDS: f64 = 15.0 * 60.0;
/// `Email`'s `MAX_EMAIL_ADDRESS_LENGTH`.
const MAX_EMAIL_ADDRESS_LENGTH: usize = 254;

/// Why a token was refused. Every refusal is answered alike; this is for the debug log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenRefusal {
    /// Not three parts of base64url, or a header or payload that is not JSON.
    Malformed,
    /// A header naming no HMAC algorithm `jsonwebtoken` takes with a shared secret.
    Algorithm,
    /// No signature, or not the key's.
    Signature,
    /// `nbf` or `exp` that is not a number.
    TimeClaim,
    /// Before its `nbf`.
    NotActive,
    /// At or past its `exp`.
    Expired,
    /// Claims that are not a JSON object.
    NotAnObject,
    /// A token signed for another use (`JSONWebToken.isFor`).
    ForAnotherUse,
    /// An address `Email` does not take.
    Email,
}

/// What a dashboard session's access token says (`JSONWebToken.decode` for
/// `JsonWebTokenPurpose.UserSession`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionToken {
    /// The person, as the token names them.
    pub user_id: String,
    /// Their address, as `Email` keeps it: trimmed and lower-cased.
    pub email: String,
    /// Whether they were a master admin when it was signed.
    pub is_master_admin: bool,
    /// A sign-in that was not SSO.
    pub is_global_login: bool,
    /// The `UserSession` it belongs to.
    pub session_id: String,
    /// When the session began (`signedInAt`), in ms.
    pub signed_in_at_ms: Option<f64>,
    /// When the session was last used (`lastActiveAt`), in ms.
    pub last_active_at_ms: Option<f64>,
    /// `exp`, in whole seconds.
    pub exp: Option<i64>,
}

/// What an SSO sign-in says (`JSONWebToken.decode` for `JsonWebTokenPurpose.SsoSignIn`).
#[derive(Debug, Clone, PartialEq)]
pub struct SsoSignIn {
    /// The person (`new ObjectID(userId)`: the text of the claim, or empty).
    pub user_id: String,
    /// The project it is for, when it names one.
    pub project_id: Option<String>,
    /// The provider that gave it, when it names one.
    pub sso_provider_id: Option<String>,
    /// The provider's kind (`SsoProviderType`), when it names one as text.
    pub sso_provider_type: Option<String>,
    /// When it was given (`iat`), in ms.
    pub issued_at_ms: Option<f64>,
    /// When it lapses (`exp`), in ms.
    pub expires_at_ms: Option<f64>,
}

/// A session token as Node signs one (`JSONWebToken.signUserLoginToken`, from
/// `CookieUtil.setUserCookie`): the fields it is signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTokenFields {
    /// User id.
    pub user_id: String,
    /// Address.
    pub email: String,
    /// Display name.
    pub name: String,
    /// Time zone, or `null`.
    pub timezone: Option<String>,
    /// Master admin when signed.
    pub is_master_admin: bool,
    /// A sign-in that was not SSO.
    pub is_global_login: bool,
    /// Session id.
    pub session_id: String,
    /// Session start, in ms.
    pub signed_in_at_ms: Option<i64>,
    /// Session last use, in ms.
    pub last_active_at_ms: Option<i64>,
}

/// Signs `fields` as Node signs a session's access token, claim for claim and in Node's order:
/// what `JSONWebToken.sign` writes (`projectId` empty, the `user-session` purpose), then the
/// `iat` and `exp` `jsonwebtoken` adds.
pub fn sign_session_token(
    key: &str,
    fields: &SessionTokenFields,
    now_secs: i64,
    expires_in_seconds: i64,
) -> String {
    let mut claims: Vec<(&str, Value)> = vec![
        ("userId", Value::from(fields.user_id.as_str())),
        ("email", Value::from(fields.email.as_str())),
        ("name", Value::from(fields.name.as_str())),
        (
            "timezone",
            fields.timezone.as_deref().map_or(Value::Null, Value::from),
        ),
        ("isMasterAdmin", Value::from(fields.is_master_admin)),
        ("isGlobalLogin", Value::from(fields.is_global_login)),
        ("sessionId", Value::from(fields.session_id.as_str())),
    ];
    if let Some(ms) = fields.signed_in_at_ms {
        claims.push(("signedInAt", Value::from(ms)));
    }
    if let Some(ms) = fields.last_active_at_ms {
        claims.push(("lastActiveAt", Value::from(ms)));
    }
    claims.push(("projectId", Value::from("")));
    claims.push(("purpose", Value::from(USER_SESSION_PURPOSE)));
    claims.push(("iat", Value::from(now_secs)));
    claims.push((
        "exp",
        Value::from(now_secs.saturating_add(expires_in_seconds)),
    ));
    sign_ordered(key, &claims)
}

/// Signs `claims`, in the order given, with HS256 and `jsonwebtoken`'s header.
pub fn sign_ordered(key: &str, claims: &[(&str, Value)]) -> String {
    let body: Vec<String> = claims
        .iter()
        .map(|(name, value)| format!("{}:{}", Value::from(*name), value))
        .collect();
    let payload = format!("{{{}}}", body.join(","));
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(payload.as_bytes());
    let signing_input = format!("{header}.{payload}");
    let signature = hmac_base64url("HS256", key, &signing_input).unwrap_or_default();
    format!("{signing_input}.{signature}")
}

/// The claims of `token` if it verifies with `key` at `now_ms`, as `jsonwebtoken`'s `verify`
/// answers (see the module).
pub fn verify_claims(
    token: &str,
    key: &str,
    now_ms: i64,
) -> Result<Map<String, Value>, TokenRefusal> {
    let parts: Vec<&str> = token.split('.').collect();
    let [header_part, payload_part, signature] = parts.as_slice() else {
        return Err(TokenRefusal::Malformed);
    };
    if header_part.is_empty()
        || payload_part.is_empty()
        || !parts.iter().all(|part| part.bytes().all(is_base64url_byte))
    {
        return Err(TokenRefusal::Malformed);
    }
    // The header as `jws` reads it: base64 to Latin-1 text, then JSON; one that is not, or is
    // `null`, `false`, `0` or `""`, is no token.
    let header_text: String = node_base64_decode(header_part)
        .into_iter()
        .map(char::from)
        .collect();
    let header: Value = serde_json::from_str(&header_text).map_err(|_| TokenRefusal::Malformed)?;
    if !js_truthy(&header) {
        return Err(TokenRefusal::Malformed);
    }
    let payload_text = String::from_utf8_lossy(&node_base64_decode(payload_part)).into_owned();
    let payload: Option<Value> = serde_json::from_str(&payload_text).ok();
    if payload.is_none() && header.get("typ") == Some(&Value::from("JWT")) {
        return Err(TokenRefusal::Malformed);
    }
    if signature.is_empty() {
        return Err(TokenRefusal::Signature);
    }
    let algorithm = header
        .get("alg")
        .and_then(Value::as_str)
        .ok_or(TokenRefusal::Algorithm)?;
    let expected = hmac_base64url(algorithm, key, &format!("{header_part}.{payload_part}"))
        .ok_or(TokenRefusal::Algorithm)?;
    if !bool::from(expected.as_bytes().ct_eq(signature.as_bytes())) {
        return Err(TokenRefusal::Signature);
    }
    let claims = match payload {
        Some(Value::Object(claims)) => claims,
        _ => return Err(TokenRefusal::NotAnObject),
    };
    let now_secs = now_ms.div_euclid(1000) as f64;
    if let Some(nbf) = claims.get("nbf") {
        if nbf.as_f64().ok_or(TokenRefusal::TimeClaim)? > now_secs {
            return Err(TokenRefusal::NotActive);
        }
    }
    if let Some(exp) = claims.get("exp") {
        if now_secs >= exp.as_f64().ok_or(TokenRefusal::TimeClaim)? {
            return Err(TokenRefusal::Expired);
        }
    }
    Ok(claims)
}

/// A dashboard session's access token (`JSONWebToken.decode(token, UserSession)`).
pub fn decode_session_token(
    token: &str,
    key: &str,
    now_ms: i64,
) -> Result<SessionToken, TokenRefusal> {
    let claims = verify_claims(token, key, now_ms)?;
    if !is_for_user_session(&claims) {
        return Err(TokenRefusal::ForAnotherUse);
    }
    let email = read_email(claims.get("email")).ok_or(TokenRefusal::Email)?;
    Ok(SessionToken {
        user_id: object_id_text(claims.get("userId")),
        email,
        is_master_admin: claims.get("isMasterAdmin").is_some_and(js_truthy),
        is_global_login: claims.get("isGlobalLogin").is_some_and(js_truthy),
        session_id: object_id_text(claims.get("sessionId")),
        signed_in_at_ms: read_ms_claim(claims.get("signedInAt")),
        last_active_at_ms: read_ms_claim(claims.get("lastActiveAt")),
        exp: claims
            .get("exp")
            .and_then(Value::as_f64)
            .map(|exp| exp.floor() as i64),
    })
}

/// An SSO sign-in (`JSONWebToken.decode(token, SsoSignIn)`).
pub fn decode_sso_sign_in(token: &str, key: &str, now_ms: i64) -> Result<SsoSignIn, TokenRefusal> {
    let claims = verify_claims(token, key, now_ms)?;
    if !is_for_sso_sign_in(&claims) {
        return Err(TokenRefusal::ForAnotherUse);
    }
    read_email(claims.get("email")).ok_or(TokenRefusal::Email)?;
    let truthy = |name: &str| claims.get(name).filter(|value| js_truthy(value));
    Ok(SsoSignIn {
        user_id: object_id_text(claims.get("userId")),
        project_id: truthy("projectId").map(|value| object_id_text(Some(value))),
        sso_provider_id: truthy("ssoProviderId").map(|value| object_id_text(Some(value))),
        // Kept as the claim gives it (`as SsoProviderType`): text as it is, a number or
        // `true` as JavaScript writes it.
        sso_provider_type: truthy("ssoProviderType").map(|kind| match kind {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        }),
        issued_at_ms: finite(claims.get("iat")).map(|iat| iat * 1000.0),
        expires_at_ms: finite(claims.get("exp")).map(|exp| exp * 1000.0),
    })
}

/// `JSONWebToken.isFor(claims, UserSession)`: a session names its user and its session, and
/// no status page or SSO provider; it says it is one, or is an access token an earlier release
/// signed (no purpose, and signed for fifteen minutes at most).
pub fn is_for_user_session(claims: &Map<String, Value>) -> bool {
    let truthy = |name: &str| claims.get(name).is_some_and(js_truthy);
    if truthy("statusPageId")
        || truthy("ssoProviderType")
        || truthy("ssoProviderId")
        || !claims.get("userId").is_some_and(is_id)
        || !claims.get("sessionId").is_some_and(is_id)
    {
        return false;
    }
    match claims.get("purpose") {
        Some(purpose) => purpose == USER_SESSION_PURPOSE,
        None => {
            let iat = finite(claims.get("iat"));
            let exp = finite(claims.get("exp"));
            matches!((iat, exp), (Some(iat), Some(exp))
                if exp - iat <= EARLIER_RELEASE_ACCESS_TOKEN_LIFETIME_IN_SECONDS)
        }
    }
}

/// `JSONWebToken.isFor(claims, SsoSignIn)`: an SSO sign-in says so, or is one an earlier
/// release gave (no purpose, a provider kind); never a status page's or a session's.
pub fn is_for_sso_sign_in(claims: &Map<String, Value>) -> bool {
    let truthy = |name: &str| claims.get(name).is_some_and(js_truthy);
    if truthy("statusPageId") || truthy("sessionId") {
        return false;
    }
    match claims.get("purpose") {
        Some(purpose) => purpose == SSO_SIGN_IN_PURPOSE,
        None => claims
            .get("ssoProviderType")
            .and_then(Value::as_str)
            .is_some_and(|kind| SSO_PROVIDER_TYPES.contains(&kind)),
    }
}

/// `new Email(value)`: the address trimmed and lower-cased, if it is one; `None` where the
/// constructor throws.
pub fn read_email(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?;
    let normalized = text.trim_matches(is_js_whitespace).to_lowercase();
    is_valid_email(&normalized).then_some(normalized)
}

/// `Email.isValid`: at most 254 characters, and one address as its `ONE_EMAIL_ADDRESS`
/// pattern reads one (case-insensitive): a dot-atom or quoted local part, then a host of two or
/// more labels or a bracketed literal.
pub fn is_valid_email(value: &str) -> bool {
    if value.is_empty() || value.encode_utf16().count() > MAX_EMAIL_ADDRESS_LENGTH {
        return false;
    }
    let bytes = value.as_bytes();
    let Some(local_end) = local_part_end(bytes) else {
        return false;
    };
    bytes.get(local_end) == Some(&b'@') && is_email_domain(&bytes[local_end + 1..])
}

/// Where the local part `address` opens with ends, if it opens with one.
fn local_part_end(address: &[u8]) -> Option<usize> {
    if address.first() == Some(&b'"') {
        let mut at = 1;
        loop {
            match *address.get(at)? {
                b'"' => return Some(at + 1),
                b'\\' => match *address.get(at + 1)? {
                    0x01..=0x09 | 0x0b | 0x0c | 0x0e..=0x7f => at += 2,
                    _ => return None,
                },
                0x01..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x21 | 0x23..=0x5b | 0x5d..=0x7f => {
                    at += 1;
                }
                _ => return None,
            }
        }
    }
    let atom_text = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(&b);
    let end = address
        .iter()
        .position(|&b| !atom_text(b) && b != b'.')
        .unwrap_or(address.len());
    address[..end]
        .split(|&b| b == b'.')
        .all(|atom| !atom.is_empty())
        .then_some(end)
}

/// A host of two or more labels (letters, digits and inner hyphens), or a literal of 1 to 64
/// letters, digits, `:`, `.`, `_` and `-` in brackets.
fn is_email_domain(domain: &[u8]) -> bool {
    if let Some(literal) = domain
        .strip_prefix(b"[")
        .and_then(|rest| rest.strip_suffix(b"]"))
    {
        return (1..=64).contains(&literal.len())
            && literal
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'_' | b'-'));
    }
    let labels: Vec<&[u8]> = domain.split(|&b| b == b'.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            label.first().is_some_and(u8::is_ascii_alphanumeric)
                && label.last().is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .iter()
                    .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The whitespace JavaScript's `trim` removes.
pub(crate) fn is_js_whitespace(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// `new ObjectID(value).toString()`: text as it is, an `ObjectID` as JSON gives its value,
/// anything else nothing.
pub fn object_id_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(object)) if object.get("_type") == Some(&Value::from("ObjectID")) => {
            match object.get("value").filter(|value| js_truthy(value)) {
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            }
        }
        _ => String::new(),
    }
}

/// `JSONWebToken.readMsClaim`: a finite number above zero.
fn read_ms_claim(value: Option<&Value>) -> Option<f64> {
    finite(value).filter(|ms| *ms > 0.0)
}

/// A claim that is a finite number.
fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// `ObjectID.isValidUUID` of a claim that is text.
pub fn is_id(value: &Value) -> bool {
    value.as_str().is_some_and(is_uuid_text)
}

/// `UUID_REGEX`: hyphenated hex, either case.
pub fn is_uuid_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// JavaScript's `Boolean(value)` of a JSON value.
pub fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// The characters `jws` takes in a token's parts.
fn is_base64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Node's `Buffer.from(text, "base64")` of base64url characters (all `text` holds, checked
/// before): whole groups give three
/// bytes, a last group of two or three characters one or two, a last lone character none, and
/// the bits left over are dropped.
fn node_base64_decode(text: &str) -> Vec<u8> {
    let sextets: Vec<u32> = text
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a') + 26,
            b'0'..=b'9' => u32::from(b - b'0') + 52,
            b'-' => 62,
            _ => 63,
        })
        .collect();
    let mut bytes = Vec::with_capacity(sextets.len() * 3 / 4);
    for group in sextets.chunks(4) {
        let mut bits: u32 = 0;
        for (at, sextet) in group.iter().enumerate() {
            bits |= sextet << (18 - 6 * at);
        }
        let [_, a, b, c] = bits.to_be_bytes();
        bytes.extend_from_slice(&[a, b, c][..group.len().saturating_sub(1)]);
    }
    bytes
}

/// The canonical base64url (no padding) of the HMAC `algorithm` names, of `input` under `key`
/// (as `createSecretKey(Buffer.from(key))` holds it); `None` for an algorithm `jsonwebtoken`
/// does not take with a shared secret.
fn hmac_base64url(algorithm: &str, key: &str, input: &str) -> Option<String> {
    let digest = match algorithm {
        "HS256" => mac::<Hmac<Sha256>>(key, input),
        "HS384" => mac::<Hmac<Sha384>>(key, input),
        "HS512" => mac::<Hmac<Sha512>>(key, input),
        _ => return None,
    };
    Some(URL_SAFE_NO_PAD.encode(digest))
}

/// The HMAC `M` of `input` under `key` (an HMAC takes a key of any length).
fn mac<M: Mac + KeyInit>(key: &str, input: &str) -> Vec<u8> {
    <M as Mac>::new_from_slice(key.as_bytes())
        .map(|mac| {
            mac.chain_update(input.as_bytes())
                .finalize()
                .into_bytes()
                .to_vec()
        })
        .unwrap_or_default()
}
