//! WebAuthn registration, attestation, assertion, and COSE signature verification.

use super::*;

// ============================================================================
// 3. WebAuthn Policies, AuthenticatorData, COSE Keys & Assertion Verification
// ============================================================================

/// WebAuthn `userVerification` policy matching `UserWebAuthnService.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserVerificationPolicy {
    /// Required (discoverable passwordless passkeys: UV flag MUST be set).
    Required,
    /// Preferred (2FA security keys: UV flag optional so Touch ID in clamshell / plain USB keys work).
    Preferred,
}

impl UserVerificationPolicy {
    /// Returns `true` iff the authenticator's UV flag (0x04) must be set.
    pub const fn requires_uv(self) -> bool {
        matches!(self, Self::Required)
    }

    /// Exact WebAuthn string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Preferred => "preferred",
        }
    }
}

/// Stored WebAuthn credential (security key or discoverable passkey).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredWebAuthnCredential {
    /// Database row ID.
    pub id: String,
    /// Owning user UUID.
    pub user_id: String,
    /// Base64url-encoded credential ID.
    pub credential_id: String,
    /// Raw COSE public key bytes (base64url encoded for serialization).
    pub public_key_cose_b64: String,
    /// Last verified signature counter.
    pub counter: u32,
    /// What it was registered as: a passkey, which signs in on its own (`true`), or a security
    /// key, a second step only (`false`). `None` for one from before OneUptime recorded it.
    pub is_passkey: Option<bool>,
    /// Human-readable label.
    pub name: String,
    /// Optional authenticator transports (`usb`, `nfc`, `ble`, `internal`, `hybrid`, etc.).
    pub transports: Vec<String>,
}

impl StoredWebAuthnCredential {
    /// Whether it counts as a passkey where one is asked for: also when nobody recorded what it
    /// was registered as.
    pub fn may_be_passkey(&self) -> bool {
        self.is_passkey != Some(false)
    }
}

/// Decoded WebAuthn `clientDataJSON`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientDataJson {
    /// Ceremony type: `"webauthn.create"` or `"webauthn.get"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Base64url-encoded challenge.
    pub challenge: String,
    /// Origin reported by the browser.
    pub origin: String,
    /// Whether the prompt ran in a frame of another site (not judged).
    #[serde(default)]
    pub cross_origin: Option<bool>,
}

/// Parsed WebAuthn authenticator data flags and attested credential data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAuthenticatorData {
    /// SHA-256 of RP ID (32 bytes).
    pub rp_id_hash: [u8; 32],
    /// Raw flags byte.
    pub flags: u8,
    /// User Present (bit 0).
    pub user_present: bool,
    /// User Verified (bit 2).
    pub user_verified: bool,
    /// Attested Credential Data included (bit 6).
    pub has_attested_credential_data: bool,
    /// Signature counter (big-endian u32).
    pub sign_count: u32,
    /// Attested credential ID (when `AT` bit is set).
    pub credential_id: Option<Vec<u8>>,
    /// Raw COSE public key bytes (when `AT` bit is set).
    pub credential_public_key_cose: Option<Vec<u8>>,
}

/// Decoded COSE public key supported by OneUptime WebAuthn verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CosePublicKey {
    /// ES256 (ECDSA P-256 + SHA-256), uncompressed SEC1 point (`0x04 || x || y`).
    Es256 { uncompressed_point: Vec<u8> },
    /// RS256 (RSASSA-PKCS1-v1_5 + SHA-256), DER-encoded PKCS#1 `RSAPublicKey`.
    Rs256 { pkcs1_der: Vec<u8> },
    /// EdDSA (Ed25519), 32-byte public key.
    Ed25519 { public_key: Vec<u8> },
}

/// WebAuthn registration response payload from the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationResponsePayload {
    /// Base64url-encoded credential ID.
    pub id: String,
    /// Base64url-encoded `clientDataJSON`.
    pub client_data_json_b64: String,
    /// Base64url-encoded `authenticatorData`: the `authData` of the browser's `attestationObject`.
    pub authenticator_data_b64: String,
    /// Optional base64url-encoded CBOR `attestationObject` for attestation
    /// statement verification (`none`, `packed`, `fido-u2f`, #13891).
    pub attestation_object_b64: Option<String>,
    /// Optional transports reported by the authenticator.
    pub transports: Vec<String>,
}

/// WebAuthn authentication assertion payload from the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticationAssertionPayload {
    /// Base64url-encoded credential ID.
    pub id: String,
    /// Base64url-encoded `clientDataJSON`.
    pub client_data_json_b64: String,
    /// Base64url-encoded `authenticatorData`.
    pub authenticator_data_b64: String,
    /// Base64url-encoded assertion signature.
    pub signature_b64: String,
    /// Optional base64url-encoded `userHandle` (required for discoverable passkeys).
    pub user_handle_b64: Option<String>,
}

/// Backup eligible (`authenticatorData` flags, bit 3).
const FLAG_BACKUP_ELIGIBLE: u8 = 0x08;
/// Backed up (bit 4).
const FLAG_BACKED_UP: u8 = 0x10;

impl RegistrationResponsePayload {
    /// The browser's `RegistrationResponseJSON`, as `WebAuthn.register`
    /// posts it, held to what `verifyRegistrationResponse` asks of it before
    /// it verifies anything: an `id` that is its own `rawId`, `type`
    /// `public-key`, the response's `clientDataJSON` as base64url text, a
    /// `tokenBinding` with a known status when there is one, an
    /// `attestationObject` whose `authData` is a byte string
    /// (`decodeAttestationObject`), and no claim to be backed up by a key
    /// that cannot be (`parseBackupFlags`). `None` for anything else.
    pub fn from_browser_json(credential: &Value) -> Option<Self> {
        let id = browser_credential_id(credential)?;
        let response = &credential["response"];
        let client_data_json_b64 = base64url_text(&response["clientDataJSON"])?;
        let attestation_object_b64 = base64url_text(&response["attestationObject"])?;
        let attestation_object = URL_SAFE_NO_PAD.decode(&attestation_object_b64).ok()?;
        let auth_data = attested_authenticator_data(&attestation_object)?;
        let well_formed = token_binding_is_known(&client_data_json_b64, "not-supported")
            && backup_flags_are_possible(&auth_data);
        let transports = response["transports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        well_formed.then(|| Self {
            id,
            client_data_json_b64,
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(auth_data),
            attestation_object_b64: Some(attestation_object_b64),
            transports,
        })
    }
}

impl AuthenticationAssertionPayload {
    /// The browser's `AuthenticationResponseJSON`, as `WebAuthn.authenticate`
    /// posts it, held to what `verifyAuthenticationResponse` insists on
    /// before it verifies anything: an `id` that is its own `rawId`, `type`
    /// `public-key`, the response's `clientDataJSON`, `authenticatorData`
    /// and `signature` as base64url text, a `userHandle` that is text when
    /// there is one, a `tokenBinding` with a known status when there is one,
    /// and no claim to be backed up by a key that cannot be. `None` for
    /// anything else.
    pub fn from_browser_json(credential: &Value) -> Option<Self> {
        let id = browser_credential_id(credential)?;
        let response = &credential["response"];
        let client_data_json_b64 = base64url_text(&response["clientDataJSON"])?;
        let authenticator_data_b64 = base64url_text(&response["authenticatorData"])?;
        let signature_b64 = base64url_text(&response["signature"])?;
        let user_handle = &response["userHandle"];
        // Data that is not base64url is left for the verification to refuse.
        let auth_data = URL_SAFE_NO_PAD
            .decode(&authenticator_data_b64)
            .unwrap_or_default();
        let well_formed = (is_falsy(user_handle) || user_handle.is_string())
            && token_binding_is_known(&client_data_json_b64, "notSupported")
            && backup_flags_are_possible(&auth_data);
        well_formed.then(|| Self {
            id,
            client_data_json_b64,
            authenticator_data_b64,
            signature_b64,
            user_handle_b64: base64url_text(user_handle).filter(|handle| !handle.is_empty()),
        })
    }
}

/// A browser credential's `id`, when it is there and is its own `rawId`
/// (what base64url-encoded means to simplewebauthn), and its `type` is
/// `public-key`.
pub(super) fn browser_credential_id(credential: &Value) -> Option<String> {
    let id = credential["id"].as_str().filter(|id| !id.is_empty())?;
    let is_key = credential["rawId"].as_str() == Some(id)
        && credential["type"].as_str() == Some("public-key");
    is_key.then(|| id.to_string())
}

/// `value` as base64url text without padding, when it is text.
pub(super) fn base64url_text(value: &Value) -> Option<String> {
    value.as_str().map(|text| text.replace('=', ""))
}

/// JavaScript's falsiness, for the values a JSON body holds.
pub(super) fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Bool(true) | Value::Array(_) | Value::Object(_) => false,
    }
}

/// Whether the client data's `tokenBinding`, when it has one, is an object
/// whose status is `present`, `supported` or `not_supported` (simplewebauthn
/// spells that one `not-supported` for a registration, `notSupported` for an
/// assertion). Client data that cannot be read is left for the verification
/// to refuse.
pub(super) fn token_binding_is_known(client_data_json_b64: &str, not_supported: &str) -> bool {
    let client_data: Value = URL_SAFE_NO_PAD
        .decode(client_data_json_b64)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let binding = &client_data["tokenBinding"];
    is_falsy(binding)
        || binding["status"]
            .as_str()
            .is_some_and(|status| ["present", "supported", not_supported].contains(&status))
}

/// `parseBackupFlags`: a key that cannot be backed up (`BE` clear) never
/// says it was (`BS`). Authenticator data too short to hold flags is left
/// for the verification to refuse.
pub(super) fn backup_flags_are_possible(auth_data: &[u8]) -> bool {
    let flags = auth_data.get(32).copied().unwrap_or_default();
    flags & FLAG_BACKED_UP == 0 || flags & FLAG_BACKUP_ELIGIBLE != 0
}

/// The authenticator data a browser's `attestationObject` carries
/// (`decodeAttestationObject`): the byte string under `authData` in the CBOR
/// map it is.
pub(super) fn attested_authenticator_data(attestation_object: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0;
    let CborItem::Map(entries) = decode_cbor(attestation_object, &mut pos).ok()? else {
        return None;
    };
    entries.into_iter().find_map(|entry| match entry {
        (CborItem::Text(key), CborItem::Bytes(auth_data)) if key == "authData" => Some(auth_data),
        _ => None,
    })
}

/// Generates a random 32-byte base64url WebAuthn challenge.
pub fn generate_webauthn_challenge() -> String {
    let mut buf = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Generates WebAuthn registration options JSON and stores the challenge for 5 minutes.
pub async fn generate_registration_options(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    user_id: &str,
    user_email: &str,
    user_name: &str,
    is_passkey: bool,
    existing_credentials: &[StoredWebAuthnCredential],
) -> Result<(Value, String), AuthError> {
    let challenge = generate_webauthn_challenge();
    let policy = if is_passkey {
        UserVerificationPolicy::Required
    } else {
        UserVerificationPolicy::Preferred
    };
    let stored = json!({
        "challenge": challenge,
        "requireUserVerification": policy.requires_uv(),
        "isPasskey": is_passkey,
    });
    store
        .set(
            &challenge_keys::registration(user_id),
            stored.to_string(),
            WEBAUTHN_CHALLENGE_TTL,
        )
        .await?;

    let exclude_credentials: Vec<Value> = existing_credentials
        .iter()
        .map(|c| {
            let mut obj = json!({
                "id": c.credential_id,
                "type": "public-key",
            });
            if !c.transports.is_empty() {
                obj["transports"] = json!(c.transports);
            }
            obj
        })
        .collect();

    let options = json!({
        "challenge": challenge,
        "rp": { "name": rp.rp_name, "id": rp.rp_id },
        "user": {
            "id": URL_SAFE_NO_PAD.encode(user_id.as_bytes()),
            "name": user_email,
            "displayName": if user_name.is_empty() { user_email } else { user_name },
        },
        "pubKeyCredParams": [
            { "type": "public-key", "alg": -7 },
            { "type": "public-key", "alg": -257 },
            { "type": "public-key", "alg": -8 }
        ],
        "timeout": 300_000,
        "excludeCredentials": exclude_credentials,
        "authenticatorSelection": {
            "residentKey": if is_passkey { "required" } else { "discouraged" },
            "requireResidentKey": is_passkey,
            "userVerification": policy.as_str(),
        },
        "attestation": "none",
        "extensions": { "credProps": true },
    });

    Ok((options, challenge))
}

/// Verifies a WebAuthn registration response against the stored single-use challenge.
pub async fn verify_registration_response(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    user_id: &str,
    payload: &RegistrationResponsePayload,
) -> Result<(Vec<u8>, Vec<u8>, u32, bool), AuthError> {
    let raw_challenge = store
        .take(&challenge_keys::registration(user_id))
        .await?
        .ok_or_else(|| {
            AuthError::BadData(
                "Registration challenge has expired or was not found. Please try again."
                    .to_string(),
            )
        })?;
    let challenge_obj: Value = serde_json::from_str(&raw_challenge)
        .map_err(|_| AuthError::BadData("Invalid stored registration challenge.".to_string()))?;
    let expected_challenge = challenge_obj["challenge"]
        .as_str()
        .ok_or_else(|| AuthError::BadData("Missing challenge value.".to_string()))?;
    let require_uv = challenge_obj["requireUserVerification"]
        .as_bool()
        .unwrap_or(false);
    let is_passkey = challenge_obj["isPasskey"].as_bool().unwrap_or(false);

    let client_data_bytes = URL_SAFE_NO_PAD
        .decode(&payload.client_data_json_b64)
        .map_err(|_| AuthError::BadData("Invalid clientDataJSON encoding.".to_string()))?;
    verify_client_data_json(
        &client_data_bytes,
        "webauthn.create",
        expected_challenge,
        &rp.origin,
    )?;

    let auth_data_bytes = URL_SAFE_NO_PAD
        .decode(&payload.authenticator_data_b64)
        .map_err(|_| AuthError::BadData("Invalid authenticatorData encoding.".to_string()))?;
    let auth_data = parse_authenticator_data(&auth_data_bytes)?;
    verify_auth_data_flags(&auth_data, &rp.rp_id, require_uv)?;

    // The parser sets both from the attested credential data, or neither.
    let (cred_id, cose_bytes) = auth_data
        .credential_id
        .zip(auth_data.credential_public_key_cose)
        .ok_or_else(|| AuthError::BadData("Missing attested credential ID.".to_string()))?;
    // Validate COSE key parses cleanly right at registration time.
    let cose_key = parse_cose_public_key(&cose_bytes)?;

    let expected_id_b64 = URL_SAFE_NO_PAD.encode(&cred_id);
    if expected_id_b64 != payload.id {
        return Err(AuthError::BadData(
            "Credential ID does not match attested credential data.".to_string(),
        ));
    }

    // Verify attestation statement (`none`, `packed` self/x5c, `fido-u2f`) when
    // an `attestationObject` was supplied (#13891).
    if let Some(att_b64) = payload.attestation_object_b64.as_deref() {
        let att_bytes = URL_SAFE_NO_PAD
            .decode(att_b64)
            .map_err(|_| AuthError::BadData("Invalid attestationObject encoding.".to_string()))?;
        verify_attestation_object(
            &att_bytes,
            &auth_data_bytes,
            &client_data_bytes,
            &auth_data.rp_id_hash,
            &cred_id,
            &cose_key,
        )?;
    }

    Ok((cred_id, cose_bytes, auth_data.sign_count, is_passkey))
}

/// Verifies a CBOR WebAuthn `attestationObject` (`fmt`, `authData`, `attStmt`)
/// for `"none"`, `"packed"` (self-attestation & `x5c` full attestation), and
/// `"fido-u2f"` (W3C WebAuthn Level 2 §8, #13891).
pub(super) fn verify_attestation_object(
    att_obj_bytes: &[u8],
    expected_auth_data: &[u8],
    client_data_bytes: &[u8],
    rp_id_hash: &[u8; 32],
    cred_id: &[u8],
    cose_key: &CosePublicKey,
) -> Result<(), AuthError> {
    let mut pos = 0;
    let CborItem::Map(entries) = decode_cbor(att_obj_bytes, &mut pos)? else {
        return Err(AuthError::BadData(
            "Invalid attestationObject: expected CBOR map.".to_string(),
        ));
    };
    if pos != att_obj_bytes.len() {
        return Err(AuthError::BadData(
            "Invalid attestationObject: trailing bytes after CBOR map.".to_string(),
        ));
    }

    let mut fmt: Option<&str> = None;
    let mut att_stmt: Option<&[(CborItem, CborItem)]> = None;
    let mut auth_data: Option<&[u8]> = None;

    for (k, v) in &entries {
        if let CborItem::Text(key) = k {
            match key.as_str() {
                "fmt" => {
                    if let CborItem::Text(s) = v {
                        fmt = Some(s.as_str());
                    }
                }
                "attStmt" => {
                    if let CborItem::Map(m) = v {
                        att_stmt = Some(m.as_slice());
                    }
                }
                "authData" => {
                    if let CborItem::Bytes(b) = v {
                        auth_data = Some(b.as_slice());
                    }
                }
                _ => {}
            }
        }
    }

    let fmt = fmt.ok_or_else(|| {
        AuthError::BadData("Invalid attestationObject: missing 'fmt'.".to_string())
    })?;
    let att_stmt = att_stmt.ok_or_else(|| {
        AuthError::BadData("Invalid attestationObject: missing 'attStmt'.".to_string())
    })?;
    let obj_auth_data = auth_data.ok_or_else(|| {
        AuthError::BadData("Invalid attestationObject: missing 'authData'.".to_string())
    })?;
    if obj_auth_data != expected_auth_data {
        return Err(AuthError::BadData(
            "attestationObject authData does not match authenticatorData.".to_string(),
        ));
    }

    let client_data_hash = Sha256::digest(client_data_bytes);

    match fmt {
        "none" => {
            if !att_stmt.is_empty() {
                return Err(AuthError::BadData(
                    "Invalid 'none' attestation statement: expected empty map.".to_string(),
                ));
            }
            Ok(())
        }
        "packed" => {
            verify_packed_attestation(att_stmt, expected_auth_data, &client_data_hash, cose_key)
        }
        "fido-u2f" => {
            verify_fido_u2f_attestation(att_stmt, rp_id_hash, &client_data_hash, cred_id, cose_key)
        }
        other => Err(AuthError::BadData(format!(
            "Unsupported WebAuthn attestation format: '{other}'."
        ))),
    }
}

fn cbor_map_get<'a>(entries: &'a [(CborItem, CborItem)], name: &str) -> Option<&'a CborItem> {
    entries.iter().find_map(|(k, v)| match k {
        CborItem::Text(key) if key == name => Some(v),
        _ => None,
    })
}

pub(super) fn verify_packed_attestation(
    att_stmt: &[(CborItem, CborItem)],
    auth_data_bytes: &[u8],
    client_data_hash: &[u8],
    cose_key: &CosePublicKey,
) -> Result<(), AuthError> {
    if cbor_map_get(att_stmt, "ecdaaKeyId").is_some() {
        return Err(AuthError::BadData(
            "ECDAA packed attestation is not supported.".to_string(),
        ));
    }
    let alg = match cbor_map_get(att_stmt, "alg") {
        Some(CborItem::Int(v)) => *v,
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'packed' attestation: missing integer 'alg'.".to_string(),
            ));
        }
    };
    let sig = match cbor_map_get(att_stmt, "sig") {
        Some(CborItem::Bytes(b)) if !b.is_empty() => b.as_slice(),
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'packed' attestation: missing 'sig' bytes.".to_string(),
            ));
        }
    };

    let mut signed_data = Vec::with_capacity(auth_data_bytes.len() + client_data_hash.len());
    signed_data.extend_from_slice(auth_data_bytes);
    signed_data.extend_from_slice(client_data_hash);

    if let Some(x5c_item) = cbor_map_get(att_stmt, "x5c") {
        let CborItem::Array(certs) = x5c_item else {
            return Err(AuthError::BadData(
                "Invalid 'packed' attestation: 'x5c' must be an array.".to_string(),
            ));
        };
        let leaf_der = match certs.first() {
            Some(CborItem::Bytes(der)) if !der.is_empty() => der.as_slice(),
            _ => {
                return Err(AuthError::BadData(
                    "Invalid 'packed' attestation: 'x5c' must contain a leaf certificate."
                        .to_string(),
                ));
            }
        };
        for cert in certs {
            if !matches!(cert, CborItem::Bytes(b) if !b.is_empty()) {
                return Err(AuthError::BadData(
                    "Invalid 'packed' attestation: malformed certificate in 'x5c'.".to_string(),
                ));
            }
        }
        let cert_key = extract_public_key_from_der_cert(leaf_der)?;
        let verified = match (alg, &cert_key) {
            (-7, CertPublicKey::EcdsaP256 { point }) => {
                UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            (-35, CertPublicKey::EcdsaP384 { point }) => {
                UnparsedPublicKey::new(&ECDSA_P384_SHA384_ASN1, point)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            (-257, CertPublicKey::Rsa { pkcs1_der }) => {
                UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pkcs1_der)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            (-8, CertPublicKey::Ed25519 { public_key }) => {
                UnparsedPublicKey::new(&ED25519, public_key)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            _ => false,
        };
        if !verified {
            return Err(AuthError::BadData(
                "WebAuthn 'packed' x5c attestation signature verification failed.".to_string(),
            ));
        }
        return Ok(());
    }

    // Self-attestation: `alg` must match the credential public key's COSE algorithm.
    let expected_alg = match cose_key {
        CosePublicKey::Es256 { .. } => -7,
        CosePublicKey::Rs256 { .. } => -257,
        CosePublicKey::Ed25519 { .. } => -8,
    };
    if alg != expected_alg {
        return Err(AuthError::BadData(
            "WebAuthn 'packed' self-attestation algorithm does not match credential key."
                .to_string(),
        ));
    }
    verify_cose_signature(cose_key, &signed_data, sig).map_err(|_| {
        AuthError::BadData(
            "WebAuthn 'packed' self-attestation signature verification failed.".to_string(),
        )
    })
}

pub(super) fn verify_fido_u2f_attestation(
    att_stmt: &[(CborItem, CborItem)],
    rp_id_hash: &[u8; 32],
    client_data_hash: &[u8],
    cred_id: &[u8],
    cose_key: &CosePublicKey,
) -> Result<(), AuthError> {
    let CosePublicKey::Es256 { uncompressed_point } = cose_key else {
        return Err(AuthError::BadData(
            "WebAuthn 'fido-u2f' attestation requires an ES256 credential key.".to_string(),
        ));
    };
    if uncompressed_point.len() != 65 || uncompressed_point[0] != 0x04 {
        return Err(AuthError::BadData(
            "WebAuthn 'fido-u2f' credential public key must be an uncompressed P-256 point."
                .to_string(),
        ));
    }
    let sig = match cbor_map_get(att_stmt, "sig") {
        Some(CborItem::Bytes(b)) if !b.is_empty() => b.as_slice(),
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'fido-u2f' attestation: missing 'sig' bytes.".to_string(),
            ));
        }
    };
    let leaf_der = match cbor_map_get(att_stmt, "x5c") {
        Some(CborItem::Array(certs)) if certs.len() == 1 => match &certs[0] {
            CborItem::Bytes(der) if !der.is_empty() => der.as_slice(),
            _ => {
                return Err(AuthError::BadData(
                    "Invalid 'fido-u2f' attestation: malformed certificate in 'x5c'.".to_string(),
                ));
            }
        },
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'fido-u2f' attestation: 'x5c' must contain exactly one certificate."
                    .to_string(),
            ));
        }
    };
    let CertPublicKey::EcdsaP256 { point } = extract_public_key_from_der_cert(leaf_der)? else {
        return Err(AuthError::BadData(
            "WebAuthn 'fido-u2f' attestation certificate must use ECDSA P-256.".to_string(),
        ));
    };
    let mut signed_data =
        Vec::with_capacity(1 + rp_id_hash.len() + client_data_hash.len() + cred_id.len() + 65);
    signed_data.push(0x00);
    signed_data.extend_from_slice(rp_id_hash);
    signed_data.extend_from_slice(client_data_hash);
    signed_data.extend_from_slice(cred_id);
    signed_data.extend_from_slice(uncompressed_point);

    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &point)
        .verify(&signed_data, sig)
        .map_err(|_| {
            AuthError::BadData(
                "WebAuthn 'fido-u2f' attestation signature verification failed.".to_string(),
            )
        })
}

/// Generates 2FA security-key authentication options (`userVerification = "preferred"`).
pub async fn generate_security_key_authentication_options(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    user_id: &str,
    credentials: &[StoredWebAuthnCredential],
) -> Result<(Value, String), AuthError> {
    if credentials.is_empty() {
        return Err(AuthError::BadData(
            "No security key is available for this account. Choose another way to sign in."
                .to_string(),
        ));
    }
    let challenge = generate_webauthn_challenge();
    store
        .set(
            &challenge_keys::security_key_login(user_id),
            challenge.clone(),
            WEBAUTHN_CHALLENGE_TTL,
        )
        .await?;

    let allow_credentials: Vec<Value> = credentials
        .iter()
        .map(|c| {
            let mut obj = json!({
                "id": c.credential_id,
                "type": "public-key",
            });
            if !c.transports.is_empty() {
                obj["transports"] = json!(c.transports);
            }
            obj
        })
        .collect();

    let options = json!({
        "challenge": challenge,
        "rpId": rp.rp_id,
        "timeout": 300_000,
        "allowCredentials": allow_credentials,
        "userVerification": UserVerificationPolicy::Preferred.as_str(),
    });
    Ok((options, challenge))
}

/// Generates discoverable passkey authentication options (`userVerification = "required"`)
/// and returns `(options, challenge_id)`.
pub async fn generate_passkey_authentication_options(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
) -> Result<(Value, String), AuthError> {
    let challenge = generate_webauthn_challenge();
    let challenge_id = generate_webauthn_challenge();
    store
        .set(
            &challenge_keys::passkey_login(&challenge_id),
            challenge.clone(),
            WEBAUTHN_CHALLENGE_TTL,
        )
        .await?;
    let options = json!({
        "challenge": challenge,
        "rpId": rp.rp_id,
        "timeout": 300_000,
        "userVerification": UserVerificationPolicy::Required.as_str(),
    });
    Ok((options, challenge_id))
}

/// Verifies a WebAuthn authentication assertion (`clientDataJSON`, `authenticatorData` UP/UV/rpIdHash,
/// `signCount` anti-cloning, optional discoverable `userHandle == base64url(userId)`, and cryptographic signature).
///
/// Returns the updated `signCount` on success.
pub fn verify_authentication_assertion(
    rp: &RelyingPartyConfig,
    expected_challenge: &str,
    policy: UserVerificationPolicy,
    credential: &StoredWebAuthnCredential,
    assertion: &AuthenticationAssertionPayload,
    require_user_handle_match: bool,
) -> Result<u32, AuthError> {
    if assertion.id != credential.credential_id {
        return Err(AuthError::BadData(
            "Credential ID mismatch during WebAuthn verification.".to_string(),
        ));
    }

    if require_user_handle_match {
        let expected_handle = URL_SAFE_NO_PAD.encode(credential.user_id.as_bytes());
        let presented = assertion
            .user_handle_b64
            .as_deref()
            .ok_or_else(|| AuthError::BadData(PASSKEY_LOGIN_ERROR.to_string()))?;
        if !bool::from(presented.as_bytes().ct_eq(expected_handle.as_bytes())) {
            return Err(AuthError::BadData(PASSKEY_LOGIN_ERROR.to_string()));
        }
    }

    let client_data_bytes = URL_SAFE_NO_PAD
        .decode(&assertion.client_data_json_b64)
        .map_err(|_| AuthError::BadData("Invalid clientDataJSON encoding.".to_string()))?;
    verify_client_data_json(
        &client_data_bytes,
        "webauthn.get",
        expected_challenge,
        &rp.origin,
    )?;

    let auth_data_bytes = URL_SAFE_NO_PAD
        .decode(&assertion.authenticator_data_b64)
        .map_err(|_| AuthError::BadData("Invalid authenticatorData encoding.".to_string()))?;
    let auth_data = parse_authenticator_data(&auth_data_bytes)?;
    verify_auth_data_flags(&auth_data, &rp.rp_id, policy.requires_uv())?;

    // Monotonic signCount check (WebAuthn Level 2 §7.2 step 21).
    if (auth_data.sign_count > 0 || credential.counter > 0)
        && auth_data.sign_count <= credential.counter
    {
        return Err(AuthError::BadData(
            "Authenticator signature counter did not advance (possible cloned authenticator)."
                .to_string(),
        ));
    }

    let cose_bytes = URL_SAFE_NO_PAD
        .decode(&credential.public_key_cose_b64)
        .map_err(|_| AuthError::BadData("Invalid stored credential public key.".to_string()))?;
    let cose_key = parse_cose_public_key(&cose_bytes)?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(&assertion.signature_b64)
        .map_err(|_| AuthError::BadData("Invalid assertion signature encoding.".to_string()))?;

    let client_data_hash = Sha256::digest(&client_data_bytes);
    let mut signed_data = Vec::with_capacity(auth_data_bytes.len() + 32);
    signed_data.extend_from_slice(&auth_data_bytes);
    signed_data.extend_from_slice(&client_data_hash);

    verify_cose_signature(&cose_key, &signed_data, &signature_bytes)?;
    Ok(auth_data.sign_count)
}

/// Parses and validates `clientDataJSON` against expected `type`, `challenge`, and `origin`.
///
/// `crossOrigin` is read and not judged, as `@simplewebauthn/server` (what
/// Node verifies with) leaves it: a prompt raised in another site's frame
/// still has to name this origin and answer this challenge.
pub fn verify_client_data_json(
    raw_bytes: &[u8],
    expected_type: &str,
    expected_challenge: &str,
    expected_origin: &str,
) -> Result<ClientDataJson, AuthError> {
    let parsed: ClientDataJson = serde_json::from_slice(raw_bytes)
        .map_err(|_| AuthError::BadData("Invalid clientDataJSON payload.".to_string()))?;
    if parsed.kind != expected_type {
        return Err(AuthError::BadData(format!(
            "Unexpected WebAuthn ceremony type '{}', expected '{expected_type}'.",
            parsed.kind
        )));
    }
    if !bool::from(
        parsed
            .challenge
            .as_bytes()
            .ct_eq(expected_challenge.as_bytes()),
    ) {
        return Err(AuthError::BadData(
            "WebAuthn challenge mismatch.".to_string(),
        ));
    }
    if parsed.origin != expected_origin {
        return Err(AuthError::BadData(format!(
            "WebAuthn origin '{}' does not match expected origin '{expected_origin}'.",
            parsed.origin
        )));
    }
    Ok(parsed)
}

/// Parses raw WebAuthn `authenticatorData` bytes (including attested credential data when `AT` is set).
pub fn parse_authenticator_data(bytes: &[u8]) -> Result<ParsedAuthenticatorData, AuthError> {
    if bytes.len() < 37 {
        return Err(AuthError::BadData(
            "authenticatorData is shorter than 37 bytes.".to_string(),
        ));
    }
    let mut rp_id_hash = [0u8; 32];
    rp_id_hash.copy_from_slice(&bytes[..32]);
    let flags = bytes[32];
    let user_present = (flags & 0x01) != 0;
    let user_verified = (flags & 0x04) != 0;
    let has_attested_credential_data = (flags & 0x40) != 0;
    let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);

    let mut credential_id = None;
    let mut credential_public_key_cose = None;

    if has_attested_credential_data {
        // 16-byte AAGUID + 2-byte credIdLen
        if bytes.len() < 37 + 18 {
            return Err(AuthError::BadData(
                "Truncated attested credential data in authenticatorData.".to_string(),
            ));
        }
        let cred_len = usize::from(u16::from_be_bytes([bytes[53], bytes[54]]));
        let cred_end = 55 + cred_len;
        if cred_len == 0 || bytes.len() <= cred_end {
            return Err(AuthError::BadData(
                "Invalid credential ID length in authenticatorData.".to_string(),
            ));
        }
        credential_id = Some(bytes[55..cred_end].to_vec());
        credential_public_key_cose = Some(bytes[cred_end..].to_vec());
    }

    Ok(ParsedAuthenticatorData {
        rp_id_hash,
        flags,
        user_present,
        user_verified,
        has_attested_credential_data,
        sign_count,
        credential_id,
        credential_public_key_cose,
    })
}

pub(super) fn verify_auth_data_flags(
    auth_data: &ParsedAuthenticatorData,
    expected_rp_id: &str,
    require_uv: bool,
) -> Result<(), AuthError> {
    let expected_hash = Sha256::digest(expected_rp_id.as_bytes());
    if !bool::from(auth_data.rp_id_hash.ct_eq(&expected_hash)) {
        return Err(AuthError::BadData(
            "WebAuthn RP ID hash mismatch.".to_string(),
        ));
    }
    if !auth_data.user_present {
        return Err(AuthError::BadData(
            "Authenticator did not assert User Present (UP).".to_string(),
        ));
    }
    if require_uv && !auth_data.user_verified {
        return Err(AuthError::BadData(
            "User verification was required, but user could not be verified.".to_string(),
        ));
    }
    Ok(())
}

/// Verifies a WebAuthn signature against a parsed COSE public key using `aws-lc-rs`.
pub fn verify_cose_signature(
    key: &CosePublicKey,
    signed_data: &[u8],
    signature: &[u8],
) -> Result<(), AuthError> {
    let ok = match key {
        CosePublicKey::Es256 { uncompressed_point } => {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, uncompressed_point)
                .verify(signed_data, signature)
                .is_ok()
        }
        CosePublicKey::Rs256 { pkcs1_der } => {
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pkcs1_der)
                .verify(signed_data, signature)
                .is_ok()
        }
        CosePublicKey::Ed25519 { public_key } => UnparsedPublicKey::new(&ED25519, public_key)
            .verify(signed_data, signature)
            .is_ok(),
    };
    if ok {
        Ok(())
    } else {
        Err(AuthError::BadData(
            "WebAuthn assertion signature verification failed.".to_string(),
        ))
    }
}
