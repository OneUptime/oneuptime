//! SAML 2.0 Single Logout (HTTP-Redirect signed RSA-SHA256 + HTTP-POST up to
//! 64 KiB + HMAC request IDs).

use super::{
    decode_message_base64, deflate_raw, encode_uri_component, looks_like_status_code,
    read_slo_time, SamlNameId, SamlServiceProvider, CLOCK_SKEW_SECONDS, MAX_SAML_ID_LEN,
    MAX_SAML_RELAY_STATE_LEN, MAX_SAML_SLO_MESSAGE_BYTES, SAML2_ASSERTION_NS,
    SAML_LOGOUT_REASON_USER, SAML_PROTOCOL_NS, SAML_STATUS_SUCCESS, SLO_REQUEST_LIFETIME_SECONDS,
};
#[cfg(any(test, feature = "testing"))]
use crate::xml_dsig::decode_pem_certificate_der;
use crate::xml_dsig::{
    extract_public_key_from_pem_cert, parse_xml_strict, rsa_sha256_signature,
    verify_signature_bytes_with_policy, verify_xml_signature_with_policy, XmlDsigAlgorithmPolicy,
    XmlElement, SIG_RSA_SHA1, SIG_RSA_SHA256, SIG_RSA_SHA384, SIG_RSA_SHA512, XMLDSIG_NS,
};
use crate::AuthError;
use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flate2::read::DeflateDecoder;
use ou_config::escape::escape_xml;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::io::Read;
use subtle::ConstantTimeEq;
use url::Url;

// ============================================================================
// 6. SAML Single Logout (Redirect RSA-SHA256 + POST <= 64 KiB + HMAC Request IDs)
// ============================================================================

/// The longest Sign Out URL of an identity provider a browser is sent to
/// (Node's `MAX_END_SESSION_ENDPOINT_LENGTH`).
pub const MAX_SIGN_OUT_URL_LEN: usize = 2048;

/// Whether an identity provider's Sign Out URL (its SingleLogoutService) is
/// one a browser may be sent to (Node's `isUsableSingleLogoutUrl`): an
/// absolute http(s) address with a host, no user name or password in it, no
/// fragment, no space around it, and at most 2048 characters.
pub fn is_usable_single_logout_url(value: &str) -> bool {
    !value.is_empty()
        && value == value.trim()
        && value.encode_utf16().count() <= MAX_SIGN_OUT_URL_LEN
        && Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some_and(|host| !host.is_empty())
                && url.username().is_empty()
                && url.password().is_none_or(str::is_empty)
                && url.fragment().is_none_or(str::is_empty)
        })
}

/// Installation SAML SP signing keypair used for Single Logout: Node's
/// `SamlSigningKey` (`{ privateKey, certificate }`, both PEM text), with the
/// private key also kept as PKCS#8 DER for signing.
#[derive(Clone)]
pub struct SamlSigningKey {
    /// The private key's PKCS#8 PEM text, exactly as Node stores it
    /// (`InstanceSamlSigningKeyService`). The sign-out request IDs' MAC key
    /// is a hash of this text, as Node's is, so a LogoutRequest one server
    /// sends is known as its own by the other.
    pub private_key_pem: String,
    /// The same private key as PKCS#8 DER bytes.
    pub private_key_pkcs8_der: Vec<u8>,
    /// X.509 PEM certificate published at `GET /saml-signing-certificate`.
    pub certificate_pem: String,
}

impl std::fmt::Debug for SamlSigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SamlSigningKey")
            .field("cert_len", &self.certificate_pem.len())
            .finish()
    }
}

impl SamlSigningKey {
    /// Generates a fresh 2048-bit RSA SAML signing keypair + self-signed X.509 PEM certificate.
    pub fn generate(common_name: &str) -> Result<Self, AuthError> {
        use aws_lc_rs::encoding::AsDer;
        use aws_lc_rs::rsa::KeySize;
        // aws-lc generates and encodes an RSA-2048 key without fail, so the
        // errors are built up front rather than in branches that never run.
        let kp = RsaKeyPair::generate(KeySize::Rsa2048)
            .ok()
            .ok_or(AuthError::Internal(
                "Failed to generate RSA-2048 SAML key.".to_string(),
            ))?;
        let pkcs8 = kp.as_der().ok().ok_or(AuthError::Internal(
            "Failed to encode RSA key as PKCS#8.".to_string(),
        ))?;
        let cert_pem = crate::xml_dsig::build_self_signed_rsa_x509_pem(&kp, common_name)?;
        Ok(Self {
            private_key_pem: pkcs8_pem(pkcs8.as_ref()),
            private_key_pkcs8_der: pkcs8.as_ref().to_vec(),
            certificate_pem: cert_pem,
        })
    }

    /// The key Node keeps (`SelfSignedCertificate.create`): an RSA private
    /// key as PKCS#8 PEM text, and its certificate. The text is kept as it
    /// is given, as the request IDs' MAC hashes it.
    pub fn from_pem(private_key_pem: &str, certificate_pem: &str) -> Result<Self, AuthError> {
        let der = private_key_pem
            .trim()
            .strip_prefix(PKCS8_PEM_BEGIN)
            .and_then(|rest| rest.strip_suffix(PKCS8_PEM_END))
            .and_then(|body| {
                STANDARD
                    .decode(body.split_whitespace().collect::<String>())
                    .ok()
            })
            .filter(|der| RsaKeyPair::from_pkcs8(der).is_ok())
            .ok_or_else(|| {
                AuthError::BadData(
                    "The SAML signing key is not an RSA private key in PKCS#8 PEM.".to_string(),
                )
            })?;
        Ok(Self {
            private_key_pem: private_key_pem.to_string(),
            private_key_pkcs8_der: der,
            certificate_pem: certificate_pem.to_string(),
        })
    }

    pub(super) fn key_pair(&self) -> Result<RsaKeyPair, AuthError> {
        RsaKeyPair::from_pkcs8(&self.private_key_pkcs8_der).map_err(|_| {
            AuthError::Internal("Invalid SAML signing PKCS#8 private key.".to_string())
        })
    }

    /// Whether the certificate is of this key: the public key it carries is the key's own (Node's
    /// check of a stored key pair), so nothing is published that the key cannot sign for.
    pub fn is_certificate_of_key(&self) -> bool {
        use aws_lc_rs::signature::KeyPair as _;
        let Ok(pair) = self.key_pair() else {
            return false;
        };
        matches!(
            crate::xml_dsig::extract_public_key_from_pem_cert(&self.certificate_pem),
            Ok(crate::xml_dsig::CertPublicKey::Rsa { pkcs1_der })
                if pkcs1_der == pair.public_key().as_ref()
        )
    }
}

const PKCS8_PEM_BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
const PKCS8_PEM_END: &str = "-----END PRIVATE KEY-----";

/// PKCS#8 DER as Node's `privateKey.export({ type: "pkcs8", format: "pem" })`
/// writes it: base64 in lines of 64, between the BEGIN and END lines, and a
/// line break after each.
fn pkcs8_pem(der: &[u8]) -> String {
    let b64 = STANDARD.encode(der);
    let mut pem = format!("{PKCS8_PEM_BEGIN}\n");
    // Base64 is ASCII, so each line is text.
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(&String::from_utf8_lossy(chunk));
        pem.push('\n');
    }
    pem.push_str(PKCS8_PEM_END);
    pem.push('\n');
    pem
}

/// SAML SLO message kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamlLogoutMessageKind {
    /// `<samlp:LogoutRequest>`.
    Request,
    /// `<samlp:LogoutResponse>`.
    Response,
}

/// SAML SLO binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamlBinding {
    /// HTTP-Redirect (raw deflate + base64 + query signature).
    Redirect,
    /// HTTP-POST (base64 XML + enveloped XML-DSig).
    Post,
}

/// Parsed verified `<LogoutRequest>` from an identity provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedLogoutRequest {
    /// Request `ID`.
    pub id: String,
    /// Verified `<Issuer>`.
    pub issuer: String,
    /// `<NameID>` to sign out.
    pub name_id: String,
    /// Optional `<SessionIndex>` values.
    pub session_indexes: Vec<String>,
    /// Optional echoed `RelayState`.
    pub relay_state: Option<String>,
}

/// Parsed verified `<LogoutResponse>` from an identity provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedLogoutResponse {
    /// Response `ID`.
    pub id: String,
    /// Whether the response carried a valid cryptographic signature.
    pub is_signed: bool,
    /// `InResponseTo` request ID.
    pub in_response_to: Option<String>,
    /// `<Issuer>`.
    pub issuer: String,
    /// `<StatusCode Value="...">`.
    pub status_code: String,
}

/// A sign-out message as its binding carried it, before anything in it is
/// checked (Node's `ReceivedSamlLogoutMessage`): made only by
/// `SamlSingleLogout::read_redirect_message` and `read_post_message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedLogoutMessage {
    /// Which message it says it is: the form field or query parameter it came in.
    pub kind: SamlLogoutMessageKind,
    /// How it came.
    pub binding: SamlBinding,
    /// Its XML, inflated (HTTP-Redirect) or decoded (HTTP-POST).
    pub xml: String,
    /// The RelayState it came with, as sent.
    pub relay_state: Option<String>,
    redirect_signature: Option<RedirectSignature>,
}

/// The signature an HTTP-Redirect query carries, and the octets it signs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RedirectSignature {
    signed_octets: String,
    algorithm: String,
    signature: String,
}

impl RedirectSignature {
    /// Node's `SamlSingleLogout.assertRedirectSignature`: an algorithm it
    /// checks, and a signature the provider's certificate verifies.
    fn verify(&self, idp_cert_pem: &str, policy: XmlDsigAlgorithmPolicy) -> Result<(), AuthError> {
        let alg = self.algorithm.as_str();
        if !matches!(
            alg,
            SIG_RSA_SHA1 | SIG_RSA_SHA256 | SIG_RSA_SHA384 | SIG_RSA_SHA512
        ) {
            return Err(AuthError::BadData(format!(
                "Unsupported SAML Redirect SLO SigAlg '{alg}'."
            )));
        }
        let sig_bytes = decode_message_base64(&self.signature)
            .ok_or_else(|| AuthError::BadData("Invalid SLO Signature base64.".to_string()))?;
        let pub_key = extract_public_key_from_pem_cert(idp_cert_pem)?;
        verify_signature_bytes_with_policy(
            &pub_key,
            alg,
            self.signed_octets.as_bytes(),
            &sig_bytes,
            policy.allow_sha1_signature,
        )
    }
}

/// The page's title when a sign-out message names a provider that does not
/// take one (Node's `SAML_SIGN_OUT_NOT_SET_UP_TITLE`).
pub const SAML_SIGN_OUT_NOT_SET_UP_TITLE: &str = "Sign-out not set up.";
/// Node's `SAML_SIGN_OUT_NOT_SET_UP_MESSAGE`.
pub const SAML_SIGN_OUT_NOT_SET_UP_MESSAGE: &str = "This identity provider is not set up to sign people out of OneUptime. Ask your administrator to turn on Sign Out of the Identity Provider Too for it.";
/// The page's title when a sign-out response does not confirm the sign-out,
/// or a message cannot be read (Node's `SAML_SIGN_OUT_NOT_CONFIRMED_TITLE`).
pub const SAML_SIGN_OUT_NOT_CONFIRMED_TITLE: &str = "Signed out of OneUptime.";
/// Node's `SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE`.
pub const SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE: &str = "You are signed out of OneUptime, but your identity provider did not confirm that it signed you out too. On a shared computer, sign out at your identity provider before you leave.";
/// The page's title when a sign-out request is refused and has no ID to
/// answer to (Node's `SAML_SIGN_OUT_REQUEST_REFUSED_TITLE`).
pub const SAML_SIGN_OUT_REQUEST_REFUSED_TITLE: &str = "Sign-out request refused.";
/// Node's `SAML_SIGN_OUT_REQUEST_REFUSED_MESSAGE`.
pub const SAML_SIGN_OUT_REQUEST_REFUSED_MESSAGE: &str = "OneUptime could not check this sign-out request from your identity provider, so it did not act on it. To sign out of OneUptime, open OneUptime and sign out there.";

/// SAML Single Logout builder & verifier (`SamlSingleLogout.ts`).
#[derive(Debug, Clone, Copy)]
pub struct SamlSingleLogout;

impl SamlSingleLogout {
    /// Generates an HMAC-tagged LogoutRequest ID matching `^_([0-9a-f]{24})([0-9a-f]{12})([0-9a-f]{32})$`.
    pub fn create_request_id(
        provider_type: &str,
        provider_id: &str,
        signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
    ) -> String {
        let mut nonce_bytes = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = hex::encode(nonce_bytes); // 24 hex chars
        let ends_at_secs = (now.timestamp() + SLO_REQUEST_LIFETIME_SECONDS).max(0) as u64;
        let ends_at = format!("{ends_at_secs:012x}"); // 12 hex chars
        let mac = Self::request_id_mac(provider_type, provider_id, signing_key, &nonce, &ends_at);
        format!("_{nonce}{ends_at}{mac}")
    }

    /// Validates that `request_id` matches `^_([0-9a-f]{24})([0-9a-f]{12})([0-9a-f]{32})$`,
    /// was minted by this server for `(provider_type, provider_id)`, and has not expired.
    pub fn is_own_request_id(
        request_id: Option<&str>,
        provider_type: &str,
        provider_id: &str,
        signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(raw) = request_id else {
            return false;
        };
        let Some(body) = raw.strip_prefix('_') else {
            return false;
        };
        if body.len() != 24 + 12 + 32
            || !body
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return false;
        }
        let nonce = &body[..24];
        let ends_at = &body[24..36];
        let mac = &body[36..68];
        let expected =
            Self::request_id_mac(provider_type, provider_id, signing_key, nonce, ends_at);
        if !bool::from(mac.as_bytes().ct_eq(expected.as_bytes())) {
            return false;
        }
        // Twelve hex digits always fit an i64.
        i64::from_str_radix(ends_at, 16)
            .is_ok_and(|ends_secs| now.timestamp() < ends_secs + CLOCK_SKEW_SECONDS)
    }

    /// Node's `requestIdMac`: HMAC-SHA256, keyed with the SHA-256 of a label
    /// and the signing key's PEM text, over the provider's type, its ID in
    /// lower case, the nonce and the end, one per line; the first 32 hex
    /// digits. The same on every server that shares the key, Node's or this.
    fn request_id_mac(
        provider_type: &str,
        provider_id: &str,
        signing_key: &SamlSigningKey,
        nonce: &str,
        ends_at: &str,
    ) -> String {
        let key = Sha256::new()
            .chain_update(b"oneuptime-saml-logout-request-id\n")
            .chain_update(signing_key.private_key_pem.as_bytes())
            .finalize();
        let message = format!(
            "{provider_type}\n{}\n{nonce}\n{ends_at}",
            provider_id.to_lowercase()
        );
        let tag = aws_lc_rs::hmac::sign(
            &aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &key),
            message.as_bytes(),
        );
        hex::encode(&tag.as_ref()[..16]) // 32 hex chars
    }

    /// Builds a signed HTTP-Redirect `<LogoutRequest>` URL (RSA-SHA256).
    #[allow(clippy::too_many_arguments)]
    pub fn build_logout_request_url(
        idp_sign_out_url: &str,
        sp_entity_id: &str,
        provider_type: &str,
        provider_id: &str,
        name_id: &SamlNameId,
        session_index: Option<&str>,
        signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
    ) -> Result<(String, String), AuthError> {
        let id = Self::create_request_id(provider_type, provider_id, signing_key, now);
        let not_on_or_after = now + ChronoDuration::seconds(SLO_REQUEST_LIFETIME_SECONDS);
        let mut nid_attrs = String::new();
        if let Some(ref f) = name_id.format {
            nid_attrs.push_str(&format!(r#" Format="{}""#, escape_xml(f)));
        }
        if let Some(ref nq) = name_id.name_qualifier {
            nid_attrs.push_str(&format!(r#" NameQualifier="{}""#, escape_xml(nq)));
        }
        if let Some(ref spq) = name_id.sp_name_qualifier {
            nid_attrs.push_str(&format!(r#" SPNameQualifier="{}""#, escape_xml(spq)));
        }
        let si_xml = match session_index {
            Some(si) if !si.is_empty() => {
                format!(
                    "<samlp:SessionIndex>{}</samlp:SessionIndex>",
                    escape_xml(si)
                )
            }
            _ => String::new(),
        };
        let xml = format!(
            r#"<samlp:LogoutRequest xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="{}" Version="2.0" IssueInstant="{}" Destination="{}" NotOnOrAfter="{}" Reason="{SAML_LOGOUT_REASON_USER}"><saml:Issuer>{}</saml:Issuer><saml:NameID{nid_attrs}>{}</saml:NameID>{si_xml}</samlp:LogoutRequest>"#,
            escape_xml(&id),
            escape_xml(&now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            escape_xml(idp_sign_out_url),
            escape_xml(&not_on_or_after.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            escape_xml(sp_entity_id),
            escape_xml(&name_id.value),
        );
        let url = Self::build_signed_redirect_url(
            idp_sign_out_url,
            "SAMLRequest",
            &xml,
            None,
            signing_key,
        )?;
        Ok((id, url))
    }

    /// Builds a signed HTTP-Redirect `<LogoutResponse>` URL (RSA-SHA256).
    pub fn build_logout_response_url(
        idp_sign_out_url: &str,
        sp_entity_id: &str,
        in_response_to: &str,
        status_code: &str,
        relay_state: Option<&str>,
        signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
    ) -> Result<String, AuthError> {
        let mut id_bytes = [0u8; 20];
        rand::rngs::OsRng.fill_bytes(&mut id_bytes);
        let id = format!("_{}", hex::encode(id_bytes));
        let xml = format!(
            r#"<samlp:LogoutResponse xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="{id}" Version="2.0" IssueInstant="{}" Destination="{}" InResponseTo="{}"><saml:Issuer>{}</saml:Issuer><samlp:Status><samlp:StatusCode Value="{}"/></samlp:Status></samlp:LogoutResponse>"#,
            escape_xml(&now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            escape_xml(idp_sign_out_url),
            escape_xml(in_response_to),
            escape_xml(sp_entity_id),
            escape_xml(status_code),
        );
        Self::build_signed_redirect_url(
            idp_sign_out_url,
            "SAMLResponse",
            &xml,
            relay_state,
            signing_key,
        )
    }

    /// Signs a SAML HTTP-Redirect message using RSA-SHA256 per SAML 2.0
    /// Bindings §3.4.4.1, with `relay_state` when it is not empty, as Node's
    /// `SamlSingleLogout.buildRedirectUrl` sends it: which RelayState to echo
    /// is `relay_state_to_echo`'s to say.
    pub fn build_signed_redirect_url(
        endpoint: &str,
        param_name: &str,
        xml: &str,
        relay_state: Option<&str>,
        signing_key: &SamlSigningKey,
    ) -> Result<String, AuthError> {
        let parsed = Url::parse(endpoint)
            .map_err(|_| AuthError::BadData("Invalid SAML SLO endpoint URL.".to_string()))?;
        if parsed.scheme() != "https" && parsed.scheme() != "http" {
            return Err(AuthError::BadData(
                "The identity provider's Sign Out URL is not an address a browser can be sent to."
                    .to_string(),
            ));
        }

        let encoded = STANDARD.encode(deflate_raw(xml.as_bytes())?);

        let mut signed_query = format!("{param_name}={}", encode_uri_component(&encoded));
        if let Some(rs) = relay_state.filter(|s| !s.is_empty()) {
            signed_query.push_str(&format!("&RelayState={}", encode_uri_component(rs)));
        }
        signed_query.push_str(&format!("&SigAlg={}", encode_uri_component(SIG_RSA_SHA256)));

        let kp = signing_key.key_pair()?;
        let sig_b64 = STANDARD.encode(rsa_sha256_signature(&kp, signed_query.as_bytes())?);

        let sep = if parsed.query().is_some() { "&" } else { "?" };
        Ok(format!(
            "{endpoint}{sep}{signed_query}&Signature={}",
            encode_uri_component(&sig_b64)
        ))
    }

    /// Verifies an incoming HTTP-Redirect SLO message (`SAMLRequest` or
    /// `SAMLResponse`) up to 64 KiB: `read_redirect_message`, then
    /// `verify_received_message`.
    #[cfg(any(test, feature = "testing"))]
    #[allow(clippy::too_many_arguments)]
    pub fn verify_redirect_message(
        raw_query: &str,
        provider_type: &str,
        provider_id: &str,
        expected_issuer: &str,
        expected_slo_url: &str,
        idp_cert_pem: &str,
        sp_signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
    ) -> Result<Result<VerifiedLogoutRequest, VerifiedLogoutResponse>, AuthError> {
        Self::verify_received_message(
            &Self::read_redirect_message(raw_query)?,
            provider_type,
            provider_id,
            expected_issuer,
            expected_slo_url,
            idp_cert_pem,
            sp_signing_key,
            now,
        )
    }

    /// Verifies an incoming HTTP-POST SLO message (`SAMLRequest` or
    /// `SAMLResponse`) up to 64 KiB: `read_post_message`, then
    /// `verify_received_message`.
    #[cfg(any(test, feature = "testing"))]
    #[allow(clippy::too_many_arguments)]
    pub fn verify_post_message(
        saml_request_b64: Option<&str>,
        saml_response_b64: Option<&str>,
        relay_state: Option<&str>,
        provider_type: &str,
        provider_id: &str,
        expected_issuer: &str,
        expected_slo_url: &str,
        idp_cert_pem: &str,
        sp_signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
    ) -> Result<Result<VerifiedLogoutRequest, VerifiedLogoutResponse>, AuthError> {
        Self::verify_received_message(
            &Self::read_post_message(saml_request_b64, saml_response_b64, relay_state)?,
            provider_type,
            provider_id,
            expected_issuer,
            expected_slo_url,
            idp_cert_pem,
            sp_signing_key,
            now,
        )
    }

    /// Reads an HTTP-Redirect sign-out message from the query as it was sent
    /// (Node's `SamlSingleLogout.readRedirectMessage`): which message it is,
    /// its XML and RelayState, and the query's signature, which is checked
    /// with the message (`verify_received_message`), not here. A query this
    /// refuses is no message at all; one it reads may still be refused.
    pub fn read_redirect_message(raw_query: &str) -> Result<ReceivedLogoutMessage, AuthError> {
        if raw_query.len() > MAX_SAML_SLO_MESSAGE_BYTES * 2 {
            return Err(AuthError::BadData(
                "The SAML sign-out message is too long.".to_string(),
            ));
        }

        let mut raw_params: Vec<(String, String)> = Vec::new();
        for pair in raw_query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            raw_params.push((k.to_string(), v.to_string()));
        }

        let find_unique = |name: &str| -> Result<Option<&str>, AuthError> {
            let mut found = raw_params
                .iter()
                .filter(|(k, _)| k == name)
                .map(|(_, v)| v.as_str());
            let first = found.next();
            if found.next().is_some() {
                return Err(AuthError::BadData(format!(
                    "The SAML sign-out message names {name} more than once."
                )));
            }
            Ok(first)
        };

        let req_raw = find_unique("SAMLRequest")?;
        let resp_raw = find_unique("SAMLResponse")?;
        let relay_raw = find_unique("RelayState")?;
        let sig_alg_raw = find_unique("SigAlg")?;
        let sig_raw = find_unique("Signature")?;

        let (kind, param_name, encoded_raw) =
            match (req_raw, resp_raw) {
                (Some(r), None) => (SamlLogoutMessageKind::Request, "SAMLRequest", r),
                (None, Some(r)) => (SamlLogoutMessageKind::Response, "SAMLResponse", r),
                _ => return Err(AuthError::BadData(
                    "SAML sign-out message must carry exactly one of SAMLRequest or SAMLResponse."
                        .to_string(),
                )),
            };

        let redirect_signature = match (sig_alg_raw, sig_raw) {
            (Some(alg_raw), Some(s_raw)) => {
                let mut signed_octets = format!("{param_name}={encoded_raw}");
                if let Some(rr) = relay_raw {
                    signed_octets.push_str(&format!("&RelayState={rr}"));
                }
                signed_octets.push_str(&format!("&SigAlg={alg_raw}"));
                Some(RedirectSignature {
                    signed_octets,
                    algorithm: percent_decode(alg_raw)?,
                    signature: percent_decode(s_raw)?,
                })
            }
            (None, None) => None,
            _ => {
                return Err(AuthError::BadData(
                    "SAML Redirect SLO message has incomplete SigAlg/Signature pair.".to_string(),
                ))
            }
        };

        let encoded = percent_decode(encoded_raw)?;
        if encoded.len() > MAX_SAML_SLO_MESSAGE_BYTES {
            return Err(AuthError::BadData(
                "Encoded SAML sign-out payload exceeds 64 KiB.".to_string(),
            ));
        }
        let deflated = decode_message_base64(&encoded)
            .ok_or_else(|| AuthError::BadData("Invalid base64 in SAML SLO message.".to_string()))?;
        Ok(ReceivedLogoutMessage {
            kind,
            binding: SamlBinding::Redirect,
            xml: inflate_bounded(&deflated, MAX_SAML_SLO_MESSAGE_BYTES)?,
            relay_state: relay_raw.map(percent_decode).transpose()?,
            redirect_signature,
        })
    }

    /// Reads an HTTP-POST sign-out message from its form's fields (Node's
    /// `SamlSingleLogout.readPostMessage`): one of `SAMLRequest` and
    /// `SAMLResponse`, a base64 text that is not empty, and its RelayState.
    pub fn read_post_message(
        saml_request_b64: Option<&str>,
        saml_response_b64: Option<&str>,
        relay_state: Option<&str>,
    ) -> Result<ReceivedLogoutMessage, AuthError> {
        let (kind, raw_b64) =
            match (saml_request_b64, saml_response_b64) {
                (Some(r), None) => (SamlLogoutMessageKind::Request, r),
                (None, Some(r)) => (SamlLogoutMessageKind::Response, r),
                _ => return Err(AuthError::BadData(
                    "SAML POST SLO message must carry exactly one of SAMLRequest or SAMLResponse."
                        .to_string(),
                )),
            };
        if raw_b64.is_empty() || raw_b64.len() > MAX_SAML_SLO_MESSAGE_BYTES * 2 {
            return Err(AuthError::BadData(
                "The SAML sign-out message is not a single base64 text of a sane size.".to_string(),
            ));
        }
        let xml_bytes = decode_message_base64(raw_b64)
            .ok_or_else(|| AuthError::BadData("Invalid base64 in SAML POST SLO.".to_string()))?;
        if xml_bytes.len() > MAX_SAML_SLO_MESSAGE_BYTES {
            return Err(AuthError::BadData(
                "Decoded SAML POST SLO XML exceeds 64 KiB.".to_string(),
            ));
        }
        let xml = String::from_utf8(xml_bytes)
            .map_err(|_| AuthError::BadData("Invalid UTF-8 in SAML POST SLO.".to_string()))?;
        Ok(ReceivedLogoutMessage {
            kind,
            binding: SamlBinding::Post,
            xml,
            relay_state: relay_state.map(ToString::to_string),
            redirect_signature: None,
        })
    }

    /// The ID of a sign-out request whose root is a `LogoutRequest`, at most
    /// 256 characters, read without checking anything else (Node's
    /// `SamlSingleLogout.peekRequestId`): what a request that is refused is
    /// answered to, so the identity provider's sign-out of its other apps
    /// goes on. `None` for a response, or a request with no ID to read.
    pub fn peek_request_id(message: &ReceivedLogoutMessage) -> Option<String> {
        let root = (message.kind == SamlLogoutMessageKind::Request)
            .then(|| parse_xml_strict(&message.xml).ok())??;
        let is_request =
            root.local_name == "LogoutRequest" && &*root.namespace_uri == SAML_PROTOCOL_NS;
        root.attr("ID")
            .map(str::trim)
            .filter(|id| {
                is_request && !id.is_empty() && id.encode_utf16().count() <= MAX_SAML_ID_LEN
            })
            .map(ToString::to_string)
    }

    /// The RelayState to send back with an answer (Node's
    /// `SamlSingleLogout.relayStateToEcho`): none when it is empty or longer
    /// than 1024 characters.
    pub fn relay_state_to_echo(relay_state: Option<&str>) -> Option<&str> {
        relay_state
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= MAX_SAML_RELAY_STATE_LEN)
    }

    /// Checks a sign-out message read from its binding, as Node's
    /// `readLogoutRequest` and `assertRequestIsForUs`, or `readLogoutResponse`
    /// and `assertConfirmsSignOut`, check it: signed as its binding signs -
    /// the query's signature for HTTP-Redirect (an XML signature inside it is
    /// not looked at), an enveloped XML signature on the message for
    /// HTTP-POST - from the provider's identity provider to this provider,
    /// and saying what a request or a confirmation must.
    #[cfg(any(test, feature = "testing"))]
    #[allow(clippy::too_many_arguments)]
    pub fn verify_received_message(
        message: &ReceivedLogoutMessage,
        provider_type: &str,
        provider_id: &str,
        expected_issuer: &str,
        expected_slo_url: &str,
        idp_cert_pem: &str,
        sp_signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
    ) -> Result<Result<VerifiedLogoutRequest, VerifiedLogoutResponse>, AuthError> {
        Self::verify_received_message_with_policy(
            message,
            provider_type,
            provider_id,
            expected_issuer,
            expected_slo_url,
            idp_cert_pem,
            sp_signing_key,
            now,
            XmlDsigAlgorithmPolicy::default(),
        )
    }

    /// Checks a sign-out message read from its binding, enforcing `policy` on
    /// signature and digest algorithms.
    #[allow(clippy::too_many_arguments)]
    pub fn verify_received_message_with_policy(
        message: &ReceivedLogoutMessage,
        provider_type: &str,
        provider_id: &str,
        expected_issuer: &str,
        expected_slo_url: &str,
        idp_cert_pem: &str,
        sp_signing_key: &SamlSigningKey,
        now: DateTime<Utc>,
        policy: XmlDsigAlgorithmPolicy,
    ) -> Result<Result<VerifiedLogoutRequest, VerifiedLogoutResponse>, AuthError> {
        let kind = message.kind;
        let relay_state = message.relay_state.clone();
        let mut root = parse_xml_strict(&message.xml)?;

        let is_signed = match (message.binding, &message.redirect_signature) {
            (SamlBinding::Redirect, Some(signature)) => {
                signature.verify(idp_cert_pem, policy)?;
                true
            }
            (SamlBinding::Redirect, None) => false,
            (SamlBinding::Post, _) => {
                let sigs = root.direct_children_ns(XMLDSIG_NS, "Signature");
                if sigs.len() > 1 {
                    return Err(AuthError::BadData(
                        "SAML SLO message must contain at most one <ds:Signature>.".to_string(),
                    ));
                }
                match sigs.first() {
                    Some(sig) => {
                        let refs =
                            verify_xml_signature_with_policy(&root, sig, idp_cert_pem, policy)?;
                        let covered = refs
                            .iter()
                            .find(|r| r.target_node_id == root.node_id)
                            .ok_or_else(|| {
                                AuthError::BadData(
                                    "SAML SLO XML Signature must cover the root message."
                                        .to_string(),
                                )
                            })?;
                        root = parse_xml_strict(&covered.canonical_xml)?;
                        true
                    }
                    None => false,
                }
            }
        };

        if &*root.namespace_uri != SAML_PROTOCOL_NS {
            return Err(AuthError::BadData(
                "SAML SLO root must be in SAML 2.0 protocol namespace.".to_string(),
            ));
        }

        // As `SamlSingleLogout.getIssuer` and `assertFromProviderToUs`: the
        // message's one Issuer, which must be the provider's.
        let issuers = root.direct_children_ns(SAML2_ASSERTION_NS, "Issuer");
        if issuers.len() > 1 {
            return Err(AuthError::BadData(
                "The SAML sign-out message names more than one Issuer.".to_string(),
            ));
        }
        let issuer = match issuers.first() {
            Some(element) => element.strict_plain_text()?.trim().to_string(),
            None => String::new(),
        };
        if !is_matching_idp_issuer(&issuer, expected_issuer) {
            return Err(AuthError::BadData(
                "The SAML sign-out message is not from this provider's identity provider: its Issuer does not match."
                    .to_string(),
            ));
        }

        // As `SamlSingleLogout.assertFromProviderToUs`: a signed message names
        // the address it was sent to (SAML 2.0 Bindings 3.4.5.2 and 3.5.5.2),
        // so its signature covers where it was meant to go; an unsigned one
        // may leave it out.
        match root
            .attr("Destination")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(dest) if !SamlServiceProvider::is_same_address(dest, expected_slo_url) => {
                return Err(AuthError::BadData(
                    "The SAML sign-out message was sent to another address: its Destination is not this provider's Single Logout URL."
                        .to_string(),
                ));
            }
            None if is_signed => {
                return Err(AuthError::BadData(
                    "The signed SAML sign-out message names no Destination, which a signed message must."
                        .to_string(),
                ));
            }
            _ => {}
        }

        let id = root
            .id_attr()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= MAX_SAML_ID_LEN)
            .ok_or_else(|| AuthError::BadData("SAML SLO message missing valid ID.".to_string()))?
            .to_string();

        match kind {
            SamlLogoutMessageKind::Request => {
                if root.local_name != "LogoutRequest" {
                    return Err(AuthError::BadData(
                        "Expected <LogoutRequest> root element.".to_string(),
                    ));
                }
                if !is_signed {
                    return Err(AuthError::BadData(
                        "Incoming SAML LogoutRequest must be cryptographically signed.".to_string(),
                    ));
                }
                // As `SamlSingleLogout.assertRequestIsForUs`: a request names
                // when it was issued, and is taken only in the minutes after.
                // One with no IssueInstant would end sessions whenever it is
                // replayed, however long after it was signed.
                let skew = ChronoDuration::seconds(CLOCK_SKEW_SECONDS);
                let issue_instant = read_slo_time(&root, "IssueInstant")?;
                if let Some(t) = read_slo_time(&root, "NotOnOrAfter")? {
                    if now >= t + skew {
                        return Err(AuthError::BadData(
                            "The sign-out request has expired.".to_string(),
                        ));
                    }
                }
                let lifetime = ChronoDuration::seconds(SLO_REQUEST_LIFETIME_SECONDS);
                if !issue_instant.is_some_and(|t| now + skew >= t && now < t + lifetime + skew) {
                    return Err(AuthError::BadData(
                        "The sign-out request was not issued in the last few minutes.".to_string(),
                    ));
                }
                // As `SamlSingleLogout.readLogoutRequest`: one person, named
                // by one SAML 2.0 NameID a session could have kept.
                for refused in ["EncryptedID", "BaseID"] {
                    if root.child_elements().any(|c| c.local_name == refused) {
                        return Err(AuthError::BadData(format!(
                            "A sign-out request that names the person by {refused} is not supported."
                        )));
                    }
                }
                let name_ids = root.direct_children_ns(SAML2_ASSERTION_NS, "NameID");
                let name_id = match name_ids.as_slice() {
                    [only] => only.strict_plain_text()?.trim().to_string(),
                    _ => String::new(),
                };
                if !is_usable_sign_out_value(&name_id) {
                    return Err(AuthError::BadData(
                        "The identity provider's sign-out request names no one person.".to_string(),
                    ));
                }
                let mut session_indexes = Vec::new();
                for si in root.direct_children_ns(SAML_PROTOCOL_NS, "SessionIndex") {
                    let t = si.strict_plain_text()?.trim().to_string();
                    if !t.is_empty() {
                        session_indexes.push(t);
                    }
                }
                Ok(Ok(VerifiedLogoutRequest {
                    id,
                    issuer,
                    name_id,
                    session_indexes,
                    relay_state,
                }))
            }
            SamlLogoutMessageKind::Response => {
                if root.local_name != "LogoutResponse" {
                    return Err(AuthError::BadData(
                        "Expected <LogoutResponse> root element.".to_string(),
                    ));
                }
                let in_response_to = root
                    .attr("InResponseTo")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                // As `SamlSingleLogout.assertConfirmsSignOut`: a response
                // confirms a sign-out only when it answers a request
                // OneUptime sent for this provider, while that request
                // waits, and says Success - whether it is signed or not.
                if !Self::is_own_request_id(
                    in_response_to.as_deref(),
                    provider_type,
                    provider_id,
                    sp_signing_key,
                    now,
                ) {
                    return Err(AuthError::BadData(
                        "The sign-out response answers no sign-out request OneUptime sent for this provider, or came too late."
                            .to_string(),
                    ));
                }
                let status_code = logout_status_code(&root);
                if status_code != Some(SAML_STATUS_SUCCESS) {
                    return Err(AuthError::BadData(format!(
                        "The identity provider did not sign the person out: {}.",
                        describe_status_code(status_code)
                    )));
                }
                Ok(Err(VerifiedLogoutResponse {
                    id,
                    is_signed,
                    in_response_to,
                    issuer,
                    status_code: SAML_STATUS_SUCCESS.to_string(),
                }))
            }
        }
    }
}

/// Whether a sign-out value - a Name ID, a SessionIndex - is one a session
/// could have kept: not empty, no space around it, at most 1024 UTF-16 code
/// units, and nothing XML cannot carry (`isUsableSamlSignOutValue`).
fn is_usable_sign_out_value(value: &str) -> bool {
    !value.is_empty()
        && value.encode_utf16().count() <= 1024
        && value == value.trim()
        && !value.chars().any(|c| {
            matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
        })
}

/// The top-level `StatusCode` of a `LogoutResponse`: its one `Status`'s one
/// `StatusCode`, or `None` (`SamlSingleLogout.getStatusCode`).
fn logout_status_code(root: &XmlElement) -> Option<&str> {
    let statuses = root.direct_children_ns(SAML_PROTOCOL_NS, "Status");
    let [status] = statuses.as_slice() else {
        return None;
    };
    let codes = status.direct_children_ns(SAML_PROTOCOL_NS, "StatusCode");
    let [code] = codes.as_slice() else {
        return None;
    };
    code.attr("Value").map(str::trim).filter(|v| !v.is_empty())
}

/// A status code to name in a refusal: only when it looks like one, so a
/// message cannot put its own words there (`SamlSingleLogout.describeStatusCode`).
fn describe_status_code(status_code: Option<&str>) -> &str {
    status_code
        .filter(|code| looks_like_status_code(code))
        .unwrap_or("no status")
}

/// Whether `actual` is the identity provider's Issuer: `expected` exactly
/// (whitespace around either aside, and neither blank), or, for Microsoft
/// Entra ID, the same tenant under any of its hosts - Entra signs
/// assertions as `https://sts.windows.net/<tenant>/` and sign-out messages
/// as `https://login.microsoftonline.com/<tenant>/`
/// (`SamlSingleLogout.isIdentityProviderIssuer`). Case and trailing slashes
/// are part of an Issuer: Keycloak's realms `Acme` and `acme` are two
/// identity providers.
pub fn is_matching_idp_issuer(actual: &str, expected: &str) -> bool {
    let issuer = actual.trim();
    let expected = expected.trim();
    if issuer.is_empty() || expected.is_empty() {
        return false;
    }
    if issuer == expected {
        return true;
    }
    entra_tenant_of(issuer).is_some_and(|tenant| entra_tenant_of(expected) == Some(tenant))
}

/// The tenant an Entra ID issuer names, in lower case: Node's
/// `ENTRA_ISSUER_PATTERN`, `^https://<host>/<guid>/?$` case-insensitively.
fn entra_tenant_of(issuer: &str) -> Option<String> {
    const HOSTS: &[&str] = &[
        "sts.windows.net",
        "login.microsoftonline.com",
        "login.microsoftonline.us",
        "sts.chinacloudapi.cn",
        "login.partner.microsoftonline.cn",
        "login.chinacloudapi.cn",
    ];
    let lower = issuer.to_ascii_lowercase();
    let (host, path) = lower.strip_prefix("https://")?.split_once('/')?;
    let tenant = path.strip_suffix('/').unwrap_or(path);
    let is_guid = tenant.len() == 36
        && tenant.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    (HOSTS.contains(&host) && is_guid).then(|| tenant.to_string())
}

pub(super) fn inflate_bounded(deflated: &[u8], max_bytes: usize) -> Result<String, AuthError> {
    let mut decoder = DeflateDecoder::new(deflated);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = decoder.read(&mut chunk).map_err(|_| {
            AuthError::BadData("Failed to inflate SAML Redirect payload.".to_string())
        })?;
        if n == 0 {
            break;
        }
        if buf.len().saturating_add(n) > max_bytes {
            return Err(AuthError::BadData(
                "Inflated SAML message exceeds 64 KiB limit.".to_string(),
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8(buf)
        .map_err(|_| AuthError::BadData("Inflated SAML message is not valid UTF-8.".to_string()))
}

pub(super) fn percent_decode(raw: &str) -> Result<String, AuthError> {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| AuthError::BadData("Invalid percent-encoding in SAML query.".to_string()))
}

/// Returns the PEM certificate stripped to raw base64 (useful for `<ds:X509Certificate>` fixtures).
#[cfg(any(test, feature = "testing"))]
pub fn cert_pem_to_raw_b64(pem: &str) -> Result<String, AuthError> {
    let der = decode_pem_certificate_der(pem)?;
    Ok(STANDARD.encode(der))
}
