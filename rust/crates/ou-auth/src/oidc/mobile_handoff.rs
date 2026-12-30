//! Mobile SSO hand-off (PKCE `S256` + AES-256-GCM sealed one-time code payload).

use super::{
    MOBILE_SSO_CALLBACK_URL, MOBILE_SSO_CODE_TTL, MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER,
    MOBILE_SSO_FLOW_TTL, MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE, MOBILE_SSO_INTENT_TTL_SECONDS,
    MOBILE_SSO_SEALING_KEY_LABEL,
};
use crate::crypto_tokens::{BuiltCookie, SameSite};
use crate::passkeys::{
    challenge_keys::sha256_b64url, generate_webauthn_challenge, is_valid_b64url_32,
    is_valid_pkce_value, ChallengeStore,
};
use crate::{AuthError, HttpProtocol};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

// ============================================================================
// 6. MobileSsoHandOff (PKCE S256 + AES-256-GCM Sealed Payload + Intent Cookie)
// ============================================================================

/// Mobile SSO PKCE hand-off start request (`?mobile=true&state=...&codeChallenge=...&codeChallengeMethod=S256`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSsoHandOffRequest {
    /// 43-char base64url S256 challenge.
    pub code_challenge: String,
    /// Must be `"S256"`.
    pub code_challenge_method: String,
    /// 43..=128-char RFC 7636 state.
    pub state: String,
}

/// Completed mobile SSO session payload sealed inside AES-256-GCM under the one-time code.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSsoSignIn {
    /// Access token JWT.
    pub access_token: String,
    /// Refresh token.
    pub refresh_token: String,
    /// ISO-8601 expiry timestamp for refresh token.
    pub refresh_token_expires_at: String,
    /// User UUID.
    pub user_id: String,
    /// User email.
    pub email: String,
    /// User name.
    pub name: String,
    /// Master admin flag.
    pub is_master_admin: bool,
    /// Optional Global SSO proof JWT.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub global_sso_token: Option<String>,
    /// Optional Per-Project SSO proof JWT.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sso_token: Option<String>,
    /// Optional project UUID paired with `sso_token`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// The tokens the app is given are credentials: none is printed.
impl std::fmt::Debug for MobileSsoSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileSsoSignIn")
            .field("refresh_token_expires_at", &self.refresh_token_expires_at)
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("is_master_admin", &self.is_master_admin)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

/// Request body for `POST /mobile-sso-exchange`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSsoExchangeRequest {
    /// 43-char base64url one-time authorization code.
    pub code: String,
    /// 43..=128-char PKCE code verifier.
    pub code_verifier: String,
    /// Original app state string.
    pub state: String,
}

/// The one-time code and the PKCE code verifier are credentials: neither is printed.
impl std::fmt::Debug for MobileSsoExchangeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileSsoExchangeRequest")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Mobile SSO hand-off with AES-256-GCM sealed storage and `sso-mobile-intent-<providerId>` anti-CSRF cookie.
#[derive(Debug, Clone, Copy)]
pub struct MobileSsoHandOff;

impl MobileSsoHandOff {
    /// Exact mobile intent cookie name: `sso-mobile-intent-<providerId>`.
    pub fn intent_cookie_name(provider_id: &str) -> String {
        format!("sso-mobile-intent-{provider_id}")
    }

    /// Builds the `sso-mobile-intent-<providerId>` cookie (`SameSite=None; Secure` on HTTPS).
    pub fn build_intent_cookie(
        provider_id: &str,
        flow_id: Option<&str>,
        protocol: HttpProtocol,
    ) -> BuiltCookie {
        let mut cookie = BuiltCookie::new(
            Self::intent_cookie_name(provider_id),
            flow_id.unwrap_or("true"),
            protocol,
        )
        .http_only(true)
        .max_age(MOBILE_SSO_INTENT_TTL_SECONDS);
        if protocol.is_https() {
            cookie = cookie.same_site(SameSite::None);
        }
        cookie
    }

    /// Resolves the mobile flow ID with anti-CSRF browser binding on HTTPS
    /// (RelayState flow ID MUST equal intent cookie flow ID on HTTPS!).
    pub fn resolve_flow_id(
        carried: Option<&str>,
        relay_state: Option<&str>,
        intent_cookie: Option<&str>,
        protocol: HttpProtocol,
    ) -> Option<String> {
        if let Some(c) = carried.filter(|s| !s.is_empty()) {
            return Some(c.to_string());
        }
        let claimed = relay_state.and_then(|rs| rs.strip_prefix("mobile:"));
        let intent = intent_cookie.filter(|v| !v.is_empty() && *v != "true");
        let Some(claimed_id) = claimed else {
            if protocol.is_https()
                && relay_state.is_some_and(|rs| rs.trim().eq_ignore_ascii_case("mobile"))
                && intent_cookie.filter(|v| !v.is_empty()).is_none()
            {
                return Some(MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER.to_string());
            }
            return intent.map(ToString::to_string);
        };
        if protocol.is_https() && intent != Some(claimed_id) {
            return Some(MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER.to_string());
        }
        Some(claimed_id.to_string())
    }

    /// Reads optional PKCE hand-off parameters from a start route's query
    /// (`MobileSsoHandOffService.readRequest`).
    ///
    /// - When none of `codeChallenge`, `codeChallengeMethod`, `state` are
    ///   provided, returns `Ok(None)` (legacy `?mobile=true`).
    /// - When any parameter is present, validates all three and returns
    ///   `Ok(Some(request))` or `Err(AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE))`.
    pub fn read_request(
        query: &std::collections::HashMap<String, String>,
    ) -> Result<Option<MobileSsoHandOffRequest>, AuthError> {
        let challenge = query.get("codeChallenge").map(String::as_str).unwrap_or("");
        let method = query
            .get("codeChallengeMethod")
            .map(String::as_str)
            .unwrap_or("");
        let state = query.get("state").map(String::as_str).unwrap_or("");
        if challenge.is_empty() && method.is_empty() && state.is_empty() {
            return Ok(None);
        }
        Self::validate_request(&MobileSsoHandOffRequest {
            code_challenge: challenge.to_string(),
            code_challenge_method: method.to_string(),
            state: state.to_string(),
        })
        .map(Some)
    }

    /// Validates incoming PKCE hand-off parameters.
    pub fn validate_request(
        req: &MobileSsoHandOffRequest,
    ) -> Result<MobileSsoHandOffRequest, AuthError> {
        if !is_valid_b64url_32(&req.code_challenge)
            || req.code_challenge_method != "S256"
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        Ok(req.clone())
    }

    /// Stores a mobile hand-off flow for 15 minutes (`mobile-sso-flow-<s256(flowId)>`).
    pub async fn start_flow(
        store: &dyn ChallengeStore,
        req: &MobileSsoHandOffRequest,
    ) -> Result<String, AuthError> {
        let validated = Self::validate_request(req)?;
        let flow_id = generate_webauthn_challenge();
        let key = format!("mobile-sso-flow-{}", sha256_b64url(&flow_id));
        // A struct of strings always serialises.
        let json_str = serde_json::to_string(&validated).unwrap_or_default();
        let ok = store.set_nx(&key, json_str, MOBILE_SSO_FLOW_TTL).await?;
        if !ok {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        Ok(flow_id)
    }

    /// Atomically consumes a flow (`GET` + `DEL`). Returns `None` if invalid, expired, or taken.
    pub async fn take_flow(
        store: &dyn ChallengeStore,
        flow_id: &str,
    ) -> Result<Option<MobileSsoHandOffRequest>, AuthError> {
        if !is_valid_b64url_32(flow_id) {
            return Ok(None);
        }
        let key = format!("mobile-sso-flow-{}", sha256_b64url(flow_id));
        let Some(raw) = store.take(&key).await? else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_str::<MobileSsoHandOffRequest>(&raw) else {
            return Ok(None);
        };
        Ok(Self::validate_request(&parsed).ok())
    }

    /// Seals `sign_in` with AES-256-GCM keyed by `SHA256("oneuptime-mobile-sso-sealing-key:" || code)`,
    /// stores under `mobile-sso-code-<s256(code)>` (120s TTL), and returns `(code, deep_link)`.
    pub async fn create_authorization_code(
        store: &dyn ChallengeStore,
        request: &MobileSsoHandOffRequest,
        sign_in: &MobileSsoSignIn,
    ) -> Result<(String, String), AuthError> {
        let validated = Self::validate_request(request)?;
        let code = generate_webauthn_challenge();
        let sealed = Self::seal(&code, sign_in)?;
        let key = format!("mobile-sso-code-{}", sha256_b64url(&code));
        let stored = json!({
            "codeChallenge": validated.code_challenge,
            "codeChallengeMethod": "S256",
            "state": validated.state,
            "sealed": sealed,
        });
        let ok = store
            .set_nx(&key, stored.to_string(), MOBILE_SSO_CODE_TTL)
            .await?;
        if !ok {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("code", &code)
            .append_pair("state", &validated.state);
        let callback = format!("{MOBILE_SSO_CALLBACK_URL}?{}", qs.finish());
        Ok((code, callback))
    }

    /// Atomically verifies PKCE `S256(codeVerifier) == codeChallenge` and `state`, deletes the
    /// one-time entry, and AES-256-GCM unseals the `MobileSsoSignIn` payload.
    pub async fn exchange_authorization_code(
        store: &dyn ChallengeStore,
        req: &MobileSsoExchangeRequest,
    ) -> Result<MobileSsoSignIn, AuthError> {
        if !is_valid_b64url_32(&req.code)
            || !is_valid_pkce_value(&req.code_verifier)
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        let key = format!("mobile-sso-code-{}", sha256_b64url(&req.code));
        let expected_challenge = sha256_b64url(&req.code_verifier);
        let raw = store
            .take_if_json_matches(
                &key,
                &[
                    ("codeChallenge", &expected_challenge),
                    ("codeChallengeMethod", "S256"),
                    ("state", &req.state),
                ],
            )
            .await?
            .ok_or_else(|| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        let sealed = parsed["sealed"]
            .as_str()
            .ok_or_else(|| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        let sign_in = Self::unseal(&req.code, sealed)?;
        if Uuid::parse_str(&sign_in.user_id).is_err() {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        Ok(sign_in)
    }

    /// Builds a clamped mobile SSO error deep link (`oneuptime://sso-callback?error=...`).
    /// Builds the legacy mobile deep link carrying session tokens directly
    /// (`buildMobileSsoSuccessUrl` in `MobileSso.ts`), used ONLY when the mobile
    /// app started with `?mobile=true` without PKCE hand-off parameters.
    pub fn build_legacy_success_url(sign_in: &MobileSsoSignIn) -> String {
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("accessToken", &sign_in.access_token);
        qs.append_pair("refreshToken", &sign_in.refresh_token);
        qs.append_pair("refreshTokenExpiresAt", &sign_in.refresh_token_expires_at);
        qs.append_pair("userId", &sign_in.user_id);
        qs.append_pair("email", &sign_in.email);
        qs.append_pair("name", &sign_in.name);
        qs.append_pair(
            "isMasterAdmin",
            if sign_in.is_master_admin {
                "true"
            } else {
                "false"
            },
        );
        if let Some(global) = sign_in
            .global_sso_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            qs.append_pair("globalSsoToken", global);
        }
        if let (Some(sso), Some(project_id)) = (
            sign_in.sso_token.as_deref().filter(|s| !s.is_empty()),
            sign_in.project_id.as_deref().filter(|s| !s.is_empty()),
        ) {
            qs.append_pair("ssoToken", sso);
            qs.append_pair("projectId", project_id);
        }
        format!("{MOBILE_SSO_CALLBACK_URL}?{}", qs.finish())
    }

    /// Builds `oneuptime://sso-callback?error=...&errorDescription=...` (clamped to 512 chars).
    pub fn build_error_url(error: &str, error_description: Option<&str>) -> String {
        let clamp = |s: &str| -> String { s.chars().take(512).collect() };
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("error", &clamp(error));
        if let Some(desc) = error_description.filter(|d| !d.is_empty()) {
            qs.append_pair("errorDescription", &clamp(desc));
        }
        format!("{MOBILE_SSO_CALLBACK_URL}?{}", qs.finish())
    }

    fn sealing_key(code: &str) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(MOBILE_SSO_SEALING_KEY_LABEL.as_bytes());
        hasher.update(code.as_bytes());
        let digest = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    /// AES-256-GCM seal: `base64url(iv_12 || tag_16 || ciphertext)` (exact parity with Node).
    pub fn seal(code: &str, sign_in: &MobileSsoSignIn) -> Result<String, AuthError> {
        let mut iv = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut iv);
        let nonce = Nonce::assume_unique_for_key(iv);

        // A struct of strings always serialises, and aws-lc takes a 32-byte
        // key and seals a short message without fail, so the error is built
        // up front rather than in branches that never run.
        let mut in_out = serde_json::to_vec(sign_in).unwrap_or_default();
        let tag = UnboundKey::new(&AES_256_GCM, &Self::sealing_key(code))
            .map(LessSafeKey::new)
            .and_then(|key| key.seal_in_place_separate_tag(nonce, Aad::empty(), &mut in_out))
            .ok()
            .ok_or(AuthError::Internal("AES-256-GCM seal failed.".to_string()))?;

        let mut packed = Vec::with_capacity(12 + 16 + in_out.len());
        packed.extend_from_slice(&iv);
        packed.extend_from_slice(tag.as_ref());
        packed.extend_from_slice(&in_out);
        Ok(URL_SAFE_NO_PAD.encode(packed))
    }

    /// AES-256-GCM unseal matching `MobileSsoHandOffService.unseal`.
    pub fn unseal(code: &str, sealed_b64: &str) -> Result<MobileSsoSignIn, AuthError> {
        let raw = URL_SAFE_NO_PAD
            .decode(sealed_b64)
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        if raw.len() <= 28 {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&raw[..12]);
        let tag = &raw[12..28];
        let ct = &raw[28..];

        let mut buf = Vec::with_capacity(ct.len() + tag.len());
        buf.extend_from_slice(ct);
        buf.extend_from_slice(tag);
        // A 32-byte key is always taken, so the one refusal is the open's.
        let plaintext = UnboundKey::new(&AES_256_GCM, &Self::sealing_key(code))
            .map(LessSafeKey::new)
            .and_then(|key| {
                key.open_in_place(Nonce::assume_unique_for_key(iv), Aad::empty(), &mut buf)
                    .map(|opened| opened.to_vec())
            })
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        serde_json::from_slice(&plaintext)
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_flow_id_blocks_bare_mobile_relay_state_without_intent_cookie_on_https() {
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(None, Some("mobile"), None, HttpProtocol::Https),
            Some(MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER.to_string())
        );
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(
                None,
                Some("  MOBILE "),
                Some(""),
                HttpProtocol::Https
            ),
            Some(MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER.to_string())
        );
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(
                None,
                Some("mobile"),
                Some("true"),
                HttpProtocol::Https
            ),
            None
        );
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(None, Some("mobile"), None, HttpProtocol::Http),
            None
        );
    }
}
