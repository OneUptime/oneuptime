//! Offline Ed25519 enterprise licensing, RFC 7638 JWK thumbprint verification,
//! declarative GitOps token loading, millisecond-exact grace/trial classification,
//! under-enforcing seat arithmetic, license server rate limiting, and client/server HTTP routes (`#13753`).

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub use crate::pg_license::*;
use std::path::Path;
use thiserror::Error;

mod provider;
pub use provider::*;

/// Hard upper bound on a compact Ed25519 license token (bytes).
pub const LICENSE_TOKEN_MAX_LENGTH: usize = 4096;

/// `alg` of the licenses issued before signed ones: recognised by its header
/// alone and never verifiable offline (`LEGACY_LICENSE_TOKEN_ALGORITHM` in `LicenseToken.ts`).
pub const LEGACY_LICENSE_TOKEN_ALGORITHM: &str = "HS256";

/// Required JWS `iss` claim.
pub const LICENSE_TOKEN_ISSUER: &str = "https://oneuptime.com";

/// Required JWS `aud` claim.
pub const LICENSE_TOKEN_AUDIENCE: &str = "oneuptime-enterprise-license";

/// Compiled-in production Ed25519 trusted key ID (RFC 7638 JWK SHA-256 thumbprint).
pub const PRODUCTION_LICENSE_KEY_ID: &str = "vvbOO2N2qmM6A7D1L5NK7NHaAEauC42jGJcqO6mdLmM";

/// Compiled-in production Ed25519 SPKI PEM public key.
pub const PRODUCTION_LICENSE_PUBLIC_KEY_PEM: &str = "\
-----BEGIN PUBLIC KEY-----\n\
MCowBQYDK2VwAyEAAZ3zYqvNcRKJ0ZyZ88zOPlv6LTZ7ULV0WOXKZO8NoSY=\n\
-----END PUBLIC KEY-----";

/// Grace period after license expiration (`30` days inclusive).
pub const GRACE_PERIOD_DAYS: i64 = 30;

/// Trial period after first Enterprise Edition observation (`14` days inclusive).
pub const TRIAL_PERIOD_DAYS: i64 = 14;

/// Cache TTL for license inputs (`60` seconds).
pub const LICENSE_INPUTS_CACHE_TTL_MS: i64 = 60_000;

/// Retry interval after a failed DB read (`5` seconds, preserving last good inputs).
pub const LICENSE_INPUTS_RETRY_AFTER_FAILURE_MS: i64 = 5_000;

/// Short snapshot reuse ceiling (`1` second), further capped at expiry/grace boundaries.
pub const LICENSE_SNAPSHOT_REUSE_MS: i64 = 1_000;

/// Maximum distinct instances allowed per license key on the license server.
pub const MAX_INSTANCES_PER_LICENSE: usize = 100;

/// What the license server answers an instance past [`MAX_INSTANCES_PER_LICENSE`]
/// (`upsertLicenseInstance`).
pub(crate) const TOO_MANY_INSTANCES: &str =
    "Too many instances are registered for this license. Please contact support@oneuptime.com.";

/// Installations a license page link may issue offline tokens for on its own
/// (`MAX_SELF_SERVED_OFFLINE_INSTALLATIONS`); another one takes a word with sales.
pub const MAX_SELF_SERVED_OFFLINE_INSTALLATIONS: usize = 10;

/// Forbidden JWS protected header parameters (immediate reject).
pub const FORBIDDEN_JWS_HEADERS: &[&str] = &["crit", "jku", "jwk", "x5u", "x5c"];

/// DER prefix for an Ed25519 SubjectPublicKeyInfo (12 bytes + 32-byte raw key = 44 bytes).
const ED25519_SPKI_PREFIX: &[u8] = &[
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Errors arising from license parsing, verification, key loading, or API calls.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LicenseError {
    /// Compact token exceeds maximum length or is malformed.
    #[error("malformed license token: {0}")]
    MalformedToken(String),
    /// Header contains a forbidden parameter or no `kid`.
    #[error("invalid JWS header: {0}")]
    InvalidHeader(String),
    /// Header's `alg` is not `EdDSA` (a legacy `HS256` license carries this, see
    /// `LEGACY_LICENSE_TOKEN_ALGORITHM`).
    #[error("unsupported license token algorithm: {0}")]
    UnsupportedAlgorithm(String),
    /// Trusted key configuration is invalid (private key supplied or thumbprint mismatch).
    #[error("invalid trusted public key: {0}")]
    InvalidTrustedKey(String),
    /// Unknown key identifier (`kid`) not in trusted key ring.
    #[error("unknown license key id: {0}")]
    UnknownKeyId(String),
    /// Ed25519 signature verification failed.
    #[error("invalid Ed25519 signature")]
    InvalidSignature,
    /// Claims failed strict schema or issuer/audience validation.
    #[error("invalid license claims: {0}")]
    InvalidClaims(String),
    /// Bound `instanceId` does not match local `GlobalConfig.instanceId`.
    #[error("instance-mismatch")]
    InstanceMismatch,
    /// Signing failed during token issuance.
    #[error("token signing failed: {0}")]
    Signing(String),
}

// ============================================================================
// Append-Only EnterpriseFeature Enum & Gated Schema Registry
// ============================================================================

/// Append-only wire enum of Enterprise Edition feature flags.
/// Retired value `"sso"` MUST NEVER be reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EnterpriseFeature {
    /// Wildcard `"*"` granting every enterprise feature.
    #[serde(rename = "*")]
    All,
    /// SCIM 2.0 provisioning (`ProjectSCIM`, `StatusPageSCIM`).
    #[serde(rename = "scim")]
    Scim,
    /// Team compliance settings and reports.
    #[serde(rename = "team-compliance")]
    TeamCompliance,
    /// Audit log recording and export.
    #[serde(rename = "audit-logs")]
    AuditLogs,
    /// Admin instance health console.
    #[serde(rename = "instance-health")]
    InstanceHealth,
    /// Per-project and per-resource telemetry retention policies.
    #[serde(rename = "telemetry-retention")]
    TelemetryRetention,
    /// Custom RBAC roles and permissions.
    #[serde(rename = "custom-roles")]
    CustomRoles,
    /// IP allowlists on status pages, dashboards, and forms.
    #[serde(rename = "ip-allowlists")]
    IpAllowlists,
    /// Status page footer branding toggle.
    #[serde(rename = "status-page-branding")]
    StatusPageBranding,
    /// Status page private-user access controls.
    #[serde(rename = "status-page-access-controls")]
    StatusPageAccessControls,
    /// Automated database & telemetry backups.
    #[serde(rename = "backups")]
    Backups,
    /// Custom outbound notification channels.
    #[serde(rename = "custom-notification-channels")]
    CustomNotificationChannels,
    /// Global & SSO session lifetime limits.
    #[serde(rename = "session-length")]
    SessionLength,
    /// Configurable help and support links.
    #[serde(rename = "help-and-support")]
    HelpAndSupport,
}

impl EnterpriseFeature {
    /// Parses a wire feature name; explicitly rejects retired `"sso"`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "*" => Some(Self::All),
            "scim" => Some(Self::Scim),
            "team-compliance" => Some(Self::TeamCompliance),
            "audit-logs" => Some(Self::AuditLogs),
            "instance-health" => Some(Self::InstanceHealth),
            "telemetry-retention" => Some(Self::TelemetryRetention),
            "custom-roles" => Some(Self::CustomRoles),
            "ip-allowlists" => Some(Self::IpAllowlists),
            "status-page-branding" => Some(Self::StatusPageBranding),
            "status-page-access-controls" => Some(Self::StatusPageAccessControls),
            "backups" => Some(Self::Backups),
            "custom-notification-channels" => Some(Self::CustomNotificationChannels),
            "session-length" => Some(Self::SessionLength),
            "help-and-support" => Some(Self::HelpAndSupport),
            _ => None,
        }
    }

    /// Canonical wire string for this feature.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "*",
            Self::Scim => "scim",
            Self::TeamCompliance => "team-compliance",
            Self::AuditLogs => "audit-logs",
            Self::InstanceHealth => "instance-health",
            Self::TelemetryRetention => "telemetry-retention",
            Self::CustomRoles => "custom-roles",
            Self::IpAllowlists => "ip-allowlists",
            Self::StatusPageBranding => "status-page-branding",
            Self::StatusPageAccessControls => "status-page-access-controls",
            Self::Backups => "backups",
            Self::CustomNotificationChannels => "custom-notification-channels",
            Self::SessionLength => "session-length",
            Self::HelpAndSupport => "help-and-support",
        }
    }
}

/// Returns the required `EnterpriseFeature` if `table_name` is an Enterprise-gated table.
pub fn gated_feature_for_table(table_name: &str) -> Option<EnterpriseFeature> {
    match table_name {
        "ProjectSCIM" | "StatusPageSCIM" => Some(EnterpriseFeature::Scim),
        "TeamComplianceSetting" => Some(EnterpriseFeature::TeamCompliance),
        "CustomRole" | "CustomRolePermission" | "TeamCustomRole" | "ApiKeyCustomRole" => {
            Some(EnterpriseFeature::CustomRoles)
        }
        "AuditLogExport" => Some(EnterpriseFeature::AuditLogs),
        "BackupSetting" | "BackupRun" => Some(EnterpriseFeature::Backups),
        "CustomNotificationChannel" => Some(EnterpriseFeature::CustomNotificationChannels),
        _ => None,
    }
}

/// The resource tables whose telemetry retention can be overridden
/// (`TELEMETRY_RETENTION_RESOURCE_TABLE_NAMES` in `EnterpriseEdition.ts`). Other
/// tables with a retention column, such as `TelemetryUsageBilling`, are not gated.
const TELEMETRY_RETENTION_RESOURCE_TABLE_NAMES: &[&str] = &[
    "Service",
    "Host",
    "DockerHost",
    "PodmanHost",
    "DockerSwarmCluster",
    "KubernetesCluster",
    "ProxmoxCluster",
    "OpenStackCloud",
    "CephCluster",
    "StorageArray",
    "VMwareVCenter",
    "XcpNgPool",
    "IoTFleet",
    "CloudResource",
    "ServerlessFunction",
    "DatabaseServer",
    "RumApplication",
];

/// Returns the required `EnterpriseFeature` if setting a non-null/non-empty value on
/// `(table_name, column_name)` requires an Enterprise feature. Clearing a column is ALWAYS allowed.
pub fn gated_feature_for_column(
    table_name: &str,
    column_name: &str,
    is_clearing_value: bool,
) -> Option<EnterpriseFeature> {
    if is_clearing_value {
        return None;
    }
    match (table_name, column_name) {
        ("Project", "telemetryRetentionConfig") => Some(EnterpriseFeature::TelemetryRetention),
        (table, "retainTelemetryDataForDays" | "telemetryRetentionConfig")
            if TELEMETRY_RETENTION_RESOURCE_TABLE_NAMES.contains(&table) =>
        {
            Some(EnterpriseFeature::TelemetryRetention)
        }
        ("StatusPage" | "Dashboard" | "Form", "ipWhitelist") => {
            Some(EnterpriseFeature::IpAllowlists)
        }
        ("StatusPage", "hidePoweredByOneUptimeBranding") => {
            Some(EnterpriseFeature::StatusPageBranding)
        }
        (
            "StatusPage",
            "privateUserSessionLengthInHours"
            | "limitSubscribersToPrivateUsers"
            | "allowedSubscriberEmailDomains",
        ) => Some(EnterpriseFeature::StatusPageAccessControls),
        ("UserNotificationRule", "customNotificationChannelId")
        | ("UserNotificationSetting", "alertByCustomChannel") => {
            Some(EnterpriseFeature::CustomNotificationChannels)
        }
        (
            "GlobalConfig",
            "sessionLengthInMinutes"
            | "sessionIdleTimeoutInMinutes"
            | "useSeparateSsoSessionLengths"
            | "ssoSessionLengthInMinutes"
            | "ssoSessionIdleTimeoutInMinutes",
        ) => Some(EnterpriseFeature::SessionLength),
        _ => None,
    }
}

// ============================================================================
// Ed25519 SPKI Parsing, RFC 7638 JWK Thumbprint & Trusted Key Ring
// ============================================================================

/// Extracts raw 32-byte Ed25519 public key from a PEM SPKI document.
/// Refuses any PEM containing `"PRIVATE KEY"`.
pub fn parse_ed25519_spki_pem(pem: &str) -> Result<[u8; 32], LicenseError> {
    if pem.to_ascii_uppercase().contains("PRIVATE KEY") {
        return Err(LicenseError::InvalidTrustedKey(
            "refusing private key PEM in trusted key ring".to_string(),
        ));
    }
    let mut b64 = String::new();
    let mut in_block = false;
    for line in pem.lines().map(str::trim) {
        if line == "-----BEGIN PUBLIC KEY-----" {
            in_block = true;
            continue;
        }
        if line == "-----END PUBLIC KEY-----" {
            break;
        }
        if in_block {
            b64.push_str(line);
        }
    }
    if b64.is_empty() {
        return Err(LicenseError::InvalidTrustedKey(
            "missing PUBLIC KEY PEM block".to_string(),
        ));
    }
    let der = BASE64_STD
        .decode(b64.as_bytes())
        .map_err(|e| LicenseError::InvalidTrustedKey(format!("invalid PEM base64: {e}")))?;
    if der.len() != 44 || !der.starts_with(ED25519_SPKI_PREFIX) {
        return Err(LicenseError::InvalidTrustedKey(
            "DER is not a valid Ed25519 SubjectPublicKeyInfo".to_string(),
        ));
    }
    let mut raw = [0u8; 32];
    raw.copy_from_slice(&der[12..44]);
    Ok(raw)
}

/// Encodes a raw 32-byte Ed25519 public key into a standard SPKI PEM string.
pub fn encode_ed25519_spki_pem(raw_pub: &[u8; 32]) -> String {
    let mut der = Vec::with_capacity(44);
    der.extend_from_slice(ED25519_SPKI_PREFIX);
    der.extend_from_slice(raw_pub);
    let b64 = BASE64_STD.encode(&der);
    format!("-----BEGIN PUBLIC KEY-----\n{b64}\n-----END PUBLIC KEY-----")
}

/// Computes the RFC 7638 JWK SHA-256 base64url thumbprint of an Ed25519 public key:
/// `base64url(SHA-256({"crv":"Ed25519","kty":"OKP","x":"<b64url_32bytes>"}))`.
pub fn compute_ed25519_jwk_thumbprint(raw_pub: &[u8; 32]) -> String {
    jwk_thumbprint(raw_pub)
}

/// `compute_ed25519_jwk_thumbprint` over the raw key as a key pair hands it out.
fn jwk_thumbprint(raw_pub: &[u8]) -> String {
    let x = BASE64_URL.encode(raw_pub);
    let canonical_jwk = format!(r#"{{"crv":"Ed25519","kty":"OKP","x":"{x}"}}"#);
    let digest = Sha256::digest(canonical_jwk.as_bytes());
    BASE64_URL.encode(digest)
}

/// Verified ring of trusted Ed25519 public keys keyed by RFC 7638 `kid`.
#[derive(Debug, Clone, Default)]
pub struct TrustedLicenseKeyRing {
    keys: BTreeMap<String, [u8; 32]>,
}

impl TrustedLicenseKeyRing {
    /// Returns the compiled-in production trusted key ring.
    pub fn production() -> Result<Self, LicenseError> {
        let mut ring = Self {
            keys: BTreeMap::new(),
        };
        ring.insert_verified_pem(PRODUCTION_LICENSE_KEY_ID, PRODUCTION_LICENSE_PUBLIC_KEY_PEM)?;
        Ok(ring)
    }

    /// Creates an empty key ring (for custom/test trust roots).
    pub fn empty() -> Self {
        Self {
            keys: BTreeMap::new(),
        }
    }

    /// Inserts a public key PEM after verifying it is not a private key and its
    /// RFC 7638 JWK thumbprint equals `expected_kid`.
    pub fn insert_verified_pem(
        &mut self,
        expected_kid: &str,
        pem: &str,
    ) -> Result<(), LicenseError> {
        let raw = parse_ed25519_spki_pem(pem)?;
        let actual = compute_ed25519_jwk_thumbprint(&raw);
        if actual != expected_kid {
            return Err(LicenseError::InvalidTrustedKey(format!(
                "thumbprint mismatch: expected {expected_kid}, got {actual}"
            )));
        }
        self.keys.insert(expected_kid.to_string(), raw);
        Ok(())
    }

    /// Looks up a raw 32-byte Ed25519 public key by `kid`.
    pub fn get(&self, kid: &str) -> Option<&[u8; 32]> {
        self.keys.get(kid)
    }
}

// ============================================================================
// Compact Ed25519 JWS License Token Parser, Verifier & Issuer
// ============================================================================

/// Optional environment classification carried leniently on license tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LicenseEnvironment {
    /// Production deployment.
    Production,
    /// Non-production (staging/dev/test) deployment.
    NonProduction,
}

/// Verified claims extracted from an Ed25519 enterprise license token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseTokenClaims {
    /// Must equal `"https://oneuptime.com"`.
    pub iss: String,
    /// Must equal `"oneuptime-enterprise-license"`.
    pub aud: String,
    /// License record identifier (non-empty).
    pub sub: String,
    /// License key string (non-empty).
    pub license_key: String,
    /// Licensed company/organization name.
    pub company_name: String,
    /// Seat limit (`None` = unlimited).
    pub user_limit: Option<u64>,
    /// Whether this is an evaluation license.
    pub is_evaluation: bool,
    /// Entitled feature strings (e.g. `["*"]` or individual feature names).
    pub features: Vec<String>,
    /// Expiration timestamp (Unix epoch seconds).
    pub exp: i64,
    /// Informational issued-at timestamp (never causes clock-skew rejection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iat: Option<i64>,
    /// Optional local `GlobalConfig.instanceId` binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Optional environment classification (read leniently).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<LicenseEnvironment>,
    /// Enterprise custom-branding grant (read leniently; only literal `true` grants; never emitted as `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_be_white_labelled: Option<bool>,
}

/// Never prints the license key: whoever holds it activates the license.
impl fmt::Debug for LicenseTokenClaims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseTokenClaims")
            .field("iss", &self.iss)
            .field("aud", &self.aud)
            .field("sub", &self.sub)
            .field("company_name", &self.company_name)
            .field("user_limit", &self.user_limit)
            .field("is_evaluation", &self.is_evaluation)
            .field("features", &self.features)
            .field("exp", &self.exp)
            .field("iat", &self.iat)
            .field("instance_id", &self.instance_id)
            .field("environment", &self.environment)
            .field("can_be_white_labelled", &self.can_be_white_labelled)
            .finish_non_exhaustive()
    }
}

/// Whether `segment` is non-empty unpadded base64url (`BASE64URL_SEGMENT` in `LicenseToken.ts`).
fn is_base64url_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Decodes a segment `is_base64url_segment` accepted. Only the canonical
/// encoding decodes: the `URL_SAFE_NO_PAD` engine refuses padding and a last
/// character carrying stray trailing bits, so no other spelling of the same
/// bytes gets through.
fn decode_canonical_base64url(segment: &str, label: &str) -> Result<Vec<u8>, LicenseError> {
    BASE64_URL
        .decode(segment.as_bytes())
        .map_err(|e| LicenseError::MalformedToken(format!("base64url decode {label}: {e}")))
}

/// Decodes a canonical segment holding a JSON object (`LicenseToken.decodeJsonSegment`).
fn decode_json_object_segment(
    segment: &str,
    label: &str,
) -> Result<serde_json::Map<String, serde_json::Value>, LicenseError> {
    let bytes = decode_canonical_base64url(segment, label)?;
    match serde_json::from_slice(&bytes) {
        Ok(serde_json::Value::Object(object)) => Ok(object),
        _ => Err(LicenseError::MalformedToken(format!(
            "{label} is not a JSON object"
        ))),
    }
}

/// Strictly parses and cryptographically verifies an Ed25519 compact JWS license token.
/// - Rejects tokens > `LICENSE_TOKEN_MAX_LENGTH` bytes.
/// - Enforces canonical base64url on all 3 segments.
/// - Rejects forbidden JWS headers (`crit`, `jku`, `jwk`, `x5u`, `x5c`).
/// - Does NOT check `nbf` or `iat` (clock skew never invalidates a license).
/// - If `claims.instance_id` is present, requires byte-for-byte match against `local_instance_id`.
pub fn verify_license_token(
    token: &str,
    key_ring: &TrustedLicenseKeyRing,
    local_instance_id: Option<&str>,
) -> Result<(String, LicenseTokenClaims), LicenseError> {
    if token.len() > LICENSE_TOKEN_MAX_LENGTH {
        return Err(LicenseError::MalformedToken(format!(
            "token length {} exceeds max {}",
            token.len(),
            LICENSE_TOKEN_MAX_LENGTH
        )));
    }
    let segments: Vec<&str> = token.split('.').collect();
    let [hdr_b64, pay_b64, sig_b64] = segments.as_slice() else {
        return Err(LicenseError::MalformedToken(
            "expected exactly 3 JWS segments".to_string(),
        ));
    };
    if !segments.iter().all(|segment| is_base64url_segment(segment)) {
        return Err(LicenseError::MalformedToken(
            "every segment must be non-empty base64url".to_string(),
        ));
    }

    // The header alone decides whether this is a license this build can
    // verify at all: a legacy HS256 one is recognised before anything else
    // about it is judged (`LicenseToken.decodeHeader`).
    let hdr_obj = decode_json_object_segment(hdr_b64, "header")?;
    let Some(alg) = hdr_obj.get("alg").and_then(|v| v.as_str()) else {
        return Err(LicenseError::MalformedToken(
            "header has no string alg".to_string(),
        ));
    };
    if alg != "EdDSA" {
        return Err(LicenseError::UnsupportedAlgorithm(alg.to_string()));
    }
    for &forbidden in FORBIDDEN_JWS_HEADERS {
        if hdr_obj.contains_key(forbidden) {
            return Err(LicenseError::InvalidHeader(format!(
                "forbidden JWS header parameter '{forbidden}'"
            )));
        }
    }
    let kid = hdr_obj
        .get("kid")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| LicenseError::InvalidHeader("missing non-empty kid".to_string()))?;
    let pay_obj = decode_json_object_segment(pay_b64, "payload")?;
    let sig_bytes = decode_canonical_base64url(sig_b64, "signature")?;
    if sig_bytes.len() != 64 {
        return Err(LicenseError::MalformedToken(format!(
            "expected 64-byte Ed25519 signature, got {}",
            sig_bytes.len()
        )));
    }

    let pub_key = key_ring
        .get(kid)
        .ok_or_else(|| LicenseError::UnknownKeyId(kid.to_string()))?;

    let signing_input = format!("{hdr_b64}.{pay_b64}");
    UnparsedPublicKey::new(&ED25519, pub_key.as_slice())
        .verify(signing_input.as_bytes(), &sig_bytes)
        .map_err(|_| LicenseError::InvalidSignature)?;

    let iss = pay_obj
        .get("iss")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LicenseError::InvalidClaims("missing iss".to_string()))?;
    if iss != LICENSE_TOKEN_ISSUER {
        return Err(LicenseError::InvalidClaims(format!("unexpected iss {iss}")));
    }
    let aud = pay_obj
        .get("aud")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LicenseError::InvalidClaims("missing aud".to_string()))?;
    if aud != LICENSE_TOKEN_AUDIENCE {
        return Err(LicenseError::InvalidClaims(format!("unexpected aud {aud}")));
    }
    // The claims as `LicenseToken.validateClaims` judges them.
    let sub = pay_obj
        .get("sub")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| LicenseError::InvalidClaims("missing non-empty sub".to_string()))?
        .to_string();
    let license_key = pay_obj
        .get("licenseKey")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| LicenseError::InvalidClaims("missing non-empty licenseKey".to_string()))?
        .to_string();
    let company_name = pay_obj
        .get("companyName")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LicenseError::InvalidClaims("missing companyName".to_string()))?
        .to_string();
    // Required, null meaning no limit. A fractional limit is a valid claim,
    // but no seat limit is enforced from it (`parseUserLimit` wants a whole number).
    let user_limit = match pay_obj.get("userLimit") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(n)) if n.as_f64().is_some_and(|limit| limit >= 0.0) => {
            n.as_u64().or_else(|| {
                n.as_f64()
                    .filter(|limit| limit.fract() == 0.0)
                    .map(|limit| limit as u64)
            })
        }
        _ => {
            return Err(LicenseError::InvalidClaims(
                "userLimit must be a non-negative number or null".to_string(),
            ));
        }
    };
    let is_evaluation = pay_obj
        .get("isEvaluation")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| LicenseError::InvalidClaims("missing boolean isEvaluation".to_string()))?;
    let features = pay_obj
        .get("features")
        .and_then(|v| v.as_array())
        .ok_or_else(|| LicenseError::InvalidClaims("missing features array".to_string()))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(ToString::to_string)
                .ok_or_else(|| LicenseError::InvalidClaims("feature must be string".to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Unlike Node, which takes any finite number, exp (and the informational
    // iat) must be whole seconds: LicenseTokenClaims carries them as integers,
    // and every license server writes them so (`toSeconds` in LicenseSigner.ts).
    let exp = pay_obj
        .get("exp")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| LicenseError::InvalidClaims("missing integer exp".to_string()))?;
    let iat = pay_obj.get("iat").and_then(|v| v.as_i64());
    // Absent means unbound; anything present must be a non-empty string (null too).
    let instance_id = match pay_obj.get("instanceId") {
        None => None,
        Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => {
            return Err(LicenseError::InvalidClaims(
                "instanceId must be a non-empty string if present".to_string(),
            ));
        }
    };
    let environment = match pay_obj.get("environment").and_then(|v| v.as_str()) {
        Some("production") => Some(LicenseEnvironment::Production),
        Some("non-production") => Some(LicenseEnvironment::NonProduction),
        _ => None,
    };
    // Only literal `true` grants custom branding; read leniently.
    let can_be_white_labelled = match pay_obj.get("canBeWhiteLabelled") {
        Some(serde_json::Value::Bool(true)) => Some(true),
        _ => None,
    };

    if let Some(ref bound_id) = instance_id {
        if local_instance_id != Some(bound_id.as_str()) {
            return Err(LicenseError::InstanceMismatch);
        }
    }

    Ok((
        kid.to_string(),
        LicenseTokenClaims {
            iss: iss.to_string(),
            aud: aud.to_string(),
            sub,
            license_key,
            company_name,
            user_limit,
            is_evaluation,
            features,
            exp,
            iat,
            instance_id,
            environment,
            can_be_white_labelled,
        },
    ))
}

/// Signs and issues a compact Ed25519 JWS license token using `key_pair`,
/// returning its `kid` and the token.
/// Omits `canBeWhiteLabelled` unless literal `true` so standard tokens never mention it.
pub fn issue_license_token(
    key_pair: &Ed25519KeyPair,
    claims: LicenseTokenClaims,
) -> Result<(String, String), LicenseError> {
    Ok(sign_license_token(key_pair, claims))
}

/// `issue_license_token`, which cannot fail: an Ed25519 key pair's public key
/// is its 32 raw bytes, and a header and claims of plain strings, numbers and
/// booleans always serialise.
pub(crate) fn sign_license_token(
    key_pair: &Ed25519KeyPair,
    mut claims: LicenseTokenClaims,
) -> (String, String) {
    if claims.can_be_white_labelled != Some(true) {
        claims.can_be_white_labelled = None;
    }
    let kid = jwk_thumbprint(key_pair.public_key().as_ref());
    let header = serde_json::json!({
        "alg": "EdDSA",
        "typ": "JWT",
        "kid": kid
    });
    let signing_input = format!(
        "{}.{}",
        BASE64_URL.encode(header.to_string()),
        BASE64_URL.encode(serde_json::json!(claims).to_string())
    );
    let sig = key_pair.sign(signing_input.as_bytes());
    let sig_b64 = BASE64_URL.encode(sig.as_ref());
    (kid, format!("{signing_input}.{sig_b64}"))
}

// ============================================================================
// Declarative GitOps Token Precedence & Classification State Machine
// ============================================================================

/// Where the active license token originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LicenseTokenSource {
    /// `ENTERPRISE_LICENSE_TOKEN_FILE` (highest precedence; zero-downtime K8s Secret rotation).
    File,
    /// `ENTERPRISE_LICENSE_TOKEN` environment variable.
    Env,
    /// Database `GlobalConfig.enterpriseLicenseToken`.
    Database,
    /// No license token present.
    None,
}

/// Cryptographic verification posture of a classified license.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LicenseVerification {
    /// Cryptographically verified by a trusted Ed25519 public key.
    Verified,
    /// A token this build cannot verify (legacy `HS256`, or a key it does not know):
    /// usable only from the database with `ACCEPT_UNVERIFIED_LEGACY_LICENSES`.
    UnverifiedLegacy,
    /// Cryptographically unverified / rejected / absent.
    None,
}

/// Effective lifecycle status of the installation's Enterprise license.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LicenseStatus {
    /// Active paid or evaluation license (`now <= expires_at`).
    Valid,
    /// Past expiration but within the 30-day inclusive grace window.
    Grace,
    /// Within the 14-day inclusive first-seen trial window with no paid license.
    Trial,
    /// Past expiration and grace window (or refused by marketplace).
    Expired,
    /// Token present but failed signature, format, declarative read, or `instanceId` checks.
    Invalid,
    /// No license installed and trial elapsed or never started.
    Missing,
}

impl LicenseStatus {
    /// Rank for choosing between a token license and a marketplace license
    /// (`STATUS_RANK` in `LicenseRanking.ts`). The trial ranks as the grace it
    /// is in Node (`grace`, `graceReason` `"unlicensed"`). `Missing` ranks below
    /// `Invalid`, where Node has it above: a marketplace snapshot is `Missing`
    /// exactly where `MarketplaceLicense.classify` finds no license at all,
    /// which must never replace the token's.
    pub fn rank(self) -> u8 {
        match self {
            Self::Valid => 4,
            Self::Grace | Self::Trial => 3,
            Self::Expired => 2,
            Self::Invalid => 1,
            Self::Missing => 0,
        }
    }

    /// Returns `true` if enterprise features are currently usable (`Valid`, `Grace`, or `Trial`).
    pub fn is_usable(self) -> bool {
        matches!(self, Self::Valid | Self::Grace | Self::Trial)
    }
}

/// Snapshot of raw license inputs read from file/env/database.
#[derive(Clone, Default)]
pub struct LicenseInputs {
    /// Local `GlobalConfig.instanceId`.
    pub instance_id: Option<String>,
    /// Optional path configured via `ENTERPRISE_LICENSE_TOKEN_FILE`.
    pub token_file_path: Option<String>,
    /// Optional token configured via `ENTERPRISE_LICENSE_TOKEN`.
    pub env_token: Option<String>,
    /// Database `GlobalConfig.enterpriseLicenseToken`.
    pub db_token: Option<String>,
    /// Stored legacy DB expiration (used ONLY if `accept_unverified_legacy` is true).
    pub db_legacy_expires_at: Option<DateTime<Utc>>,
    /// Stored legacy DB company name.
    pub db_legacy_company_name: Option<String>,
    /// Stored legacy DB user limit.
    pub db_legacy_user_limit: Option<u64>,
    /// Stored legacy DB evaluation flag (`GlobalConfig.enterpriseLicenseIsEvaluation`).
    pub db_legacy_is_evaluation: bool,
    /// Timestamp when Enterprise Edition was first observed (for 14d trial).
    pub enterprise_edition_first_seen_at: Option<DateTime<Utc>>,
    /// Whether `ACCEPT_UNVERIFIED_LEGACY_LICENSES=true` (ignored for declarative env/file!).
    pub accept_unverified_legacy: bool,
    /// Whether SaaS billing mode (`BILLING_ENABLED`) is enabled.
    pub is_billing_enabled: bool,
}

/// Never prints a license token, only whether one was configured: a token
/// activates the license wherever it is presented.
impl fmt::Debug for LicenseInputs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseInputs")
            .field("instance_id", &self.instance_id)
            .field("token_file_path", &self.token_file_path)
            .field("has_env_token", &self.env_token.is_some())
            .field("has_db_token", &self.db_token.is_some())
            .field("db_legacy_expires_at", &self.db_legacy_expires_at)
            .field("db_legacy_company_name", &self.db_legacy_company_name)
            .field("db_legacy_user_limit", &self.db_legacy_user_limit)
            .field("db_legacy_is_evaluation", &self.db_legacy_is_evaluation)
            .field(
                "enterprise_edition_first_seen_at",
                &self.enterprise_edition_first_seen_at,
            )
            .field("accept_unverified_legacy", &self.accept_unverified_legacy)
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

/// Resolved point-in-time license classification snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseSnapshot {
    /// Effective license status.
    pub status: LicenseStatus,
    /// Verification level.
    pub verification: LicenseVerification,
    /// Source of the active license token.
    pub source: LicenseTokenSource,
    /// Diagnostic reason code (e.g. `"declarative-read-error"`, `"instance-mismatch"`, `"marketplace-refused"`).
    pub reason: Option<String>,
    /// What an administrator reads of it, where that is more than its `reason` tells: a cloud
    /// marketplace's license names the marketplace, its answer and the dates.
    #[serde(default)]
    pub message: Option<String>,
    /// Licensed company name.
    pub company_name: Option<String>,
    /// Seat limit (`None` = unlimited or unenforced).
    pub user_limit: Option<u64>,
    /// Whether this is an evaluation license.
    pub is_evaluation: bool,
    /// Entitled features.
    pub features: BTreeSet<EnterpriseFeature>,
    /// License expiration timestamp.
    pub expires_at: Option<DateTime<Utc>>,
    /// End of grace or trial window (inclusive).
    pub grace_ends_at: Option<DateTime<Utc>>,
    /// Custom branding entitlement flag from verified token claims.
    pub can_be_white_labelled: bool,
    /// Optional deployment environment tag (`"production"` | `"non-production"`).
    #[serde(default)]
    pub environment: Option<LicenseEnvironment>,
    /// Snapshot validity ceiling (`min(now + 1000ms, expires_at, grace_ends_at + 1ms)`).
    pub valid_until_ms: i64,
}

impl LicenseSnapshot {
    /// Returns `true` if `feature` is granted by this snapshot's feature set.
    pub fn grants_feature(&self, feature: EnterpriseFeature) -> bool {
        self.features.contains(&EnterpriseFeature::All) || self.features.contains(&feature)
    }

    /// Runtime enforcement check (`isFeatureActive`): fails **open** when unknown (`Missing` with no `grace_ends_at`).
    pub fn is_feature_active(&self, feature: EnterpriseFeature) -> bool {
        if self.status == LicenseStatus::Missing && self.grace_ends_at.is_none() {
            return true;
        }
        self.status.is_usable() && self.grants_feature(feature)
    }

    /// Configuration-write check: fails **closed** when unknown or unusable.
    pub fn can_configure_feature(&self, feature: EnterpriseFeature) -> bool {
        self.status.is_usable() && self.grants_feature(feature)
    }

    /// Strict custom-branding entitlement check:
    /// `true` iff `!is_billing_enabled && Verified && status ∈ {Valid, Grace} && can_be_white_labelled == true`.
    pub fn is_white_label_allowed(&self, is_billing_enabled: bool) -> bool {
        !is_billing_enabled
            && self.verification == LicenseVerification::Verified
            && matches!(self.status, LicenseStatus::Valid | LicenseStatus::Grace)
            && self.can_be_white_labelled
    }
}

/// Whitespace as JavaScript's `\s` and `String.prototype.trim` know it: Unicode
/// white space except U+0085, plus the byte order mark U+FEFF a token file
/// saved by a Windows editor starts with.
fn is_js_whitespace(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// A declared token with every whitespace character removed (`normalizeToken`).
fn strip_js_whitespace(value: &str) -> String {
    value.chars().filter(|&c| !is_js_whitespace(c)).collect()
}

/// Resolves the highest-precedence token source (`File` > `Env` > `Database` > `None`).
/// A declared token (file or env) loses all its whitespace, as
/// `readDeclarativeLicenseToken` does; a stored one is only trimmed, as
/// `LicenseInputsUtil.fromGlobalConfig` does. Never logs raw token bytes.
pub fn resolve_token_from_inputs(
    inputs: &LicenseInputs,
) -> Result<(LicenseTokenSource, Option<String>), &'static str> {
    if let Some(ref path_str) = inputs.token_file_path {
        let trimmed_path = path_str.trim_matches(is_js_whitespace);
        if !trimmed_path.is_empty() {
            // Read as `readFileSync(path, "utf8")` reads: bytes that are not
            // UTF-8 become U+FFFD rather than a read error.
            let content =
                std::fs::read(Path::new(trimmed_path)).map_err(|_| "declarative-read-error")?;
            let stripped = strip_js_whitespace(&String::from_utf8_lossy(&content));
            if stripped.is_empty() {
                return Err("declarative-read-error");
            }
            return Ok((LicenseTokenSource::File, Some(stripped)));
        }
    }
    if let Some(ref env_tok) = inputs.env_token {
        let stripped = strip_js_whitespace(env_tok);
        if !stripped.is_empty() {
            return Ok((LicenseTokenSource::Env, Some(stripped)));
        }
    }
    if let Some(ref db_tok) = inputs.db_token {
        let trimmed = db_tok.trim_matches(is_js_whitespace);
        if !trimmed.is_empty() {
            return Ok((LicenseTokenSource::Database, Some(trimmed.to_string())));
        }
    }
    Ok((LicenseTokenSource::None, None))
}

/// The first instant after `now` at which classifying the same inputs could
/// give another verdict, capped at `LICENSE_SNAPSHOT_REUSE_MS` from now: a
/// license is valid until `expires_at` and in grace up to and including
/// `grace_ends_at` (`getSnapshotReusableUntilInMs`).
fn compute_snapshot_valid_until_ms(
    now: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    grace_ends_at: Option<DateTime<Utc>>,
) -> i64 {
    let now_ms = now.timestamp_millis();
    [
        expires_at.map(|exp| exp.timestamp_millis()),
        grace_ends_at.map(|grace| grace.timestamp_millis().saturating_add(1)),
    ]
    .into_iter()
    .flatten()
    .filter(|&boundary| boundary > now_ms)
    .fold(now_ms.saturating_add(LICENSE_SNAPSHOT_REUSE_MS), i64::min)
}

/// `judgeExpiry`: valid while `now < expires_at`, in grace up to and including
/// `GRACE_PERIOD_DAYS` after it, expired after that. A grace end past the end
/// of time is none, and a license expiring there is still valid.
fn judge_expiry(
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (LicenseStatus, Option<DateTime<Utc>>) {
    let grace_ends_at = expires_at.checked_add_signed(ChronoDuration::days(GRACE_PERIOD_DAYS));
    let status = if now < expires_at {
        LicenseStatus::Valid
    } else if grace_ends_at.is_some_and(|grace| now <= grace) {
        LicenseStatus::Grace
    } else {
        LicenseStatus::Expired
    };
    (status, grace_ends_at)
}

/// An `Invalid` snapshot naming why, in `LicenseToken.ts`'s reason codes.
fn invalid_snapshot(
    source: LicenseTokenSource,
    reason: &str,
    verification: LicenseVerification,
    now: DateTime<Utc>,
) -> LicenseSnapshot {
    LicenseSnapshot {
        status: LicenseStatus::Invalid,
        verification,
        source,
        reason: Some(reason.to_string()),
        message: None,
        company_name: None,
        user_limit: None,
        is_evaluation: false,
        features: BTreeSet::new(),
        expires_at: None,
        grace_ends_at: None,
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms: now.timestamp_millis() + LICENSE_SNAPSHOT_REUSE_MS,
    }
}

/// Evaluates a point-in-time `LicenseSnapshot` from `inputs` at instant `now`
/// (`classifyLicenseToken` and `LicenseInputsUtil.classify`).
pub fn classify_license(
    inputs: &LicenseInputs,
    key_ring: &TrustedLicenseKeyRing,
    now: DateTime<Utc>,
) -> LicenseSnapshot {
    let (source, token_opt) = match resolve_token_from_inputs(inputs) {
        Ok(pair) => pair,
        Err(reason) => {
            return invalid_snapshot(
                LicenseTokenSource::File,
                reason,
                LicenseVerification::None,
                now,
            );
        }
    };

    let is_declarative = matches!(source, LicenseTokenSource::File | LicenseTokenSource::Env);

    let Some(token) = token_opt else {
        return classify_trial_or_missing(inputs, now, None);
    };

    match verify_license_token(&token, key_ring, inputs.instance_id.as_deref()) {
        Ok((_kid, claims)) => {
            // Declarative sources (env/file) MUST carry a verified instanceId binding!
            if is_declarative && claims.instance_id.is_none() {
                return invalid_snapshot(
                    source,
                    "instance-mismatch",
                    LicenseVerification::Verified,
                    now,
                );
            }

            let expires_at = Utc.timestamp_opt(claims.exp, 0).single();
            let (status, grace_ends_at) = match expires_at {
                Some(expires_at) => judge_expiry(expires_at, now),
                // Past the end of time, as `new Date(exp * 1000)` is: expired.
                None => (LicenseStatus::Expired, None),
            };
            let features: BTreeSet<EnterpriseFeature> = claims
                .features
                .iter()
                .filter_map(|s| EnterpriseFeature::parse(s))
                .collect();
            let valid_until_ms = compute_snapshot_valid_until_ms(now, expires_at, grace_ends_at);

            LicenseSnapshot {
                status,
                verification: LicenseVerification::Verified,
                source,
                reason: None,
                message: None,
                company_name: Some(claims.company_name),
                user_limit: claims.user_limit,
                is_evaluation: claims.is_evaluation,
                features,
                expires_at,
                grace_ends_at,
                can_be_white_labelled: claims.can_be_white_labelled == Some(true),
                environment: claims.environment,
                valid_until_ms,
            }
        }
        // A token this build cannot verify: a legacy HS256 license, recognised
        // by its header alone, or an EdDSA one signed by a key it does not know.
        Err(LicenseError::UnknownKeyId(_)) => {
            classify_unverified(inputs, source, is_declarative, now)
        }
        Err(LicenseError::UnsupportedAlgorithm(alg)) if alg == LEGACY_LICENSE_TOKEN_ALGORITHM => {
            classify_unverified(inputs, source, is_declarative, now)
        }
        Err(LicenseError::UnsupportedAlgorithm(_)) => invalid_snapshot(
            source,
            "unsupported-algorithm",
            LicenseVerification::None,
            now,
        ),
        Err(LicenseError::InvalidSignature) => {
            invalid_snapshot(source, "bad-signature", LicenseVerification::Verified, now)
        }
        Err(LicenseError::InvalidClaims(_)) => {
            invalid_snapshot(source, "bad-claims", LicenseVerification::Verified, now)
        }
        Err(LicenseError::InstanceMismatch) => invalid_snapshot(
            source,
            "instance-mismatch",
            LicenseVerification::Verified,
            now,
        ),
        Err(_) => invalid_snapshot(source, "malformed", LicenseVerification::None, now),
    }
}

/// A token this build cannot verify (`classifyUnverified`): accepted only from
/// the database and only with `ACCEPT_UNVERIFIED_LEGACY_LICENSES`, judged by
/// the stored expiry.
fn classify_unverified(
    inputs: &LicenseInputs,
    source: LicenseTokenSource,
    is_declarative: bool,
    now: DateTime<Utc>,
) -> LicenseSnapshot {
    if is_declarative || !inputs.accept_unverified_legacy {
        return invalid_snapshot(
            source,
            "unverified-not-accepted",
            LicenseVerification::UnverifiedLegacy,
            now,
        );
    }
    let Some(legacy_exp) = inputs.db_legacy_expires_at else {
        // No stored expiry is this product's bookkeeping failing, not an
        // entitlement ending: the unlicensed trial and lapse, still describing
        // the license that is installed, but never enforcing its seat limit
        // (`classifyUnverifiedWithoutExpiry`).
        return LicenseSnapshot {
            verification: LicenseVerification::UnverifiedLegacy,
            source,
            company_name: inputs.db_legacy_company_name.clone(),
            is_evaluation: inputs.db_legacy_is_evaluation,
            ..classify_trial_or_missing(
                inputs,
                now,
                Some("unverified-without-expiry-unlicensed".to_string()),
            )
        };
    };
    let (status, grace_ends_at) = judge_expiry(legacy_exp, now);
    let valid_until_ms = compute_snapshot_valid_until_ms(now, Some(legacy_exp), grace_ends_at);
    LicenseSnapshot {
        status,
        verification: LicenseVerification::UnverifiedLegacy,
        source,
        reason: Some("unverified".to_string()),
        message: None,
        company_name: inputs.db_legacy_company_name.clone(),
        user_limit: inputs.db_legacy_user_limit,
        is_evaluation: inputs.db_legacy_is_evaluation,
        // Nothing unverified can name features, so a license accepted
        // unverified grants them all, as Node's does.
        features: BTreeSet::from([EnterpriseFeature::All]),
        expires_at: Some(legacy_exp),
        grace_ends_at,
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms,
    }
}

fn classify_trial_or_missing(
    inputs: &LicenseInputs,
    now: DateTime<Utc>,
    reason: Option<String>,
) -> LicenseSnapshot {
    if let Some(first_seen) = inputs.enterprise_edition_first_seen_at {
        let trial_ends = first_seen + ChronoDuration::days(TRIAL_PERIOD_DAYS);
        if now <= trial_ends {
            let mut features = BTreeSet::new();
            features.insert(EnterpriseFeature::All);
            return LicenseSnapshot {
                status: LicenseStatus::Trial,
                verification: LicenseVerification::None,
                source: LicenseTokenSource::None,
                reason,
                message: None,
                company_name: None,
                user_limit: None,
                // A trial is no license at all, let alone an evaluation one.
                is_evaluation: false,
                features,
                // The trial has no expiry, only its end (Node's `graceEndsAt`).
                expires_at: None,
                grace_ends_at: Some(trial_ends),
                can_be_white_labelled: false,
                environment: None,
                valid_until_ms: compute_snapshot_valid_until_ms(now, None, Some(trial_ends)),
            };
        }
        return LicenseSnapshot {
            status: LicenseStatus::Missing,
            verification: LicenseVerification::None,
            source: LicenseTokenSource::None,
            reason,
            message: None,
            company_name: None,
            user_limit: None,
            is_evaluation: false,
            features: BTreeSet::new(),
            expires_at: None,
            grace_ends_at: Some(trial_ends),
            can_be_white_labelled: false,
            environment: None,
            valid_until_ms: now.timestamp_millis() + LICENSE_SNAPSHOT_REUSE_MS,
        };
    }

    LicenseSnapshot {
        status: LicenseStatus::Missing,
        verification: LicenseVerification::None,
        source: LicenseTokenSource::None,
        reason,
        message: None,
        company_name: None,
        user_limit: None,
        is_evaluation: false,
        features: BTreeSet::new(),
        expires_at: None,
        grace_ends_at: None,
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms: now.timestamp_millis() + LICENSE_SNAPSHOT_REUSE_MS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{ConnectInfo, FromRequestParts};
    use ou_config::EnvSource;
    use ou_security::RateLimitDecision;
    use std::net::SocketAddr;
    use std::sync::Arc;

    #[test]
    fn a_reminder_has_the_key_that_node_gave_it() {
        // `getReminderDedupKey` of the last Node server.
        let expires = DateTime::parse_from_rfc3339("2027-01-31T09:30:00.120Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let keys: Vec<String> = get_reminder_stages(expires, 45)
            .into_iter()
            .map(|(stage, _)| reminder_dedup_key(stage, expires))
            .collect();
        assert_eq!(
            keys,
            [
                "ExpiryReminder:FirstNotice:2027-01-31T09:30:00.120Z",
                "ExpiryReminder:TwoWeeks:2027-01-31T09:30:00.120Z",
                "ExpiryReminder:OneWeek:2027-01-31T09:30:00.120Z",
                "ExpiryReminder:OneDay:2027-01-31T09:30:00.120Z",
                "ExpiryReminder:Expired:2027-01-31T09:30:00.120Z",
                "ExpiryReminder:GraceEnding:2027-01-31T09:30:00.120Z",
                "ExpiryReminder:GraceEnded:2027-01-31T09:30:00.120Z",
            ]
        );
    }

    fn mk_snap(
        status: LicenseStatus,
        verification: LicenseVerification,
        expires_at: Option<DateTime<Utc>>,
        grace_ends_at: Option<DateTime<Utc>>,
    ) -> LicenseSnapshot {
        LicenseSnapshot {
            status,
            verification,
            source: LicenseTokenSource::Database,
            reason: None,
            message: None,
            company_name: None,
            user_limit: None,
            is_evaluation: false,
            features: BTreeSet::from([EnterpriseFeature::All]),
            expires_at,
            grace_ends_at,
            can_be_white_labelled: false,
            environment: None,
            valid_until_ms: 0,
        }
    }

    #[test]
    fn license_may_replace_matches_node_ranking_rules() {
        let now = Utc::now();
        let sooner = now + ChronoDuration::days(30);
        let later = now + ChronoDuration::days(365);

        let valid_later = mk_snap(
            LicenseStatus::Valid,
            LicenseVerification::Verified,
            Some(later),
            None,
        );
        let valid_sooner = mk_snap(
            LicenseStatus::Valid,
            LicenseVerification::Verified,
            Some(sooner),
            None,
        );
        let valid_no_date = mk_snap(
            LicenseStatus::Valid,
            LicenseVerification::Verified,
            None,
            None,
        );
        let expired = mk_snap(
            LicenseStatus::Expired,
            LicenseVerification::Verified,
            Some(now - ChronoDuration::days(40)),
            None,
        );
        let expired_older = mk_snap(
            LicenseStatus::Expired,
            LicenseVerification::Verified,
            Some(now - ChronoDuration::days(80)),
            None,
        );
        let unverified_valid = mk_snap(
            LicenseStatus::Valid,
            LicenseVerification::UnverifiedLegacy,
            Some(later),
            None,
        );
        let grace_later = mk_snap(
            LicenseStatus::Grace,
            LicenseVerification::UnverifiedLegacy,
            Some(now - ChronoDuration::days(1)),
            Some(now + ChronoDuration::days(29)),
        );
        let trial_sooner = mk_snap(
            LicenseStatus::Trial,
            LicenseVerification::UnverifiedLegacy,
            None,
            Some(now + ChronoDuration::days(5)),
        );
        let invalid = mk_snap(
            LicenseStatus::Invalid,
            LicenseVerification::None,
            None,
            None,
        );
        let missing = mk_snap(
            LicenseStatus::Missing,
            LicenseVerification::None,
            None,
            None,
        );

        // Different token with shorter valid term IS allowed (plan change / corrected license).
        assert!(license_may_replace(&valid_later, &valid_sooner, false));
        // Same token with shorter term is REFUSED (sync glitch / accidental shortening).
        assert!(!license_may_replace(&valid_later, &valid_sooner, true));
        assert!(license_may_replace(&valid_sooner, &valid_later, true));
        // Same token missing a date stays equal (accepted).
        assert!(license_may_replace(&valid_later, &valid_no_date, true));
        // Fallback to installation trial (status=Trial) ALWAYS compares effective end even with different token.
        assert!(!license_may_replace(&grace_later, &trial_sooner, false));
        // Status & verification ordering always hold regardless of same_token.
        assert!(!license_may_replace(&valid_later, &expired, true));
        assert!(license_may_replace(&expired, &valid_sooner, false));
        assert!(license_may_replace(&unverified_valid, &valid_sooner, false));
        assert!(!license_may_replace(
            &valid_sooner,
            &unverified_valid,
            false
        ));
        // Two unusable (expired) licenses don't compare dates.
        assert!(license_may_replace(&expired, &expired_older, true));
        assert!(!license_may_replace(&missing, &invalid, false));
        assert!(license_may_replace(&invalid, &missing, false));
    }

    #[test]
    fn usage_util_and_reminders_match_node_rules() {
        let now = Utc::now();
        let h1 = sha256_hex("alice@example.com");
        let h2 = sha256_hex("bob@example.com");
        assert_eq!(h1.len(), 64);

        let sanitized_hashes = sanitize_user_email_hashes(&[
            h1.to_uppercase(),
            h1.clone(),
            "not-a-hash".to_string(),
            h2.clone(),
        ]);
        assert_eq!(sanitized_hashes, vec![h1.clone(), h2.clone()]);

        let sanitized_admins = sanitize_master_admin_emails(&[
            " Admin@Example.COM ".to_string(),
            "admin@example.com".to_string(),
            "not-an-email".to_string(),
            "a@b".to_string(),
            "x y@z.com".to_string(),
        ]);
        assert_eq!(sanitized_admins, vec!["admin@example.com".to_string()]);

        // Active hashed + overflow + active unhashed + stale (exactly 7 days old -> inactive!)
        let instances = vec![
            LicenseInstanceUsageRecord {
                created_at: Some(now - ChronoDuration::days(2)),
                user_count: Some(5), // 2 hashes + 3 overflow
                user_email_hashes: vec![h1.clone(), h2.clone()],
                last_reported_at: Some(now - ChronoDuration::hours(2)),
            },
            LicenseInstanceUsageRecord {
                created_at: Some(now - ChronoDuration::days(1)),
                user_count: Some(4), // unhashed instance counts 4
                user_email_hashes: vec![],
                last_reported_at: Some(now - ChronoDuration::hours(1)),
            },
            LicenseInstanceUsageRecord {
                created_at: Some(now - ChronoDuration::days(10)),
                user_count: Some(99),
                user_email_hashes: vec![sha256_hex("stale@example.com")],
                last_reported_at: Some(now - ChronoDuration::days(7)), // exact boundary = inactive
            },
            LicenseInstanceUsageRecord {
                created_at: None,
                user_count: Some(50),
                user_email_hashes: vec![],
                last_reported_at: None,
            },
        ];
        // 2 unique hashes + 3 overflow + 4 unhashed = 9
        assert_eq!(compute_unique_active_users(&instances, now), 9);

        let (eff, src) = compute_effective_user_count(&EffectiveLicenseUsageInput {
            instances: &instances,
            stored_user_count: Some(1),
            stored_user_count_updated_at: None,
            stored_user_count_source: None,
            legacy_user_count: None,
            legacy_user_count_updated_at: None,
            now,
        });
        assert_eq!(
            (eff, src),
            (Some(9), Some(LicenseUserCountSource::Instance))
        );
        assert_eq!(LicenseUserCountSource::Instance.as_str(), "Instance");
        assert_eq!(LicenseUserCountSource::Legacy.as_str(), "Legacy");
        assert_eq!(
            LicenseUserCountSource::parse(Some("Instance")),
            Some(LicenseUserCountSource::Instance)
        );
        assert_eq!(
            LicenseUserCountSource::parse(Some("Legacy")),
            Some(LicenseUserCountSource::Legacy)
        );
        assert_eq!(LicenseUserCountSource::parse(Some("other")), None);

        // Legacy fallback when no active modern instances.
        let (eff_legacy, src_legacy) = compute_effective_user_count(&EffectiveLicenseUsageInput {
            instances: &[],
            stored_user_count: None,
            stored_user_count_updated_at: None,
            stored_user_count_source: None,
            legacy_user_count: Some(12),
            legacy_user_count_updated_at: Some(now - ChronoDuration::days(2)),
            now,
        });
        assert_eq!(
            (eff_legacy, src_legacy),
            (Some(12), Some(LicenseUserCountSource::Legacy))
        );

        // Compatibility fallback from storedUserCount when registered recently.
        let recent_reg = vec![LicenseInstanceUsageRecord {
            created_at: Some(now - ChronoDuration::hours(1)),
            user_count: None,
            user_email_hashes: vec![],
            last_reported_at: None,
        }];
        let (eff_compat, src_compat) = compute_effective_user_count(&EffectiveLicenseUsageInput {
            instances: &recent_reg,
            stored_user_count: Some(7),
            stored_user_count_updated_at: Some(now - ChronoDuration::days(10)),
            stored_user_count_source: None,
            legacy_user_count: None,
            legacy_user_count_updated_at: None,
            now,
        });
        assert_eq!(
            (eff_compat, src_compat),
            (Some(7), Some(LicenseUserCountSource::Legacy))
        );

        // Never reported -> (None, None).
        let (eff_none, src_none) = compute_effective_user_count(&EffectiveLicenseUsageInput {
            instances: &[],
            stored_user_count: None,
            stored_user_count_updated_at: None,
            stored_user_count_source: None,
            legacy_user_count: None,
            legacy_user_count_updated_at: None,
            now,
        });
        assert_eq!((eff_none, src_none), (None, None));

        // Stale modern report -> (Some(0), Some(Instance)); stale legacy -> (Some(0), Some(Legacy)); stale reg -> (Some(0), None).
        let stale_inst = vec![LicenseInstanceUsageRecord {
            created_at: Some(now - ChronoDuration::days(20)),
            user_count: Some(5),
            user_email_hashes: vec![],
            last_reported_at: Some(now - ChronoDuration::days(15)),
        }];
        assert_eq!(
            compute_effective_user_count(&EffectiveLicenseUsageInput {
                instances: &stale_inst,
                stored_user_count: Some(5),
                stored_user_count_updated_at: Some(now - ChronoDuration::days(15)),
                stored_user_count_source: None,
                legacy_user_count: None,
                legacy_user_count_updated_at: None,
                now,
            }),
            (Some(0), Some(LicenseUserCountSource::Instance))
        );
        assert_eq!(
            compute_effective_user_count(&EffectiveLicenseUsageInput {
                instances: &[],
                stored_user_count: None,
                stored_user_count_updated_at: None,
                stored_user_count_source: None,
                legacy_user_count: Some(5),
                legacy_user_count_updated_at: Some(now - ChronoDuration::days(15)),
                now,
            }),
            (Some(0), Some(LicenseUserCountSource::Legacy))
        );
        assert_eq!(
            compute_effective_user_count(&EffectiveLicenseUsageInput {
                instances: &[],
                stored_user_count: Some(5),
                stored_user_count_updated_at: Some(now - ChronoDuration::days(15)),
                stored_user_count_source: None,
                legacy_user_count: None,
                legacy_user_count_updated_at: None,
                now,
            }),
            (Some(0), None)
        );

        // Reminder stages & catch-up window.
        let exp = now + ChronoDuration::days(45);
        let stages = get_reminder_stages(exp, 45);
        assert_eq!(stages.len(), 7);
        assert_eq!(stages[0].0, EnterpriseLicenseReminderStage::FirstNotice);
        assert_eq!(
            get_due_reminder(
                exp,
                45,
                exp - ChronoDuration::days(45) + ChronoDuration::hours(1)
            )
            .map(|(s, _)| s),
            Some(EnterpriseLicenseReminderStage::FirstNotice)
        );
        // Outside 36h catch-up window -> None.
        assert_eq!(
            get_due_reminder(
                exp,
                45,
                exp - ChronoDuration::days(45) + ChronoDuration::hours(36)
            ),
            None
        );
        // Before any stage -> None.
        assert_eq!(
            get_due_reminder(exp, 45, exp - ChronoDuration::days(60)),
            None
        );
        // reminder_days == 14 skips FirstNotice (same day as TwoWeeks).
        let stages_14 = get_reminder_stages(exp, 14);
        assert_eq!(stages_14[0].0, EnterpriseLicenseReminderStage::TwoWeeks);
        // reminder_days == 0 has only Expired, GraceEnding, GraceEnded.
        let stages_0 = get_reminder_stages(exp, 0);
        assert_eq!(stages_0.len(), 3);

        // Human-readable messages for all reason codes and statuses.
        for code in [
            "declarative-read-error",
            "instance-mismatch",
            "bad-signature",
            "bad-claims",
            "unsupported-algorithm",
            "malformed",
            "unverified-not-accepted",
            "unverified",
            "unverified-without-expiry-unlicensed",
            "custom-code",
        ] {
            assert!(license_reason_message(Some(code), LicenseStatus::Invalid).is_some());
        }
        assert!(license_reason_message(None, LicenseStatus::Valid).is_none());
        for st in [
            LicenseStatus::Grace,
            LicenseStatus::Trial,
            LicenseStatus::Expired,
            LicenseStatus::Missing,
            LicenseStatus::Invalid,
        ] {
            assert!(license_reason_message(None, st).is_some());
        }

        // Seat limit reached formatting + comma grouping.
        let seat_msg = format_seat_limit_reached_message(1234, 1000);
        assert!(seat_msg.contains("1,000-user limit"));
        assert!(seat_msg.contains("1,234 in use"));

        // LicenseVerification::None branch in license_may_replace.
        let none_ver = mk_snap(LicenseStatus::Valid, LicenseVerification::None, None, None);
        let verified_ver = mk_snap(
            LicenseStatus::Valid,
            LicenseVerification::Verified,
            None,
            None,
        );
        assert!(license_may_replace(&none_ver, &verified_ver, false));
        assert!(!license_may_replace(&verified_ver, &none_ver, false));

        // Capping loops on sanitize_user_email_hashes & sanitize_master_admin_emails.
        let many_hashes: Vec<String> = (0..=MAX_EMAIL_HASHES_PER_INSTANCE)
            .map(|i| sha256_hex(&format!("user-{i}@example.com")))
            .collect();
        assert_eq!(
            sanitize_user_email_hashes(&many_hashes).len(),
            MAX_EMAIL_HASHES_PER_INSTANCE
        );
        let many_admins: Vec<String> = (0..=MAX_MASTER_ADMIN_EMAILS_PER_INSTANCE)
            .map(|i| format!("admin-{i}@example.com"))
            .collect();
        assert_eq!(
            sanitize_master_admin_emails(&many_admins).len(),
            MAX_MASTER_ADMIN_EMAILS_PER_INSTANCE
        );

        // Overflow (user_count > hashes.len()) + hashless instance in compute_unique_active_users.
        let overflow_inst = LicenseInstanceUsageRecord {
            last_reported_at: Some(now - ChronoDuration::hours(1)),
            created_at: Some(now - ChronoDuration::days(1)),
            user_count: Some(5),
            user_email_hashes: vec![sha256_hex("one@example.com")],
        };
        let hashless_inst = LicenseInstanceUsageRecord {
            last_reported_at: Some(now - ChronoDuration::hours(1)),
            created_at: Some(now - ChronoDuration::days(1)),
            user_count: Some(4),
            user_email_hashes: Vec::new(),
        };
        let hashes_no_count = LicenseInstanceUsageRecord {
            last_reported_at: Some(now - ChronoDuration::hours(1)),
            created_at: Some(now - ChronoDuration::days(1)),
            user_count: None,
            user_email_hashes: vec![sha256_hex("two@example.com")],
        };
        let empty_inst = LicenseInstanceUsageRecord {
            last_reported_at: Some(now - ChronoDuration::hours(1)),
            created_at: Some(now - ChronoDuration::days(1)),
            user_count: None,
            user_email_hashes: Vec::new(),
        };
        assert_eq!(
            compute_unique_active_users(
                &[overflow_inst, hashless_inst, hashes_no_count, empty_inst],
                now
            ),
            10
        );

        // Explicit legacy fallback (stored_user_count_source == Legacy, no legacy_user_count_updated_at).
        assert_eq!(
            compute_effective_user_count(&EffectiveLicenseUsageInput {
                instances: &[],
                stored_user_count: Some(11),
                stored_user_count_updated_at: Some(now - ChronoDuration::days(1)),
                stored_user_count_source: Some(LicenseUserCountSource::Legacy),
                legacy_user_count: None,
                legacy_user_count_updated_at: None,
                now,
            }),
            (Some(11), Some(LicenseUserCountSource::Legacy))
        );

        // LicenseProvider::key_ring & cached_snapshot accessors.
        let provider = LicenseProvider::new(
            Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default())),
            TrustedLicenseKeyRing::default(),
        );
        assert!(provider.key_ring().keys.is_empty());
        assert!(provider.cached_snapshot().is_none());
    }

    #[tokio::test]
    async fn license_features_pem_declarative_seat_and_rate_limiter_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Every EnterpriseFeature round-trips cleanly; retired "sso" is rejected.
        for wire in [
            "*",
            "scim",
            "team-compliance",
            "audit-logs",
            "instance-health",
            "telemetry-retention",
            "custom-roles",
            "ip-allowlists",
            "status-page-branding",
            "status-page-access-controls",
            "backups",
            "custom-notification-channels",
            "session-length",
            "help-and-support",
        ] {
            let parsed = EnterpriseFeature::parse(wire).ok_or("known feature must parse")?;
            assert_eq!(parsed.as_str(), wire);
        }
        assert_eq!(EnterpriseFeature::parse("sso"), None);

        // PEM parser rejects private key, missing block, invalid base64, and bad DER;
        // key ring rejects thumbprint mismatch.
        assert!(parse_ed25519_spki_pem(
            "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----"
        )
        .is_err());
        assert!(parse_ed25519_spki_pem("not a pem at all").is_err());
        assert!(parse_ed25519_spki_pem(
            "-----BEGIN PUBLIC KEY-----\n!!!\n-----END PUBLIC KEY-----"
        )
        .is_err());
        assert!(parse_ed25519_spki_pem(
            "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----"
        )
        .is_err());
        let mut ring = TrustedLicenseKeyRing::empty();
        assert!(ring
            .insert_verified_pem("wrong-kid", PRODUCTION_LICENSE_PUBLIC_KEY_PEM)
            .is_err());

        // ClientPeer extractor handles both present and absent ConnectInfo.
        let req_without = axum::http::Request::builder().uri("/").body(())?;
        let (mut parts_without, ()) = req_without.into_parts();
        let peer_without = ClientPeer::from_request_parts(&mut parts_without, &()).await;
        assert_eq!(peer_without.ok().and_then(|p| p.0), None);
        let addr: SocketAddr = "127.0.0.1:8443".parse()?;
        let mut req_with = axum::http::Request::builder().uri("/").body(())?;
        req_with.extensions_mut().insert(ConnectInfo(addr));
        let (mut parts_with, ()) = req_with.into_parts();
        let peer_with = ClientPeer::from_request_parts(&mut parts_with, &()).await;
        assert_eq!(peer_with.ok().and_then(|p| p.0), Some(addr.ip()));

        // LicenseServerRateLimiter logs invalid env overrides and first refusal in window.
        let env = EnvSource::from_pairs([
            (
                "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT_WINDOW_SECONDS",
                "not-a-number",
            ),
            (
                "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT_PER_LICENSE_KEY_PER_WINDOW",
                "1",
            ),
            (
                "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT_PER_IP_PER_WINDOW",
                "10",
            ),
        ]);
        let limiter = LicenseServerRateLimiter::from_env(
            Arc::new(ou_cache::LocalCacheBackend::new(64)),
            &env,
        );
        assert!(matches!(
            limiter
                .consume(
                    LicenseServerRateLimitBucket::Validate,
                    Some("lic-key-1"),
                    Some("203.0.113.10")
                )
                .await,
            RateLimitDecision::Allowed
        ));
        assert!(matches!(
            limiter
                .consume(
                    LicenseServerRateLimitBucket::Validate,
                    Some("lic-key-1"),
                    Some("203.0.113.10")
                )
                .await,
            RateLimitDecision::RateLimited {
                is_first_rejection_in_window: true,
                ..
            }
        ));
        Ok(())
    }
}
