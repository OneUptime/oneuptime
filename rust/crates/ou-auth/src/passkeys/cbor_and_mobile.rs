//! COSE public key parsing, DER/CBOR decoders, and Mobile Passkey PKCE S256 hand-off.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CborItem {
    Int(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborItem>),
    Map(Vec<(CborItem, CborItem)>),
}

/// How deep a CBOR item may nest. A COSE key is a map of numbers and byte
/// strings; an attestation object a map holding a statement map holding a
/// list of certificates. Anything deeper is no WebAuthn item, and is refused
/// rather than followed down: a request could otherwise nest a map in a map
/// until the decoder ran out of stack.
const MAX_CBOR_DEPTH: usize = 8;

/// The most entries one CBOR map or list may hold.
const MAX_CBOR_ENTRIES: usize = 64;

/// Parses a CBOR-encoded COSE public key (ES256, RS256, or Ed25519).
pub fn parse_cose_public_key(bytes: &[u8]) -> Result<CosePublicKey, AuthError> {
    let mut pos = 0;
    let item = decode_cbor(bytes, &mut pos)?;
    let CborItem::Map(entries) = item else {
        return Err(AuthError::BadData(
            "COSE public key must be a CBOR map.".to_string(),
        ));
    };

    let get_int = |label: i64| -> Option<i64> {
        entries.iter().find_map(|(k, v)| match (k, v) {
            (CborItem::Int(kl), CborItem::Int(val)) if *kl == label => Some(*val),
            _ => None,
        })
    };
    let get_bytes = |label: i64| -> Option<&[u8]> {
        entries.iter().find_map(|(k, v)| match (k, v) {
            (CborItem::Int(kl), CborItem::Bytes(b)) if *kl == label => Some(b.as_slice()),
            _ => None,
        })
    };

    let kty = get_int(1).ok_or_else(|| AuthError::BadData("COSE key missing kty.".to_string()))?;
    let alg = get_int(3).ok_or_else(|| AuthError::BadData("COSE key missing alg.".to_string()))?;

    match (kty, alg) {
        // EC2 + ES256 (P-256)
        (2, -7) => {
            if get_int(-1) != Some(1) {
                return Err(AuthError::BadData(
                    "Unsupported EC curve in COSE key (expected P-256).".to_string(),
                ));
            }
            let x = get_bytes(-2)
                .ok_or_else(|| AuthError::BadData("COSE EC2 key missing x.".to_string()))?;
            let y = get_bytes(-3)
                .ok_or_else(|| AuthError::BadData("COSE EC2 key missing y.".to_string()))?;
            if x.len() != 32 || y.len() != 32 {
                return Err(AuthError::BadData(
                    "Invalid P-256 coordinate length in COSE key.".to_string(),
                ));
            }
            let mut pt = Vec::with_capacity(65);
            pt.push(0x04);
            pt.extend_from_slice(x);
            pt.extend_from_slice(y);
            Ok(CosePublicKey::Es256 {
                uncompressed_point: pt,
            })
        }
        // RSA + RS256
        (3, -257) => {
            let n = get_bytes(-1)
                .ok_or_else(|| AuthError::BadData("COSE RSA key missing n.".to_string()))?;
            let e = get_bytes(-2)
                .ok_or_else(|| AuthError::BadData("COSE RSA key missing e.".to_string()))?;
            Ok(CosePublicKey::Rs256 {
                pkcs1_der: encode_rsa_pkcs1_public_key_der(n, e),
            })
        }
        // OKP + EdDSA (Ed25519)
        (1, -8) => {
            if get_int(-1) != Some(6) {
                return Err(AuthError::BadData(
                    "Unsupported OKP curve in COSE key (expected Ed25519).".to_string(),
                ));
            }
            let x = get_bytes(-2)
                .ok_or_else(|| AuthError::BadData("COSE OKP key missing x.".to_string()))?;
            if x.len() != 32 {
                return Err(AuthError::BadData(
                    "Invalid Ed25519 key length in COSE key.".to_string(),
                ));
            }
            Ok(CosePublicKey::Ed25519 {
                public_key: x.to_vec(),
            })
        }
        _ => Err(AuthError::BadData(format!(
            "Unsupported COSE key type/algorithm (kty={kty}, alg={alg})."
        ))),
    }
}

/// Encodes raw RSA modulus `n` and exponent `e` (big-endian unsigned bytes) into DER `RSAPublicKey`.
pub fn encode_rsa_pkcs1_public_key_der(n: &[u8], e: &[u8]) -> Vec<u8> {
    let n_tlv = der_integer(n);
    let e_tlv = der_integer(e);
    let mut seq_body = Vec::with_capacity(n_tlv.len() + e_tlv.len());
    seq_body.extend_from_slice(&n_tlv);
    seq_body.extend_from_slice(&e_tlv);
    der_sequence(&seq_body)
}

pub(super) fn der_integer(unsigned_be: &[u8]) -> Vec<u8> {
    let stripped = unsigned_be
        .iter()
        .position(|&b| b != 0)
        .map(|i| &unsigned_be[i..])
        .unwrap_or(&[0u8]);
    let needs_pad = (stripped[0] & 0x80) != 0;
    let content_len = stripped.len() + usize::from(needs_pad);
    let mut out = Vec::with_capacity(2 + content_len);
    out.push(0x02);
    push_der_len(&mut out, content_len);
    if needs_pad {
        out.push(0x00);
    }
    out.extend_from_slice(stripped);
    out
}

pub(super) fn der_sequence(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.push(0x30);
    push_der_len(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

pub(super) fn push_der_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
}

pub(super) fn decode_cbor(bytes: &[u8], pos: &mut usize) -> Result<CborItem, AuthError> {
    decode_cbor_at(bytes, pos, 0)
}

/// [`decode_cbor`] of an item `depth` items down.
fn decode_cbor_at(bytes: &[u8], pos: &mut usize, depth: usize) -> Result<CborItem, AuthError> {
    if depth > MAX_CBOR_DEPTH {
        return Err(AuthError::BadData("CBOR nests too deeply.".to_string()));
    }
    if *pos >= bytes.len() {
        return Err(AuthError::BadData("Unexpected EOF in CBOR.".to_string()));
    }
    let initial = bytes[*pos];
    *pos += 1;
    let major = initial >> 5;
    let ai = initial & 0x1f;
    let arg = decode_cbor_uint(bytes, pos, ai)?;
    // A length past what usize holds is past what any input holds.
    let len = usize::try_from(arg).unwrap_or(usize::MAX);

    match major {
        // A four-byte argument always fits an i64.
        0 => Ok(CborItem::Int(i64::from(arg))),
        1 => Ok(CborItem::Int(-1 - i64::from(arg))),
        2 => Ok(CborItem::Bytes(take_cbor_bytes(bytes, pos, len)?)),
        3 => String::from_utf8(take_cbor_bytes(bytes, pos, len)?)
            .map(CborItem::Text)
            .map_err(|_| AuthError::BadData("CBOR text is not UTF-8.".to_string())),
        4 => {
            let count = cbor_entry_count(len)?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(decode_cbor_at(bytes, pos, depth + 1)?);
            }
            Ok(CborItem::Array(items))
        }
        5 => {
            let count = cbor_entry_count(len)?;
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let k = decode_cbor_at(bytes, pos, depth + 1)?;
                let v = decode_cbor_at(bytes, pos, depth + 1)?;
                entries.push((k, v));
            }
            Ok(CborItem::Map(entries))
        }
        _ => Err(AuthError::BadData(format!(
            "Unsupported CBOR major type {major}."
        ))),
    }
}

/// The `len` bytes at `pos`, when the input holds that many.
fn take_cbor_bytes(bytes: &[u8], pos: &mut usize, len: usize) -> Result<Vec<u8>, AuthError> {
    if bytes.len().saturating_sub(*pos) < len {
        return Err(AuthError::BadData(
            "Truncated CBOR byte string.".to_string(),
        ));
    }
    let slice = bytes[*pos..*pos + len].to_vec();
    *pos += len;
    Ok(slice)
}

/// A map's or a list's `count` of entries, when it is no more than
/// [`MAX_CBOR_ENTRIES`].
fn cbor_entry_count(count: usize) -> Result<usize, AuthError> {
    if count > MAX_CBOR_ENTRIES {
        return Err(AuthError::BadData(
            "CBOR map or list is too large.".to_string(),
        ));
    }
    Ok(count)
}

/// A CBOR argument: at most four bytes wide, as WebAuthn's COSE keys and
/// attestation objects need (an eight-byte one is refused).
fn decode_cbor_uint(bytes: &[u8], pos: &mut usize, ai: u8) -> Result<u32, AuthError> {
    match ai {
        0..=23 => Ok(u32::from(ai)),
        24 => {
            if bytes.len().saturating_sub(*pos) < 1 {
                return Err(AuthError::BadData("Truncated CBOR uint8.".to_string()));
            }
            let v = u32::from(bytes[*pos]);
            *pos += 1;
            Ok(v)
        }
        25 => {
            if bytes.len().saturating_sub(*pos) < 2 {
                return Err(AuthError::BadData("Truncated CBOR uint16.".to_string()));
            }
            let v = u32::from(u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]]));
            *pos += 2;
            Ok(v)
        }
        26 => {
            if bytes.len().saturating_sub(*pos) < 4 {
                return Err(AuthError::BadData("Truncated CBOR uint32.".to_string()));
            }
            let v = u32::from_be_bytes([
                bytes[*pos],
                bytes[*pos + 1],
                bytes[*pos + 2],
                bytes[*pos + 3],
            ]);
            *pos += 4;
            Ok(v)
        }
        _ => Err(AuthError::BadData(format!(
            "Unsupported CBOR additional info {ai}."
        ))),
    }
}

// ============================================================================
// 4. Mobile Passkey PKCE S256 Hand-Off (`MobilePasskeyLoginService`)
// ============================================================================

/// Incoming mobile passkey PKCE start parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePasskeyRequest {
    /// 43-char base64url SHA-256 PKCE code challenge.
    pub code_challenge: String,
    /// Must be `"S256"`.
    pub code_challenge_method: String,
    /// 43..=128-char RFC 7636 state string.
    pub state: String,
}

/// Validated mobile passkey context bound to this HTTPS server's origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePasskeyContext {
    /// 43-char base64url S256 challenge.
    pub code_challenge: String,
    /// `"S256"`.
    pub code_challenge_method: String,
    /// App state string.
    pub state: String,
    /// HTTPS server origin.
    pub server_origin: String,
}

/// Request body for `POST /mobile-passkey-exchange`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePasskeyExchangeRequest {
    /// 43-char base64url one-time authorization code.
    pub code: String,
    /// 43..=128-char PKCE code verifier.
    pub code_verifier: String,
    /// Original app state string.
    pub state: String,
}

/// The one-time code and the PKCE code verifier are credentials: neither is printed.
impl std::fmt::Debug for MobilePasskeyExchangeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobilePasskeyExchangeRequest")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Validates a 43-char base64url random/S256 token (32 bytes encoded without padding).
pub fn is_valid_b64url_32(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validates an RFC 7636 PKCE verifier / state value (`[A-Za-z0-9._~-]{43,128}`).
pub fn is_valid_pkce_value(value: &str) -> bool {
    (43..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
}

/// A passkey set up from the mobile app (Node's `MobilePasskeyEnrolmentService`): its options wait
/// for the page in the phone's browser under a random id, which is all the app is answered.
#[derive(Debug, Clone, Copy)]
pub struct MobilePasskeyEnrolment;

impl MobilePasskeyEnrolment {
    /// Keeps `options` as long as their challenge lives. The id is 43 characters of base64url: the
    /// app and the page take no other.
    pub async fn store_options(
        store: &dyn ChallengeStore,
        options: &Value,
    ) -> Result<String, AuthError> {
        let hand_off_id = generate_webauthn_challenge();
        let is_kept = store
            .set_nx(
                &challenge_keys::mobile_passkey_enrolment(&hand_off_id),
                json!({ "options": options }).to_string(),
                WEBAUTHN_CHALLENGE_TTL,
            )
            .await?;
        if is_kept {
            Ok(hand_off_id)
        } else {
            Err(Self::expired())
        }
    }

    /// The options kept under this id, which can be read once.
    pub async fn take_options(
        store: &dyn ChallengeStore,
        hand_off_id: &str,
    ) -> Result<Value, AuthError> {
        if !is_valid_b64url_32(hand_off_id) {
            return Err(Self::expired());
        }
        let key = challenge_keys::mobile_passkey_enrolment(hand_off_id);
        let kept = store.take(&key).await?.ok_or_else(Self::expired)?;
        let mut kept: Value = serde_json::from_str(&kept).map_err(|_| Self::expired())?;
        kept.get_mut("options")
            .map(Value::take)
            .filter(Value::is_object)
            .ok_or_else(Self::expired)
    }

    fn expired() -> AuthError {
        AuthError::BadData(MOBILE_PASSKEY_ENROLMENT_EXPIRED_MESSAGE.to_string())
    }
}

/// Mobile Passkey PKCE `S256` flow (`mobile-passkey-challenge-*` 300s -> `mobile-passkey-code-*` 120s).
#[derive(Debug, Clone, Copy)]
pub struct MobilePasskeyLogin;

impl MobilePasskeyLogin {
    /// Validates a mobile passkey PKCE request and binds it to the HTTPS server origin.
    pub fn validate_request(
        req: &MobilePasskeyRequest,
        rp: &RelyingPartyConfig,
    ) -> Result<MobilePasskeyContext, AuthError> {
        if rp.protocol != HttpProtocol::Https {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        if !is_valid_b64url_32(&req.code_challenge)
            || req.code_challenge_method != "S256"
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        Ok(MobilePasskeyContext {
            code_challenge: req.code_challenge.clone(),
            code_challenge_method: "S256".to_string(),
            state: req.state.clone(),
            server_origin: rp.origin.clone(),
        })
    }

    /// Stores the mobile challenge context for 300s under `mobile-passkey-challenge-<s256(id)>`.
    pub async fn store_challenge_context(
        store: &dyn ChallengeStore,
        challenge_id: &str,
        context: &MobilePasskeyContext,
    ) -> Result<(), AuthError> {
        let key = challenge_keys::mobile_passkey_challenge(challenge_id);
        // A struct of strings always serializes.
        let serialized = serde_json::to_string(context).unwrap_or_default();
        let ok = store
            .set_nx(&key, serialized, MOBILE_PASSKEY_CHALLENGE_TTL)
            .await?;
        if !ok {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        Ok(())
    }

    /// Atomically consumes and validates the stored mobile challenge context.
    pub async fn consume_challenge_context(
        store: &dyn ChallengeStore,
        challenge_id: &str,
        rp: &RelyingPartyConfig,
    ) -> Result<Option<MobilePasskeyContext>, AuthError> {
        let key = challenge_keys::mobile_passkey_challenge(challenge_id);
        let Some(raw) = store.take(&key).await? else {
            return Ok(None);
        };
        let stored: MobilePasskeyContext = serde_json::from_str(&raw)
            .map_err(|_| AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()))?;
        let validated = Self::validate_request(
            &MobilePasskeyRequest {
                code_challenge: stored.code_challenge.clone(),
                code_challenge_method: stored.code_challenge_method.clone(),
                state: stored.state.clone(),
            },
            rp,
        )?;
        if stored.server_origin != validated.server_origin {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        Ok(Some(validated))
    }

    /// Creates a 120s one-time authorization code (`mobile-passkey-code-<s256(code)>`) for the
    /// account `user_id`, which signed in with the passkey kept as `passkey_id`, and
    /// returns the fixed deep link `oneuptime://passkey?code=...&state=...&serverOrigin=...`.
    pub async fn create_authorization_code(
        store: &dyn ChallengeStore,
        (user_id, passkey_id): (&str, &str),
        context: &MobilePasskeyContext,
        rp: &RelyingPartyConfig,
    ) -> Result<(String, String), AuthError> {
        if rp.protocol != HttpProtocol::Https || context.server_origin != rp.origin {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        let code = generate_webauthn_challenge();
        let key = challenge_keys::mobile_passkey_code(&code);
        let stored = json!({
            "codeChallenge": context.code_challenge,
            "codeChallengeMethod": "S256",
            "state": context.state,
            "serverOrigin": context.server_origin,
            "userId": user_id,
            "passkeyId": passkey_id,
        });
        let ok = store
            .set_nx(&key, stored.to_string(), MOBILE_PASSKEY_CODE_TTL)
            .await?;
        if !ok {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("code", &code)
            .append_pair("state", &context.state)
            .append_pair("serverOrigin", &context.server_origin)
            .finish();
        let callback = format!("{MOBILE_PASSKEY_CALLBACK_URL}?{query}");
        Ok((code, callback))
    }

    /// Exchanges the one-time authorization code with PKCE `codeVerifier` and `state` for the
    /// account and the passkey it was made for, which the account may have lost since.
    /// A wrong verifier leaves the code intact for the legitimate mobile app.
    pub async fn exchange_authorization_code(
        store: &dyn ChallengeStore,
        req: &MobilePasskeyExchangeRequest,
        rp: &RelyingPartyConfig,
    ) -> Result<(String, String), AuthError> {
        if rp.protocol != HttpProtocol::Https
            || !is_valid_b64url_32(&req.code)
            || !is_valid_pkce_value(&req.code_verifier)
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        let key = challenge_keys::mobile_passkey_code(&req.code);
        let challenge = challenge_keys::sha256_b64url(&req.code_verifier);
        let raw = store
            .take_if_json_matches(
                &key,
                &[
                    ("codeChallenge", &challenge),
                    ("codeChallengeMethod", "S256"),
                    ("state", &req.state),
                    ("serverOrigin", &rp.origin),
                ],
            )
            .await?
            .ok_or_else(|| AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()))?;
        // Taken only as JSON whose fields matched.
        let parsed: Value = serde_json::from_str(&raw).unwrap_or_default();
        let id = |kept: &str| parsed[kept].as_str().map(str::to_string);
        id("userId")
            .filter(|user_id| Uuid::parse_str(user_id).is_ok())
            .zip(id("passkeyId"))
            .ok_or_else(|| AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()))
    }
}
