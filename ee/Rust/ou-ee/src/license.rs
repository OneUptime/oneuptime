//! Offline Ed25519 enterprise licensing, RFC 7638 JWK thumbprint verification,
//! declarative GitOps token loading, millisecond-exact grace/trial classification,
//! under-enforcing seat arithmetic, license server rate limiting, and client/server HTTP routes (`#13753`).

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use axum::extract::{ConnectInfo, FromRequestParts, Path as AxumPath, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Extension;
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_auth::message_limits::{MessageKind, MessageLimitConfig, MessageLimits};
use ou_base_api::session_token::is_valid_email;
use ou_cache::{CacheBackend, DistributedLock};
use ou_config::EnvSource;
use ou_security::{
    build_rate_limit_response, count_client_request, sanitize_key_segment,
    seconds_until_window_end, window_index_for, CacheRateLimitStore, ClientCounterSpec,
    ClientIpResolver, RateLimitDecision, RateLimitStore, RATE_LIMIT_TTL_MULTIPLIER,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::Infallible;
use std::fmt;
use std::net::{IpAddr, SocketAddr};

pub use crate::pg_license::*;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

use crate::caller::{thrown, with_callers, Caller, EeAuth};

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

/// Activity recording the installation an offline token was issued for.
const OFFLINE_TOKEN_ISSUED_ACTIVITY: &str = "OfflineTokenIssued:instance=";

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

// ============================================================================
// Cached LicenseProvider with Monotonic Sequence & Last-Good Fallback
// ============================================================================

/// Async loader supplying `LicenseInputs` from config/DB.
#[async_trait]
pub trait LicenseInputsLoader: Send + Sync + fmt::Debug {
    /// Reads fresh license inputs (returns `Err` on transient DB outage).
    async fn load_inputs(&self) -> Result<LicenseInputs, String>;

    /// Optional self-hosted cloud marketplace license snapshot computed from
    /// `GlobalConfig.enterpriseMarketplaceBilling` when `ENTERPRISE_MARKETPLACE` is set.
    fn marketplace_snapshot(&self, _now: DateTime<Utc>) -> Option<LicenseSnapshot> {
        None
    }
}

/// Static/in-memory `LicenseInputsLoader` useful for standalone deployments and tests.
#[derive(Debug)]
pub struct InMemoryLicenseInputsLoader {
    inputs: RwLock<Result<LicenseInputs, String>>,
}

impl InMemoryLicenseInputsLoader {
    /// Creates a loader returning `inputs`.
    pub fn new(inputs: LicenseInputs) -> Self {
        Self {
            inputs: RwLock::new(Ok(inputs)),
        }
    }

    /// Replaces the returned inputs (or injects an error to test last-good retention).
    pub fn set_result(&self, next: Result<LicenseInputs, String>) {
        *self.inputs.write() = next;
    }
}

#[async_trait]
impl LicenseInputsLoader for InMemoryLicenseInputsLoader {
    async fn load_inputs(&self) -> Result<LicenseInputs, String> {
        self.inputs.read().clone()
    }
}

#[derive(Debug, Default)]
struct LicenseProviderCache {
    inputs: Option<LicenseInputs>,
    inputs_loaded_at_ms: i64,
    next_retry_at_ms: i64,
    snapshot: Option<LicenseSnapshot>,
    load_sequence: u64,
    invalidated_through_sequence: u64,
}

/// Thread-safe cached Enterprise license provider implementing:
/// - `60s` input caching (`5s` retry on DB error, retaining last good inputs),
/// - `1s` boundary-capped snapshot reuse (millisecond-exact expiry/grace transitions),
/// - Monotonic sequence invalidation so stale overlapping reads never overwrite newer writes.
pub struct LicenseProvider {
    loader: Arc<dyn LicenseInputsLoader>,
    key_ring: TrustedLicenseKeyRing,
    marketplace_override: RwLock<Option<LicenseSnapshot>>,
    cache: RwLock<LicenseProviderCache>,
}

impl fmt::Debug for LicenseProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseProvider")
            .field(
                "has_marketplace_override",
                &self.marketplace_override.read().is_some(),
            )
            .finish()
    }
}

impl LicenseProvider {
    /// Creates a new `LicenseProvider` with the given `loader` and `key_ring`.
    pub fn new(loader: Arc<dyn LicenseInputsLoader>, key_ring: TrustedLicenseKeyRing) -> Self {
        Self {
            loader,
            key_ring,
            marketplace_override: RwLock::new(None),
            cache: RwLock::new(LicenseProviderCache::default()),
        }
    }

    /// Installs or clears a self-hosted marketplace license classification snapshot.
    pub fn set_marketplace_snapshot(&self, snapshot: Option<LicenseSnapshot>) {
        *self.marketplace_override.write() = snapshot;
        self.invalidate();
    }

    /// Returns the trusted Ed25519 public key ring used by this provider.
    pub fn key_ring(&self) -> &TrustedLicenseKeyRing {
        &self.key_ring
    }

    /// Returns the last computed snapshot without blocking or hitting the loader.
    pub fn cached_snapshot(&self) -> Option<LicenseSnapshot> {
        self.cache.read().snapshot.clone()
    }

    /// Invalidates cached inputs and snapshot, bumping the monotonic invalidation sequence.
    pub fn invalidate(&self) {
        let mut guard = self.cache.write();
        guard.load_sequence = guard.load_sequence.saturating_add(1);
        guard.invalidated_through_sequence = guard.load_sequence;
        guard.inputs_loaded_at_ms = 0;
        guard.next_retry_at_ms = 0;
        guard.snapshot = None;
    }

    /// Returns the effective `LicenseSnapshot` at `now`, applying `pick_better_license`
    /// when a self-hosted marketplace snapshot is also present.
    pub async fn get_snapshot(&self, now: DateTime<Utc>) -> LicenseSnapshot {
        let now_ms = now.timestamp_millis();

        // Fast path: reusable boundary-capped snapshot
        {
            let guard = self.cache.read();
            if let Some(ref snap) = guard.snapshot {
                if now_ms < snap.valid_until_ms
                    && now_ms - guard.inputs_loaded_at_ms < LICENSE_INPUTS_CACHE_TTL_MS
                {
                    return snap.clone();
                }
            }
        }

        let (need_refresh, seq) = {
            let mut guard = self.cache.write();
            let expired_inputs = guard.inputs.is_none()
                || (now_ms - guard.inputs_loaded_at_ms >= LICENSE_INPUTS_CACHE_TTL_MS
                    && now_ms >= guard.next_retry_at_ms);
            guard.load_sequence = guard.load_sequence.saturating_add(1);
            (expired_inputs, guard.load_sequence)
        };

        if need_refresh {
            match self.loader.load_inputs().await {
                Ok(fresh) => {
                    let mut guard = self.cache.write();
                    if seq > guard.invalidated_through_sequence {
                        guard.inputs = Some(fresh);
                        guard.inputs_loaded_at_ms = now_ms;
                        guard.next_retry_at_ms = 0;
                    }
                }
                Err(_) => {
                    // Retain last good inputs; back off 5s before retrying.
                    let mut guard = self.cache.write();
                    guard.next_retry_at_ms = now_ms + LICENSE_INPUTS_RETRY_AFTER_FAILURE_MS;
                }
            }
        }

        let inputs_opt = self.cache.read().inputs.clone();
        let token_snap = match inputs_opt {
            Some(ref inputs) => classify_license(inputs, &self.key_ring, now),
            None => LicenseSnapshot {
                status: LicenseStatus::Missing,
                verification: LicenseVerification::None,
                source: LicenseTokenSource::None,
                reason: Some("inputs-unavailable".to_string()),
                company_name: None,
                user_limit: None,
                is_evaluation: false,
                features: BTreeSet::new(),
                expires_at: None,
                grace_ends_at: None,
                can_be_white_labelled: false,
                environment: None,
                valid_until_ms: now_ms + LICENSE_SNAPSHOT_REUSE_MS,
            },
        };

        let marketplace = self
            .marketplace_override
            .read()
            .clone()
            .or_else(|| self.loader.marketplace_snapshot(now));
        let effective = match marketplace {
            Some(mkt) => pick_better_license(token_snap, mkt),
            None => token_snap,
        };

        let mut guard = self.cache.write();
        if seq >= guard.invalidated_through_sequence {
            guard.snapshot = Some(effective.clone());
        }
        effective
    }

    /// Runtime fail-open feature check.
    pub async fn is_feature_active(&self, feature: EnterpriseFeature, now: DateTime<Utc>) -> bool {
        self.get_snapshot(now).await.is_feature_active(feature)
    }

    /// Configuration-write fail-closed feature check.
    pub async fn can_configure_feature(
        &self,
        feature: EnterpriseFeature,
        now: DateTime<Utc>,
    ) -> bool {
        self.get_snapshot(now).await.can_configure_feature(feature)
    }

    /// Fail-closed custom-branding entitlement check.
    pub async fn is_white_label_allowed(
        &self,
        is_billing_enabled: bool,
        now: DateTime<Utc>,
    ) -> bool {
        self.get_snapshot(now)
            .await
            .is_white_label_allowed(is_billing_enabled)
    }
}

/// `MarketplaceLicense.pickBetter`: the self-hosted marketplace license
/// replaces the token's only when it ranks strictly higher
/// (`LicenseRanking.compare`), so a tie keeps the token and the terms only a
/// token carries (a seat limit, a verified token's white-label right).
///
/// Status ranks first. On equal status verification decides, and a
/// marketplace license is never verified (`verification: "none"`), whatever
/// its snapshot says: it overtakes only a token as unverified as itself, the
/// unlicensed trial, and then only while both are usable and its entitlement
/// ends later.
pub fn pick_better_license(
    token: LicenseSnapshot,
    marketplace: LicenseSnapshot,
) -> LicenseSnapshot {
    let marketplace_wins = match marketplace.status.rank().cmp(&token.status.rank()) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            token.verification == LicenseVerification::None
                && token.status.is_usable()
                && marketplace.status.is_usable()
                && matches!(
                    (effective_end(&marketplace), effective_end(&token)),
                    (Some(marketplace_end), Some(token_end)) if marketplace_end > token_end
                )
        }
    };
    if marketplace_wins {
        marketplace
    } else {
        token
    }
}

/// When a usable license stops entitling the installation (`effectiveEndsAt`):
/// the end of its grace or trial when it has one, else its expiry.
fn effective_end(snapshot: &LicenseSnapshot) -> Option<DateTime<Utc>> {
    snapshot.grace_ends_at.or(snapshot.expires_at)
}

// ============================================================================
// Under-Enforcing Enterprise Seat Limit Arithmetic
// ============================================================================

/// Per-instance usage record reported by the license server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedInstanceUsage {
    /// Instance identifier.
    pub instance_id: String,
    /// User count reported by this instance.
    pub user_count: Option<u64>,
    /// Whether this instance counts toward the shared seat pool (`Some(false)` = excluded).
    pub is_counted_towards_usage: Option<bool>,
}

/// Result of evaluating Enterprise seat limits for a new user addition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatCheckResult {
    /// Whether seat enforcement is active.
    pub enforced: bool,
    /// Computed seats currently in use.
    pub seats_in_use: u64,
    /// Configured seat ceiling (`None` if unenforced).
    pub user_limit: Option<u64>,
    /// Whether at least one seat remains for a new user.
    pub has_seat_for_new_user: bool,
    /// Decomposed seats used by other instances (if determinable).
    pub other_instance_seats: Option<u64>,
}

/// Computes under-enforcing Enterprise seat usage across single or multi-instance clusters.
pub fn evaluate_seat_limit(
    is_billing_enabled: bool,
    snapshot: &LicenseSnapshot,
    this_instance_id: &str,
    local_live_users: u64,
    aggregated_user_count: Option<u64>,
    instances: &[ReportedInstanceUsage],
) -> SeatCheckResult {
    let enforceable_status = matches!(snapshot.status, LicenseStatus::Valid | LicenseStatus::Grace);
    let Some(limit) = snapshot.user_limit.filter(|&l| l > 0) else {
        return SeatCheckResult {
            enforced: false,
            seats_in_use: local_live_users,
            user_limit: None,
            has_seat_for_new_user: true,
            other_instance_seats: None,
        };
    };
    if is_billing_enabled || !enforceable_status {
        return SeatCheckResult {
            enforced: false,
            seats_in_use: local_live_users,
            user_limit: Some(limit),
            has_seat_for_new_user: true,
            other_instance_seats: None,
        };
    }

    let other_instance_seats = aggregated_user_count.and_then(|agg| {
        let own = instances
            .iter()
            .find(|i| i.instance_id == this_instance_id)?;
        if own.is_counted_towards_usage == Some(false) {
            return None;
        }
        let own_reported = own.user_count?;
        Some(agg.saturating_sub(own_reported))
    });

    let seats_in_use = match other_instance_seats {
        Some(other) => other.saturating_add(local_live_users),
        None => local_live_users.max(aggregated_user_count.unwrap_or(0)),
    };

    SeatCheckResult {
        enforced: true,
        seats_in_use,
        user_limit: Some(limit),
        has_seat_for_new_user: seats_in_use < limit,
        other_instance_seats,
    }
}

/// Formats an integer with US-style comma grouping (matches JavaScript `toLocaleString()`).
pub fn format_u64_commas(value: u64) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats Node's exact `EnterpriseLicenseSeatsUtil.getSeatLimitReachedMessage`.
pub fn format_seat_limit_reached_message(seats_in_use: u64, user_limit: u64) -> String {
    format!(
        "This OneUptime installation has reached the {}-user limit of its enterprise license ({} in use). New users cannot be invited, signed up or provisioned until a seat is freed up or the license is expanded. Contact sales@oneuptime.com to add seats, then use \"Refresh license\" on Settings > License in the Admin Dashboard to apply the new limit.",
        format_u64_commas(user_limit),
        format_u64_commas(seats_in_use),
    )
}

/// Ranks `candidate` against `current` for the never-downgrade rule (`LicenseRanking.mayReplace`).
///
/// Mirrors Node's `ee/Server/License/LicenseRanking.ts`:
/// - Status rank first: `Valid (4) > Grace|Trial (3) > Expired (2) > Missing (1) > Invalid (0)`.
/// - Verification rank second: `Verified (2) > UnverifiedLegacy (1) > None (0)`.
/// - Effective end date is compared ONLY when BOTH sides are usable AND
///   `(same_token || candidate.status == LicenseStatus::Trial)` (i.e. same license restated
///   or falling back to the installation's own unlicensed trial). A different license token
///   that legitimately ends sooner (e.g. a plan change or corrected term) is accepted!
pub fn license_may_replace(
    current: &LicenseSnapshot,
    candidate: &LicenseSnapshot,
    same_token: bool,
) -> bool {
    let rank_status = |s: LicenseStatus| -> u8 {
        match s {
            LicenseStatus::Valid => 4,
            LicenseStatus::Grace | LicenseStatus::Trial => 3,
            LicenseStatus::Expired => 2,
            LicenseStatus::Missing => 1,
            LicenseStatus::Invalid => 0,
        }
    };
    let rank_ver = |v: LicenseVerification| -> u8 {
        match v {
            LicenseVerification::Verified => 2,
            LicenseVerification::UnverifiedLegacy => 1,
            LicenseVerification::None => 0,
        }
    };
    match rank_status(candidate.status).cmp(&rank_status(current.status)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            match rank_ver(candidate.verification).cmp(&rank_ver(current.verification)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => {
                    let compare_effective_end =
                        same_token || candidate.status == LicenseStatus::Trial;
                    if !compare_effective_end
                        || !candidate.status.is_usable()
                        || !current.status.is_usable()
                    {
                        return true;
                    }
                    match (effective_end(candidate), effective_end(current)) {
                        (Some(cand_end), Some(curr_end)) => cand_end >= curr_end,
                        _ => true,
                    }
                }
            }
        }
    }
}

/// Computes the full 64-hex-character SHA-256 digest of `secret`
/// (Node's `LicensePageLinks.hashToken`).
pub fn sha256_hex(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// Converts a diagnostic reason code from [`LicenseSnapshot`] into Node's human-readable
/// administrator sentence.
pub fn license_reason_message(reason: Option<&str>, status: LicenseStatus) -> Option<String> {
    let text = match reason {
        Some("declarative-read-error") => {
            "The declared Enterprise license token could not be read from ENTERPRISE_LICENSE_TOKEN_FILE."
        }
        Some("instance-mismatch") => {
            "This Enterprise license token is bound to a different OneUptime installation."
        }
        Some("bad-signature") => "The Enterprise license token signature is invalid.",
        Some("bad-claims") => "The Enterprise license token claims are invalid.",
        Some("unsupported-algorithm") => {
            "The Enterprise license token uses an unsupported signing algorithm."
        }
        Some("malformed") => "The Enterprise license token is malformed.",
        Some("unverified-not-accepted") => {
            "This Enterprise license token cannot be verified by this release. Refresh the license or enable ACCEPT_UNVERIFIED_LEGACY_LICENSES."
        }
        Some("unverified") => {
            "This installation is using an unverified legacy Enterprise license. Refresh the license to upgrade to a signed token."
        }
        Some("unverified-without-expiry-unlicensed") => {
            "This installation's legacy Enterprise license has no recorded expiry date."
        }
        Some("marketplace") => "Licensed through a cloud marketplace subscription.",
        Some("marketplace-refused") => {
            "The cloud marketplace refused usage reporting for this subscription."
        }
        Some(other) => other,
        None => match status {
            LicenseStatus::Valid => return None,
            LicenseStatus::Grace => {
                "Your OneUptime Enterprise license has expired and is currently in its 30-day grace period."
            }
            LicenseStatus::Trial => {
                "No OneUptime Enterprise license is installed. Your 14-day evaluation period is active."
            }
            LicenseStatus::Expired => {
                "Your OneUptime Enterprise license and grace period have expired."
            }
            LicenseStatus::Missing => "No OneUptime Enterprise license is installed.",
            LicenseStatus::Invalid => "The installed OneUptime Enterprise license is not valid.",
        },
    };
    Some(text.to_string())
}

// ============================================================================
// EnterpriseLicenseUsageUtil (exact port of Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage.ts)
// ============================================================================

/// Number of complete days without communication before an instance stops counting toward seats.
pub const INSTANCE_USAGE_FRESHNESS_DAYS: i64 = 7;

/// Maximum email hashes accepted from a single installation (`maxEmailHashesPerInstance`).
pub const MAX_EMAIL_HASHES_PER_INSTANCE: usize = 200_000;

/// Maximum master-admin emails accepted from a single installation (`maxMasterAdminEmailsPerInstance`).
pub const MAX_MASTER_ADMIN_EMAILS_PER_INSTANCE: usize = 50;

/// Default days before expiry to begin sending expiry reminders (`defaultExpiryReminderDays`).
pub const DEFAULT_EXPIRY_REMINDER_DAYS: i64 = 45;

/// How long after a reminder stage falls due it is still eligible to send (`STAGE_CATCH_UP_HOURS`).
pub const STAGE_CATCH_UP_HOURS: i64 = 36;

/// Source of the effective user count (`EnterpriseLicenseUserCountSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LicenseUserCountSource {
    /// Count aggregated from per-instance reports (`"Instance"`).
    Instance,
    /// Count from legacy license-wide heartbeat (`"Legacy"`).
    Legacy,
}

impl LicenseUserCountSource {
    /// Canonical database string stored in `"EnterpriseLicense"."userCountSource"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Instance => "Instance",
            Self::Legacy => "Legacy",
        }
    }

    /// Parses a stored `"userCountSource"` string.
    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw.map(str::trim) {
            Some("Instance") => Some(Self::Instance),
            Some("Legacy") => Some(Self::Legacy),
            _ => None,
        }
    }
}

/// Pure usage record for one `EnterpriseLicenseInstance` (`EnterpriseLicenseInstanceUsage`).
#[derive(Debug, Clone, Default)]
pub struct LicenseInstanceUsageRecord {
    /// Row creation timestamp (registration fallback when `last_reported_at` is `None`).
    pub created_at: Option<DateTime<Utc>>,
    /// Reported total user count for this instance.
    pub user_count: Option<u64>,
    /// Reported SHA-256 user email hashes.
    pub user_email_hashes: Vec<String>,
    /// Last usage report timestamp.
    pub last_reported_at: Option<DateTime<Utc>>,
}

/// Inputs to [`compute_effective_user_count`] (`EffectiveEnterpriseLicenseUserCountOptions`).
#[derive(Debug, Clone)]
pub struct EffectiveLicenseUsageInput<'a> {
    /// All non-deleted instances of the license.
    pub instances: &'a [LicenseInstanceUsageRecord],
    /// `"EnterpriseLicense"."currentUserCount"`.
    pub stored_user_count: Option<u64>,
    /// `"EnterpriseLicense"."userCountUpdatedAt"`.
    pub stored_user_count_updated_at: Option<DateTime<Utc>>,
    /// `"EnterpriseLicense"."userCountSource"`.
    pub stored_user_count_source: Option<LicenseUserCountSource>,
    /// `"EnterpriseLicense"."legacyUserCount"`.
    pub legacy_user_count: Option<u64>,
    /// `"EnterpriseLicense"."legacyUserCountUpdatedAt"`.
    pub legacy_user_count_updated_at: Option<DateTime<Utc>>,
    /// Reference timestamp.
    pub now: DateTime<Utc>,
}

/// Normalizes a client-provided list of SHA-256 user email hashes (`sanitizeUserEmailHashes`).
pub fn sanitize_user_email_hashes(raw: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw {
        if out.len() >= MAX_EMAIL_HASHES_PER_INSTANCE {
            break;
        }
        let normalized = item.trim().to_ascii_lowercase();
        if normalized.len() == 64
            && normalized
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && seen.insert(normalized.clone())
        {
            out.push(normalized);
        }
    }
    out
}

/// Normalizes a client-provided list of master-admin emails (`sanitizeMasterAdminEmails`).
pub fn sanitize_master_admin_emails(raw: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw {
        if out.len() >= MAX_MASTER_ADMIN_EMAILS_PER_INSTANCE {
            break;
        }
        let normalized = item.trim().to_ascii_lowercase();
        let valid_shape = !normalized.is_empty()
            && normalized.len() <= 320
            && !normalized.chars().any(char::is_whitespace)
            && normalized.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.contains('@')
                    && domain
                        .split_once('.')
                        .is_some_and(|(h, tld)| !h.is_empty() && !tld.is_empty())
            });
        if valid_shape && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

/// Returns the instance's last communication time (`lastReportedAt || createdAt`).
pub fn instance_last_communicated_at(inst: &LicenseInstanceUsageRecord) -> Option<DateTime<Utc>> {
    inst.last_reported_at.or(inst.created_at)
}

/// Returns `true` iff `ts` is strictly within the 7-day freshness window (`ts > now - 7d`).
pub fn is_timestamp_within_usage_window(ts: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    let Some(t) = ts else {
        return false;
    };
    let stale_before = now - ChronoDuration::days(INSTANCE_USAGE_FRESHNESS_DAYS);
    t > stale_before
}

/// Returns `true` iff `inst` counts toward license usage at `now` (`isInstanceCountedTowardsUsage`).
pub fn is_instance_counted_towards_usage(
    inst: &LicenseInstanceUsageRecord,
    now: DateTime<Utc>,
) -> bool {
    is_timestamp_within_usage_window(instance_last_communicated_at(inst), now)
}

/// Computes deduplicated active user count across active instances (`getUniqueUserCount`):
/// - Deduplicates `user_email_hashes` across active instances that reported them.
/// - Adds overflow (`user_count - hashes.len()`) when an instance capped its hash list.
/// - Adds `user_count` directly for active instances that reported no hashes.
pub fn compute_unique_active_users(
    instances: &[LicenseInstanceUsageRecord],
    now: DateTime<Utc>,
) -> u64 {
    let mut unique_hashes: BTreeSet<&str> = BTreeSet::new();
    let mut users_without_hashes = 0u64;
    for inst in instances {
        if !is_instance_counted_towards_usage(inst, now) {
            continue;
        }
        if !inst.user_email_hashes.is_empty() {
            for h in &inst.user_email_hashes {
                unique_hashes.insert(h.as_str());
            }
            if let Some(count) = inst.user_count {
                let hash_len = inst.user_email_hashes.len() as u64;
                users_without_hashes =
                    users_without_hashes.saturating_add(count.saturating_sub(hash_len));
            }
        } else if let Some(count) = inst.user_count {
            users_without_hashes = users_without_hashes.saturating_add(count);
        }
    }
    (unique_hashes.len() as u64).saturating_add(users_without_hashes)
}

/// Computes `(effective_user_count, source)` matching `EnterpriseLicenseUsageUtil.getEffectiveUserCountAndSource`.
pub fn compute_effective_user_count(
    input: &EffectiveLicenseUsageInput<'_>,
) -> (Option<u64>, Option<LicenseUserCountSource>) {
    let has_active_reported = input
        .instances
        .iter()
        .any(|i| i.last_reported_at.is_some() && is_instance_counted_towards_usage(i, input.now));
    if has_active_reported {
        return (
            Some(compute_unique_active_users(input.instances, input.now)),
            Some(LicenseUserCountSource::Instance),
        );
    }

    if is_timestamp_within_usage_window(input.legacy_user_count_updated_at, input.now) {
        return (
            input.legacy_user_count,
            Some(LicenseUserCountSource::Legacy),
        );
    }

    let has_reported_ever = input.instances.iter().any(|i| i.last_reported_at.is_some());
    let has_recent_registration = input
        .instances
        .iter()
        .any(|i| i.last_reported_at.is_none() && is_instance_counted_towards_usage(i, input.now));
    let has_recent_legacy_report =
        is_timestamp_within_usage_window(input.stored_user_count_updated_at, input.now);
    let is_explicit_legacy_fallback = input.stored_user_count_source
        == Some(LicenseUserCountSource::Legacy)
        && input.legacy_user_count_updated_at.is_none()
        && has_recent_legacy_report;
    let can_use_compat_fallback = input.stored_user_count_source
        != Some(LicenseUserCountSource::Instance)
        && input.legacy_user_count_updated_at.is_none()
        && !has_reported_ever;

    if is_explicit_legacy_fallback
        || (can_use_compat_fallback && (has_recent_registration || has_recent_legacy_report))
    {
        return (
            input.stored_user_count,
            Some(LicenseUserCountSource::Legacy),
        );
    }

    if input.instances.is_empty()
        && input.stored_user_count.is_none()
        && input.stored_user_count_updated_at.is_none()
        && input.legacy_user_count.is_none()
        && input.legacy_user_count_updated_at.is_none()
        && input.stored_user_count_source.is_none()
    {
        return (None, None);
    }

    let inactive_source = input.stored_user_count_source.or_else(|| {
        if has_reported_ever {
            Some(LicenseUserCountSource::Instance)
        } else if input.legacy_user_count_updated_at.is_some() {
            Some(LicenseUserCountSource::Legacy)
        } else {
            None
        }
    });
    (Some(0), inactive_source)
}

// ============================================================================
// ExpiryReminderSchedule (exact port of ExpiryReminderSchedule.ts)
// ============================================================================

/// Expiry reminder lifecycle stages (`EnterpriseLicenseReminderStage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnterpriseLicenseReminderStage {
    /// Start of the reminder period (45 days by default).
    FirstNotice,
    /// 14 days before expiry.
    TwoWeeks,
    /// 7 days before expiry.
    OneWeek,
    /// 1 day before expiry.
    OneDay,
    /// On expiry (grace period begins).
    Expired,
    /// 7 days before the 30-day grace period ends.
    GraceEnding,
    /// When the 30-day grace period ends.
    GraceEnded,
}

impl EnterpriseLicenseReminderStage {
    /// Canonical string stored in `"EnterpriseLicenseActivity"."reminderStage"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirstNotice => "FirstNotice",
            Self::TwoWeeks => "TwoWeeks",
            Self::OneWeek => "OneWeek",
            Self::OneDay => "OneDay",
            Self::Expired => "Expired",
            Self::GraceEnding => "GraceEnding",
            Self::GraceEnded => "GraceEnded",
        }
    }
}

/// Computes every reminder stage and its due timestamp for `expires_at` (`getReminderStages`).
pub fn get_reminder_stages(
    expires_at: DateTime<Utc>,
    reminder_days: i64,
) -> Vec<(EnterpriseLicenseReminderStage, DateTime<Utc>)> {
    let reminder_days = reminder_days.max(0);
    let grace_ends_at = expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let before = [
        (EnterpriseLicenseReminderStage::FirstNotice, reminder_days),
        (EnterpriseLicenseReminderStage::TwoWeeks, 14),
        (EnterpriseLicenseReminderStage::OneWeek, 7),
        (EnterpriseLicenseReminderStage::OneDay, 1),
    ];
    let mut stages = Vec::with_capacity(7);
    for (stage, days) in before {
        if days <= 0 || days > reminder_days {
            continue;
        }
        if stage == EnterpriseLicenseReminderStage::FirstNotice && matches!(days, 14 | 7 | 1) {
            continue;
        }
        stages.push((stage, expires_at - ChronoDuration::days(days)));
    }
    stages.push((EnterpriseLicenseReminderStage::Expired, expires_at));
    stages.push((
        EnterpriseLicenseReminderStage::GraceEnding,
        grace_ends_at - ChronoDuration::days(7),
    ));
    stages.push((EnterpriseLicenseReminderStage::GraceEnded, grace_ends_at));
    stages
}

/// Returns the latest reminder stage due at `now` within the 36-hour catch-up window (`getDueReminder`).
pub fn get_due_reminder(
    expires_at: DateTime<Utc>,
    reminder_days: i64,
    now: DateTime<Utc>,
) -> Option<(EnterpriseLicenseReminderStage, DateTime<Utc>)> {
    let latest = get_reminder_stages(expires_at, reminder_days)
        .into_iter()
        .rfind(|(_, due_at)| *due_at <= now)?;
    if (now - latest.1) >= ChronoDuration::hours(STAGE_CATCH_UP_HOURS) {
        return None;
    }
    Some(latest)
}

/// Computes the idempotent dedup key claiming one reminder stage for one expiry date (`getReminderDedupKey`).
pub fn reminder_dedup_key(
    stage: EnterpriseLicenseReminderStage,
    expires_at: DateTime<Utc>,
) -> String {
    format!(
        "{}:{}",
        stage.as_str(),
        expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    )
}

// ============================================================================
// License Server Rate Limiter (Fail-Open on Cache Outage)
// ============================================================================

/// A license-server route group `LicenseServerRateLimit.ts` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseServerRateLimitBucket {
    /// `POST /enterprise-license/validate`: activation and refresh.
    Validate,
    /// `POST /enterprise-license/report-user-count`: the daily usage report.
    ReportUserCount,
    /// The license page's routes that take a link's token, counted by the token.
    LicensePage,
}

impl LicenseServerRateLimitBucket {
    /// The bucket's name in its counter keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Validate => "validate",
            Self::ReportUserCount => "report-user-count",
            Self::LicensePage => "license-page",
        }
    }

    /// Node's window and limits for the bucket (`BUCKET_DEFAULTS`).
    pub fn default_config(self) -> LicenseServerRateLimitConfig {
        let (per_license_key_limit, per_ip_limit) = match self {
            Self::Validate => (30, 120),
            Self::ReportUserCount => (150, 300),
            Self::LicensePage => (60, 120),
        };
        LicenseServerRateLimitConfig {
            window_seconds: 15 * 60,
            per_license_key_limit,
            per_ip_limit,
        }
    }

    /// The prefix of the bucket's environment variables (`envPrefix`).
    fn env_prefix(self) -> &'static str {
        match self {
            Self::Validate => "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT",
            Self::ReportUserCount => "ENTERPRISE_LICENSE_REPORT_USER_COUNT_RATE_LIMIT",
            Self::LicensePage => "ENTERPRISE_LICENSE_PAGE_RATE_LIMIT",
        }
    }
}

/// One bucket's window and limits (`LicenseServerRateLimitBucketConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LicenseServerRateLimitConfig {
    /// Seconds in each fixed window.
    pub window_seconds: u64,
    /// Requests one license key (or link token) may make from one address in a window.
    pub per_license_key_limit: u64,
    /// Requests one address may make in a window, whatever key they name.
    pub per_ip_limit: u64,
}

impl LicenseServerRateLimitConfig {
    /// `bucket`'s window and limits as Node's `getBucketConfig` reads them from `env`:
    /// `<prefix>_WINDOW_SECONDS`, `<prefix>_PER_LICENSE_KEY_PER_WINDOW` and
    /// `<prefix>_PER_IP_PER_WINDOW`, each a whole number of at least 1
    /// (`parseIntEnvVar`); anything else is logged and the default kept.
    pub fn from_env(bucket: LicenseServerRateLimitBucket, env: &EnvSource) -> Self {
        let defaults = bucket.default_config();
        let prefix = bucket.env_prefix();
        let read = |suffix: &str, default: u64| {
            let mut warnings = Vec::new();
            let key = format!("{prefix}_{suffix}");
            let default_value = i64::try_from(default).unwrap_or(i64::MAX);
            let value = env.parse_int(&key, default_value, Some(1), None, &mut warnings);
            for warning in warnings {
                tracing::warn!(key = %warning.key, "{}", warning.message);
            }
            u64::try_from(value).unwrap_or(default)
        };
        Self {
            window_seconds: read("WINDOW_SECONDS", defaults.window_seconds),
            per_license_key_limit: read(
                "PER_LICENSE_KEY_PER_WINDOW",
                defaults.per_license_key_limit,
            ),
            per_ip_limit: read("PER_IP_PER_WINDOW", defaults.per_ip_limit),
        }
    }
}

/// Which counter refused a request (`LicenseServerRateLimitScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseServerRateLimitScope {
    /// One license key, from one client address.
    LicenseKey,
    /// One client address, across every license key.
    Ip,
}

// A refusal is counted under Node's name of the counter that refused it.
ou_security::rate_limit_scope_names!(LicenseServerRateLimitScope { LicenseKey => "license-key", Ip => "ip" });

/// Fixed-window limiter for the license server's anonymous routes, counted as
/// `LicenseServerRateLimit.ts` counts them, through ou-security's port of
/// `ClientRateLimitCounter`: a counter per (key, client address) and one per client
/// address, both incremented on every request, and for an IPv6 client both again for
/// its `/64`, with room for ten addresses. Its keys are Node's:
/// `license-server:rl:<bucket>:k:<sha256 of the key, 32 hex | none>:<client>:<window>`
/// and `license-server:rl:<bucket>:i:<client>:<window>`. Each increment is atomic
/// (the store's lock), and a store that fails lets the request through, as Node's
/// limiter fails open.
///
/// The client is read from `X-Forwarded-For` as `resolveTrustedClientIp` reads it:
/// the entry the outermost of `TRUSTED_PROXY_HOPS` proxies wrote (1 unless set),
/// never one the caller wrote, so a forged header buys no fresh budget; the socket
/// peer when the header holds fewer entries (or with `TRUSTED_PROXY_HOPS` 0).
pub struct LicenseServerRateLimiter {
    store: Arc<dyn RateLimitStore>,
    configs: [LicenseServerRateLimitConfig; 3],
    client_ip: ClientIpResolver,
    message_limits: MessageLimits,
}

impl fmt::Debug for LicenseServerRateLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseServerRateLimiter")
            .field("configs", &self.configs)
            .field("client_ip", &self.client_ip)
            .finish()
    }
}

impl LicenseServerRateLimiter {
    /// A limiter counting in `backend`, with Node's limits and every bucket's window
    /// `window_secs` long (Node's default is 900).
    pub fn new<B>(backend: Arc<B>, window_secs: u64) -> Self
    where
        B: CacheBackend + DistributedLock + 'static,
    {
        Self::from_store(Arc::new(CacheRateLimitStore::new(backend)), window_secs)
    }

    /// The limiter Node's license server runs: counting in `backend`, each bucket's
    /// window and limits read from `env` as Node reads them
    /// ([`LicenseServerRateLimitConfig::from_env`]), and the client read through
    /// `TRUSTED_PROXY_HOPS` proxies as `env` sets it.
    pub fn from_env<B>(backend: Arc<B>, env: &EnvSource) -> Self
    where
        B: CacheBackend + DistributedLock + 'static,
    {
        let config = |bucket| LicenseServerRateLimitConfig::from_env(bucket, env);
        let store: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(backend));
        let client_ip = ClientIpResolver::from_env(env);
        let message_limits = MessageLimits::new(
            Arc::clone(&store),
            MessageLimitConfig::from_env(env),
            ClientIpResolver::from_env(env),
        );
        Self {
            store,
            configs: [
                config(LicenseServerRateLimitBucket::Validate),
                config(LicenseServerRateLimitBucket::ReportUserCount),
                config(LicenseServerRateLimitBucket::LicensePage),
            ],
            client_ip,
            message_limits,
        }
    }

    /// A limiter counting in `store`, with Node's limits and every bucket's window
    /// `window_secs` long.
    pub fn from_store(store: Arc<dyn RateLimitStore>, window_secs: u64) -> Self {
        let config = |bucket: LicenseServerRateLimitBucket| LicenseServerRateLimitConfig {
            window_seconds: window_secs.max(1),
            ..bucket.default_config()
        };
        let message_limits = MessageLimits::new(
            Arc::clone(&store),
            MessageLimitConfig::default(),
            ClientIpResolver::default(),
        );
        Self {
            store,
            configs: [
                config(LicenseServerRateLimitBucket::Validate),
                config(LicenseServerRateLimitBucket::ReportUserCount),
                config(LicenseServerRateLimitBucket::LicensePage),
            ],
            client_ip: ClientIpResolver::default(),
            message_limits,
        }
    }

    /// The limiter reading its client through `resolver`'s proxies.
    pub fn with_client_ip_resolver(self, resolver: ClientIpResolver) -> Self {
        Self {
            client_ip: resolver,
            ..self
        }
    }

    /// The client address a request is counted against, as
    /// `resolveTrustedClientIp` reads it from `headers` and the socket `peer`.
    pub fn resolve_client_ip(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> Option<String> {
        self.client_ip.resolve(headers, peer)
    }

    /// The window and limits `bucket` is counted with.
    pub fn config(&self, bucket: LicenseServerRateLimitBucket) -> LicenseServerRateLimitConfig {
        self.configs[bucket as usize]
    }

    /// Computes a 32-hex-char SHA-256 hash of a key/token for rate-limit keys.
    pub fn hash_key(secret: &str) -> String {
        let digest = Sha256::digest(secret.as_bytes());
        hex::encode(&digest[..16])
    }

    /// Counts a request to `bucket` that names `credential` (the license key, or the
    /// link's token), from `client_ip` as resolved: `None` when the request has no
    /// readable address, all of which share Node's `unknown` bucket. The key is
    /// counted trimmed, and a request naming none (or a blank one) shares the `none`
    /// key bucket, as `resolveLicenseKeyHash` counts it.
    pub async fn consume(
        &self,
        bucket: LicenseServerRateLimitBucket,
        credential: Option<&str>,
        client_ip: Option<&str>,
    ) -> RateLimitDecision<LicenseServerRateLimitScope> {
        let config = self.config(bucket);
        let now_ms = self.store.now_ms();
        let window_index = window_index_for(now_ms, config.window_seconds);
        let client = client_ip.map_or_else(
            || "unknown".to_string(),
            |ip| sanitize_key_segment(ip, false),
        );
        let credential = credential
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map_or_else(|| "none".to_string(), Self::hash_key);
        let name = bucket.as_str();
        let counters = [
            ClientCounterSpec {
                scope: LicenseServerRateLimitScope::LicenseKey,
                limit: config.per_license_key_limit,
                ipv6_network_limit: None,
                key_prefix: format!("license-server:rl:{name}:k:{credential}:"),
                window_index,
            },
            ClientCounterSpec {
                scope: LicenseServerRateLimitScope::Ip,
                limit: config.per_ip_limit,
                ipv6_network_limit: None,
                key_prefix: format!("license-server:rl:{name}:i:"),
                window_index,
            },
        ];
        let ttl_seconds = config
            .window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        match count_client_request(self.store.as_ref(), &client, ttl_seconds, &[], &counters).await
        {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => {
                if refusal.is_first_refusal_in_window {
                    tracing::warn!(
                        bucket = name,
                        client = %client,
                        network = ?refusal.ipv6_network_64,
                        "LicenseServerRateLimit: rejecting requests over the limit"
                    );
                }
                RateLimitDecision::RateLimited {
                    scope: refusal.scope,
                    retry_after_seconds: seconds_until_window_end(now_ms, config.window_seconds),
                    ipv6_network_64: refusal.ipv6_network_64,
                    is_first_rejection_in_window: refusal.is_first_refusal_in_window,
                }
            }
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Counts a request to email a fresh Enterprise license page link to `email`
    /// under Node's `PublicMessageRateLimit` (`EnterpriseLicensePageLink`: 20 per IP
    /// per 15 min, 5 per email address per hour), returning Node's 429 + `Retry-After`
    /// response when over either limit.
    pub(crate) async fn license_page_link_email_refusal(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        email: &str,
    ) -> Option<Response> {
        let client = self.client_ip.resolve(headers, peer).map_or_else(
            || "unknown".to_string(),
            |ip| sanitize_key_segment(&ip, false),
        );
        let Err(error) = self
            .message_limits
            .assert_may_send(&client, MessageKind::EnterpriseLicensePageLink, email)
            .await
        else {
            return None;
        };
        let mut response = error.into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Some(response)
    }
}

// ============================================================================
// License Client & License Server State + Per-Route Axum Routers
// ============================================================================

/// Stored license record on the Cloud license server.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedLicenseRecord {
    /// License record ID.
    pub id: String,
    /// License key string.
    pub license_key: String,
    /// Company name.
    pub company_name: String,
    /// Optional seat limit.
    pub user_limit: Option<u64>,
    /// Evaluation flag.
    pub is_evaluation: bool,
    /// Entitled features.
    pub features: Vec<String>,
    /// Expiration timestamp.
    pub expires_at: DateTime<Utc>,
    /// Internal custom-branding flag (signed into Ed25519 token ONLY, never echoed in public JSON).
    pub can_be_white_labelled: bool,
    /// Registered instances keyed by `instance_id`.
    pub instances: BTreeMap<String, StoredInstanceEntry>,
    /// Active customer portal access tokens (`token_hash -> revoked`).
    pub portal_tokens: HashMap<String, bool>,
    /// Audit trail of license activities (never contains raw tokens).
    pub activity_log: Vec<String>,
}

/// Never prints the license key, and of the portal's sign-in tokens only how
/// many there are.
impl fmt::Debug for ManagedLicenseRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedLicenseRecord")
            .field("id", &self.id)
            .field("company_name", &self.company_name)
            .field("user_limit", &self.user_limit)
            .field("is_evaluation", &self.is_evaluation)
            .field("features", &self.features)
            .field("expires_at", &self.expires_at)
            .field("can_be_white_labelled", &self.can_be_white_labelled)
            .field("instances", &self.instances)
            .field("portal_tokens", &self.portal_tokens.len())
            .field("activity_log", &self.activity_log)
            .finish_non_exhaustive()
    }
}

/// Per-instance heartbeat record stored on the license server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredInstanceEntry {
    /// Instance ID.
    pub instance_id: String,
    /// Last reported user count.
    pub user_count: u64,
    /// Hashed user emails for cross-instance deduplication (stripped from active-usage response!).
    pub user_email_hashes: BTreeSet<String>,
    /// Last heartbeat timestamp.
    pub last_seen_at: DateTime<Utc>,
    /// Whether this instance counts toward usage.
    pub is_counted_towards_usage: bool,
}

/// Shared state backing the self-hosted License Client and Cloud License Server routes.
pub struct LicenseApiState {
    /// Whether this node runs in Cloud billing mode (`IsBillingEnabled`).
    pub is_billing_enabled: bool,
    /// Cached self-hosted license provider.
    pub provider: Arc<LicenseProvider>,
    /// Signing key pair for issuing Ed25519 tokens on the Cloud license server.
    pub signing_key: Option<Arc<Ed25519KeyPair>>,
    /// Rate limiter for anonymous license-server routes.
    pub rate_limiter: Arc<LicenseServerRateLimiter>,
    /// Managed licenses on the license server (`id -> record`).
    pub licenses: RwLock<HashMap<String, ManagedLicenseRecord>>,
    /// Self-hosted stored license key/token for client endpoints.
    pub client_stored_key: RwLock<Option<String>>,
    /// Self-hosted stored offline token for client endpoints.
    pub client_stored_token: RwLock<Option<String>>,
}

impl fmt::Debug for LicenseApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("has_signing_key", &self.signing_key.is_some())
            .finish()
    }
}

/// The transport peer's address, when the server is served with connect info:
/// the client `resolveTrustedClientIp` falls back to when `X-Forwarded-For` holds
/// fewer entries than the trusted proxies write (all of it, with
/// `TRUSTED_PROXY_HOPS` 0).
pub(crate) struct ClientPeer(pub(crate) Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientPeer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        Ok(Self(peer.map(|ConnectInfo(address)| address.ip())))
    }
}

/// What the license server answers a request over its limits with, as
/// `LicenseServerRateLimit` throws it (`TooManyRequestsException`).
pub const LICENSE_SERVER_RATE_LIMIT_MESSAGE: &str =
    "Too many license requests from this address. Please try again later.";

/// Counts a license-server request as `LicenseServerRateLimit.getMiddleware` does:
/// `Some` refusal when it is over a limit, Node's 429 with `Retry-After` (the
/// seconds left in the window) and `{"message"}`; a store that fails lets it through.
pub(crate) async fn license_server_rate_refusal(
    limiter: &LicenseServerRateLimiter,
    bucket: LicenseServerRateLimitBucket,
    credential: Option<&str>,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
) -> Option<Response> {
    let client_ip = limiter.resolve_client_ip(headers, peer);
    match limiter
        .consume(bucket, credential, client_ip.as_deref())
        .await
    {
        RateLimitDecision::RateLimited {
            retry_after_seconds,
            ..
        } => Some(build_rate_limit_response(
            StatusCode::TOO_MANY_REQUESTS,
            LICENSE_SERVER_RATE_LIMIT_MESSAGE,
            Some(retry_after_seconds),
        )),
        RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
    }
}

async fn license_server_refusal(
    state: &LicenseApiState,
    bucket: LicenseServerRateLimitBucket,
    credential: Option<&str>,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
) -> Option<Response> {
    license_server_rate_refusal(&state.rate_limiter, bucket, credential, headers, peer).await
}

/// Builds the self-hosted License Client router (mounted under `/api`).
/// Every route enforces its own mode check inline, and takes its master admin
/// from the session through the caller layer `auth` backs.
pub fn build_license_client_router(state: Arc<LicenseApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/global-config/license", post(set_global_config_license))
        .route(
            "/global-config/license/refresh",
            post(refresh_global_config_license),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the Cloud License Server & Customer Portal router (mounted under `/api`).
/// Every route enforces its own mode/rate-limit check inline; the master admin
/// routes take theirs from the session through the caller layer `auth` backs.
pub fn build_license_server_router(state: Arc<LicenseApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/enterprise-license/{id}/active-usage",
            get(get_license_active_usage),
        )
        .route("/enterprise-license/validate", post(validate_license_key))
        .route(
            "/enterprise-license/report-user-count",
            post(report_license_user_count),
        )
        .route(
            "/enterprise-license/{id}/offline-token",
            post(issue_offline_token_handler),
        )
        .route(
            "/enterprise-license/{id}/send-license-email",
            post(send_license_email_handler),
        )
        .route(
            "/enterprise-license/{id}/revoke-page-links",
            post(revoke_page_links_handler),
        )
        .route(
            "/enterprise-license-page/details",
            post(license_page_details),
        )
        .route(
            "/enterprise-license-page/license-key",
            post(license_page_key),
        )
        .route(
            "/enterprise-license-page/offline-token",
            post(license_page_offline_token),
        )
        .route(
            "/enterprise-license-page/request-link",
            post(license_page_request_link),
        )
        .with_state(state);
    with_callers(router, auth)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetLicenseBody {
    license_key: Option<String>,
    license_token: Option<String>,
}

async fn set_global_config_license(
    State(state): State<Arc<LicenseApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<SetLicenseBody>,
) -> Response {
    if state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    let has_key = body
        .license_key
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_tok = body
        .license_token
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    // `LicenseClientAPI`'s words for each.
    if has_key && has_tok {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Send either a license key (online activation) or a license token (offline activation), not both.",
        );
    }
    if !has_key && !has_tok {
        return thrown(
            StatusCode::BAD_REQUEST,
            "License key is required. To activate an installation that cannot reach oneuptime.com, paste a signed license token instead.",
        );
    }
    if has_key {
        *state.client_stored_key.write() = body.license_key;
    } else {
        *state.client_stored_token.write() = body.license_token;
    }
    state.provider.invalidate();
    let snap = state.provider.get_snapshot(Utc::now()).await;
    (StatusCode::OK, Json(serde_json::json!({ "license": snap }))).into_response()
}

async fn refresh_global_config_license(
    State(state): State<Arc<LicenseApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    state.provider.invalidate();
    let snap = state.provider.get_snapshot(Utc::now()).await;
    (StatusCode::OK, Json(serde_json::json!({ "license": snap }))).into_response()
}

async fn get_license_active_usage(
    State(state): State<Arc<LicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    let guard = state.licenses.read();
    let Some(rec) = guard.get(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut distinct_emails: BTreeSet<String> = BTreeSet::new();
    let mut instances_out = Vec::new();
    for inst in rec.instances.values() {
        if inst.is_counted_towards_usage {
            for h in &inst.user_email_hashes {
                distinct_emails.insert(h.clone());
            }
        }
        // Strictly strip `userEmailHashes` from the returned usage snapshot!
        instances_out.push(serde_json::json!({
            "instanceId": inst.instance_id,
            "userCount": inst.user_count,
            "isCountedTowardsUsage": inst.is_counted_towards_usage,
            "lastSeenAt": inst.last_seen_at,
        }));
    }
    let aggregated = if distinct_emails.is_empty() {
        rec.instances
            .values()
            .filter(|i| i.is_counted_towards_usage)
            .map(|i| i.user_count)
            .sum::<u64>()
    } else {
        distinct_emails.len() as u64
    };
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "licenseId": rec.id,
            "aggregatedUserCount": aggregated,
            "instances": instances_out,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidateLicenseBody {
    #[serde(default)]
    license_key: String,
    instance_id: String,
}

async fn validate_license_key(
    State(state): State<Arc<LicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<ValidateLicenseBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_refusal(
        &state,
        LicenseServerRateLimitBucket::Validate,
        Some(&body.license_key),
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }

    if body.license_key.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "License key is required");
    }
    let mut guard = state.licenses.write();
    let Some(rec) = guard
        .values_mut()
        .find(|r| r.license_key == body.license_key)
    else {
        return thrown(StatusCode::BAD_REQUEST, "License key is invalid");
    };
    // An expired license registers no instance and is handed no token.
    if !is_license_live(rec.expires_at, now) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "License key has expired"})),
        )
            .into_response();
    }
    if !rec.instances.contains_key(&body.instance_id)
        && rec.instances.len() >= MAX_INSTANCES_PER_LICENSE
    {
        return thrown(StatusCode::BAD_REQUEST, TOO_MANY_INSTANCES);
    }
    rec.instances
        .entry(body.instance_id.clone())
        .or_insert_with(|| StoredInstanceEntry {
            instance_id: body.instance_id.clone(),
            user_count: 0,
            user_email_hashes: BTreeSet::new(),
            last_seen_at: now,
            is_counted_towards_usage: true,
        })
        .last_seen_at = now;

    let token = sign_record_token(
        state.signing_key.as_deref(),
        rec,
        Some(body.instance_id),
        now,
    );
    // `canBeWhiteLabelled` is signed into the token ONLY, NEVER echoed in JSON response!
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "valid": now <= rec.expires_at,
            "companyName": rec.company_name,
            "userLimit": rec.user_limit,
            "isEvaluation": rec.is_evaluation,
            "features": rec.features,
            "expiresAt": rec.expires_at,
            "licenseToken": token,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportUserCountBody {
    #[serde(default)]
    license_key: String,
    instance_id: String,
    user_count: u64,
    #[serde(default)]
    user_email_hashes: Vec<String>,
}

async fn report_license_user_count(
    State(state): State<Arc<LicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<ReportUserCountBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_refusal(
        &state,
        LicenseServerRateLimitBucket::ReportUserCount,
        Some(&body.license_key),
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }

    // A report's key is read trimmed (`report-user-count`).
    let license_key = body.license_key.trim();
    if license_key.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "License key is required");
    }
    let mut guard = state.licenses.write();
    let Some(rec) = guard.values_mut().find(|r| r.license_key == license_key) else {
        return thrown(StatusCode::BAD_REQUEST, "License key is invalid");
    };
    // A report registers its instance as validation does, under the same cap
    // (`upsertLicenseInstance` serves both routes).
    if !rec.instances.contains_key(&body.instance_id)
        && rec.instances.len() >= MAX_INSTANCES_PER_LICENSE
    {
        return thrown(StatusCode::BAD_REQUEST, TOO_MANY_INSTANCES);
    }
    let entry = rec
        .instances
        .entry(body.instance_id.clone())
        .or_insert_with(|| StoredInstanceEntry {
            instance_id: body.instance_id.clone(),
            user_count: body.user_count,
            user_email_hashes: BTreeSet::new(),
            last_seen_at: now,
            is_counted_towards_usage: true,
        });
    entry.user_count = body.user_count;
    entry.user_email_hashes = body.user_email_hashes.into_iter().collect();
    entry.last_seen_at = now;

    let mut dedup: BTreeSet<String> = BTreeSet::new();
    for inst in rec
        .instances
        .values()
        .filter(|i| i.is_counted_towards_usage)
    {
        dedup.extend(inst.user_email_hashes.iter().cloned());
    }
    let aggregated = if dedup.is_empty() {
        rec.instances
            .values()
            .filter(|i| i.is_counted_towards_usage)
            .map(|i| i.user_count)
            .sum::<u64>()
    } else {
        dedup.len() as u64
    };

    // Unlike validation, an expired license still reports, but gets a null token.
    let token = sign_record_token(
        state.signing_key.as_deref(),
        rec,
        Some(body.instance_id),
        now,
    );

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "aggregatedUserCount": aggregated,
            "userLimit": rec.user_limit,
            "expiresAt": rec.expires_at,
            "licenseToken": token,
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfflineTokenBody {
    instance_id: String,
    #[serde(default)]
    environment: Option<LicenseEnvironment>,
}

async fn issue_offline_token_handler(
    State(state): State<Arc<LicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<OfflineTokenBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    let Some(instance_id) = parse_instance_id(&body.instance_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "instanceId must be a valid UUID"})),
        )
            .into_response();
    };
    let Some(kp) = state.signing_key.as_deref() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": OFFLINE_TOKEN_UNAVAILABLE_ERROR })),
        )
            .into_response();
    };
    let mut guard = state.licenses.write();
    let Some(rec) = guard.get_mut(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let now = Utc::now();
    if !is_license_live(rec.expires_at, now) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": OFFLINE_TOKEN_EXPIRED_ERROR })),
        )
            .into_response();
    }
    let claims = record_claims(rec, Some(instance_id.clone()), body.environment, now);
    let (_kid, token) = sign_license_token(kp, claims);
    // Record OfflineTokenIssued activity without logging the raw token!
    rec.activity_log
        .push(format!("{OFFLINE_TOKEN_ISSUED_ACTIVITY}{instance_id}"));

    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "licenseToken": token })),
    )
        .into_response()
}

async fn send_license_email_handler(
    State(state): State<Arc<LicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    let mut guard = state.licenses.write();
    let Some(rec) = guard.get_mut(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    rec.activity_log.push("LicenseEmailSent".to_string());
    (StatusCode::OK, Json(serde_json::json!({ "sent": true }))).into_response()
}

async fn revoke_page_links_handler(
    State(state): State<Arc<LicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    let mut guard = state.licenses.write();
    let Some(rec) = guard.get_mut(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut revoked = 0usize;
    for flag in rec.portal_tokens.values_mut() {
        if !*flag {
            *flag = true;
            revoked += 1;
        }
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "revokedCount": revoked })),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PortalTokenBody {
    token: String,
    #[serde(default)]
    instance_id: Option<String>,
}

pub(crate) fn no_store_json(status: StatusCode, body: serde_json::Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (status, headers, Json(body)).into_response()
}

async fn license_page_details(
    State(state): State<Arc<LicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = license_server_refusal(
        &state,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let token_hash = LicenseServerRateLimiter::hash_key(&body.token);
    let guard = state.licenses.read();
    let Some(rec) = guard
        .values()
        .find(|r| r.portal_tokens.get(&token_hash) == Some(&false))
    else {
        return no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        );
    };
    no_store_json(
        StatusCode::OK,
        serde_json::json!({
            "companyName": rec.company_name,
            "userLimit": rec.user_limit,
            "isEvaluation": rec.is_evaluation,
            "features": rec.features,
            "expiresAt": rec.expires_at,
        }),
    )
}

async fn license_page_key(
    State(state): State<Arc<LicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = license_server_refusal(
        &state,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let token_hash = LicenseServerRateLimiter::hash_key(&body.token);
    let guard = state.licenses.read();
    let Some(rec) = guard
        .values()
        .find(|r| r.portal_tokens.get(&token_hash) == Some(&false))
    else {
        return no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        );
    };
    no_store_json(
        StatusCode::OK,
        serde_json::json!({ "licenseKey": rec.license_key }),
    )
}

async fn license_page_offline_token(
    State(state): State<Arc<LicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_refusal(
        &state,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let Some(ref raw_instance_id) = body.instance_id else {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "instanceId is required"}),
        );
    };
    let Some(inst_id) = parse_instance_id(raw_instance_id) else {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "instanceId must be a valid UUID"}),
        );
    };
    let token_hash = LicenseServerRateLimiter::hash_key(&body.token);
    let mut guard = state.licenses.write();
    let Some(rec) = guard
        .values_mut()
        .find(|r| r.portal_tokens.get(&token_hash) == Some(&false))
    else {
        return no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        );
    };
    // `assertMaySelfServeInstance`: the installations offline tokens were
    // issued for, by anyone, bound how many more the link can add.
    let installations: BTreeSet<&str> = rec
        .activity_log
        .iter()
        .filter_map(|entry| entry.strip_prefix(OFFLINE_TOKEN_ISSUED_ACTIVITY))
        .collect();
    let known = installations.contains(inst_id.as_str());
    let count = installations.len();
    if !known && count >= MAX_SELF_SERVED_OFFLINE_INSTALLATIONS {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": format!(
                "This license has offline license tokens for {count} installations already. To add another installation, write to sales@oneuptime.com."
            ) }),
        );
    }
    let Some(kp) = state.signing_key.as_deref() else {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": OFFLINE_TOKEN_UNAVAILABLE_ERROR }),
        );
    };
    if !is_license_live(rec.expires_at, now) {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": OFFLINE_TOKEN_EXPIRED_ERROR }),
        );
    }
    let (_kid, tok) = sign_license_token(kp, record_claims(rec, Some(inst_id.clone()), None, now));
    rec.activity_log
        .push(format!("{OFFLINE_TOKEN_ISSUED_ACTIVITY}{inst_id}"));
    no_store_json(StatusCode::OK, serde_json::json!({ "licenseToken": tok }))
}

#[derive(Debug, Deserialize)]
struct RequestLinkBody {
    email: String,
}

async fn license_page_request_link(
    State(state): State<Arc<LicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<RequestLinkBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = license_server_refusal(
        &state,
        LicenseServerRateLimitBucket::LicensePage,
        None,
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let email = body.email.trim().to_ascii_lowercase();
    if is_valid_email(&email) {
        if let Some(refusal) = state
            .rate_limiter
            .license_page_link_email_refusal(&headers, peer, &email)
            .await
        {
            return refusal;
        }
    }
    // Always respond identically regardless of email presence (anti-enumeration).
    no_store_json(
        StatusCode::OK,
        serde_json::json!({
            "message": "If an enterprise license is associated with this email, a fresh access link has been sent."
        }),
    )
}

/// An installation's instance id as `parseInstanceId` reads it: trimmed and
/// lower-cased, and only in the hyphenated form `GlobalConfig.instanceId`
/// takes, so a token is bound to exactly the id the installation compares.
pub(crate) fn parse_instance_id(raw: &str) -> Option<String> {
    let id = raw.trim_matches(is_js_whitespace).to_ascii_lowercase();
    let well_formed = id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    well_formed.then_some(id)
}

/// Whether a license may still be handed a token: at least one whole second
/// of it is left (`LicenseSigner.getLiveExpiry`).
pub(crate) fn is_license_live(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    expires_at.signed_duration_since(now) >= ChronoDuration::seconds(1)
}

/// What `LicenseSigner.signOfflineToken` refuses a license that is not live with.
pub(crate) const OFFLINE_TOKEN_EXPIRED_ERROR: &str =
    "This license has expired or has no expiry date. Renew it before issuing an offline license token.";

/// What `LicenseSigner.getOfflineUnavailableMessage` answers when this server
/// has no signing key: the legacy token cannot be verified offline.
pub(crate) const OFFLINE_TOKEN_UNAVAILABLE_ERROR: &str = "Offline license tokens need EdDSA license signing, which is not configured on this server: ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY is not set. Set ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY to an Ed25519 key that this release trusts.";

/// A token for `rec`, or none without a signing key or once the license is not live.
fn sign_record_token(
    signing_key: Option<&Ed25519KeyPair>,
    rec: &ManagedLicenseRecord,
    instance_id: Option<String>,
    now: DateTime<Utc>,
) -> Option<String> {
    let kp = signing_key.filter(|_| is_license_live(rec.expires_at, now))?;
    Some(sign_license_token(kp, record_claims(rec, instance_id, None, now)).1)
}

/// The claims a token for `rec` carries (`LicenseSigner.buildClaims`).
fn record_claims(
    rec: &ManagedLicenseRecord,
    instance_id: Option<String>,
    environment: Option<LicenseEnvironment>,
    now: DateTime<Utc>,
) -> LicenseTokenClaims {
    LicenseTokenClaims {
        iss: LICENSE_TOKEN_ISSUER.to_string(),
        aud: LICENSE_TOKEN_AUDIENCE.to_string(),
        sub: rec.id.clone(),
        license_key: rec.license_key.clone(),
        company_name: rec.company_name.clone(),
        user_limit: rec.user_limit,
        is_evaluation: rec.is_evaluation,
        features: rec.features.clone(),
        exp: rec.expires_at.timestamp(),
        iat: Some(now.timestamp()),
        instance_id,
        environment,
        can_be_white_labelled: if rec.can_be_white_labelled {
            Some(true)
        } else {
            None
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for (stage, _) in &stages {
            assert!(!reminder_dedup_key(*stage, exp).is_empty());
        }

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
            "marketplace",
            "marketplace-refused",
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
}
