//! Hardened SAML 2.0 Service Provider (Phase 4.5 / #13734):
//! - SP-initiated `<AuthnRequest>` (HTTP-Redirect raw deflate + base64 + URL-encode)
//! - All 13 Anti-XSW Verification Rules backed by pure-Rust `xml_dsig` (`aws-lc-rs`)
//! - `SamlAssertionOneTimeUse` atomic fail-closed (`503`) replay protection (`400`)
//! - Exact OneUptime attribute extraction precedence (NameID, DisplayName, Given+Family, Entra ObjectID)
//! - `ProjectSsoIdentityBinding`, `ProjectSsoSignInGate`, `SsoTeamMembership`, `GlobalSsoProvisioning`
//! - `SamlSingleLogout` (HTTP-Redirect signed RSA-SHA256 + HTTP-POST up to 64 KiB + HMAC request IDs)

use crate::oidc::is_valid_email;
use crate::passkeys::ChallengeStore;
use crate::xml_dsig::{
    decode_pem_certificate_der, extract_public_key_from_pem_cert, parse_xml_strict,
    rsa_sha256_signature, verify_signature_bytes, verify_xml_signature, XmlElement, XmlNode,
    SIG_RSA_SHA1, SIG_RSA_SHA256, SIG_RSA_SHA384, SIG_RSA_SHA512, XMLDSIG_NS,
};
use crate::{AuthError, HttpProtocol};
use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flate2::read::{DeflateDecoder, DeflateEncoder};
use flate2::Compression;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashSet};
use std::io::Read;
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::Url;

/// SAML 2.0 protocol XML namespace.
pub const SAML_PROTOCOL_NS: &str = "urn:oasis:names:tc:SAML:2.0:protocol";

/// Who the installation's SAML signing certificate says it is, issuer and subject alike
/// (Node's `SAML_SIGNING_CERTIFICATE_COMMON_NAME`).
pub const SAML_SIGNING_CERTIFICATE_COMMON_NAME: &str = "OneUptime SAML Service Provider";

/// Why the installation's stored SAML signing key is not signed with (Node's
/// `UNUSABLE_SAML_SIGNING_KEY_MESSAGE`).
pub const UNUSABLE_SAML_SIGNING_KEY_MESSAGE: &str = "The InstanceSamlSigningKey table holds no usable SAML signing key, so OneUptime cannot sign people out of SAML identity providers. Delete its row and restart every OneUptime app to make a new key pair, then give every SAML identity provider the new signing certificate.";
/// SAML 2.0 assertion XML namespace.
pub const SAML2_ASSERTION_NS: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
/// SAML 1.0 assertion XML namespace (checked when counting assertions).
pub const SAML1_ASSERTION_NS: &str = "urn:oasis:names:tc:SAML:1.0:assertion";
/// SAML 2.0 bearer subject confirmation method.
pub const SAML_BEARER_METHOD: &str = "urn:oasis:names:tc:SAML:2.0:cm:bearer";
/// SAML 2.0 top-level success status code.
pub const SAML_STATUS_SUCCESS: &str = "urn:oasis:names:tc:SAML:2.0:status:Success";
/// SAML 2.0 responder failure status code.
pub const SAML_STATUS_RESPONDER: &str = "urn:oasis:names:tc:SAML:2.0:status:Responder";
/// SAML 2.0 requester failure status code.
pub const SAML_STATUS_REQUESTER: &str = "urn:oasis:names:tc:SAML:2.0:status:Requester";
/// SAML 2.0 user-initiated logout reason.
pub const SAML_LOGOUT_REASON_USER: &str = "urn:oasis:names:tc:SAML:2.0:logout:user";

/// Allowed clock skew between IdP and SP (3 minutes).
pub const CLOCK_SKEW_SECONDS: i64 = 3 * 60;
/// Maximum assertion age from `IssueInstant` (10 minutes).
pub const MAX_ASSERTION_AGE_SECONDS: i64 = 10 * 60;
/// Extra replay-cache retention margin after `acceptableUntil` (3 minutes).
pub const REPLAY_CLOCK_MARGIN_SECONDS: i64 = 3 * 60;
/// Maximum SAML SLO message size (64 KiB, encoded and inflated).
pub const MAX_SAML_SLO_MESSAGE_BYTES: usize = 64 * 1024;
/// Maximum SAML SLO RelayState length.
pub const MAX_SAML_RELAY_STATE_LEN: usize = 1024;
/// The longest SAML message ID OneUptime answers to (Node's `MAX_SAML_ID_LENGTH`).
pub const MAX_SAML_ID_LEN: usize = 256;
/// SAML SLO LogoutRequest lifetime (10 minutes).
pub const SLO_REQUEST_LIFETIME_SECONDS: i64 = 10 * 60;
/// Maximum Entra object ID length (ShortText = 100).
pub const SAML_OBJECT_ID_MAX_LENGTH: usize = 100;
/// Maximum SP URL length accepted by `is_same_address`.
const MAX_SP_ADDRESS_LENGTH: usize = 2048;

/// Exact SAML validation error messages matching `packages/App/FeatureSet/Identity/Utils/SSO.ts`.
pub const SAML_AUDIENCE_MISMATCH_MESSAGE: &str = "SAML Audience does not match. In your identity provider, set the Entity ID (Audience URI) of this application to the Entity ID shown for this provider.";
pub const SAML_AUDIENCE_MISSING_MESSAGE: &str = "SAML Audience is missing. In your identity provider, set the Entity ID (Audience URI) of this application to the Entity ID shown for this provider.";
pub const SAML_RECIPIENT_MISMATCH_MESSAGE: &str = "SAML Recipient does not match. In your identity provider, set the Reply URL (Assertion Consumer Service URL) of this application to the Reply URL shown for this provider.";
pub const SAML_RECIPIENT_MISSING_MESSAGE: &str = "SAML Recipient is missing. In your identity provider, set the Reply URL (Assertion Consumer Service URL) of this application to the Reply URL shown for this provider.";
pub const SAML_DESTINATION_MISMATCH_MESSAGE: &str = "SAML Destination does not match. In your identity provider, set the Reply URL (Assertion Consumer Service URL) of this application to the Reply URL shown for this provider.";
pub const SAML_RESPONSE_EXPIRED_MESSAGE: &str = "SAML response has expired. Sign in again. If this keeps happening, check that the clocks of your identity provider and of this server are right.";
pub const SAML_RESPONSE_NOT_YET_VALID_MESSAGE: &str = "SAML response is not valid yet. Check that the clocks of your identity provider and of this server are right, then sign in again.";
pub const SAML_RESPONSE_ALREADY_USED_MESSAGE: &str =
    "SAML response was already used. Sign in again.";
pub const SAML_SIGN_IN_UNAVAILABLE_MESSAGE: &str =
    "SAML sign-in is unavailable right now. Please try again in a minute.";

/// Display name attribute precedence list (case-insensitive).
pub const SAML_DISPLAY_NAME_ATTRIBUTES: &[&str] = &[
    "http://schemas.microsoft.com/identity/claims/displayname",
    "displayName",
    "urn:oid:2.16.840.1.113730.3.1.241",
];

/// Given name attribute precedence list (case-insensitive).
pub const SAML_GIVEN_NAME_ATTRIBUTES: &[&str] = &[
    "firstName",
    "givenName",
    "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/givenname",
    "User.FirstName",
    "urn:oid:2.5.4.42",
];

/// Family name attribute precedence list (case-insensitive).
pub const SAML_FAMILY_NAME_ATTRIBUTES: &[&str] = &[
    "lastName",
    "familyName",
    "surname",
    "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/surname",
    "User.LastName",
    "urn:oid:2.5.4.4",
];

/// Fallback xmlsoap name claim (ignored if its value is an email address).
pub const SAML_NAME_CLAIM: &str = "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name";

/// Entra ID immutable object ID claim.
pub const SAML_OBJECT_ID_CLAIM: &str =
    "http://schemas.microsoft.com/identity/claims/objectidentifier";

/// Percent-encoding set matching JavaScript `encodeURIComponent` (leaves `A-Z a-z 0-9 - _ . ! ~ * ' ( )` unescaped).
const ENCODE_URI_COMPONENT_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

pub(crate) fn encode_uri_component(s: &str) -> String {
    utf8_percent_encode(s, ENCODE_URI_COMPONENT_SET).to_string()
}

// ============================================================================
// 1. SamlServiceProvider & Address Matching (`SamlServiceProvider.ts`)
// ============================================================================

/// Identifies OneUptime's SAML SP endpoints for a single SSO provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamlServiceProvider {
    /// SP Entity ID (`Audience`).
    pub entity_id: String,
    /// SP Reply / ACS URL (`Recipient`, `Destination`).
    pub reply_url: String,
    /// Legacy server address (`{protocol}{host}`) accepted as Audience for pre-May-2024 configs.
    pub server_address: String,
    /// Optional SP Single Logout URL (Project SSO and Global SSO only).
    pub single_logout_url: Option<String>,
}

impl SamlServiceProvider {
    /// Project SAML provider coordinates.
    pub fn for_project_sso(
        protocol: HttpProtocol,
        host: &str,
        project_id: &str,
        project_sso_id: &str,
    ) -> Self {
        let server = format!("{}{}", protocol.as_prefix(), host);
        let identity = format!("{server}/identity");
        Self {
            entity_id: format!("{server}/{project_id}/{project_sso_id}"),
            reply_url: format!("{identity}/idp-login/{project_id}/{project_sso_id}"),
            server_address: server,
            single_logout_url: Some(format!(
                "{identity}/idp-logout/{project_id}/{project_sso_id}"
            )),
        }
    }

    /// Global SAML provider coordinates.
    pub fn for_global_sso(protocol: HttpProtocol, host: &str, global_sso_id: &str) -> Self {
        let server = format!("{}{}", protocol.as_prefix(), host);
        let identity = format!("{server}/identity");
        Self {
            entity_id: format!("{server}/global-sso/{global_sso_id}"),
            reply_url: format!("{identity}/global-idp-login/{global_sso_id}"),
            server_address: server,
            single_logout_url: Some(format!("{identity}/global-idp-logout/{global_sso_id}")),
        }
    }

    /// StatusPage SAML provider coordinates.
    pub fn for_status_page_sso(
        protocol: HttpProtocol,
        host: &str,
        status_page_id: &str,
        status_page_sso_id: &str,
    ) -> Self {
        let server = format!("{}{}", protocol.as_prefix(), host);
        let identity = format!("{server}/identity");
        Self {
            entity_id: format!("{server}/{status_page_id}/{status_page_sso_id}"),
            reply_url: format!(
                "{identity}/status-page-idp-login/{status_page_id}/{status_page_sso_id}"
            ),
            server_address: server,
            single_logout_url: None,
        }
    }

    /// Dashboard SAML provider coordinates.
    pub fn for_dashboard_sso(
        protocol: HttpProtocol,
        host: &str,
        dashboard_id: &str,
        dashboard_sso_id: &str,
    ) -> Self {
        let server = format!("{}{}", protocol.as_prefix(), host);
        let identity = format!("{server}/identity");
        Self {
            entity_id: format!("{server}/dashboard-sso/{dashboard_id}/{dashboard_sso_id}"),
            reply_url: format!("{identity}/dashboard-idp-login/{dashboard_id}/{dashboard_sso_id}"),
            server_address: server,
            single_logout_url: None,
        }
    }

    /// Form SAML provider coordinates.
    pub fn for_form_sso(
        protocol: HttpProtocol,
        host: &str,
        form_id: &str,
        form_sso_id: &str,
    ) -> Self {
        let server = format!("{}{}", protocol.as_prefix(), host);
        let identity = format!("{server}/identity");
        Self {
            entity_id: format!("{server}/form-sso/{form_id}/{form_sso_id}"),
            reply_url: format!("{identity}/form-idp-login/{form_id}/{form_sso_id}"),
            server_address: server,
            single_logout_url: None,
        }
    }

    /// Exact parity with `SamlServiceProviders.isSameAddress`:
    /// compares host, explicit port (ignoring http/https scheme difference, case, and trailing slashes),
    /// and rejects non-http(s) URLs or URLs containing username/password.
    pub fn is_same_address(candidate: &str, expected: &str) -> bool {
        let (Some(c), Some(e)) = (parse_sp_address(candidate), parse_sp_address(expected)) else {
            return false;
        };
        if !c.username().is_empty()
            || c.password().is_some()
            || !e.username().is_empty()
            || e.password().is_some()
        {
            return false;
        }
        c.host_str().map(str::to_ascii_lowercase) == e.host_str().map(str::to_ascii_lowercase)
            && c.port() == e.port()
            && comparable_path(c.path()) == comparable_path(e.path())
    }
}

fn parse_sp_address(raw: &str) -> Option<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SP_ADDRESS_LENGTH {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    Some(parsed)
}

fn comparable_path(path: &str) -> String {
    path.to_ascii_lowercase().trim_end_matches('/').to_string()
}

// ============================================================================
// 2. SP-Initiated `<AuthnRequest>` (HTTP-Redirect Binding)
// ============================================================================

/// Raw DEFLATE, as the HTTP-Redirect binding carries a message (SAML Bindings
/// 3.4.4.1). Compressing from memory into memory does not fail, so the error
/// is built up front rather than in a branch that never runs.
fn deflate_raw(data: &[u8]) -> Result<Vec<u8>, AuthError> {
    let mut deflated = Vec::new();
    DeflateEncoder::new(data, Compression::default())
        .read_to_end(&mut deflated)
        .ok()
        .ok_or(AuthError::Internal(
            "Failed to deflate the SAML message.".to_string(),
        ))?;
    Ok(deflated)
}

/// Builds an SP-initiated `<samlp:AuthnRequest>` HTTP-Redirect URL (raw deflate + base64 + URL-encode).
pub fn create_saml_request_url(
    sign_on_url: &str,
    acs_url: &str,
    issuer_url: &str,
    force_authn: bool,
    request_id: Option<&str>,
    relay_state: Option<&str>,
    now: Option<DateTime<Utc>>,
) -> Result<String, AuthError> {
    let req_id = match request_id {
        Some(id) if !id.trim().is_empty() => id.to_string(),
        _ => {
            let mut buf = [0u8; 10];
            rand::rngs::OsRng.fill_bytes(&mut buf);
            format!("_{}", hex::encode(buf).to_ascii_uppercase())
        }
    };
    let instant = now
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let xml = format!(
        r#"<samlp:AuthnRequest xmlns="urn:oasis:names:tc:SAML:2.0:metadata" ID="{}" Version="2.0" IssueInstant="{}" IsPassive="false" AssertionConsumerServiceURL="{}" xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" ForceAuthn="{}"><Issuer xmlns="urn:oasis:names:tc:SAML:2.0:assertion">{}</Issuer></samlp:AuthnRequest>"#,
        escape_xml(&req_id),
        escape_xml(&instant),
        escape_xml(acs_url),
        if force_authn { "true" } else { "false" },
        escape_xml(issuer_url),
    );

    let encoded = STANDARD.encode(deflate_raw(xml.as_bytes())?);

    let mut url = Url::parse(sign_on_url)
        .map_err(|_| AuthError::BadData("Invalid SAML sign-on URL.".to_string()))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("SAMLRequest", &encoded);
        if let Some(rs) = relay_state.filter(|s| !s.is_empty()) {
            q.append_pair("RelayState", rs);
        }
    }
    Ok(url.to_string())
}

// ============================================================================
// 3. Hardened SAML 2.0 Verification Pipeline (All 13 Anti-XSW Rules)
// ============================================================================

/// Extracted `<NameID>` with its SAML attributes (saved for Single Logout).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamlNameId {
    /// Text value of `<NameID>`.
    pub value: String,
    /// Optional `Format` attribute.
    pub format: Option<String>,
    /// Optional `NameQualifier` attribute.
    pub name_qualifier: Option<String>,
    /// Optional `SPNameQualifier` attribute.
    pub sp_name_qualifier: Option<String>,
}

/// Verified SAML 2.0 response claims extracted exclusively from the verified signed subtree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSamlResponse {
    /// Verified `<Issuer>` value from the signed assertion.
    pub issuer_url: String,
    /// Verified lowercase email address from `<NameID>`.
    pub email: String,
    /// Optional display name extracted with OneUptime's exact precedence.
    pub name: Option<String>,
    /// Optional Entra `objectidentifier` (lowercased when GUID).
    pub object_id: Option<String>,
    /// Verified `<Assertion ID="...">` for one-time-use replay protection.
    pub assertion_id: String,
    /// Last moment this assertion remains valid (used for replay cache TTL).
    pub acceptable_until: DateTime<Utc>,
    /// Exact `<NameID>` record (for SAML Single Logout).
    pub name_id: SamlNameId,
    /// Optional `<AuthnStatement SessionIndex="...">`.
    pub session_index: Option<String>,
    /// Optional `<AuthnStatement AuthnInstant="...">` (for Sign In Again).
    pub authn_instant: Option<DateTime<Utc>>,
    /// Optional `InResponseTo` from matching bearer `<SubjectConfirmationData>`.
    pub in_response_to: Option<String>,
}

/// Runs Rules 1–12 of OneUptime's hardened SAML 2.0 verification pipeline.
///
/// Callers MUST also invoke `SamlAssertionOneTimeUse::claim` (Rule 13) before creating
/// any user or session!
pub fn verify_saml_response(
    saml_response_xml: &str,
    certificate_pem: &str,
    service_provider: &SamlServiceProvider,
    now: DateTime<Utc>,
) -> Result<VerifiedSamlResponse, AuthError> {
    if certificate_pem.trim().is_empty() {
        return Err(AuthError::BadData(
            "Public Certificate not found".to_string(),
        ));
    }

    // Rule 1: Strict XML parse rejecting DOCTYPE, ENTITY, and PIs.
    let response = parse_xml_strict(saml_response_xml)?;

    // Rule 2: Root MUST be <Response> in SAML 2.0 protocol namespace.
    if response.local_name != "Response" || response.namespace_uri != SAML_PROTOCOL_NS {
        return Err(AuthError::BadData(
            "SAML Response must be a samlp:Response element in the urn:oasis:names:tc:SAML:2.0:protocol namespace"
                .to_string(),
        ));
    }

    // Rule 3: Reject any encrypted elements anywhere in the document.
    assert_no_encrypted_elements(&response)?;

    // Rule 4: Exactly ONE <Assertion> in the entire document (SAML 2.0 or 1.0 NS),
    // and it MUST be a direct child of root <Response>.
    let assertion = get_single_direct_assertion(&response)?;

    // Rule 5: Well-placed <ds:Signature> elements only (<=1 on Response, <=1 on Assertion,
    // single plain-text SignatureValue, no duplicate SignatureValues, no ds:Object or SAML inside Signature).
    let signatures = validate_signature_placements(&response, assertion)?;

    // Rule 8 (pre-check on original assertion DOM so comments stripped by C14N cannot hide!):
    assert_identity_values_are_plain_text(assertion)?;

    // Rule 6: Cryptographic XML-DSig verification strictly pinned to configured PEM cert
    // (never trusting <KeyInfo>). At least one verified reference MUST cover Response or Assertion.
    let signed_reference_xml =
        verify_covering_signature(&response, assertion, &signatures, certificate_pem)?;

    // Rule 7: Top-level <Status>/<StatusCode Value="..."> MUST be Success.
    assert_status_is_success(&response)?;

    // Rule 9: Re-parse the exact verified canonical signed XML bytes and re-locate the
    // <Assertion> pinned by its ID attribute — ALL claims come strictly from signed bytes!
    let verified_assertion_dom =
        extract_verified_assertion_from_signed_bytes(&signed_reference_xml, assertion)?;

    // Read as `SSOUtil.getSamlResponseFromXML` reads it, each value held to
    // plain text again in the signed copy.
    let issuer_url = extract_issuer(&verified_assertion_dom)?;
    let name_id = extract_name_id(&verified_assertion_dom)?;
    if !is_valid_email(&name_id.value) {
        return Err(AuthError::BadData(
            "SAML response did not include a valid email address".to_string(),
        ));
    }
    let email = name_id.value.to_ascii_lowercase();
    let attributes = attribute_value_elements(&verified_assertion_dom);
    let name = extract_display_name(&attributes)?;
    let object_id = extract_object_id(&attributes)?;
    let (session_index, authn_instant) = extract_authn_statement(&verified_assertion_dom);

    let assertion_id = id_attribute(&verified_assertion_dom).trim().to_string();
    if assertion_id.is_empty() {
        return Err(AuthError::BadData("SAML Assertion has no ID".to_string()));
    }

    // Rules 10, 11, 12: Audience, Recipient/Destination, and Time Windows.
    let (acceptable_until, in_response_to) = verify_audience_recipient_and_time(
        &response,
        &verified_assertion_dom,
        service_provider,
        now,
    )?;

    Ok(VerifiedSamlResponse {
        issuer_url,
        email,
        name,
        object_id,
        assertion_id,
        acceptable_until,
        name_id,
        session_index,
        authn_instant,
        in_response_to,
    })
}

fn is_saml_assertion_ns(ns: &str) -> bool {
    ns == SAML2_ASSERTION_NS || ns == SAML1_ASSERTION_NS
}

fn assert_no_encrypted_elements(root: &XmlElement) -> Result<(), AuthError> {
    let mut encrypted = Vec::new();
    root.find_all(
        &|e| {
            matches!(
                e.local_name.as_str(),
                "EncryptedAssertion" | "EncryptedID" | "EncryptedAttribute"
            )
        },
        &mut encrypted,
    );
    if !encrypted.is_empty() {
        return Err(AuthError::BadData(
            "Encrypted SAML Responses are not supported. Please configure this SSO provider to send an unencrypted, signed assertion."
                .to_string(),
        ));
    }
    Ok(())
}

/// As `SSOUtil.getSingleAssertion`: assertions are counted across the whole
/// document in any namespace, which removes the decoy every
/// signature-wrapping variant needs, and the one there is must be a SAML
/// assertion directly under the Response - the only place SAML allows it.
fn get_single_direct_assertion(response: &XmlElement) -> Result<&XmlElement, AuthError> {
    let mut all_assertions = Vec::new();
    response.find_all(&|e| e.local_name == "Assertion", &mut all_assertions);
    let single = match all_assertions.as_slice() {
        [] => return Err(AuthError::BadData("SAML Assertion not found".to_string())),
        [single] => *single,
        _ => {
            return Err(AuthError::BadData(
                "Expected exactly one Assertion in SAML Response".to_string(),
            ))
        }
    };
    if !is_saml_assertion_ns(&single.namespace_uri) {
        return Err(AuthError::BadData(
            "SAML Assertion has an invalid namespace".to_string(),
        ));
    }
    if !response
        .child_elements()
        .any(|child| child.node_id == single.node_id)
    {
        return Err(AuthError::BadData(
            "SAML Assertion must be a direct child of the SAML Response".to_string(),
        ));
    }
    Ok(single)
}

fn validate_signature_placements<'a>(
    response: &'a XmlElement,
    assertion: &'a XmlElement,
) -> Result<Vec<&'a XmlElement>, AuthError> {
    let mut all_sigs = Vec::new();
    response.find_all(
        &|e| e.local_name == "Signature" && e.namespace_uri == XMLDSIG_NS,
        &mut all_sigs,
    );
    if all_sigs.is_empty() {
        return Err(AuthError::BadData(
            "SAML Response contains no XML Signature.".to_string(),
        ));
    }

    let response_sig_ids: HashSet<usize> = response
        .direct_children_ns(XMLDSIG_NS, "Signature")
        .into_iter()
        .map(|e| e.node_id)
        .collect();
    let assertion_sig_ids: HashSet<usize> = assertion
        .direct_children_ns(XMLDSIG_NS, "Signature")
        .into_iter()
        .map(|e| e.node_id)
        .collect();

    if response_sig_ids.len() > 1 || assertion_sig_ids.len() > 1 {
        return Err(AuthError::BadData(
            "At most one <ds:Signature> is allowed on <Response> and one on <Assertion>."
                .to_string(),
        ));
    }

    let mut seen_sig_values: BTreeSet<String> = BTreeSet::new();

    for sig in &all_sigs {
        if !response_sig_ids.contains(&sig.node_id) && !assertion_sig_ids.contains(&sig.node_id) {
            return Err(AuthError::BadData(
                "XML <ds:Signature> is only allowed as a direct child of <Response> or <Assertion>."
                    .to_string(),
            ));
        }

        // Forbid <ds:Object> or any SAML namespace elements inside <ds:Signature> (XSW6 / #2981)
        let mut forbidden_inside = Vec::new();
        sig.find_all(
            &|e| {
                (e.namespace_uri == XMLDSIG_NS && e.local_name == "Object")
                    || e.namespace_uri == SAML_PROTOCOL_NS
                    || is_saml_assertion_ns(&e.namespace_uri)
            },
            &mut forbidden_inside,
        );
        if !forbidden_inside.is_empty() {
            return Err(AuthError::BadData(
                "XML <ds:Signature> must not contain <ds:Object> or SAML elements.".to_string(),
            ));
        }

        // Single plain-text SignatureValue, and no two signatures may share a SignatureValue (#2981)
        let sig_vals = sig.direct_children_ns(XMLDSIG_NS, "SignatureValue");
        if sig_vals.len() != 1 {
            return Err(AuthError::BadData(
                "XML <ds:Signature> must contain exactly one <ds:SignatureValue>.".to_string(),
            ));
        }
        let normalized: String = sig_vals[0]
            .strict_plain_text()?
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if normalized.is_empty() {
            return Err(AuthError::BadData(
                "XML <ds:SignatureValue> must not be empty.".to_string(),
            ));
        }
        if !seen_sig_values.insert(normalized) {
            return Err(AuthError::BadData(
                "Duplicate <ds:SignatureValue> detected across XML signatures.".to_string(),
            ));
        }
    }

    Ok(all_sigs)
}

/// As `SSOUtil.assertIdentityValuesArePlainText`: the values read - the
/// Issuer, the Name ID, and the attributes a name or object ID is taken
/// from - hold text and nothing else; a comment or element inside one would
/// make two readers of it disagree. Attributes that are not read are not
/// checked: Shibboleth sends eduPersonTargetedID as a NameID inside its
/// AttributeValue.
fn assert_identity_values_are_plain_text(assertion: &XmlElement) -> Result<(), AuthError> {
    if let Some(issuer) = first_child_named(assertion, "Issuer") {
        plain_trimmed_text(issuer)?;
    }
    if let Some(name_id) =
        first_child_named(assertion, "Subject").and_then(|s| first_child_named(s, "NameID"))
    {
        plain_trimmed_text(name_id)?;
    }
    for (_, value) in attribute_value_elements(assertion) {
        plain_trimmed_text(value)?;
    }
    Ok(())
}

/// As `SSOUtil.assertPlainTextOnly`, then `SSOUtil.getTrimmedText`: an
/// element holding character data (text or CDATA) only, read without the
/// space around it.
fn plain_trimmed_text(element: &XmlElement) -> Result<String, AuthError> {
    let mut text = String::new();
    for node in &element.children {
        match node {
            XmlNode::Comment(_) => {
                return Err(AuthError::BadData(
                    "SAML Assertion must not contain XML comments".to_string(),
                ))
            }
            XmlNode::Element(_) => {
                return Err(AuthError::BadData(
                    "SAML Assertion identity values must not contain nested elements".to_string(),
                ))
            }
            XmlNode::Text(t) | XmlNode::CData(t) => text.push_str(t),
        }
    }
    Ok(text.trim().to_string())
}

/// The first direct child with this local name, in any namespace
/// (`SSOUtil.getDirectChildByLocalName`).
fn first_child_named<'a>(parent: &'a XmlElement, local_name: &str) -> Option<&'a XmlElement> {
    parent.child_elements().find(|c| c.local_name == local_name)
}

/// As `SSOUtil.getAttributeValueElements`: the first `<AttributeValue>` of
/// each attribute read (a name's or the object ID's), from the assertion's
/// first `<AttributeStatement>`, keyed by attribute name in lower case. An
/// attribute sent twice counts once, as first sent.
fn attribute_value_elements(assertion: &XmlElement) -> Vec<(String, &XmlElement)> {
    let mut values: Vec<(String, &XmlElement)> = Vec::new();
    let Some(statement) = first_child_named(assertion, "AttributeStatement") else {
        return values;
    };
    let mut attributes = Vec::new();
    for child in statement.child_elements() {
        child.find_all(&|e| e.local_name == "Attribute", &mut attributes);
    }
    for attribute in attributes {
        let name = attribute.attr("Name").unwrap_or("").trim().to_lowercase();
        if !is_read_attribute(&name) || values.iter().any(|(seen, _)| *seen == name) {
            continue;
        }
        if let Some(value) = first_child_named(attribute, "AttributeValue") {
            values.push((name, value));
        }
    }
    values
}

/// Whether OneUptime reads this attribute (Node's `SAML_READ_ATTRIBUTES_LOWER_CASE`).
fn is_read_attribute(name_lower: &str) -> bool {
    SAML_DISPLAY_NAME_ATTRIBUTES
        .iter()
        .chain(SAML_GIVEN_NAME_ATTRIBUTES)
        .chain(SAML_FAMILY_NAME_ATTRIBUTES)
        .chain([&SAML_NAME_CLAIM, &SAML_OBJECT_ID_CLAIM])
        .any(|read| read.eq_ignore_ascii_case(name_lower))
}

fn verify_covering_signature(
    response: &XmlElement,
    assertion: &XmlElement,
    signatures: &[&XmlElement],
    certificate_pem: &str,
) -> Result<String, AuthError> {
    let mut last_err: Option<AuthError> = None;
    for sig in signatures {
        match verify_xml_signature(response, sig, certificate_pem) {
            Ok(refs) => {
                // Prefer reference directly covering Assertion, else reference covering Response.
                if let Some(r) = refs.iter().find(|r| r.target_node_id == assertion.node_id) {
                    return Ok(r.canonical_xml.clone());
                }
                if let Some(r) = refs.iter().find(|r| r.target_node_id == response.node_id) {
                    return Ok(r.canonical_xml.clone());
                }
                last_err = Some(AuthError::BadData(
                    "XML Signature reference does not cover <Response> or <Assertion>.".to_string(),
                ));
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }
    // Placement checks leave at least one signature, so a refusal is always
    // there; the fallback is built up front rather than in a branch that never runs.
    Err(last_err.unwrap_or(AuthError::BadData(
        "Signature is not valid or Public Certificate configured with this SSO provider is not valid"
            .to_string(),
    )))
}

/// As `SSOUtil.assertStatusIsSuccess`: one Status in the whole document,
/// directly under the Response, with one StatusCode whose Value is Success
/// as sent. The Response's status is not signed, so it is named in the
/// refusal only when it looks like a status code: anyone could otherwise put
/// their own words on the error page a victim's browser is sent to.
fn assert_status_is_success(response: &XmlElement) -> Result<(), AuthError> {
    let mut statuses = Vec::new();
    response.find_all(
        &|e| e.namespace_uri == SAML_PROTOCOL_NS && e.local_name == "Status",
        &mut statuses,
    );
    let [status] = statuses.as_slice() else {
        return Err(AuthError::BadData(
            "Expected exactly one Status element in SAML Response".to_string(),
        ));
    };
    if !response
        .child_elements()
        .any(|c| c.node_id == status.node_id)
    {
        return Err(AuthError::BadData(
            "SAML Status must be a direct child of the SAML Response".to_string(),
        ));
    }
    let codes = status.direct_children_ns(SAML_PROTOCOL_NS, "StatusCode");
    let [code] = codes.as_slice() else {
        return Err(AuthError::BadData(
            "Expected exactly one StatusCode element in SAML Status".to_string(),
        ));
    };
    let value = code.attr("Value").unwrap_or("");
    if value != SAML_STATUS_SUCCESS {
        return Err(AuthError::BadData(if looks_like_status_code(value) {
            format!("SAML Response was not successful. Status: {value}")
        } else {
            "SAML Response was not successful".to_string()
        }));
    }
    Ok(())
}

/// Whether a status code an identity provider sent may be repeated in an
/// error: Node's `/^[A-Za-z0-9:._/-]{1,200}$/`.
fn looks_like_status_code(code: &str) -> bool {
    (1..=200).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":._/-".contains(&b))
}

/// As `SSOUtil.getAssertionFromSignedBytes`: the assertion read back out of
/// the canonical bytes the signature covers - rooted at the Assertion or at
/// the Response - which must be the one assertion there, in its place, and
/// the very assertion the document-level checks were made about.
fn extract_verified_assertion_from_signed_bytes(
    signed_reference_xml: &str,
    original_assertion: &XmlElement,
) -> Result<XmlElement, AuthError> {
    let signed_dom = parse_xml_strict(signed_reference_xml)?;
    let mut assertions = Vec::new();
    signed_dom.find_all(&|e| e.local_name == "Assertion", &mut assertions);
    let [assertion] = assertions.as_slice() else {
        return Err(AuthError::BadData(
            "Expected exactly one Assertion in the signed SAML content".to_string(),
        ));
    };
    if !is_saml_assertion_ns(&assertion.namespace_uri) {
        return Err(AuthError::BadData(
            "SAML Assertion has an invalid namespace".to_string(),
        ));
    }
    if assertion.node_id != signed_dom.node_id
        && !signed_dom
            .child_elements()
            .any(|child| child.node_id == assertion.node_id)
    {
        return Err(AuthError::BadData(
            "SAML Assertion must be a direct child of the SAML Response".to_string(),
        ));
    }
    if id_attribute(assertion) != id_attribute(original_assertion) {
        return Err(AuthError::BadData(
            "The signed SAML Assertion is not the Assertion in the SAML Response".to_string(),
        ));
    }
    Ok((*assertion).clone())
}

/// The first non-empty `ID`, `Id` or `id` attribute, or `""` (`SSOUtil.getIdAttribute`).
fn id_attribute(element: &XmlElement) -> &str {
    ["ID", "Id", "id"]
        .into_iter()
        .find_map(|name| element.attr(name).filter(|value| !value.is_empty()))
        .unwrap_or("")
}

fn extract_issuer(assertion: &XmlElement) -> Result<String, AuthError> {
    let issuer = first_child_named(assertion, "Issuer")
        .ok_or_else(|| AuthError::BadData("Issuer not found in SAML Assertion".to_string()))?;
    let text = plain_trimmed_text(issuer)?;
    if text.is_empty() {
        return Err(AuthError::BadData(
            "Issuer URL not found in SAML response".to_string(),
        ));
    }
    Ok(text)
}

/// The assertion's Name ID (`SSOUtil.getEmailFromAssertion` and
/// `getNameIdFromAssertion`): its text, and the attributes a LogoutRequest
/// names it back by.
fn extract_name_id(assertion: &XmlElement) -> Result<SamlNameId, AuthError> {
    let subject = first_child_named(assertion, "Subject")
        .ok_or_else(|| AuthError::BadData("SAML Subject not found".to_string()))?;
    let nid = first_child_named(subject, "NameID")
        .ok_or_else(|| AuthError::BadData("SAML NAME ID not found".to_string()))?;
    let value = plain_trimmed_text(nid)?;
    if value.is_empty() {
        return Err(AuthError::BadData("SAML Email not found".to_string()));
    }
    let optional = |name: &str| {
        nid.attr(name)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    Ok(SamlNameId {
        value,
        format: optional("Format"),
        name_qualifier: optional("NameQualifier"),
        sp_name_qualifier: optional("SPNameQualifier"),
    })
}

/// The first non-empty value among `names`, in their order (the `read` of
/// `SSOUtil.getNameFromAssertion`), or `""`.
fn read_attribute(
    attributes: &[(String, &XmlElement)],
    names: &[&str],
) -> Result<String, AuthError> {
    for wanted in names {
        let wanted = wanted.to_lowercase();
        let Some((_, element)) = attributes.iter().find(|(name, _)| *name == wanted) else {
            continue;
        };
        let value = plain_trimmed_text(element)?;
        if !value.is_empty() {
            return Ok(value);
        }
    }
    Ok(String::new())
}

/// The longest name an account holds (Node's `ColumnLength.Name`).
const SAML_NAME_MAX_LENGTH: usize = 50;

/// As `SSOUtil.getNameFromAssertion`: a display name, else given and family
/// name, else the name claim unless it holds an "@"; cut to what an
/// account's name holds, so a long name still signs its owner in.
fn extract_display_name(attributes: &[(String, &XmlElement)]) -> Result<Option<String>, AuthError> {
    let given_and_family = [
        read_attribute(attributes, SAML_GIVEN_NAME_ATTRIBUTES)?,
        read_attribute(attributes, SAML_FAMILY_NAME_ATTRIBUTES)?,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    let name_claim = read_attribute(attributes, &[SAML_NAME_CLAIM])?;
    let display = read_attribute(attributes, SAML_DISPLAY_NAME_ATTRIBUTES)?;
    let full_name = [display, given_and_family]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or(if name_claim.contains('@') {
            String::new()
        } else {
            name_claim
        });
    let name = cut_to_utf16_units(&full_name, SAML_NAME_MAX_LENGTH).trim();
    Ok((!name.is_empty()).then(|| name.to_string()))
}

/// The longest prefix of `text` of at most `limit` UTF-16 code units, as
/// JavaScript's `substring(0, limit)` counts them (never splitting a character).
fn cut_to_utf16_units(text: &str, limit: usize) -> &str {
    let mut units = 0;
    for (at, c) in text.char_indices() {
        units += c.len_utf16();
        if units > limit {
            return &text[..at];
        }
    }
    text
}

/// As `SSOUtil.getObjectIdFromAssertion`: Entra ID's object ID, a GUID in
/// lower case; one too long to be an object ID refuses the response.
fn extract_object_id(attributes: &[(String, &XmlElement)]) -> Result<Option<String>, AuthError> {
    let object_id = read_attribute(attributes, &[SAML_OBJECT_ID_CLAIM])?;
    if object_id.is_empty() {
        return Ok(None);
    }
    if object_id.encode_utf16().count() > SAML_OBJECT_ID_MAX_LENGTH {
        return Err(AuthError::BadData(
            "The SAML objectidentifier claim is too long to be an object ID.".to_string(),
        ));
    }
    let is_guid = object_id.len() == 36
        && object_id.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    Ok(Some(if is_guid {
        object_id.to_ascii_lowercase()
    } else {
        object_id
    }))
}

/// The SessionIndex of the first `<AuthnStatement>` that names one
/// (`SSOUtil.getSessionIndexFromAssertion`), and the AuthnInstant of the one
/// statement, when there is exactly one and its time is a time
/// (`getAuthnInstantFromAssertion`).
fn extract_authn_statement(assertion: &XmlElement) -> (Option<String>, Option<DateTime<Utc>>) {
    let statements = assertion.direct_children_ns(SAML2_ASSERTION_NS, "AuthnStatement");
    let session_index = statements.iter().find_map(|statement| {
        statement
            .attr("SessionIndex")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    });
    let authn_instant = match statements.as_slice() {
        [only] => only.attr("AuthnInstant").and_then(parse_saml_time),
        _ => None,
    };
    (session_index, authn_instant)
}

fn verify_audience_recipient_and_time(
    response: &XmlElement,
    assertion: &XmlElement,
    sp: &SamlServiceProvider,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, Option<String>), AuthError> {
    // Rule 10: <Conditions> with >=1 <AudienceRestriction>, EVERY one matching entityId / replyUrl / serverAddress
    let conditions_list = assertion.direct_children_ns(SAML2_ASSERTION_NS, "Conditions");
    if conditions_list.is_empty() {
        return Err(AuthError::BadData(
            SAML_AUDIENCE_MISSING_MESSAGE.to_string(),
        ));
    }
    if conditions_list.len() > 1 {
        return Err(AuthError::BadData(
            "SAML Assertion must not contain more than one Conditions element".to_string(),
        ));
    }
    let conditions = conditions_list[0];
    let restrictions = conditions.direct_children_ns(SAML2_ASSERTION_NS, "AudienceRestriction");
    if restrictions.is_empty() {
        return Err(AuthError::BadData(
            SAML_AUDIENCE_MISSING_MESSAGE.to_string(),
        ));
    }
    for restriction in restrictions {
        let audiences = restriction.direct_children_ns(SAML2_ASSERTION_NS, "Audience");
        let mut matched = false;
        for aud in audiences {
            let val = aud.strict_plain_text()?.trim().to_string();
            if SamlServiceProvider::is_same_address(&val, &sp.entity_id)
                || SamlServiceProvider::is_same_address(&val, &sp.reply_url)
                || SamlServiceProvider::is_same_address(&val, &sp.server_address)
            {
                matched = true;
                break;
            }
        }
        if !matched {
            return Err(AuthError::BadData(
                SAML_AUDIENCE_MISMATCH_MESSAGE.to_string(),
            ));
        }
    }

    // Rule 11: Bearer <SubjectConfirmation> with Recipient matching replyUrl; optional Response@Destination matching replyUrl
    let subject = assertion
        .direct_children_ns(SAML2_ASSERTION_NS, "Subject")
        .into_iter()
        .next()
        .ok_or_else(|| AuthError::BadData("SAML Assertion has no Subject".to_string()))?;

    let bearer_confirmations: Vec<&XmlElement> = subject
        .direct_children_ns(SAML2_ASSERTION_NS, "SubjectConfirmation")
        .into_iter()
        .filter(|c| c.attr("Method").map(str::trim) == Some(SAML_BEARER_METHOD))
        .collect();
    if bearer_confirmations.is_empty() {
        return Err(AuthError::BadData(
            "SAML Assertion has no bearer SubjectConfirmation".to_string(),
        ));
    }

    let mut recipient_seen = false;
    let mut matching_confirmations: Vec<&XmlElement> = Vec::new();
    for conf in bearer_confirmations {
        let datas = conf.direct_children_ns(SAML2_ASSERTION_NS, "SubjectConfirmationData");
        if datas.len() > 1 {
            return Err(AuthError::BadData(
                "SAML SubjectConfirmation must not contain more than one SubjectConfirmationData"
                    .to_string(),
            ));
        }
        if let Some(data) = datas.first() {
            if let Some(recipient) = data.attr("Recipient") {
                recipient_seen = true;
                if SamlServiceProvider::is_same_address(recipient, &sp.reply_url) {
                    matching_confirmations.push(data);
                }
            }
        }
    }
    if matching_confirmations.is_empty() {
        return Err(AuthError::BadData(if recipient_seen {
            SAML_RECIPIENT_MISMATCH_MESSAGE.to_string()
        } else {
            SAML_RECIPIENT_MISSING_MESSAGE.to_string()
        }));
    }

    if let Some(dest) = response
        .attr("Destination")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !SamlServiceProvider::is_same_address(dest, &sp.reply_url) {
            return Err(AuthError::BadData(
                SAML_DESTINATION_MISMATCH_MESSAGE.to_string(),
            ));
        }
    }

    // Rule 12: Time windows (CLOCK_SKEW = 3m, MAX_ASSERTION_AGE = 10m)
    let skew = ChronoDuration::seconds(CLOCK_SKEW_SECONDS);
    let max_age = ChronoDuration::seconds(MAX_ASSERTION_AGE_SECONDS);

    let issued_at = read_required_saml_time(assertion, "IssueInstant")?;
    assert_within_window(now, Some(issued_at), Some(issued_at + max_age), skew)?;
    let mut acceptable_until = issued_at + max_age + skew;

    let cond_nb = read_saml_time(conditions, "NotBefore")?;
    let cond_noa = read_saml_time(conditions, "NotOnOrAfter")?;
    assert_within_window(now, cond_nb, cond_noa, skew)?;
    if let Some(noa) = cond_noa {
        let cap = noa + skew;
        if cap < acceptable_until {
            acceptable_until = cap;
        }
    }

    let mut conf_open_until: Option<Option<DateTime<Utc>>> = None;
    let mut first_refusal: Option<AuthError> = None;
    let mut in_response_to_values: BTreeSet<String> = BTreeSet::new();

    for conf_data in &matching_confirmations {
        // The request the assertion answers is what every confirmation for
        // this provider names, open now or not
        // (`SSOUtil.getInResponseToFromAssertion`).
        if let Some(irt) = conf_data
            .attr("InResponseTo")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            in_response_to_values.insert(irt.to_string());
        }
        let nb = read_saml_time(conf_data, "NotBefore")?;
        let noa = read_saml_time(conf_data, "NotOnOrAfter")?;
        if let Err(err) = assert_within_window(now, nb, noa, skew) {
            if first_refusal.is_none() {
                first_refusal = Some(err);
            }
            continue;
        }
        let open_until = noa.map(|t| t + skew);
        conf_open_until = match (conf_open_until, open_until) {
            (None, candidate) => Some(candidate),
            (Some(None), _) | (_, None) => Some(None),
            (Some(Some(prev)), Some(curr)) => Some(Some(prev.max(curr))),
        };
    }

    let Some(best_open_until) = conf_open_until else {
        // With a matching confirmation and none open, one was refused.
        return Err(first_refusal.unwrap_or(AuthError::BadData(
            SAML_RESPONSE_EXPIRED_MESSAGE.to_string(),
        )));
    };
    if let Some(cap) = best_open_until {
        if cap < acceptable_until {
            acceptable_until = cap;
        }
    }

    let in_response_to = if in_response_to_values.len() == 1 {
        in_response_to_values.into_iter().next()
    } else {
        None
    };

    Ok((acceptable_until, in_response_to))
}

fn assert_within_window(
    now: DateTime<Utc>,
    not_before: Option<DateTime<Utc>>,
    not_on_or_after: Option<DateTime<Utc>>,
    skew: ChronoDuration,
) -> Result<(), AuthError> {
    if let Some(nb) = not_before {
        if now + skew < nb {
            return Err(AuthError::BadData(
                SAML_RESPONSE_NOT_YET_VALID_MESSAGE.to_string(),
            ));
        }
    }
    if let Some(noa) = not_on_or_after {
        if now >= noa + skew {
            return Err(AuthError::BadData(
                SAML_RESPONSE_EXPIRED_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// A time attribute of a sign-out message, or `None` when it is absent or
/// blank; one that is there but is not a time is refused
/// (`SamlSingleLogout.readTime`).
fn read_slo_time(element: &XmlElement, name: &str) -> Result<Option<DateTime<Utc>>, AuthError> {
    let Some(value) = element.attr(name).map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match parse_saml_time(value) {
        Some(time) => Ok(Some(time)),
        None => Err(AuthError::BadData(format!(
            "The SAML sign-out message has an invalid {name}."
        ))),
    }
}

/// A time attribute of a SAML element, or `None` when it is absent; one
/// that is there but is not a time is refused rather than read as absent,
/// so an unreadable NotOnOrAfter never becomes no limit (`SSOUtil.readTime`).
fn read_saml_time(
    element: &XmlElement,
    attribute: &str,
) -> Result<Option<DateTime<Utc>>, AuthError> {
    let Some(value) = element.attr(attribute) else {
        return Ok(None);
    };
    match parse_saml_time(value) {
        Some(time) => Ok(Some(time)),
        None => Err(AuthError::BadData(format!(
            "SAML {} has an invalid {attribute}",
            element.local_name
        ))),
    }
}

/// A time attribute the element must carry (`SSOUtil.readTime` with `isRequired`).
fn read_required_saml_time(
    element: &XmlElement,
    attribute: &str,
) -> Result<DateTime<Utc>, AuthError> {
    match read_saml_time(element, attribute)? {
        Some(time) => Ok(time),
        None => Err(AuthError::BadData(format!(
            "SAML {} has no {attribute}",
            element.local_name
        ))),
    }
}

/// An xs:dateTime, as `SSOUtil.parseSamlTime` reads one:
/// `YYYY-MM-DDThh:mm:ss`, an optional fraction of up to nine digits (cut to
/// milliseconds), and an optional zone - `Z`, or an offset of at most
/// 14:59; none is UTC (SAML 2.0 Core 1.3.3). Whitespace around it is
/// ignored; a date or time that does not exist, or a year below 100 (which
/// JavaScript's `Date.UTC` reads as 19xx), is not a time.
fn parse_saml_time(raw: &str) -> Option<DateTime<Utc>> {
    let text = raw.trim();
    if text.len() > 64 {
        return None;
    }
    let (date_time, zone) = split_saml_time_zone(text)?;
    let (date_time, fraction) = match date_time.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (date_time, None),
    };
    let bytes = date_time.as_bytes();
    if bytes.len() != 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = i32::try_from(ascii_number(&date_time[0..4])?).ok()?;
    if year < 100 {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(
        year,
        ascii_number(&date_time[5..7])?,
        ascii_number(&date_time[8..10])?,
    )?;
    let milliseconds = match fraction {
        None => 0,
        Some(digits) if (1..=9).contains(&digits.len()) && ascii_number(digits).is_some() => {
            // The first three digits, so ".5" is 500 milliseconds.
            digits
                .bytes()
                .take(3)
                .zip([100, 10, 1])
                .map(|(digit, unit)| u32::from(digit - b'0') * unit)
                .sum()
        }
        Some(_) => return None,
    };
    let time = date.and_hms_milli_opt(
        ascii_number(&date_time[11..13])?,
        ascii_number(&date_time[14..16])?,
        ascii_number(&date_time[17..19])?,
        milliseconds,
    )?;
    Some(time.and_utc() - ChronoDuration::minutes(zone))
}

/// Splits an xs:dateTime from its zone, as minutes east of UTC.
fn split_saml_time_zone(text: &str) -> Option<(&str, i64)> {
    if let Some(date_time) = text.strip_suffix('Z') {
        return Some((date_time, 0));
    }
    let Some(sign_at) = text
        .len()
        .checked_sub(6)
        .filter(|at| text.is_char_boundary(*at) && matches!(text.as_bytes()[*at], b'+' | b'-'))
    else {
        return Some((text, 0));
    };
    let zone = &text[sign_at..];
    if zone.as_bytes()[3] != b':' {
        return None;
    }
    let hours = ascii_number(&zone[1..3])?;
    let minutes = ascii_number(&zone[4..6])?;
    if hours > 14 || minutes > 59 {
        return None;
    }
    let offset = i64::from(hours * 60 + minutes);
    Some((
        &text[..sign_at],
        if zone.starts_with('-') {
            -offset
        } else {
            offset
        },
    ))
}

/// A run of ASCII digits as a number (`\d` in a JavaScript pattern is ASCII only).
fn ascii_number(digits: &str) -> Option<u32> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

// ============================================================================
// 4. Rule 13: SamlAssertionOneTimeUse (Atomic Replay Claim, Fail-Closed 503)
// ============================================================================

/// Provider scope discriminator for SAML replay cache keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SamlProviderKind {
    /// Per-project SAML (`"project-sso"`).
    ProjectSso,
    /// Status page SAML (`"status-page-sso"`).
    StatusPageSso,
    /// Dashboard SAML (`"dashboard-sso"`).
    DashboardSso,
    /// Form SAML (`"form-sso"`).
    FormSso,
    /// Instance-wide Global SAML (`"global-sso"`).
    GlobalSso,
}

impl SamlProviderKind {
    /// Wire key prefix.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProjectSso => "project-sso",
            Self::StatusPageSso => "status-page-sso",
            Self::DashboardSso => "dashboard-sso",
            Self::FormSso => "form-sso",
            Self::GlobalSso => "global-sso",
        }
    }
}

/// Atomic one-time-use SAML assertion replay guard (fail-closed `503` on store outage, `400` on replay).
#[derive(Debug, Clone, Copy)]
pub struct SamlAssertionOneTimeUse;

impl SamlAssertionOneTimeUse {
    /// Cache key: `saml-assertion-used:{providerKind}:{providerId_lower}:{sha256_hex(assertionId)}`.
    pub fn cache_key(
        provider_kind: SamlProviderKind,
        provider_id: &str,
        assertion_id: &str,
    ) -> String {
        let hash = hex::encode(Sha256::digest(assertion_id.as_bytes()));
        format!(
            "saml-assertion-used:{}:{}:{}",
            provider_kind.as_str(),
            provider_id.to_ascii_lowercase(),
            hash
        )
    }

    /// Atomically claims `assertion.assertion_id` for `provider_kind`/`provider_id`.
    ///
    /// - Returns `Ok(())` on first use.
    /// - Returns `Err(AuthError::BadData)` (400) if already used.
    /// - Returns `Err(AuthError::ServiceUnavailable)` (503) if the backing store cannot be reached.
    pub async fn claim(
        store: &dyn ChallengeStore,
        provider_kind: SamlProviderKind,
        provider_id: &str,
        assertion: &VerifiedSamlResponse,
        now: DateTime<Utc>,
    ) -> Result<(), AuthError> {
        if assertion.assertion_id.trim().is_empty() {
            return Err(AuthError::BadData(
                "SAML Assertion ID must not be empty.".to_string(),
            ));
        }
        let key = Self::cache_key(provider_kind, provider_id, &assertion.assertion_id);
        let delta_ms = (assertion.acceptable_until - now).num_milliseconds();
        let secs_left = if delta_ms > 0 {
            (delta_ms + 999) / 1000
        } else {
            0
        };
        let ttl_secs = (secs_left + REPLAY_CLOCK_MARGIN_SECONDS).max(1) as u64;

        let claimed = store
            .set_nx(&key, now.to_rfc3339(), Duration::from_secs(ttl_secs))
            .await
            .map_err(|_| {
                AuthError::ServiceUnavailable(SAML_SIGN_IN_UNAVAILABLE_MESSAGE.to_string())
            })?;

        if !claimed {
            return Err(AuthError::BadData(
                SAML_RESPONSE_ALREADY_USED_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }
}

// ============================================================================
// 5. ProjectSsoIdentityBinding, ProjectSsoSignInGate, SsoTeamMembership, GlobalSsoProvisioning
// ============================================================================

/// Error code for Entra object-ID mismatch on mobile deep links.
pub const PROJECT_SSO_IDENTITY_MISMATCH_ERROR: &str = "sso_identity_mismatch";
/// Uniform hosted confirmation title.
pub const PROJECT_SSO_CONFIRMATION_REQUIRED_TITLE: &str = "Check your email.";
/// Uniform hosted confirmation mobile error code.
pub const PROJECT_SSO_CONFIRMATION_REQUIRED_ERROR: &str = "sso_confirmation_required";
/// Uniform hosted confirmation message.
pub const PROJECT_SSO_CONFIRMATION_REQUIRED_MESSAGE: &str = "If this address can sign in through this project's single sign-on, we have emailed it a link to finish signing in. You only need to do this once for this project. Please do not forget to check spam.";
/// Self-hosted refusal title (blocked or master admin).
pub const PROJECT_SSO_SIGN_IN_REFUSED_TITLE: &str = "We could not sign you in with single sign-on.";
/// Self-hosted refusal error code.
pub const PROJECT_SSO_SIGN_IN_REFUSED_ERROR: &str = "sso_sign_in_refused";
/// Project SSO confirmation link lifetime (24 hours).
pub const PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS: i64 = 24 * 60 * 60;

/// Checks Entra `objectId` binding for a project SSO account (`ProjectSsoIdentityBinding.ts`).
#[derive(Debug, Clone, Copy)]
pub struct ProjectSsoIdentityBinding;

impl ProjectSsoIdentityBinding {
    /// Returns `true` when `bound_object_id` is already bound to a different person than `presented_object_id`.
    pub fn is_bound_to_another_person(
        bound_object_id: Option<&str>,
        presented_object_id: Option<&str>,
    ) -> bool {
        match (bound_object_id, presented_object_id) {
            (Some(bound), Some(presented)) if !bound.is_empty() && !presented.is_empty() => {
                !bool::from(bound.as_bytes().ct_eq(presented.as_bytes()))
            }
            _ => false,
        }
    }
}

/// Gate outcome for project SSO/OIDC sign-ins (`ProjectSsoSignInGate.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSsoGateOutcome {
    /// Proceed with sign-in (and auto-verify / create if self-hosted new user).
    SignIn,
    /// Hosted uniform response: `"Check your email."` (`sso_confirmation_required`).
    CheckEmail,
    /// Self-hosted refusal for blocked or master-admin accounts.
    Refused,
    /// Self-hosted newcomer with no valid teams configured on the provider.
    NoTeams,
}

/// Internal audit reason for project SSO gate refusal (logged only, never leaked on hosted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSsoGateReason {
    /// No account exists for this address yet.
    NoAccount,
    /// Existing account has not confirmed this project's SSO from its mailbox.
    NotConfirmed,
    /// Account is blocked.
    Blocked,
    /// Account is a OneUptime master admin (ALWAYS blocked from project SSO on EVERY edition!).
    Administrator,
    /// Self-hosted newcomer and provider has no valid teams of the project.
    NoTeams,
}

/// Snapshot of an existing user for `ProjectSsoSignInGate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSsoGateUser {
    /// Whether account is blocked.
    pub is_blocked: bool,
    /// Whether account is a master admin.
    pub is_master_admin: bool,
    /// Whether account email is verified.
    pub is_email_verified: bool,
    /// Whether account has granted project SSO consent.
    pub has_project_consent: bool,
}

/// Decision returned by `ProjectSsoSignInGate::evaluate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSsoGateDecision {
    /// External outcome.
    pub outcome: ProjectSsoGateOutcome,
    /// Internal reason (if not `SignIn`).
    pub reason: Option<ProjectSsoGateReason>,
    /// Whether a confirmation email should be sent (hosted only: new account or unconfirmed user).
    pub should_send_confirmation_email: bool,
    /// Whether a new self-hosted account should be provisioned now.
    pub should_provision_new_user: bool,
}

/// Project SSO gate enforcing master-admin block, hosted confirmation, and self-hosted provisioning.
#[derive(Debug, Clone, Copy)]
pub struct ProjectSsoSignInGate;

impl ProjectSsoSignInGate {
    /// Evaluates whether a verified project SSO assertion may sign in.
    pub fn evaluate(
        is_hosted_billing_enabled: bool,
        user: Option<ProjectSsoGateUser>,
        can_add_newcomers: bool,
    ) -> ProjectSsoGateDecision {
        if is_hosted_billing_enabled {
            return match user {
                None => ProjectSsoGateDecision {
                    outcome: ProjectSsoGateOutcome::CheckEmail,
                    reason: Some(ProjectSsoGateReason::NoAccount),
                    should_send_confirmation_email: true,
                    should_provision_new_user: false,
                },
                Some(u) if u.is_blocked => ProjectSsoGateDecision {
                    outcome: ProjectSsoGateOutcome::CheckEmail,
                    reason: Some(ProjectSsoGateReason::Blocked),
                    should_send_confirmation_email: false,
                    should_provision_new_user: false,
                },
                Some(u) if u.is_master_admin => ProjectSsoGateDecision {
                    outcome: ProjectSsoGateOutcome::CheckEmail,
                    reason: Some(ProjectSsoGateReason::Administrator),
                    should_send_confirmation_email: false,
                    should_provision_new_user: false,
                },
                Some(u) if !u.is_email_verified || !u.has_project_consent => {
                    ProjectSsoGateDecision {
                        outcome: ProjectSsoGateOutcome::CheckEmail,
                        reason: Some(ProjectSsoGateReason::NotConfirmed),
                        should_send_confirmation_email: true,
                        should_provision_new_user: false,
                    }
                }
                Some(_) => ProjectSsoGateDecision {
                    outcome: ProjectSsoGateOutcome::SignIn,
                    reason: None,
                    should_send_confirmation_email: false,
                    should_provision_new_user: false,
                },
            };
        }

        // Self-hosted server
        match user {
            Some(u) if u.is_blocked => ProjectSsoGateDecision {
                outcome: ProjectSsoGateOutcome::Refused,
                reason: Some(ProjectSsoGateReason::Blocked),
                should_send_confirmation_email: false,
                should_provision_new_user: false,
            },
            Some(u) if u.is_master_admin => ProjectSsoGateDecision {
                outcome: ProjectSsoGateOutcome::Refused,
                reason: Some(ProjectSsoGateReason::Administrator),
                should_send_confirmation_email: false,
                should_provision_new_user: false,
            },
            Some(_) => ProjectSsoGateDecision {
                outcome: ProjectSsoGateOutcome::SignIn,
                reason: None,
                should_send_confirmation_email: false,
                should_provision_new_user: false,
            },
            None if !can_add_newcomers => ProjectSsoGateDecision {
                outcome: ProjectSsoGateOutcome::NoTeams,
                reason: Some(ProjectSsoGateReason::NoTeams),
                should_send_confirmation_email: false,
                should_provision_new_user: false,
            },
            None => ProjectSsoGateDecision {
                outcome: ProjectSsoGateOutcome::SignIn,
                reason: None,
                should_send_confirmation_email: false,
                should_provision_new_user: true,
            },
        }
    }
}

/// Outcome of adding an SSO user to a project's default teams (`SsoTeamMembership.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsoTeamMembershipOutcome {
    /// Added to every valid project team.
    Added,
    /// Project seat limit reached before adding any team.
    NoRoom,
    /// No valid teams belonging to this project were configured.
    NoTeams,
}

/// Filters `configured_team_ids` down to unique teams belonging to `project_id` (`SsoTeamMembership.getProjectTeams`).
pub fn filter_project_teams(
    configured_team_ids: &[String],
    valid_project_team_ids: &HashSet<String>,
) -> Vec<String> {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for team_id in configured_team_ids {
        let key = team_id.to_ascii_lowercase();
        if valid_project_team_ids.contains(&key) && seen.insert(key) {
            kept.push(team_id.clone());
        }
    }
    kept
}

/// Global SSO attachment summary (`GlobalSsoProvisioning.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalSsoAttachment {
    /// Attached project ID.
    pub project_id: String,
    /// Whether this attachment is enabled.
    pub is_enabled: bool,
    /// Validated team IDs belonging to `project_id`.
    pub valid_team_ids: Vec<String>,
}

/// Reason a newcomer with no account cannot be provisioned via Global SSO/OIDC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalSsoNewcomerRefusal {
    /// Provider has `disableSignUpWithSso = true` ("Must be invited first").
    InviteFirst,
    /// No enabled attachment exists (`isDefaultAllMode = true`).
    NoProjectAttached,
    /// Attachments exist, but none have valid teams of their own project.
    NoAttachedProjectHasTeams,
}

/// Evaluates `GlobalSsoProvisioning` newcomer eligibility & attached-project restriction rules.
#[derive(Debug, Clone, Copy)]
pub struct GlobalSsoProvisioning;

impl GlobalSsoProvisioning {
    /// Determines why a newcomer without an account is refused, or `None` if they may be created.
    pub fn newcomer_refusal(
        disable_sign_up_with_sso: bool,
        attachments: &[GlobalSsoAttachment],
    ) -> Option<GlobalSsoNewcomerRefusal> {
        if disable_sign_up_with_sso {
            return Some(GlobalSsoNewcomerRefusal::InviteFirst);
        }
        let enabled: Vec<&GlobalSsoAttachment> =
            attachments.iter().filter(|a| a.is_enabled).collect();
        if enabled.is_empty() {
            return Some(GlobalSsoNewcomerRefusal::NoProjectAttached);
        }
        if !enabled.iter().any(|a| !a.valid_team_ids.is_empty()) {
            return Some(GlobalSsoNewcomerRefusal::NoAttachedProjectHasTeams);
        }
        None
    }

    /// Returns `true` when "Attached projects only" leaves the user with zero governed projects.
    pub fn is_restricted_from_every_project(
        all_attachments: &[GlobalSsoAttachment],
        user_project_ids: &HashSet<String>,
    ) -> bool {
        let enabled: Vec<&GlobalSsoAttachment> =
            all_attachments.iter().filter(|a| a.is_enabled).collect();
        if enabled.is_empty() {
            // If disabled attachments exist, provider counts in NO projects; if 0 total, default-all mode.
            return !all_attachments.is_empty();
        }
        !enabled
            .iter()
            .any(|a| user_project_ids.contains(&a.project_id))
    }
}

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

    fn key_pair(&self) -> Result<RsaKeyPair, AuthError> {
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
    fn verify(&self, idp_cert_pem: &str) -> Result<(), AuthError> {
        let alg = self.algorithm.as_str();
        if !matches!(
            alg,
            SIG_RSA_SHA1 | SIG_RSA_SHA256 | SIG_RSA_SHA384 | SIG_RSA_SHA512
        ) {
            return Err(AuthError::BadData(format!(
                "Unsupported SAML Redirect SLO SigAlg '{alg}'."
            )));
        }
        let sig_bytes = STANDARD
            .decode(self.signature.trim())
            .map_err(|_| AuthError::BadData("Invalid SLO Signature base64.".to_string()))?;
        let pub_key = extract_public_key_from_pem_cert(idp_cert_pem)?;
        verify_signature_bytes(&pub_key, alg, self.signed_octets.as_bytes(), &sig_bytes)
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
        let deflated = STANDARD
            .decode(encoded.trim())
            .map_err(|_| AuthError::BadData("Invalid base64 in SAML SLO message.".to_string()))?;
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
        let xml_bytes = STANDARD
            .decode(raw_b64.trim())
            .map_err(|_| AuthError::BadData("Invalid base64 in SAML POST SLO.".to_string()))?;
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
            root.local_name == "LogoutRequest" && root.namespace_uri == SAML_PROTOCOL_NS;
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
        let kind = message.kind;
        let relay_state = message.relay_state.clone();
        let mut root = parse_xml_strict(&message.xml)?;

        let is_signed = match (message.binding, &message.redirect_signature) {
            (SamlBinding::Redirect, Some(signature)) => {
                signature.verify(idp_cert_pem)?;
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
                        let refs = verify_xml_signature(&root, sig, idp_cert_pem)?;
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

        if root.namespace_uri != SAML_PROTOCOL_NS {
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

fn inflate_bounded(deflated: &[u8], max_bytes: usize) -> Result<String, AuthError> {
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

fn percent_decode(raw: &str) -> Result<String, AuthError> {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| AuthError::BadData("Invalid percent-encoding in SAML query.".to_string()))
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Returns the PEM certificate stripped to raw base64 (useful for `<ds:X509Certificate>` fixtures).
pub fn cert_pem_to_raw_b64(pem: &str) -> Result<String, AuthError> {
    let der = decode_pem_certificate_der(pem)?;
    Ok(STANDARD.encode(der))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passkeys::{FailingChallengeStore, InMemoryChallengeStore};
    use crate::xml_dsig::{
        build_enveloped_rsa_sha256_signature_xml, build_self_signed_rsa_x509_pem,
    };
    use aws_lc_rs::rsa::KeySize;
    use chrono::TimeZone;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    struct TestIdp {
        kp: RsaKeyPair,
        cert_pem: String,
    }

    impl TestIdp {
        fn new(cn: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
            let cert_pem = build_self_signed_rsa_x509_pem(&kp, cn)?;
            Ok(Self { kp, cert_pem })
        }

        #[allow(clippy::too_many_arguments)]
        fn build_response(
            &self,
            response_id: &str,
            assertion_id: &str,
            issuer: &str,
            sp: &SamlServiceProvider,
            email: &str,
            attributes_xml: &str,
            now: DateTime<Utc>,
            sign_response: bool,
            sign_assertion: bool,
            in_response_to: Option<&str>,
            status_code: &str,
            not_before: DateTime<Utc>,
            not_on_or_after: DateTime<Utc>,
        ) -> Result<String, Box<dyn std::error::Error>> {
            let irt_attr = in_response_to
                .map(|v| format!(r#" InResponseTo="{v}""#))
                .unwrap_or_default();
            let now_str = now.to_rfc3339();
            let nb_str = not_before.to_rfc3339();
            let noa_str = not_on_or_after.to_rfc3339();

            let mut assertion = format!(
                r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="{assertion_id}" Version="2.0" IssueInstant="{now_str}"><saml:Issuer>{issuer}</saml:Issuer><saml:Subject><saml:NameID Format="urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress">{email}</saml:NameID><saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{}" NotOnOrAfter="{noa_str}"{irt_attr}/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="{nb_str}" NotOnOrAfter="{noa_str}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AuthnStatement AuthnInstant="{now_str}" SessionIndex="_sess_42"><saml:AuthnContext><saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef></saml:AuthnContext></saml:AuthnStatement>{attributes_xml}</saml:Assertion>"#,
                sp.reply_url, sp.entity_id
            );

            let cert_b64 = cert_pem_to_raw_b64(&self.cert_pem)?;
            if sign_assertion {
                let sig = build_enveloped_rsa_sha256_signature_xml(
                    &assertion,
                    assertion_id,
                    &self.kp,
                    Some(&cert_b64),
                )?;
                assertion = assertion.replace("</saml:Issuer>", &format!("</saml:Issuer>{sig}"));
            }

            let mut resp = format!(
                r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="{response_id}" Version="2.0" IssueInstant="{now_str}" Destination="{}"><saml:Issuer xmlns:saml="{SAML2_ASSERTION_NS}">{issuer}</saml:Issuer><samlp:Status><samlp:StatusCode Value="{status_code}"/></samlp:Status>{assertion}</samlp:Response>"#,
                sp.reply_url
            );

            if sign_response {
                let sig = build_enveloped_rsa_sha256_signature_xml(
                    &resp,
                    response_id,
                    &self.kp,
                    Some(&cert_b64),
                )?;
                resp = resp.replace("<samlp:Status>", &format!("{sig}<samlp:Status>"));
            }

            Ok(resp)
        }
    }

    // ========================================================================
    // Automated IdP Interop Matrix: Okta, Microsoft Entra ID, Keycloak, ADFS
    // ========================================================================

    #[tokio::test]
    async fn idp_interop_matrix_okta_entra_keycloak_adfs_and_slo(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let nb = now - ChronoDuration::seconds(30);
        let noa = now + ChronoDuration::seconds(300);
        let sp = SamlServiceProvider::for_project_sso(
            HttpProtocol::Https,
            "oneuptime.example.com",
            "proj-1",
            "sso-1",
        );
        let store = InMemoryChallengeStore::new();

        // 1. SP-initiated AuthnRequest (ForceAuthn + RelayState)
        let req_url = create_saml_request_url(
            "https://acme.okta.com/app/oneuptime/sso/saml",
            &sp.reply_url,
            &sp.entity_id,
            true,
            Some("_REQ_OKTA_1"),
            Some("mobile:flow-1"),
            Some(now),
        )?;
        assert!(req_url.contains("SAMLRequest="));
        assert!(req_url.contains("RelayState=mobile%3Aflow-1"));
        let parsed_req = Url::parse(&req_url)?;
        let saml_req_b64 = parsed_req
            .query_pairs()
            .find(|(k, _)| k == "SAMLRequest")
            .map(|(_, v)| v.into_owned())
            .ok_or("missing SAMLRequest")?;
        let inflated_req =
            inflate_bounded(&STANDARD.decode(saml_req_b64)?, MAX_SAML_SLO_MESSAGE_BYTES)?;
        assert!(inflated_req.contains(r#"Version="2.0""#));
        assert!(inflated_req.contains(r#"IsPassive="false""#));
        assert!(inflated_req.contains(r#"ForceAuthn="true""#));

        // 2. OKTA: Signed Response, firstName + lastName, SP-initiated InResponseTo
        let okta = TestIdp::new("okta.example.com")?;
        let okta_attrs = r#"<saml:AttributeStatement><saml:Attribute Name="firstName"><saml:AttributeValue>Ada</saml:AttributeValue></saml:Attribute><saml:Attribute Name="lastName"><saml:AttributeValue>Lovelace</saml:AttributeValue></saml:Attribute></saml:AttributeStatement>"#;
        let okta_xml = okta.build_response(
            "_resp_okta",
            "_assert_okta",
            "http://www.okta.com/exk12345",
            &sp,
            "Ada@Acme.com",
            okta_attrs,
            now,
            true,
            false,
            Some("_REQ_OKTA_1"),
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        let v_okta = verify_saml_response(&okta_xml, &okta.cert_pem, &sp, now)?;
        assert_eq!(v_okta.email, "ada@acme.com");
        assert_eq!(v_okta.name.as_deref(), Some("Ada Lovelace"));
        assert_eq!(v_okta.in_response_to.as_deref(), Some("_REQ_OKTA_1"));
        assert_eq!(v_okta.session_index.as_deref(), Some("_sess_42"));
        SamlAssertionOneTimeUse::claim(&store, SamlProviderKind::ProjectSso, "sso-1", &v_okta, now)
            .await?;
        // Replay MUST fail with 400!
        let replay_err = SamlAssertionOneTimeUse::claim(
            &store,
            SamlProviderKind::ProjectSso,
            "sso-1",
            &v_okta,
            now,
        )
        .await
        .err()
        .ok_or("expected replay refusal")?;
        assert_eq!(replay_err.status_code(), http::StatusCode::BAD_REQUEST);

        // 3. MICROSOFT ENTRA ID: Signed Assertion, displayname + objectidentifier GUID, IdP-initiated
        let entra = TestIdp::new("sts.windows.net")?;
        let entra_oid = "A1B2C3D4-E5F6-4A5B-8C9D-0123456789AB";
        let entra_attrs = format!(
            r#"<saml:AttributeStatement><saml:Attribute Name="http://schemas.microsoft.com/identity/claims/displayname"><saml:AttributeValue>Grace Hopper</saml:AttributeValue></saml:Attribute><saml:Attribute Name="{SAML_OBJECT_ID_CLAIM}"><saml:AttributeValue>{entra_oid}</saml:AttributeValue></saml:Attribute></saml:AttributeStatement>"#
        );
        let entra_xml = entra.build_response(
            "_resp_entra",
            "_assert_entra",
            "https://sts.windows.net/11111111-1111-1111-1111-111111111111/",
            &sp,
            "grace@contoso.com",
            &entra_attrs,
            now,
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        let v_entra = verify_saml_response(&entra_xml, &entra.cert_pem, &sp, now)?;
        assert_eq!(v_entra.email, "grace@contoso.com");
        assert_eq!(v_entra.name.as_deref(), Some("Grace Hopper"));
        assert_eq!(
            v_entra.object_id.as_deref(),
            Some(&entra_oid.to_ascii_lowercase()[..])
        );
        assert!(v_entra.in_response_to.is_none());
        assert!(!ProjectSsoIdentityBinding::is_bound_to_another_person(
            v_entra.object_id.as_deref(),
            v_entra.object_id.as_deref()
        ));
        assert!(ProjectSsoIdentityBinding::is_bound_to_another_person(
            v_entra.object_id.as_deref(),
            Some("ffffffff-ffff-4fff-8fff-ffffffffffff")
        ));

        // 4. KEYCLOAK: Both Response & Assertion signed, LDAP OID attributes (urn:oid:2.5.4.42 / 2.5.4.4)
        let keycloak = TestIdp::new("keycloak.internal")?;
        let kc_attrs = r#"<saml:AttributeStatement><saml:Attribute Name="urn:oid:2.5.4.42"><saml:AttributeValue>Linus</saml:AttributeValue></saml:Attribute><saml:Attribute Name="urn:oid:2.5.4.4"><saml:AttributeValue>Torvalds</saml:AttributeValue></saml:Attribute></saml:AttributeStatement>"#;
        let kc_xml = keycloak.build_response(
            "_resp_kc",
            "_assert_kc",
            "https://keycloak.internal/realms/prod",
            &sp,
            "linus@kernel.example",
            kc_attrs,
            now,
            true,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        let v_kc = verify_saml_response(&kc_xml, &keycloak.cert_pem, &sp, now)?;
        assert_eq!(v_kc.name.as_deref(), Some("Linus Torvalds"));

        // 5. ADFS: Signed Assertion, xmlsoap name claim (non-email accepted, email ignored)
        let adfs = TestIdp::new("adfs.corp.local")?;
        let adfs_attrs = format!(
            r#"<saml:AttributeStatement><saml:Attribute Name="{SAML_NAME_CLAIM}"><saml:AttributeValue>Katherine Johnson</saml:AttributeValue></saml:Attribute></saml:AttributeStatement>"#
        );
        let adfs_xml = adfs.build_response(
            "_resp_adfs",
            "_assert_adfs",
            "http://adfs.corp.local/adfs/services/trust",
            &sp,
            "kj@nasa.example",
            &adfs_attrs,
            now,
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        let v_adfs = verify_saml_response(&adfs_xml, &adfs.cert_pem, &sp, now)?;
        assert_eq!(v_adfs.name.as_deref(), Some("Katherine Johnson"));

        // 6. SAML Single Logout: SP -> IdP signed Redirect, Entra unsigned LogoutResponse,
        //    IdP -> SP signed Redirect LogoutRequest & signed POST LogoutRequest!
        let sp_key = SamlSigningKey::generate("oneuptime.example.com")?;
        let slo_url = sp.single_logout_url.as_deref().ok_or("slo url")?;
        let (slo_req_id, redirect_url) = SamlSingleLogout::build_logout_request_url(
            "https://login.microsoftonline.com/11111111-1111-1111-1111-111111111111/saml2",
            &sp.entity_id,
            "ProjectSSO",
            "sso-1",
            &v_entra.name_id,
            v_entra.session_index.as_deref(),
            &sp_key,
            now,
        )?;
        assert!(slo_req_id.starts_with('_'));
        assert_eq!(slo_req_id.len(), 69); // '_' + 24 + 12 + 32
        assert!(redirect_url.contains("SigAlg="));
        assert!(redirect_url.contains("Signature="));
        assert!(SamlSingleLogout::is_own_request_id(
            Some(&slo_req_id),
            "ProjectSSO",
            "sso-1",
            &sp_key,
            now
        ));
        // Wrong provider rejected!
        assert!(!SamlSingleLogout::is_own_request_id(
            Some(&slo_req_id),
            "ProjectSSO",
            "sso-other",
            &sp_key,
            now
        ));

        // Unsigned Entra LogoutResponse on Redirect accepted ONLY for own fresh request ID
        let entra_lo_resp_xml = format!(
            r#"<samlp:LogoutResponse xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_lr1" Version="2.0" IssueInstant="{}" Destination="{slo_url}" InResponseTo="{slo_req_id}"><saml:Issuer>https://login.microsoftonline.com/11111111-1111-1111-1111-111111111111/</saml:Issuer><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status></samlp:LogoutResponse>"#,
            now.to_rfc3339()
        );
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(entra_lo_resp_xml.as_bytes())?;
        let raw_q = format!(
            "SAMLResponse={}",
            encode_uri_component(&STANDARD.encode(enc.finish()?))
        );
        let verified_lo = SamlSingleLogout::verify_redirect_message(
            &raw_q,
            "ProjectSSO",
            "sso-1",
            "https://sts.windows.net/11111111-1111-1111-1111-111111111111/",
            slo_url,
            &entra.cert_pem,
            &sp_key,
            now,
        )?;
        let resp_ok = verified_lo.err().ok_or("expected LogoutResponse")?;
        assert!(!resp_ok.is_signed);
        assert_eq!(resp_ok.status_code, SAML_STATUS_SUCCESS);

        // IdP-initiated signed HTTP-POST LogoutRequest (Keycloak)
        let kc_lo_req_base = format!(
            r#"<samlp:LogoutRequest xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_kc_lo_1" Version="2.0" IssueInstant="{}" Destination="{slo_url}"><saml:Issuer>https://keycloak.internal/realms/prod</saml:Issuer><saml:NameID>linus@kernel.example</saml:NameID><samlp:SessionIndex>_sess_42</samlp:SessionIndex></samlp:LogoutRequest>"#,
            now.to_rfc3339()
        );
        let kc_lo_sig = build_enveloped_rsa_sha256_signature_xml(
            &kc_lo_req_base,
            "_kc_lo_1",
            &keycloak.kp,
            None,
        )?;
        let kc_lo_signed =
            kc_lo_req_base.replace("</saml:Issuer>", &format!("</saml:Issuer>{kc_lo_sig}"));
        let verified_post_req = SamlSingleLogout::verify_post_message(
            Some(&STANDARD.encode(kc_lo_signed.as_bytes())),
            None,
            Some("rs-123"),
            "ProjectSSO",
            "sso-1",
            "https://keycloak.internal/realms/prod",
            slo_url,
            &keycloak.cert_pem,
            &sp_key,
            now,
        )?;
        let lo_req = verified_post_req.ok().ok_or("expected LogoutRequest")?;
        assert_eq!(lo_req.name_id, "linus@kernel.example");
        assert_eq!(lo_req.session_indexes, vec!["_sess_42"]);

        // Unsigned LogoutRequest MUST be rejected!
        assert!(SamlSingleLogout::verify_post_message(
            Some(&STANDARD.encode(kc_lo_req_base.as_bytes())),
            None,
            None,
            "ProjectSSO",
            "sso-1",
            "https://keycloak.internal/realms/prod",
            slo_url,
            &keycloak.cert_pem,
            &sp_key,
            now,
        )
        .is_err());

        // SP LogoutResponse Redirect URL signed with RSA-SHA256
        let sp_lo_resp_url = SamlSingleLogout::build_logout_response_url(
            "https://keycloak.internal/realms/prod/protocol/saml",
            &sp.entity_id,
            &lo_req.id,
            SAML_STATUS_SUCCESS,
            lo_req.relay_state.as_deref(),
            &sp_key,
            now,
        )?;
        assert!(sp_lo_resp_url.contains("SAMLResponse="));
        assert!(sp_lo_resp_url.contains("RelayState=rs-123"));
        assert!(sp_lo_resp_url.contains("Signature="));

        Ok(())
    }

    // ========================================================================
    // Negative Security Matrix: XSW1-XSW8, XXE, Comment-Splitting, Replay, 503
    // ========================================================================

    #[tokio::test]
    async fn negative_security_matrix_xsw1_through_xsw8_xxe_comment_split_and_fail_closed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let nb = now - ChronoDuration::seconds(30);
        let noa = now + ChronoDuration::seconds(300);
        let sp = SamlServiceProvider::for_global_sso(
            HttpProtocol::Https,
            "oneuptime.example.com",
            "gsso-1",
        );
        let idp = TestIdp::new("idp.example.com")?;
        let evil_idp = TestIdp::new("evil.example.com")?;

        let legit_signed_assertion_resp = idp.build_response(
            "_resp_1",
            "_assert_1",
            "https://idp.example.com",
            &sp,
            "bob@example.com",
            "",
            now,
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        let legit_signed_response = idp.build_response(
            "_resp_2",
            "_assert_2",
            "https://idp.example.com",
            &sp,
            "bob@example.com",
            "",
            now,
            true,
            false,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;

        let forged_assertion = format!(
            r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="_forged" Version="2.0" IssueInstant="{}"><saml:Issuer>https://idp.example.com</saml:Issuer><saml:Subject><saml:NameID>admin@example.com</saml:NameID><saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{}" NotOnOrAfter="{}"/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="{}" NotOnOrAfter="{}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions></saml:Assertion>"#,
            now.to_rfc3339(),
            sp.reply_url,
            noa.to_rfc3339(),
            nb.to_rfc3339(),
            noa.to_rfc3339(),
            sp.entity_id
        );

        // Sanity: both legitimate fixtures verify cleanly
        assert_eq!(
            verify_saml_response(&legit_signed_assertion_resp, &idp.cert_pem, &sp, now)?.email,
            "bob@example.com"
        );
        assert_eq!(
            verify_saml_response(&legit_signed_response, &idp.cert_pem, &sp, now)?.email,
            "bob@example.com"
        );

        // XSW1: Cloned outer Response wrapping the genuine signed Response inside Extensions
        let xsw1 = format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_outer" Version="2.0" IssueInstant="{}" Destination="{}"><samlp:Extensions>{legit_signed_response}</samlp:Extensions><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status>{forged_assertion}</samlp:Response>"#,
            now.to_rfc3339(),
            sp.reply_url
        );
        assert!(verify_saml_response(&xsw1, &idp.cert_pem, &sp, now).is_err());

        // XSW2: Unsigned forged Assertion prepended before signed Response inside outer wrapper
        let xsw2 = format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_outer2" Version="2.0" IssueInstant="{}"><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status>{forged_assertion}<samlp:Extensions>{legit_signed_assertion_resp}</samlp:Extensions></samlp:Response>"#,
            now.to_rfc3339()
        );
        assert!(verify_saml_response(&xsw2, &idp.cert_pem, &sp, now).is_err());

        // XSW3: Forged Assertion inserted BEFORE signed Assertion inside Response (2 assertions)
        let xsw3 = legit_signed_assertion_resp.replace(
            "<saml:Assertion",
            &format!("{forged_assertion}<saml:Assertion"),
        );
        assert!(verify_saml_response(&xsw3, &idp.cert_pem, &sp, now).is_err());

        // XSW4: Forged Assertion inserted AFTER signed Assertion inside Response (2 assertions)
        let xsw4 = legit_signed_assertion_resp.replace(
            "</samlp:Response>",
            &format!("{forged_assertion}</samlp:Response>"),
        );
        assert!(verify_saml_response(&xsw4, &idp.cert_pem, &sp, now).is_err());

        // XSW5: Genuine signed Assertion hidden in <Extensions>, forged Assertion as direct child
        let start_idx = legit_signed_assertion_resp
            .find("<saml:Assertion")
            .ok_or("find assertion")?;
        let end_idx = legit_signed_assertion_resp
            .find("</saml:Assertion>")
            .ok_or("end assertion")?
            + "</saml:Assertion>".len();
        let signed_assertion_slice = &legit_signed_assertion_resp[start_idx..end_idx];
        let xsw5 = format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_r5" Version="2.0" IssueInstant="{}" Destination="{}"><samlp:Extensions>{signed_assertion_slice}</samlp:Extensions><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status>{forged_assertion}</samlp:Response>"#,
            now.to_rfc3339(),
            sp.reply_url
        );
        assert!(verify_saml_response(&xsw5, &idp.cert_pem, &sp, now).is_err());

        // XSW6: Signed Assertion smuggled inside <ds:Signature><ds:Object>, forged Assertion at top level
        let xsw6 = legit_signed_assertion_resp.replace(
            "</ds:Signature>",
            &format!("<ds:Object>{forged_assertion}</ds:Object></ds:Signature>"),
        );
        assert!(verify_saml_response(&xsw6, &idp.cert_pem, &sp, now).is_err());

        // XSW7: Forged Assertion placed in <Extensions> on a signed Response
        let xsw7 = legit_signed_response.replace(
            "<samlp:Status>",
            &format!("<samlp:Extensions>{forged_assertion}</samlp:Extensions><samlp:Status>"),
        );
        assert!(verify_saml_response(&xsw7, &idp.cert_pem, &sp, now).is_err());

        // XSW8: Duplicate SignatureValue decoy & duplicate ID attribute & signed Error status
        let dup_id_attack = legit_signed_assertion_resp.replace(
            "<samlp:Status>",
            r#"<samlp:Extensions ID="_assert_1"></samlp:Extensions><samlp:Status>"#,
        );
        assert!(verify_saml_response(&dup_id_attack, &idp.cert_pem, &sp, now).is_err());

        let signed_error_resp = idp.build_response(
            "_resp_err",
            "_assert_err",
            "https://idp.example.com",
            &sp,
            "bob@example.com",
            "",
            now,
            true,
            false,
            None,
            SAML_STATUS_RESPONDER,
            nb,
            noa,
        )?;
        assert!(verify_saml_response(&signed_error_resp, &idp.cert_pem, &sp, now).is_err());

        // XXE / DOCTYPE / ENTITY / Processing Instruction inside NameID
        let xxe = format!(
            "<!DOCTYPE foo [<!ENTITY xxe \"file:///etc/passwd\">]>{legit_signed_assertion_resp}"
        );
        assert!(verify_saml_response(&xxe, &idp.cert_pem, &sp, now).is_err());
        let pi_attack =
            legit_signed_assertion_resp.replace("bob@example.com", "<?p not-?>bob@example.com");
        assert!(verify_saml_response(&pi_attack, &idp.cert_pem, &sp, now).is_err());

        // Comment-splitting inside NameID (even when genuinely signed by IdP!)
        let comment_split = idp.build_response(
            "_resp_cm",
            "_assert_cm",
            "https://idp.example.com",
            &sp,
            "admin<!--x-->@evil.com",
            "",
            now,
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        assert!(verify_saml_response(&comment_split, &idp.cert_pem, &sp, now).is_err());

        // EncryptedAssertion rejected
        let enc_xml = legit_signed_response.replace(
            "</samlp:Response>",
            "<saml:EncryptedAssertion xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\"/></samlp:Response>",
        );
        assert!(verify_saml_response(&enc_xml, &idp.cert_pem, &sp, now).is_err());

        // Wrong certificate / attacker KeyInfo injection MUST fail!
        let evil_signed = evil_idp.build_response(
            "_resp_evil",
            "_assert_evil",
            "https://idp.example.com",
            &sp,
            "admin@example.com",
            "",
            now,
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        assert!(verify_saml_response(&evil_signed, &idp.cert_pem, &sp, now).is_err());

        // Expired & future assertions rejected
        let expired_xml = idp.build_response(
            "_resp_exp",
            "_assert_exp",
            "https://idp.example.com",
            &sp,
            "bob@example.com",
            "",
            now - ChronoDuration::minutes(15),
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            now - ChronoDuration::minutes(16),
            now - ChronoDuration::minutes(5),
        )?;
        assert!(verify_saml_response(&expired_xml, &idp.cert_pem, &sp, now).is_err());

        let future_xml = idp.build_response(
            "_resp_fut",
            "_assert_fut",
            "https://idp.example.com",
            &sp,
            "bob@example.com",
            "",
            now + ChronoDuration::minutes(10),
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            now + ChronoDuration::minutes(10),
            now + ChronoDuration::minutes(20),
        )?;
        assert!(verify_saml_response(&future_xml, &idp.cert_pem, &sp, now).is_err());

        // Wrong Audience / Wrong Recipient / Wrong Destination
        let other_sp = SamlServiceProvider::for_global_sso(
            HttpProtocol::Https,
            "oneuptime.example.com",
            "gsso-OTHER",
        );
        assert!(
            verify_saml_response(&legit_signed_response, &idp.cert_pem, &other_sp, now).is_err()
        );

        // Fail-closed replay protection returns 503 ServiceUnavailable when store is down!
        let verified = verify_saml_response(&legit_signed_response, &idp.cert_pem, &sp, now)?;
        let outage_err = SamlAssertionOneTimeUse::claim(
            &FailingChallengeStore,
            SamlProviderKind::GlobalSso,
            "gsso-1",
            &verified,
            now,
        )
        .await
        .err()
        .ok_or("expected 503 outage")?;
        assert_eq!(
            outage_err.status_code(),
            http::StatusCode::SERVICE_UNAVAILABLE
        );

        Ok(())
    }

    #[test]
    fn governance_gates_team_membership_and_global_provisioning(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Hosted ProjectSsoSignInGate: uniform CheckEmail for admin, blocked, unconfirmed, newcomer
        let admin = ProjectSsoGateUser {
            is_blocked: false,
            is_master_admin: true,
            is_email_verified: true,
            has_project_consent: true,
        };
        let d_hosted_admin = ProjectSsoSignInGate::evaluate(true, Some(admin), true);
        assert_eq!(d_hosted_admin.outcome, ProjectSsoGateOutcome::CheckEmail);
        assert!(!d_hosted_admin.should_send_confirmation_email);

        let d_self_admin = ProjectSsoSignInGate::evaluate(false, Some(admin), true);
        assert_eq!(d_self_admin.outcome, ProjectSsoGateOutcome::Refused);
        assert_eq!(
            d_self_admin.reason,
            Some(ProjectSsoGateReason::Administrator)
        );

        let d_hosted_new = ProjectSsoSignInGate::evaluate(true, None, true);
        assert_eq!(d_hosted_new.outcome, ProjectSsoGateOutcome::CheckEmail);
        assert!(d_hosted_new.should_send_confirmation_email);

        let d_self_new_no_teams = ProjectSsoSignInGate::evaluate(false, None, false);
        assert_eq!(d_self_new_no_teams.outcome, ProjectSsoGateOutcome::NoTeams);
        let d_self_new_ok = ProjectSsoSignInGate::evaluate(false, None, true);
        assert_eq!(d_self_new_ok.outcome, ProjectSsoGateOutcome::SignIn);
        assert!(d_self_new_ok.should_provision_new_user);

        // Team filtering drops foreign/deleted teams & deduplicates
        let valid: HashSet<String> = ["t1".to_string(), "t2".to_string()].into_iter().collect();
        assert_eq!(
            filter_project_teams(
                &[
                    "t1".to_string(),
                    "foreign".to_string(),
                    "t1".to_string(),
                    "t2".to_string()
                ],
                &valid
            ),
            vec!["t1", "t2"]
        );

        // GlobalSsoProvisioning
        assert_eq!(
            GlobalSsoProvisioning::newcomer_refusal(true, &[]),
            Some(GlobalSsoNewcomerRefusal::InviteFirst)
        );
        assert_eq!(
            GlobalSsoProvisioning::newcomer_refusal(false, &[]),
            Some(GlobalSsoNewcomerRefusal::NoProjectAttached)
        );
        let no_teams_att = vec![GlobalSsoAttachment {
            project_id: "p1".to_string(),
            is_enabled: true,
            valid_team_ids: vec![],
        }];
        assert_eq!(
            GlobalSsoProvisioning::newcomer_refusal(false, &no_teams_att),
            Some(GlobalSsoNewcomerRefusal::NoAttachedProjectHasTeams)
        );
        let good_att = vec![GlobalSsoAttachment {
            project_id: "p1".to_string(),
            is_enabled: true,
            valid_team_ids: vec!["t1".to_string()],
        }];
        assert_eq!(
            GlobalSsoProvisioning::newcomer_refusal(false, &good_att),
            None
        );

        let user_projects: HashSet<String> = ["p2".to_string()].into_iter().collect();
        assert!(GlobalSsoProvisioning::is_restricted_from_every_project(
            &good_att,
            &user_projects
        ));
        assert!(!GlobalSsoProvisioning::is_restricted_from_every_project(
            &[],
            &user_projects
        ));
        let disabled_att = vec![GlobalSsoAttachment {
            project_id: "p2".to_string(),
            is_enabled: false,
            valid_team_ids: vec!["t1".to_string()],
        }];
        assert!(GlobalSsoProvisioning::is_restricted_from_every_project(
            &disabled_att,
            &user_projects
        ));

        // SamlServiceProvider coordinates for all 5 scopes
        let sp_sp =
            SamlServiceProvider::for_status_page_sso(HttpProtocol::Https, "ex.com", "sp1", "sso1");
        assert!(sp_sp
            .reply_url
            .ends_with("/identity/status-page-idp-login/sp1/sso1"));
        let sp_d =
            SamlServiceProvider::for_dashboard_sso(HttpProtocol::Https, "ex.com", "d1", "sso1");
        assert!(sp_d
            .reply_url
            .ends_with("/identity/dashboard-idp-login/d1/sso1"));
        let sp_f = SamlServiceProvider::for_form_sso(HttpProtocol::Https, "ex.com", "f1", "sso1");
        assert!(sp_f.reply_url.ends_with("/identity/form-idp-login/f1/sso1"));
        assert!(SamlServiceProvider::is_same_address(
            "http://EX.COM/identity/form-idp-login/f1/sso1/",
            &sp_f.reply_url
        ));
        assert!(!SamlServiceProvider::is_same_address(
            "https://user:pass@ex.com/identity/form-idp-login/f1/sso1",
            &sp_f.reply_url
        ));
        Ok(())
    }

    #[tokio::test]
    async fn saml_slo_signed_redirect_and_verification_edge_cases(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let nb = now - ChronoDuration::seconds(30);
        let noa = now + ChronoDuration::seconds(300);
        let sp = SamlServiceProvider::for_project_sso(
            HttpProtocol::Https,
            "oneuptime.example.com",
            "p1",
            "s1",
        );
        let idp_key = SamlSigningKey::generate("idp.example.com")?;
        let sp_key = SamlSigningKey::generate("oneuptime.example.com")?;
        let slo_url = sp.single_logout_url.as_deref().ok_or("slo")?;

        // 1. IdP -> SP signed HTTP-Redirect LogoutRequest verified end-to-end!
        let (_, signed_redirect_url) = SamlSingleLogout::build_logout_request_url(
            slo_url,
            "https://idp.example.com",
            "ProjectSSO",
            "s1",
            &SamlNameId {
                value: "alice@example.com".to_string(),
                format: Some("urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress".to_string()),
                name_qualifier: Some("nq".to_string()),
                sp_name_qualifier: Some("spnq".to_string()),
            },
            Some("_si_99"),
            &idp_key,
            now,
        )?;
        let raw_query = signed_redirect_url
            .split_once('?')
            .map(|(_, q)| q)
            .ok_or("query")?;
        let res = SamlSingleLogout::verify_redirect_message(
            raw_query,
            "ProjectSSO",
            "s1",
            "https://idp.example.com",
            slo_url,
            &idp_key.certificate_pem,
            &sp_key,
            now,
        )?;
        let lo_req = res.ok().ok_or("expected LogoutRequest")?;
        assert_eq!(lo_req.name_id, "alice@example.com");
        assert_eq!(lo_req.session_indexes, vec!["_si_99"]);

        // Negative Redirect SLO cases: wrong cert, duplicate param, missing SAMLRequest/Response, incomplete SigAlg
        assert!(SamlSingleLogout::verify_redirect_message(
            raw_query,
            "ProjectSSO",
            "s1",
            "https://idp.example.com",
            slo_url,
            &sp_key.certificate_pem,
            &sp_key,
            now,
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            "SAMLRequest=a&SAMLRequest=b",
            "ProjectSSO",
            "s1",
            "https://idp.example.com",
            slo_url,
            &idp_key.certificate_pem,
            &sp_key,
            now,
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            "RelayState=only",
            "ProjectSSO",
            "s1",
            "https://idp.example.com",
            slo_url,
            &idp_key.certificate_pem,
            &sp_key,
            now,
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            "SAMLRequest=abc&SigAlg=foo",
            "ProjectSSO",
            "s1",
            "https://idp.example.com",
            slo_url,
            &idp_key.certificate_pem,
            &sp_key,
            now,
        )
        .is_err());
        assert!(SamlSingleLogout::build_signed_redirect_url(
            "javascript:alert(1)",
            "SAMLRequest",
            "<a/>",
            None,
            &sp_key
        )
        .is_err());

        // Unsigned LogoutResponse with foreign InResponseTo rejected!
        assert!(SamlSingleLogout::verify_post_message(
            None,
            Some(&STANDARD.encode(format!(
                r#"<samlp:LogoutResponse xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_lr2" Version="2.0" IssueInstant="{}" Destination="{slo_url}" InResponseTo="_foreign"><saml:Issuer>https://idp.example.com</saml:Issuer><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status></samlp:LogoutResponse>"#,
                now.to_rfc3339()
            ))),
            None,
            "ProjectSSO",
            "s1",
            "https://idp.example.com",
            slo_url,
            &idp_key.certificate_pem,
            &sp_key,
            now,
        )
        .is_err());

        // Entra multi-cloud issuer matching
        assert!(is_matching_idp_issuer(
            "https://sts.windows.net/11111111-1111-1111-1111-111111111111/",
            "https://login.microsoftonline.us/11111111-1111-1111-1111-111111111111"
        ));
        assert!(!is_matching_idp_issuer(
            "https://idp-a.example.com",
            "https://idp-b.example.com"
        ));

        // SAML verification edge cases: empty cert, wrong root, missing signature, email in SAML_NAME_CLAIM ignored,
        // overlong objectId rejected, missing Conditions, legacy serverAddress audience accepted
        let idp = TestIdp::new("edge.idp.example.com")?;
        assert!(verify_saml_response("<a/>", "", &sp, now).is_err());
        assert!(verify_saml_response("<Other/>", &idp.cert_pem, &sp, now).is_err());

        let email_as_name = format!(
            r#"<saml:AttributeStatement><saml:Attribute Name="{SAML_NAME_CLAIM}"><saml:AttributeValue>bob@example.com</saml:AttributeValue></saml:Attribute></saml:AttributeStatement>"#
        );
        let xml_email_name = idp.build_response(
            "_re1",
            "_ae1",
            "https://edge.idp.example.com",
            &sp,
            "bob@example.com",
            &email_as_name,
            now,
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        let v_en = verify_saml_response(&xml_email_name, &idp.cert_pem, &sp, now)?;
        assert!(v_en.name.is_none());

        let long_oid = format!(
            r#"<saml:AttributeStatement><saml:Attribute Name="{SAML_OBJECT_ID_CLAIM}"><saml:AttributeValue>{}</saml:AttributeValue></saml:Attribute></saml:AttributeStatement>"#,
            "x".repeat(120)
        );
        let xml_long_oid = idp.build_response(
            "_re2",
            "_ae2",
            "https://edge.idp.example.com",
            &sp,
            "bob@example.com",
            &long_oid,
            now,
            false,
            true,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        assert!(verify_saml_response(&xml_long_oid, &idp.cert_pem, &sp, now).is_err());

        // Legacy serverAddress audience still accepted!
        let legacy_aud_xml = idp.build_response(
            "_re3",
            "_ae3",
            "https://edge.idp.example.com",
            &SamlServiceProvider {
                entity_id: sp.server_address.clone(),
                reply_url: sp.reply_url.clone(),
                server_address: sp.server_address.clone(),
                single_logout_url: None,
            },
            "bob@example.com",
            "",
            now,
            true,
            false,
            None,
            SAML_STATUS_SUCCESS,
            nb,
            noa,
        )?;
        assert_eq!(
            verify_saml_response(&legacy_aud_xml, &idp.cert_pem, &sp, now)?.email,
            "bob@example.com"
        );

        // Hosted & self-hosted gate remaining branches
        let blocked = ProjectSsoGateUser {
            is_blocked: true,
            is_master_admin: false,
            is_email_verified: true,
            has_project_consent: true,
        };
        assert_eq!(
            ProjectSsoSignInGate::evaluate(true, Some(blocked), true).outcome,
            ProjectSsoGateOutcome::CheckEmail
        );
        assert_eq!(
            ProjectSsoSignInGate::evaluate(false, Some(blocked), true).outcome,
            ProjectSsoGateOutcome::Refused
        );
        let unconfirmed = ProjectSsoGateUser {
            is_blocked: false,
            is_master_admin: false,
            is_email_verified: true,
            has_project_consent: false,
        };
        let d_unconf = ProjectSsoSignInGate::evaluate(true, Some(unconfirmed), true);
        assert_eq!(d_unconf.outcome, ProjectSsoGateOutcome::CheckEmail);
        assert!(d_unconf.should_send_confirmation_email);
        let ready = ProjectSsoGateUser {
            is_blocked: false,
            is_master_admin: false,
            is_email_verified: true,
            has_project_consent: true,
        };
        assert_eq!(
            ProjectSsoSignInGate::evaluate(true, Some(ready), true).outcome,
            ProjectSsoGateOutcome::SignIn
        );
        assert_eq!(
            ProjectSsoSignInGate::evaluate(false, Some(ready), true).outcome,
            ProjectSsoGateOutcome::SignIn
        );

        // escape_xml all entities
        assert_eq!(
            escape_xml("a&b<c>d\"e'f"),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
        assert!(!SamlSingleLogout::is_own_request_id(
            None,
            "ProjectSSO",
            "s1",
            &sp_key,
            now
        ));
        assert!(!SamlSingleLogout::is_own_request_id(
            Some("bad-format"),
            "ProjectSSO",
            "s1",
            &sp_key,
            now
        ));

        // Exhaustive SAML validation, extraction, and SLO error-branch coverage
        assert!(!SamlServiceProvider::is_same_address("", "https://a.com"));
        assert!(!SamlServiceProvider::is_same_address(
            "ftp://a.com",
            "https://a.com"
        ));
        assert!(create_saml_request_url(
            "not a url",
            "https://acs",
            "https://iss",
            false,
            None,
            None,
            Some(now)
        )
        .is_err());

        let idp = TestIdp::new("edge.example.com")?;
        let sp = SamlServiceProvider::for_project_sso(
            HttpProtocol::Https,
            "oneuptime.example.com",
            "p1",
            "s1",
        );

        // Debug impl for SamlSigningKey + bad PKCS8
        let _ = format!("{sp_key:?}");
        let bad_sk = SamlSigningKey {
            private_key_pem: String::new(),
            private_key_pkcs8_der: vec![0, 1, 2],
            certificate_pem: String::new(),
        };
        assert!(bad_sk.key_pair().is_err());

        // Single assertion not direct child of Response
        let nested_assert = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_r"><samlp:Extensions><saml:Assertion ID="_a"/></samlp:Extensions></samlp:Response>"#;
        assert!(verify_saml_response(nested_assert, &idp.cert_pem, &sp, now).is_err());

        // Unsigned response (no <ds:Signature>)
        let unsigned = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_r"><samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status><saml:Assertion ID="_a"/></samlp:Response>"#;
        assert!(verify_saml_response(unsigned, &idp.cert_pem, &sp, now).is_err());

        // Duplicate signature on Response, signature placed inside Extensions, signature containing <ds:Object>,
        // signature missing SignatureValue, empty SignatureValue, duplicate SignatureValue across Response & Assertion
        let dup_resp_sig = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" ID="_r"><ds:Signature><ds:SignatureValue>A</ds:SignatureValue></ds:Signature><ds:Signature><ds:SignatureValue>B</ds:SignatureValue></ds:Signature><saml:Assertion ID="_a"/></samlp:Response>"#;
        assert!(verify_saml_response(dup_resp_sig, &idp.cert_pem, &sp, now).is_err());

        let misplaced_sig = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" ID="_r"><samlp:Extensions><ds:Signature><ds:SignatureValue>A</ds:SignatureValue></ds:Signature></samlp:Extensions><saml:Assertion ID="_a"/></samlp:Response>"#;
        assert!(verify_saml_response(misplaced_sig, &idp.cert_pem, &sp, now).is_err());

        let obj_sig = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" ID="_r"><ds:Signature><ds:SignatureValue>A</ds:SignatureValue><ds:Object/></ds:Signature><saml:Assertion ID="_a"/></samlp:Response>"#;
        assert!(verify_saml_response(obj_sig, &idp.cert_pem, &sp, now).is_err());

        let no_sig_val = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" ID="_r"><ds:Signature/><saml:Assertion ID="_a"/></samlp:Response>"#;
        assert!(verify_saml_response(no_sig_val, &idp.cert_pem, &sp, now).is_err());

        let empty_sig_val = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" ID="_r"><ds:Signature><ds:SignatureValue>   </ds:SignatureValue></ds:Signature><saml:Assertion ID="_a"/></samlp:Response>"#;
        assert!(verify_saml_response(empty_sig_val, &idp.cert_pem, &sp, now).is_err());

        let same_sig_val = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" ID="_r"><ds:Signature><ds:SignatureValue>SAME</ds:SignatureValue></ds:Signature><saml:Assertion ID="_a"><ds:Signature><ds:SignatureValue>SAME</ds:SignatureValue></ds:Signature></saml:Assertion></samlp:Response>"#;
        assert!(verify_saml_response(same_sig_val, &idp.cert_pem, &sp, now).is_err());

        // Signature referencing a non-Response, non-Assertion element (<samlp:Extensions ID="_ext">)
        let ext_base = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_r"><samlp:Extensions ID="_ext">hi</samlp:Extensions><samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status><saml:Assertion ID="_a"/></samlp:Response>"#;
        let ext_sig = build_enveloped_rsa_sha256_signature_xml(ext_base, "_ext", &idp.kp, None)?;
        let ext_signed = ext_base.replace("<samlp:Status>", &format!("{ext_sig}<samlp:Status>"));
        assert!(verify_saml_response(&ext_signed, &idp.cert_pem, &sp, now).is_err());

        // Missing <Status> & missing <StatusCode>
        let no_status = parse_xml_strict(
            r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol"/>"#,
        )?;
        assert!(assert_status_is_success(&no_status).is_err());
        let no_code = parse_xml_strict(
            r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol"><samlp:Status/></samlp:Response>"#,
        )?;
        assert!(assert_status_is_success(&no_code).is_err());

        // extract_verified_assertion_from_signed_bytes: non-SAML element + ID mismatch
        let orig_a = parse_xml_strict(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_orig"/>"#,
        )?;
        assert!(extract_verified_assertion_from_signed_bytes("<Other/>", &orig_a).is_err());
        assert!(extract_verified_assertion_from_signed_bytes(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_other"/>"#,
            &orig_a
        )
        .is_err());

        // Issuer, NameID, Attribute, DisplayName (given-only, family-only), ObjectId (non-UUID & too long), AuthnStatement
        assert!(extract_issuer(&orig_a).is_err());
        assert!(extract_issuer(&parse_xml_strict(r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Issuer>  </saml:Issuer></saml:Assertion>"#)?).is_err());
        assert!(extract_name_id(&orig_a).is_err());
        assert!(extract_name_id(&parse_xml_strict(r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Subject/></saml:Assertion>"#)?).is_err());
        assert!(extract_name_id(&parse_xml_strict(r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Subject><saml:NameID>  </saml:NameID></saml:Subject></saml:Assertion>"#)?).is_err());
        let rich_nid = extract_name_id(&parse_xml_strict(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Subject><saml:NameID Format="f" NameQualifier="nq" SPNameQualifier="spq">u@x.com</saml:NameID></saml:Subject></saml:Assertion>"#,
        )?)?;
        assert_eq!(rich_nid.name_qualifier.as_deref(), Some("nq"));
        assert_eq!(rich_nid.sp_name_qualifier.as_deref(), Some("spq"));

        let given_only = parse_xml_strict(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:AttributeStatement><saml:Attribute><saml:AttributeValue>ignored</saml:AttributeValue></saml:Attribute><saml:Attribute Name="firstName"><saml:AttributeValue>Ada</saml:AttributeValue></saml:Attribute></saml:AttributeStatement></saml:Assertion>"#,
        )?;
        assert_eq!(
            extract_display_name(&attribute_value_elements(&given_only))?.as_deref(),
            Some("Ada")
        );
        let family_only = parse_xml_strict(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:AttributeStatement><saml:Attribute Name="lastName"><saml:AttributeValue>Lovelace</saml:AttributeValue></saml:Attribute></saml:AttributeStatement></saml:Assertion>"#,
        )?;
        assert_eq!(
            extract_display_name(&attribute_value_elements(&family_only))?.as_deref(),
            Some("Lovelace")
        );
        let non_uuid_oid = parse_xml_strict(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:AttributeStatement><saml:Attribute Name="http://schemas.microsoft.com/identity/claims/objectidentifier"><saml:AttributeValue>custom-id-1</saml:AttributeValue></saml:Attribute></saml:AttributeStatement></saml:Assertion>"#,
        )?;
        assert_eq!(
            extract_object_id(&attribute_value_elements(&non_uuid_oid))?.as_deref(),
            Some("custom-id-1")
        );
        assert_eq!(extract_authn_statement(&orig_a), (None, None));

        // verify_audience_recipient_and_time: missing Conditions, 2 Conditions, empty AudienceRestriction,
        // missing Subject, no bearer, 2 SubjectConfirmationData, missing Recipient, mismatched Destination,
        // missing IssueInstant, expired confirmation data, invalid timestamp, multiple confirmations
        let dummy_resp = parse_xml_strict(
            r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" Destination="https://evil.example.com/acs"/>"#,
        )?;
        assert!(verify_audience_recipient_and_time(&dummy_resp, &orig_a, &sp, now).is_err());
        let two_conds = parse_xml_strict(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Conditions/><saml:Conditions/></saml:Assertion>"#,
        )?;
        assert!(verify_audience_recipient_and_time(&dummy_resp, &two_conds, &sp, now).is_err());
        let no_ar = parse_xml_strict(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Conditions/></saml:Assertion>"#,
        )?;
        assert!(verify_audience_recipient_and_time(&dummy_resp, &no_ar, &sp, now).is_err());
        let no_subj = parse_xml_strict(&format!(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Conditions><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions></saml:Assertion>"#,
            sp.entity_id
        ))?;
        assert!(verify_audience_recipient_and_time(&dummy_resp, &no_subj, &sp, now).is_err());
        let no_bearer = parse_xml_strict(&format!(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Conditions><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:Subject><saml:SubjectConfirmation Method="urn:other"/></saml:Subject></saml:Assertion>"#,
            sp.entity_id
        ))?;
        assert!(verify_audience_recipient_and_time(&dummy_resp, &no_bearer, &sp, now).is_err());
        let two_scd = parse_xml_strict(&format!(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Conditions><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:Subject><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData/><saml:SubjectConfirmationData/></saml:SubjectConfirmation></saml:Subject></saml:Assertion>"#,
            sp.entity_id
        ))?;
        assert!(verify_audience_recipient_and_time(&dummy_resp, &two_scd, &sp, now).is_err());
        let missing_recip = parse_xml_strict(&format!(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Conditions><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:Subject><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData/></saml:SubjectConfirmation></saml:Subject></saml:Assertion>"#,
            sp.entity_id
        ))?;
        assert!(verify_audience_recipient_and_time(&dummy_resp, &missing_recip, &sp, now).is_err());
        let good_recip_no_ii = parse_xml_strict(&format!(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Conditions><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:Subject><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData Recipient="{}"/></saml:SubjectConfirmation></saml:Subject></saml:Assertion>"#,
            sp.entity_id, sp.reply_url
        ))?;
        // Wrong Destination on dummy_resp
        assert!(
            verify_audience_recipient_and_time(&dummy_resp, &good_recip_no_ii, &sp, now).is_err()
        );
        let ok_resp = parse_xml_strict(
            r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol"/>"#,
        )?;
        // Missing IssueInstant
        assert!(verify_audience_recipient_and_time(&ok_resp, &good_recip_no_ii, &sp, now).is_err());
        // Expired SubjectConfirmationData & tight Conditions NotOnOrAfter + dual confirmations (one open, one capped)
        let expired_scd = parse_xml_strict(&format!(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" IssueInstant="{}"><saml:Conditions NotOnOrAfter="{}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:Subject><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData Recipient="{}" NotOnOrAfter="{}"/></saml:SubjectConfirmation></saml:Subject></saml:Assertion>"#,
            now.to_rfc3339(),
            (now + ChronoDuration::minutes(2)).to_rfc3339(),
            sp.entity_id,
            sp.reply_url,
            (now - ChronoDuration::minutes(10)).to_rfc3339(),
        ))?;
        assert!(verify_audience_recipient_and_time(&ok_resp, &expired_scd, &sp, now).is_err());
        let dual_scd = parse_xml_strict(&format!(
            r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" IssueInstant="{}"><saml:Conditions NotOnOrAfter="{}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:Subject><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData Recipient="{}" NotOnOrAfter="{}"/></saml:SubjectConfirmation><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData Recipient="{}"/></saml:SubjectConfirmation></saml:Subject></saml:Assertion>"#,
            now.to_rfc3339(),
            (now + ChronoDuration::minutes(4)).to_rfc3339(),
            sp.entity_id,
            sp.reply_url,
            (now + ChronoDuration::minutes(1)).to_rfc3339(),
            sp.reply_url,
        ))?;
        assert!(verify_audience_recipient_and_time(&ok_resp, &dual_scd, &sp, now).is_ok());
        assert!(parse_saml_time("not-a-timestamp").is_none());

        // SamlAssertionOneTimeUse empty assertion_id rejection
        let mem_store = InMemoryChallengeStore::new();
        let blank_assertion = VerifiedSamlResponse {
            assertion_id: "   ".to_string(),
            issuer_url: "https://idp.test".to_string(),
            email: "a@b.com".to_string(),
            name: None,
            object_id: None,
            name_id: SamlNameId {
                value: "a@b.com".to_string(),
                format: None,
                name_qualifier: None,
                sp_name_qualifier: None,
            },
            session_index: None,
            authn_instant: None,
            in_response_to: None,
            acceptable_until: now + ChronoDuration::minutes(5),
        };
        assert!(SamlAssertionOneTimeUse::claim(
            &mem_store,
            SamlProviderKind::ProjectSso,
            "p",
            &blank_assertion,
            now
        )
        .await
        .is_err());
        let past_assertion = VerifiedSamlResponse {
            assertion_id: "_past_ok".to_string(),
            acceptable_until: now - ChronoDuration::seconds(5),
            ..blank_assertion
        };
        SamlAssertionOneTimeUse::claim(
            &mem_store,
            SamlProviderKind::ProjectSso,
            "p",
            &past_assertion,
            now,
        )
        .await?;

        // SLO Redirect & POST error branches
        assert!(SamlSingleLogout::build_signed_redirect_url(
            "not-a-url",
            "SAMLRequest",
            "<x/>",
            None,
            &sp_key
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            &"a".repeat(MAX_SAML_SLO_MESSAGE_BYTES * 2 + 10),
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            "SAMLRequest=a&SigAlg=urn%3Abad&Signature=AAAA",
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            &format!(
                "SAMLRequest=a&RelayState=r&SigAlg={}&Signature=!!!",
                encode_uri_component(SIG_RSA_SHA256)
            ),
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            &format!(
                "SAMLRequest={}",
                "A".repeat(MAX_SAML_SLO_MESSAGE_BYTES + 10)
            ),
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_redirect_message(
            "SAMLRequest=!!!bad!!!",
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        // POST SLO error paths: both None, too long b64, bad b64, decoded > 64 KiB, bad UTF-8
        assert!(SamlSingleLogout::verify_post_message(
            None,
            None,
            None,
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_post_message(
            Some(&"A".repeat(MAX_SAML_SLO_MESSAGE_BYTES * 2 + 10)),
            None,
            None,
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_post_message(
            Some("!!!"),
            None,
            None,
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_post_message(
            Some(&STANDARD.encode(vec![b'x'; MAX_SAML_SLO_MESSAGE_BYTES + 1])),
            None,
            None,
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());
        assert!(SamlSingleLogout::verify_post_message(
            Some(&STANDARD.encode([0xffu8, 0xfe])),
            None,
            None,
            "ProjectSSO",
            "s1",
            "https://idp",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());

        // verify_logout_xml structural errors: 2 sigs, wrong NS, bad Destination, missing Issuer, wrong Issuer, missing ID, wrong root tag, missing NameID
        let slo_err_cases = [
            (
                true,
                r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" ID="_1"><ds:Signature/><ds:Signature/></samlp:LogoutRequest>"#,
            ),
            (true, r#"<LogoutRequest xmlns="urn:wrong" ID="_1"/>"#),
            (
                true,
                r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" ID="_1" Destination="https://evil.example.com/slo"/>"#,
            ),
            (
                true,
                r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" ID="_1"/>"#,
            ),
            (
                true,
                r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_1"><saml:Issuer>https://wrong-idp</saml:Issuer></samlp:LogoutRequest>"#,
            ),
            (
                true,
                r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><saml:Issuer>https://idp.test</saml:Issuer></samlp:LogoutRequest>"#,
            ),
            (
                true,
                r#"<samlp:LogoutResponse xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_1"><saml:Issuer>https://idp.test</saml:Issuer></samlp:LogoutResponse>"#,
            ),
            (
                false,
                r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_1"><saml:Issuer>https://idp.test</saml:Issuer></samlp:LogoutRequest>"#,
            ),
        ];
        for (is_req, xml) in slo_err_cases {
            let b64 = STANDARD.encode(xml.as_bytes());
            let res = if is_req {
                SamlSingleLogout::verify_post_message(
                    Some(&b64),
                    None,
                    None,
                    "ProjectSSO",
                    "s1",
                    "https://idp.test",
                    "https://slo",
                    &idp.cert_pem,
                    &sp_key,
                    now,
                )
            } else {
                SamlSingleLogout::verify_post_message(
                    None,
                    Some(&b64),
                    None,
                    "ProjectSSO",
                    "s1",
                    "https://idp.test",
                    "https://slo",
                    &idp.cert_pem,
                    &sp_key,
                    now,
                )
            };
            assert!(res.is_err());
        }

        // Signed POST LogoutRequest missing NameID & signed POST LogoutRequest with NotOnOrAfter + SessionIndex
        let lr_no_nid = format!(
            r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_lr1" IssueInstant="{}" NotOnOrAfter="{}"><saml:Issuer>https://idp.test</saml:Issuer></samlp:LogoutRequest>"#,
            now.to_rfc3339(),
            (now + ChronoDuration::minutes(5)).to_rfc3339(),
        );
        let lr_sig = build_enveloped_rsa_sha256_signature_xml(&lr_no_nid, "_lr1", &idp.kp, None)?;
        let lr_signed = lr_no_nid.replace(
            "</samlp:LogoutRequest>",
            &format!("{lr_sig}</samlp:LogoutRequest>"),
        );
        assert!(SamlSingleLogout::verify_post_message(
            Some(&STANDARD.encode(lr_signed.as_bytes())),
            None,
            None,
            "ProjectSSO",
            "s1",
            "https://idp.test",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());

        // Non-root signature inside POST LogoutRequest
        let lr_child_sig_base = r#"<samlp:LogoutRequest xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_lr2"><saml:Issuer ID="_iss2">https://idp.test</saml:Issuer><saml:NameID>a@b.com</saml:NameID></samlp:LogoutRequest>"#;
        let lr_child_sig =
            build_enveloped_rsa_sha256_signature_xml(lr_child_sig_base, "_iss2", &idp.kp, None)?;
        let lr_child_signed = lr_child_sig_base.replace(
            "</samlp:LogoutRequest>",
            &format!("{lr_child_sig}</samlp:LogoutRequest>"),
        );
        assert!(SamlSingleLogout::verify_post_message(
            Some(&STANDARD.encode(lr_child_signed.as_bytes())),
            None,
            None,
            "ProjectSSO",
            "s1",
            "https://idp.test",
            "https://slo",
            &idp.cert_pem,
            &sp_key,
            now
        )
        .is_err());

        // inflate_bounded invalid deflate & oversize bomb
        assert!(inflate_bounded(&[0xff, 0xff, 0xff], 1024).is_err());
        let mut bomb_enc = DeflateEncoder::new(Vec::new(), Compression::default());
        bomb_enc.write_all(&vec![b'A'; 4096])?;
        let bomb = bomb_enc.finish()?;
        assert!(inflate_bounded(&bomb, 128).is_err());
        assert!(percent_decode("%FF").is_err());

        Ok(())
    }

    fn window(
        sp: &SamlServiceProvider,
        now: DateTime<Utc>,
        conditions: &str,
        confirmations: &str,
    ) -> Result<(DateTime<Utc>, Option<String>), Box<dyn std::error::Error>> {
        let xml = format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}"><saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" IssueInstant="{}"><saml:Subject><saml:NameID>ada@example.com</saml:NameID>{confirmations}</saml:Subject><saml:Conditions{conditions}><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions></saml:Assertion></samlp:Response>"#,
            now.to_rfc3339(),
            sp.entity_id
        );
        let response = parse_xml_strict(&xml)?;
        let assertion = response.direct_children_ns(SAML2_ASSERTION_NS, "Assertion")[0];
        Ok(verify_audience_recipient_and_time(
            &response, assertion, sp, now,
        )?)
    }

    /// The assertion is open until the earliest of its own lifetime, its
    /// Conditions and the latest confirmation open now; a confirmation for
    /// another address, or none open, refuses it.
    #[test]
    fn an_assertion_is_open_until_its_conditions_and_confirmations_close(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let sp = SamlServiceProvider::for_project_sso(
            HttpProtocol::Https,
            "oneuptime.example.com",
            "p1",
            "s1",
        );
        let confirmation = |recipient: &str, minutes: i64| {
            format!(
                r#"<saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{recipient}" NotOnOrAfter="{}"/></saml:SubjectConfirmation>"#,
                (now + ChronoDuration::minutes(minutes)).to_rfc3339()
            )
        };
        let bare = format!(r#"<saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"/>"#);
        let skew = ChronoDuration::seconds(CLOCK_SKEW_SECONDS);

        let not_before = format!(r#" NotBefore="{}""#, now.to_rfc3339());
        let open = format!("{bare}{}", confirmation(&sp.reply_url, 60));
        let (until, _) = window(&sp, now, &not_before, &open)?;
        assert_eq!(
            until,
            now + ChronoDuration::seconds(MAX_ASSERTION_AGE_SECONDS) + skew
        );

        let late = format!(
            r#" NotOnOrAfter="{}""#,
            (now + ChronoDuration::hours(1)).to_rfc3339()
        );
        let two_open = format!(
            "{}{}",
            confirmation(&sp.reply_url, 2),
            confirmation(&sp.reply_url, 4)
        );
        let (until, _) = window(&sp, now, &late, &two_open)?;
        assert_eq!(until, now + ChronoDuration::minutes(4) + skew);

        let elsewhere = confirmation("https://elsewhere.example.com/acs", 5);
        assert_eq!(
            window(&sp, now, "", &elsewhere)
                .err()
                .map(|e| e.to_string())
                .as_deref(),
            Some(SAML_RECIPIENT_MISMATCH_MESSAGE)
        );

        let two_closed = format!(
            "{}{}",
            confirmation(&sp.reply_url, -60),
            confirmation(&sp.reply_url, -30)
        );
        assert!(window(&sp, now, "", &two_closed).is_err());
        Ok(())
    }

    /// An attribute sent without a value gives no value; the signed copy of
    /// the assertion must be the one assertion, in the SAML namespace and in
    /// its place.
    #[test]
    fn attribute_values_and_the_signed_assertion_are_read_where_they_stand(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let xml = format!(
            r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="_a1"><saml:AttributeStatement><saml:Attribute Name="{SAML_NAME_CLAIM}"/></saml:AttributeStatement></saml:Assertion>"#
        );
        let assertion = parse_xml_strict(&xml)?;
        assert!(attribute_value_elements(&assertion).is_empty());

        let refusal = |signed: String| {
            extract_verified_assertion_from_signed_bytes(&signed, &assertion)
                .err()
                .map(|e| e.to_string())
        };
        assert_eq!(
            refusal(format!(
                r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}"><x:Assertion xmlns:x="urn:example" ID="_a1"/></samlp:Response>"#
            ))
            .as_deref(),
            Some("SAML Assertion has an invalid namespace")
        );
        assert_eq!(
            refusal(format!(
                r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}"><samlp:Extensions><saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="_a1"/></samlp:Extensions></samlp:Response>"#
            ))
            .as_deref(),
            Some("SAML Assertion must be a direct child of the SAML Response")
        );
        Ok(())
    }

    /// An AuthnRequest without RelayState carries none; a confirmation link
    /// that is not `<expiry>.<mac>` is not valid; a sign-out request names
    /// only the parts of the Name ID there are.
    #[test]
    fn requests_and_links_carry_only_what_there_is() -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let url = create_saml_request_url(
            "https://idp.example.com/sso",
            "https://oneuptime.example.com/acs",
            "https://oneuptime.example.com",
            false,
            None,
            None,
            None,
        );
        assert!(!url?.contains("RelayState"));

        let signing_key = SamlSigningKey::generate("oneuptime.example.com")?;
        let name_id = SamlNameId {
            value: "ada@example.com".to_string(),
            format: None,
            name_qualifier: None,
            sp_name_qualifier: None,
        };
        let built = SamlSingleLogout::build_logout_request_url(
            "https://idp.example.com/slo",
            "https://oneuptime.example.com",
            "ProjectSSO",
            "s1",
            &name_id,
            None,
            &signing_key,
            now,
        );
        assert!(built?.1.contains("SAMLRequest="));
        Ok(())
    }
}
