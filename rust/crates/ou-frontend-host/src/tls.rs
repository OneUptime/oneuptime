//! Built-in `rustls` + `aws-lc-rs` TLS termination, Post-Quantum hybrid key exchange,
//! primary-host own-cert validation & 60s hot-reload, dynamic SNI resolution,
//! built-in ACME v2 (RFC 8555) HTTP-01 / DNS-01 client, PROXY protocol v1/v2 parser,
//! and ingress listener topology (`#13756`).

use async_trait::async_trait;
use aws_lc_rs::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Timelike, Utc};
use hmac::{Hmac, Mac};
use moka::sync::Cache as SyncCache;
use ou_cache::DistributedLock;
use ou_http_kit::{encode_cluster_key_header_value, trusting_process_roots, CLUSTER_KEY_HEADER};
use parking_lot::RwLock;
use rustls::crypto::aws_lc_rs::{self as rustls_aws_lc, kx_group as aws_kx};
use rustls::crypto::{
    ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup,
};
use rustls::server::{ClientHello, ResolvesServerCert, ServerSessionMemoryCache};
use rustls::sign::CertifiedKey;
use rustls::{NamedGroup, PeerMisbehaved, ProtocolVersion, ServerConfig, ServerConnection};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use url::Url;

/// Default allowed TLS protocol string (`NGINX_SSL_PROTOCOLS`).
pub const DEFAULT_SSL_PROTOCOLS: &str = "TLSv1.2 TLSv1.3";

/// Default PQC-first ECDHE/ML-KEM group preference list (`NGINX_SSL_ECDH_CURVE`).
pub const DEFAULT_SSL_ECDH_CURVE: &str =
    "X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024:X25519:secp256r1:secp384r1:secp521r1";

/// Maximum accepted certificate or private key file size in bytes (1 MiB).
pub const MAXIMUM_CERT_FILE_BYTES: u64 = 1024 * 1024;

/// Days before expiration at which own-certificate validation emits a warning.
pub const EXPIRY_WARN_DAYS: i64 = 14;

/// Interval between hot-reload checks of own-certificate files on disk.
pub const OWN_CERT_RELOAD_INTERVAL: Duration = Duration::from_secs(60);

/// Maximum number of compiled `CertifiedKey` entries cached by `SniCertResolver`.
pub const SNI_CERT_CACHE_MAX_ENTRIES: u64 = 2000;

/// Time-to-live for cached SNI certificates.
pub const SNI_CERT_CACHE_TTL: Duration = Duration::from_secs(300);

/// Time-to-idle for cached SNI certificates.
pub const SNI_CERT_CACHE_TTI: Duration = Duration::from_secs(60);

/// Startup grace window waiting for the initial certificate sync (`5m`).
pub const FIRST_COPY_GRACE: Duration = Duration::from_secs(300);

/// Retry interval during initial certificate sync (`15s`).
pub const CERT_SYNC_RETRY_INTERVAL: Duration = Duration::from_secs(15);

/// Hard drain ceiling for graceful shutdown of ingress listeners (`10s`).
pub const GRACEFUL_SHUTDOWN_CEILING: Duration = Duration::from_secs(10);

/// Default ACME v2 directory URL (Let's Encrypt production).
pub const DEFAULT_ACME_DIRECTORY_URL: &str = "https://acme-v02.api.letsencrypt.org/directory";

/// Per-domain on-demand ACME order cooldown window (`15m`).
pub const ACME_ON_DEMAND_WINDOW: Duration = Duration::from_secs(900);

/// Let's Encrypt sliding window order budget: 300 orders per 3 hours.
pub const LETS_ENCRYPT_ORDER_BUDGET: usize = 300;
/// Let's Encrypt sliding window duration (`3h`).
pub const LETS_ENCRYPT_ORDER_WINDOW: Duration = Duration::from_secs(3 * 3600);

/// Default ingress listener ports.
pub const DEFAULT_HTTP_PORT: u16 = 7849;
/// Default HTTPS / HTTP/2 listener port.
pub const DEFAULT_HTTPS_PORT: u16 = 7850;
/// Default cleartext OTLP gRPC (`h2c`) listener port.
pub const DEFAULT_OTLP_GRPC_PORT: u16 = 4317;
/// Default local plaintext bypass port when PROXY protocol is enabled.
pub const DEFAULT_LOCAL_BYPASS_PORT: u16 = 7848;

/// IANA TLS NamedGroup code point for `SecP384r1MLKEM1024` (`0x11ed`).
pub const NAMED_GROUP_SECP384R1_MLKEM1024: NamedGroup = NamedGroup::Unknown(0x11ed);

/// TLS, certificate, ACME, and PROXY protocol errors.
#[derive(Debug, Error)]
pub enum TlsError {
    /// Failed to construct `rustls::ServerConfig`.
    #[error("TLS server configuration error: {0}")]
    Rustls(String),
    /// Certificate or key parsing error.
    #[error("certificate error: {0}")]
    Certificate(String),
    /// Invalid ACME configuration or protocol failure.
    #[error("ACME error: {0}")]
    Acme(String),
    /// Certificate sync HTTP/transport error.
    #[error("certificate sync error: {0}")]
    Sync(String),
    /// PROXY protocol framing or validation error.
    #[error("PROXY protocol error: {0}")]
    ProxyProtocol(String),
}

/// A `map_err` that says what failed and then, after a colon, the error's own words, as
/// `wrap` (a `TlsError` or `rustls::Error` variant) holds them. One closure for every such
/// error, so one that cannot happen (a key that cannot be made, an HTTP client that cannot
/// be set up) shares the code of the ones that do.
fn failed<E: fmt::Display, F>(what: &'static str, wrap: fn(String) -> F) -> impl FnOnce(E) -> F {
    move |error| wrap(format!("{what}: {error}"))
}

// ============================================================================
// Custom Post-Quantum (`SecP384r1MLKEM1024`) & `secp521r1` rustls KxGroups
// ============================================================================

const SECP384R1_SHARE_LEN: usize = 97;
const MLKEM1024_CLIENT_SHARE_LEN: usize = 1568;
const MLKEM1024_SERVER_SHARE_LEN: usize = 1568;

#[derive(Debug)]
struct SecP384r1MlKem1024Group;

/// Hybrid post-quantum `SecP384r1MLKEM1024` key exchange (`0x11ed`, classical share first).
pub static SECP384R1MLKEM1024: &dyn SupportedKxGroup = &SecP384r1MlKem1024Group;

impl SupportedKxGroup for SecP384r1MlKem1024Group {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        let classical = aws_kx::SECP384R1.start()?;
        let post_quantum = aws_kx::MLKEM1024.start()?;
        let mut combined_pub_key =
            Vec::with_capacity(classical.pub_key().len() + post_quantum.pub_key().len());
        combined_pub_key.extend_from_slice(classical.pub_key());
        combined_pub_key.extend_from_slice(post_quantum.pub_key());
        Ok(Box::new(ActiveSecP384r1MlKem1024 {
            classical,
            post_quantum,
            combined_pub_key,
        }))
    }

    fn start_and_complete(
        &self,
        peer_pub_key: &[u8],
    ) -> Result<CompletedKeyExchange, rustls::Error> {
        if peer_pub_key.len() != SECP384R1_SHARE_LEN + MLKEM1024_CLIENT_SHARE_LEN {
            return Err(rustls::Error::PeerMisbehaved(
                PeerMisbehaved::InvalidKeyShare,
            ));
        }
        let (classical_share, pq_share) = peer_pub_key.split_at(SECP384R1_SHARE_LEN);
        let cl = aws_kx::SECP384R1.start_and_complete(classical_share)?;
        let pq = aws_kx::MLKEM1024.start_and_complete(pq_share)?;
        let mut pub_key = Vec::with_capacity(cl.pub_key.len() + pq.pub_key.len());
        pub_key.extend_from_slice(&cl.pub_key);
        pub_key.extend_from_slice(&pq.pub_key);
        let mut secret =
            Vec::with_capacity(cl.secret.secret_bytes().len() + pq.secret.secret_bytes().len());
        secret.extend_from_slice(cl.secret.secret_bytes());
        secret.extend_from_slice(pq.secret.secret_bytes());
        Ok(CompletedKeyExchange {
            group: NAMED_GROUP_SECP384R1_MLKEM1024,
            pub_key,
            secret: SharedSecret::from(secret),
        })
    }

    fn name(&self) -> NamedGroup {
        NAMED_GROUP_SECP384R1_MLKEM1024
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

struct ActiveSecP384r1MlKem1024 {
    classical: Box<dyn ActiveKeyExchange>,
    post_quantum: Box<dyn ActiveKeyExchange>,
    combined_pub_key: Vec<u8>,
}

impl ActiveKeyExchange for ActiveSecP384r1MlKem1024 {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, rustls::Error> {
        if peer_pub_key.len() != SECP384R1_SHARE_LEN + MLKEM1024_SERVER_SHARE_LEN {
            return Err(rustls::Error::PeerMisbehaved(
                PeerMisbehaved::InvalidKeyShare,
            ));
        }
        let (classical_share, pq_share) = peer_pub_key.split_at(SECP384R1_SHARE_LEN);
        let cl = self.classical.complete(classical_share)?;
        let pq = self.post_quantum.complete(pq_share)?;
        let mut secret = Vec::with_capacity(cl.secret_bytes().len() + pq.secret_bytes().len());
        secret.extend_from_slice(cl.secret_bytes());
        secret.extend_from_slice(pq.secret_bytes());
        Ok(SharedSecret::from(secret))
    }

    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((self.classical.group(), self.classical.pub_key()))
    }

    fn complete_hybrid_component(
        self: Box<Self>,
        peer_pub_key: &[u8],
    ) -> Result<SharedSecret, rustls::Error> {
        self.classical.complete(peer_pub_key)
    }

    fn pub_key(&self) -> &[u8] {
        &self.combined_pub_key
    }

    fn group(&self) -> NamedGroup {
        NAMED_GROUP_SECP384R1_MLKEM1024
    }
}

#[derive(Debug)]
struct SecP521r1Group;

/// Classical NIST P-521 (`secp521r1`) key exchange backed by `aws-lc-rs`.
pub static SECP521R1: &dyn SupportedKxGroup = &SecP521r1Group;

impl SupportedKxGroup for SecP521r1Group {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        let rng = SystemRandom::new();
        let priv_key = EphemeralPrivateKey::generate(&agreement::ECDH_P521, &rng).map_err(
            failed("P-521 key generation failed", rustls::Error::General),
        )?;
        let pub_key = priv_key.compute_public_key().map_err(failed(
            "P-521 public key computation failed",
            rustls::Error::General,
        ))?;
        Ok(Box::new(ActiveSecP521r1 {
            priv_key,
            pub_key: pub_key.as_ref().to_vec(),
        }))
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::secp521r1
    }
}

struct ActiveSecP521r1 {
    priv_key: EphemeralPrivateKey,
    pub_key: Vec<u8>,
}

impl ActiveKeyExchange for ActiveSecP521r1 {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, rustls::Error> {
        let peer = UnparsedPublicKey::new(&agreement::ECDH_P521, peer_pub_key);
        agreement::agree_ephemeral(
            self.priv_key,
            peer,
            rustls::Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare),
            |secret| Ok(SharedSecret::from(secret)),
        )
    }

    fn pub_key(&self) -> &[u8] {
        &self.pub_key
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::secp521r1
    }
}

// ============================================================================
// TLS Protocol Policy & Key Exchange Configuration
// ============================================================================

/// Allowed TLS protocol versions parsed from `NGINX_SSL_PROTOCOLS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsProtocolPolicy {
    /// Both TLS 1.2 and TLS 1.3 (default).
    Tls12And13,
    /// Strict TLS 1.3 only.
    Tls13Only,
}

impl TlsProtocolPolicy {
    /// Parses `NGINX_SSL_PROTOCOLS` as `envsubst-on-templates.sh` does: tabs and line breaks
    /// read as spaces, runs of spaces as one, in any case. "TLSv1.2 TLSv1.3" in either order,
    /// or nothing, allows both; "TLSv1.3" alone is strict TLS 1.3. Anything else (a deprecated
    /// protocol, one named twice, nginx syntax) allows both, with the script's warning, so the
    /// ingress always starts with a safe configuration.
    pub fn parse_env(raw: Option<&str>) -> (Self, Option<String>) {
        let raw = raw.unwrap_or_default();
        let normalized = raw
            .replace(['\t', '\r', '\n'], " ")
            .split(' ')
            .filter(|token| !token.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        match normalized.as_str() {
            "" | "tlsv1.2 tlsv1.3" | "tlsv1.3 tlsv1.2" => (Self::Tls12And13, None),
            "tlsv1.3" => (Self::Tls13Only, None),
            _ => (
                Self::Tls12And13,
                Some(format!(
                    "NGINX_SSL_PROTOCOLS is \"{raw}\", which is not supported (use \"TLSv1.2 TLSv1.3\" or \"TLSv1.3\"), so it stays \"{DEFAULT_SSL_PROTOCOLS}\"."
                )),
            ),
        }
    }

    /// Returns the `rustls` supported protocol versions slice for this policy.
    pub fn rustls_versions(self) -> &'static [&'static rustls::SupportedProtocolVersion] {
        static TLS12_AND_13: &[&rustls::SupportedProtocolVersion] =
            &[&rustls::version::TLS13, &rustls::version::TLS12];
        static TLS13_ONLY: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];
        match self {
            Self::Tls12And13 => TLS12_AND_13,
            Self::Tls13Only => TLS13_ONLY,
        }
    }
}

/// Supported TLS key-exchange groups in PQC-hybrid and classical tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyExchangeGroup {
    /// Post-quantum hybrid X25519 + ML-KEM-768 (`0x11ec`).
    X25519MlKem768,
    /// Post-quantum hybrid P-256 + ML-KEM-768 (`0x11eb`).
    SecP256r1MlKem768,
    /// Post-quantum hybrid P-384 + ML-KEM-1024 (`0x11ed`).
    SecP384r1MlKem1024,
    /// Classical Curve25519 (`X25519`).
    X25519,
    /// Classical NIST P-256 (`secp256r1`).
    SecP256r1,
    /// Classical NIST P-384 (`secp384r1`).
    SecP384r1,
    /// Classical NIST P-521 (`secp521r1`).
    SecP521r1,
}

impl KeyExchangeGroup {
    /// Default PQC-first preference order.
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::X25519MlKem768,
        Self::SecP256r1MlKem768,
        Self::SecP384r1MlKem1024,
        Self::X25519,
        Self::SecP256r1,
        Self::SecP384r1,
        Self::SecP521r1,
    ];

    /// Parses a single OpenSSL/IANA curve name.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "X25519MLKEM768" => Some(Self::X25519MlKem768),
            "SecP256r1MLKEM768" | "secp256r1MLKEM768" => Some(Self::SecP256r1MlKem768),
            "SecP384r1MLKEM1024" | "secp384r1MLKEM1024" => Some(Self::SecP384r1MlKem1024),
            "X25519" | "x25519" => Some(Self::X25519),
            "secp256r1" | "prime256v1" | "P-256" => Some(Self::SecP256r1),
            "secp384r1" | "P-384" => Some(Self::SecP384r1),
            "secp521r1" | "P-521" => Some(Self::SecP521r1),
            _ => None,
        }
    }

    /// Canonical display name logged in `tls_group`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X25519MlKem768 => "X25519MLKEM768",
            Self::SecP256r1MlKem768 => "SecP256r1MLKEM768",
            Self::SecP384r1MlKem1024 => "SecP384r1MLKEM1024",
            Self::X25519 => "X25519",
            Self::SecP256r1 => "secp256r1",
            Self::SecP384r1 => "secp384r1",
            Self::SecP521r1 => "secp521r1",
        }
    }

    /// Maps to the backing `rustls::crypto::SupportedKxGroup` implementation.
    pub fn to_rustls_group(self) -> &'static dyn SupportedKxGroup {
        match self {
            Self::X25519MlKem768 => aws_kx::X25519MLKEM768,
            Self::SecP256r1MlKem768 => aws_kx::SECP256R1MLKEM768,
            Self::SecP384r1MlKem1024 => SECP384R1MLKEM1024,
            Self::X25519 => aws_kx::X25519,
            Self::SecP256r1 => aws_kx::SECP256R1,
            Self::SecP384r1 => aws_kx::SECP384R1,
            Self::SecP521r1 => SECP521R1,
        }
    }
}

/// Parses `NGINX_SSL_ECDH_CURVE`, a colon-delimited preference list, without the spaces
/// around it as `envsubst-on-templates.sh` reads it. Nothing, or "auto" (OpenSSL's own list),
/// is `KeyExchangeGroup::DEFAULT_ORDER`. Whitespace or syntax characters inside, empty
/// segments, or groups this ingress does not know fall back to the default with a warning,
/// where nginx would refuse to start on a group OpenSSL does not know.
pub fn parse_ssl_ecdh_curve(raw: Option<&str>) -> (Vec<KeyExchangeGroup>, Option<String>) {
    let val = raw.unwrap_or_default().trim_matches(is_shell_space);
    if val.is_empty() || val == "auto" {
        return (KeyExchangeGroup::DEFAULT_ORDER.to_vec(), None);
    }
    if val.bytes().any(|b| {
        b.is_ascii_whitespace()
            || !(b.is_ascii_alphanumeric() || b == b':' || b == b'-' || b == b'_')
    }) {
        return (
            KeyExchangeGroup::DEFAULT_ORDER.to_vec(),
            Some(format!(
                "NGINX_SSL_ECDH_CURVE contains invalid whitespace or syntax '{val}', falling back to default PQC groups"
            )),
        );
    }
    let mut groups = Vec::new();
    for segment in val.split(':') {
        if segment.is_empty() {
            return (
                KeyExchangeGroup::DEFAULT_ORDER.to_vec(),
                Some(format!(
                    "NGINX_SSL_ECDH_CURVE contains empty segment in '{val}', falling back to default PQC groups"
                )),
            );
        }
        let Some(parsed) = KeyExchangeGroup::parse(segment) else {
            return (
                KeyExchangeGroup::DEFAULT_ORDER.to_vec(),
                Some(format!(
                    "NGINX_SSL_ECDH_CURVE contains unknown group '{segment}', falling back to default PQC groups"
                )),
            );
        };
        if !groups.contains(&parsed) {
            groups.push(parsed);
        }
    }
    (groups, None)
}

/// Formats a `rustls::NamedGroup` into the canonical `tls_group` log name.
pub fn named_group_display(group: NamedGroup) -> String {
    match group {
        NamedGroup::X25519MLKEM768 => "X25519MLKEM768".to_string(),
        NamedGroup::secp256r1MLKEM768 => "SecP256r1MLKEM768".to_string(),
        g if g == NAMED_GROUP_SECP384R1_MLKEM1024 => "SecP384r1MLKEM1024".to_string(),
        NamedGroup::X25519 => "X25519".to_string(),
        NamedGroup::secp256r1 => "secp256r1".to_string(),
        NamedGroup::secp384r1 => "secp384r1".to_string(),
        NamedGroup::secp521r1 => "secp521r1".to_string(),
        other => format!("{other:?}"),
    }
}

/// Whether a character is one `[:space:]` names, which the ingress's shell scripts strip.
fn is_shell_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r')
}

/// Reads `NGINX_HTTP2` as `envsubst-on-templates.sh` does, without its spaces and in any
/// case: on, true, yes and 1, or nothing, keep HTTP/2 on; off, false, no and 0 turn it off.
/// Anything else keeps it on, with the script's warning: the ingress has to start, and gRPC
/// ingest must not stop on a typo.
fn parse_http2_setting(raw: Option<&str>) -> (bool, Option<String>) {
    let raw = raw.unwrap_or_default();
    let setting = raw
        .chars()
        .filter(|&c| !is_shell_space(c))
        .collect::<String>()
        .to_ascii_lowercase();
    match setting.as_str() {
        "" | "on" | "true" | "yes" | "1" => (true, None),
        "off" | "false" | "no" | "0" => (false, None),
        _ => (
            true,
            Some(format!(
                "NGINX_HTTP2 is \"{raw}\", which is neither on nor off, so HTTP/2 stays on. Set NGINX_HTTP2=off to turn it off."
            )),
        ),
    }
}

/// Complete TLS policy for the ingress listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsPolicy {
    /// Allowed protocol versions (`TLSv1.2 TLSv1.3` or `TLSv1.3`).
    pub protocols: TlsProtocolPolicy,
    /// Ordered key-exchange preference list (PQC hybrid first by default).
    pub kx_groups: Vec<KeyExchangeGroup>,
    /// Whether HTTP/2 ALPN (`h2`) is advertised alongside `http/1.1`.
    pub http2_enabled: bool,
    /// Non-fatal fallback warnings emitted while parsing env settings.
    pub warnings: Vec<String>,
}

impl Default for TlsPolicy {
    fn default() -> Self {
        Self {
            protocols: TlsProtocolPolicy::Tls12And13,
            kx_groups: KeyExchangeGroup::DEFAULT_ORDER.to_vec(),
            http2_enabled: true,
            warnings: Vec::new(),
        }
    }
}

impl TlsPolicy {
    /// Constructs a `TlsPolicy` from `NGINX_SSL_PROTOCOLS`, `NGINX_SSL_ECDH_CURVE`, and `NGINX_HTTP2`.
    pub fn from_env_values(
        ssl_protocols: Option<&str>,
        ssl_ecdh_curve: Option<&str>,
        http2_setting: Option<&str>,
    ) -> Self {
        let mut warnings = Vec::new();
        let (protocols, proto_warn) = TlsProtocolPolicy::parse_env(ssl_protocols);
        if let Some(w) = proto_warn {
            warnings.push(w);
        }
        let (kx_groups, curve_warn) = parse_ssl_ecdh_curve(ssl_ecdh_curve);
        if let Some(w) = curve_warn {
            warnings.push(w);
        }
        let (http2_enabled, http2_warn) = parse_http2_setting(http2_setting);
        if let Some(w) = http2_warn {
            warnings.push(w);
        }
        Self {
            protocols,
            kx_groups,
            http2_enabled,
            warnings,
        }
    }

    /// Builds a `rustls::crypto::CryptoProvider` using `aws-lc-rs` with this policy's ordered groups.
    pub fn build_crypto_provider(&self) -> CryptoProvider {
        let mut provider = rustls_aws_lc::default_provider();
        provider.kx_groups = self.kx_groups.iter().map(|g| g.to_rustls_group()).collect();
        provider
    }

    /// Builds a `rustls::ServerConfig` using this policy, `resolver`, session cache, and ALPN.
    pub fn build_server_config(
        &self,
        resolver: Arc<dyn ResolvesServerCert>,
    ) -> Result<Arc<ServerConfig>, TlsError> {
        let provider = Arc::new(self.build_crypto_provider());
        let mut cfg = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(self.protocols.rustls_versions())
            .map_err(|e| TlsError::Rustls(e.to_string()))?
            .with_no_client_auth()
            .with_cert_resolver(resolver);
        cfg.session_storage = ServerSessionMemoryCache::new(4096);
        cfg.alpn_protocols = if self.http2_enabled {
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        } else {
            vec![b"http/1.1".to_vec()]
        };
        Ok(Arc::new(cfg))
    }
}

/// TLS handshake metadata emitted in structured access logs (`tls_proto`, `tls_cipher`, `tls_group`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsAccessLogFields {
    /// Negotiated TLS protocol version (e.g. `"TLSv1.3"`, `"TLSv1.2"`, or `"-"`).
    pub tls_proto: String,
    /// Negotiated cipher suite name (or `"-"`).
    pub tls_cipher: String,
    /// Negotiated key-exchange group (e.g. `"X25519MLKEM768"`, or `"-"`).
    pub tls_group: String,
}

impl TlsAccessLogFields {
    /// Extracts TLS handshake metadata from a completed `rustls::ServerConnection`.
    pub fn from_server_connection(conn: &ServerConnection) -> Self {
        // rustls negotiates TLS 1.2 or 1.3 alone: "-" until it has.
        let tls_proto = match conn.protocol_version() {
            Some(ProtocolVersion::TLSv1_3) => "TLSv1.3",
            Some(ProtocolVersion::TLSv1_2) => "TLSv1.2",
            _ => "-",
        }
        .to_string();
        let tls_cipher = conn
            .negotiated_cipher_suite()
            .map_or_else(|| "-".to_string(), |cs| format!("{:?}", cs.suite()));
        let tls_group = conn
            .negotiated_key_exchange_group()
            .map_or_else(|| "-".to_string(), |g| named_group_display(g.name()));
        Self {
            tls_proto,
            tls_cipher,
            tls_group,
        }
    }

    /// Plaintext listener placeholder values.
    pub fn plaintext() -> Self {
        Self {
            tls_proto: "-".to_string(),
            tls_cipher: "-".to_string(),
            tls_group: "-".to_string(),
        }
    }

    /// Formats a structured ingress access log line with `tls_proto`, `tls_cipher`, `tls_group`,
    /// and trailing `req=<request_id>`.
    pub fn format_access_log_line(
        &self,
        client_ip: &str,
        method: &str,
        uri: &str,
        status: u16,
        referer: &str,
        request_id: &str,
    ) -> String {
        format!(
            "{client_ip} \"{method} {uri}\" {status} referer=\"{referer}\" tls_proto=\"{}\" tls_cipher=\"{}\" tls_group=\"{}\" req={request_id}",
            self.tls_proto, self.tls_cipher, self.tls_group
        )
    }
}

// ============================================================================
// Pure-Rust ASN.1 DER X.509 Parser & 3-Day Self-Signed Certificate Generator
// ============================================================================

/// A PEM-encoded certificate chain and matching private key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificatePairPem {
    /// PEM certificate chain (leaf first).
    pub certificate_pem: String,
    /// PEM private key (unencrypted).
    pub private_key_pem: String,
}

/// Extracted X.509 leaf metadata used for own-certificate validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedX509Info {
    /// Certificate validity start (`notBefore`).
    pub not_before: DateTime<Utc>,
    /// Certificate validity end (`notAfter`).
    pub not_after: DateTime<Utc>,
    /// Issuer organization (`O`), if present.
    pub issuer_org: Option<String>,
    /// Issuer common name (`CN`), if present.
    pub issuer_cn: Option<String>,
    /// Subject common name (`CN`), if present.
    pub subject_cn: Option<String>,
    /// DNS names from Subject Alternative Name extension.
    pub san_dns_names: Vec<String>,
    /// IP addresses from Subject Alternative Name extension.
    pub san_ip_addrs: Vec<IpAddr>,
}

impl ParsedX509Info {
    /// Human-readable issuer label (`O`, else `CN`, else `"an unnamed issuer"`).
    pub fn issuer_display(&self) -> &str {
        self.issuer_org
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.issuer_cn.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or("an unnamed issuer")
    }

    /// Names covered by this certificate (SANs if any, else CN).
    pub fn covered_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for dns in &self.san_dns_names {
            names.push(dns.clone());
        }
        for ip in &self.san_ip_addrs {
            names.push(ip.to_string());
        }
        if names.is_empty() {
            if let Some(cn) = self.subject_cn.as_deref().filter(|s| !s.is_empty()) {
                names.push(cn.to_string());
            }
        }
        names
    }
}

/// Parses PEM blocks `(label, decoded_der)` from `pem_text`.
pub fn parse_pem_blocks(pem_text: &str) -> Vec<(String, Result<Vec<u8>, TlsError>)> {
    let mut blocks = Vec::new();
    let mut rest = pem_text;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin_pos + 11..];
        let Some(label_end) = after_begin.find("-----") else {
            break;
        };
        let label = after_begin[..label_end].trim().to_string();
        let body_start = &after_begin[label_end + 5..];
        let end_marker = format!("-----END {label}-----");
        let Some(end_pos) = body_start.find(&end_marker) else {
            break;
        };
        let body = &body_start[..end_pos];
        let b64: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let decoded = BASE64_STD
            .decode(b64.as_bytes())
            .map_err(failed("invalid PEM base64", TlsError::Certificate));
        blocks.push((label, decoded));
        rest = &body_start[end_pos + end_marker.len()..];
    }
    blocks
}

/// The first DER element of `input`: its tag, its value, and the bytes after it.
pub(crate) fn read_der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), TlsError> {
    let (&tag, after_tag) = input
        .split_first()
        .ok_or_else(|| TlsError::Certificate("unexpected EOF in DER".to_string()))?;
    let (&len_byte, after_len0) = after_tag
        .split_first()
        .ok_or_else(|| TlsError::Certificate("unexpected EOF reading DER length".to_string()))?;
    let (len, rest) = if len_byte & 0x80 == 0 {
        (usize::from(len_byte), after_len0)
    } else {
        let num_bytes = usize::from(len_byte & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || after_len0.len() < num_bytes {
            return Err(TlsError::Certificate("invalid DER length".to_string()));
        }
        let mut len = 0usize;
        for &b in &after_len0[..num_bytes] {
            len = (len << 8) | usize::from(b);
        }
        (len, &after_len0[num_bytes..])
    };
    if rest.len() < len {
        return Err(TlsError::Certificate("truncated DER value".to_string()));
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

/// Reads an X.509 validity time as RFC 5280 (4.1.2.5) has them written: a UTCTime
/// (`YYMMDDHHMMSSZ`, YY from 50 meaning 1950 to 49 meaning 2049) or a GeneralizedTime
/// (`YYYYMMDDHHMMSSZ`), in digits alone, in UTC.
fn parse_asn1_time(tag: u8, bytes: &[u8]) -> Result<DateTime<Utc>, TlsError> {
    let year_digits = match tag {
        0x17 => 2,
        0x18 => 4,
        _ => 0,
    };
    let digits = match bytes.split_last() {
        Some((b'Z', digits))
            if year_digits > 0
                && digits.len() == year_digits + 10
                && digits.iter().all(u8::is_ascii_digit) =>
        {
            digits
        }
        _ => {
            return Err(TlsError::Certificate(format!(
                "invalid ASN.1 time tag 0x{tag:02x} value '{}'",
                String::from_utf8_lossy(bytes)
            )));
        }
    };
    let (year, rest) = digits.split_at(year_digits);
    let number = |pair: &[u8]| {
        pair.iter()
            .fold(0u32, |value, digit| value * 10 + u32::from(digit - b'0'))
    };
    let year = match (year_digits, number(year)) {
        (2, yy) if yy >= 50 => 1900 + yy,
        (2, yy) => 2000 + yy,
        (_, yyyy) => yyyy,
    };
    Utc.with_ymd_and_hms(
        year as i32,
        number(&rest[0..2]),
        number(&rest[2..4]),
        number(&rest[4..6]),
        number(&rest[6..8]),
        number(&rest[8..10]),
    )
    .single()
    .ok_or_else(|| TlsError::Certificate("invalid calendar date in certificate".to_string()))
}

const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const OID_ORGANIZATION: &[u8] = &[0x55, 0x04, 0x0a];
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];

fn parse_rdn_name(mut name_body: &[u8]) -> (Option<String>, Option<String>) {
    let mut org = None;
    let mut cn = None;
    while !name_body.is_empty() {
        let Ok((tag, mut set_body, rest)) = read_der_tlv(name_body) else {
            break;
        };
        name_body = rest;
        if tag != 0x31 {
            continue;
        }
        while !set_body.is_empty() {
            let Ok((seq_tag, seq_body, set_rest)) = read_der_tlv(set_body) else {
                break;
            };
            set_body = set_rest;
            if seq_tag != 0x30 {
                continue;
            }
            if let Ok((0x06, oid, after_oid)) = read_der_tlv(seq_body) {
                if let Ok((_, val_bytes, _)) = read_der_tlv(after_oid) {
                    if let Ok(text) = std::str::from_utf8(val_bytes) {
                        if oid == OID_ORGANIZATION && org.is_none() {
                            org = Some(text.to_string());
                        } else if oid == OID_COMMON_NAME && cn.is_none() {
                            cn = Some(text.to_string());
                        }
                    }
                }
            }
        }
    }
    (org, cn)
}

fn parse_san_extension(extn_value: &[u8], dns: &mut Vec<String>, ips: &mut Vec<IpAddr>) {
    let Ok((0x30, mut body, _)) = read_der_tlv(extn_value) else {
        return;
    };
    while !body.is_empty() {
        let Ok((tag, val, rest)) = read_der_tlv(body) else {
            break;
        };
        body = rest;
        match tag {
            // [2] IMPLICIT IA5String (dNSName)
            0x82 => {
                if let Ok(name) = std::str::from_utf8(val) {
                    dns.push(name.to_string());
                }
            }
            // [7] IMPLICIT OCTET STRING (iPAddress)
            0x87 => {
                if val.len() == 4 {
                    let octets: [u8; 4] = [val[0], val[1], val[2], val[3]];
                    ips.push(IpAddr::V4(Ipv4Addr::from(octets)));
                } else if val.len() == 16 {
                    let mut octets = [0u8; 16];
                    octets.copy_from_slice(val);
                    ips.push(IpAddr::V6(Ipv6Addr::from(octets)));
                }
            }
            _ => {}
        }
    }
}

/// Parses an X.509 DER certificate into `ParsedX509Info`.
pub fn parse_x509_der(der: &[u8]) -> Result<ParsedX509Info, TlsError> {
    let (cert_tag, cert_body, trailing) = read_der_tlv(der)?;
    if cert_tag != 0x30 || !trailing.is_empty() {
        return Err(TlsError::Certificate(
            "X.509 certificate must be a single DER SEQUENCE".to_string(),
        ));
    }
    let (tbs_tag, mut tbs, after_tbs) = read_der_tlv(cert_body)?;
    if tbs_tag != 0x30 || after_tbs.is_empty() {
        return Err(TlsError::Certificate("invalid TBSCertificate".to_string()));
    }
    // Optional [0] EXPLICIT version
    if tbs.first() == Some(&0xa0) {
        let (_, _, next) = read_der_tlv(tbs)?;
        tbs = next;
    }
    // serialNumber
    let (serial_tag, _, tbs) = read_der_tlv(tbs)?;
    if serial_tag != 0x02 {
        return Err(TlsError::Certificate("missing serialNumber".to_string()));
    }
    // signature algorithm
    let (sig_tag, _, tbs) = read_der_tlv(tbs)?;
    if sig_tag != 0x30 {
        return Err(TlsError::Certificate(
            "missing signature algorithm".to_string(),
        ));
    }
    // issuer
    let (issuer_tag, issuer_body, tbs) = read_der_tlv(tbs)?;
    if issuer_tag != 0x30 {
        return Err(TlsError::Certificate("missing issuer".to_string()));
    }
    let (issuer_org, issuer_cn) = parse_rdn_name(issuer_body);

    // validity
    let (val_tag, val_body, tbs) = read_der_tlv(tbs)?;
    if val_tag != 0x30 {
        return Err(TlsError::Certificate("missing validity".to_string()));
    }
    let (nb_tag, nb_bytes, after_nb) = read_der_tlv(val_body)?;
    let (na_tag, na_bytes, _) = read_der_tlv(after_nb)?;
    let not_before = parse_asn1_time(nb_tag, nb_bytes)?;
    let not_after = parse_asn1_time(na_tag, na_bytes)?;

    // subject
    let (subj_tag, subj_body, tbs) = read_der_tlv(tbs)?;
    if subj_tag != 0x30 {
        return Err(TlsError::Certificate("missing subject".to_string()));
    }
    let (_, subject_cn) = parse_rdn_name(subj_body);

    // subjectPublicKeyInfo
    let (spki_tag, _, mut tbs) = read_der_tlv(tbs)?;
    if spki_tag != 0x30 {
        return Err(TlsError::Certificate(
            "missing subjectPublicKeyInfo".to_string(),
        ));
    }

    let mut san_dns_names = Vec::new();
    let mut san_ip_addrs = Vec::new();

    // Optional issuerUniqueID [1], subjectUniqueID [2], extensions [3]
    while !tbs.is_empty() {
        let (tag, body, rest) = read_der_tlv(tbs)?;
        tbs = rest;
        if tag == 0xa3 {
            let (ext_seq_tag, mut ext_list, _) = read_der_tlv(body)?;
            if ext_seq_tag != 0x30 {
                break;
            }
            while !ext_list.is_empty() {
                let (e_tag, e_body, e_rest) = read_der_tlv(ext_list)?;
                ext_list = e_rest;
                if e_tag != 0x30 {
                    continue;
                }
                let (oid_tag, oid, after_oid) = read_der_tlv(e_body)?;
                if oid_tag != 0x06 || oid != OID_SUBJECT_ALT_NAME {
                    continue;
                }
                let (next_tag, next_val, after_next) = read_der_tlv(after_oid)?;
                let octet_val = if next_tag == 0x01 {
                    // critical BOOLEAN precedes extnValue
                    let (o_tag, o_val, _) = read_der_tlv(after_next)?;
                    if o_tag != 0x04 {
                        continue;
                    }
                    o_val
                } else if next_tag == 0x04 {
                    next_val
                } else {
                    continue;
                };
                parse_san_extension(octet_val, &mut san_dns_names, &mut san_ip_addrs);
            }
        }
    }

    Ok(ParsedX509Info {
        not_before,
        not_after,
        issuer_org,
        issuer_cn,
        subject_cn,
        san_dns_names,
        san_ip_addrs,
    })
}

/// Checks whether a parsed certificate covers `hostname` (supports single-label wildcards
/// like `*.example.com` and exact IPv4/IPv6 SAN matching).
pub fn certificate_covers_host(info: &ParsedX509Info, hostname: &str) -> bool {
    let bare = hostname
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if bare.is_empty() {
        return false;
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return info.san_ip_addrs.contains(&ip);
    }
    if !info.san_dns_names.is_empty() {
        return info
            .san_dns_names
            .iter()
            .any(|pattern| dns_pattern_matches(pattern, &bare));
    }
    info.subject_cn
        .as_deref()
        .is_some_and(|cn| dns_pattern_matches(cn, &bare))
}

fn dns_pattern_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    if p == host {
        return true;
    }
    if let Some(suffix) = p.strip_prefix("*.") {
        if !suffix.contains('.') || suffix.contains('*') {
            return false;
        }
        if let Some(prefix) = host.strip_suffix(suffix) {
            if let Some(label) = prefix.strip_suffix('.') {
                return !label.is_empty() && !label.contains('.');
            }
        }
    }
    false
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
    out.extend_from_slice(content);
    out
}

fn der_sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 1);
    body.push(0x00);
    body.extend_from_slice(bytes);
    der_tlv(0x03, &body)
}

fn der_time(dt: DateTime<Utc>) -> Vec<u8> {
    if (1950..=2049).contains(&dt.year()) {
        let s = format!(
            "{:02}{:02}{:02}{:02}{:02}{:02}Z",
            dt.year() % 100,
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        der_tlv(0x17, s.as_bytes())
    } else {
        let s = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}Z",
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        der_tlv(0x18, s.as_bytes())
    }
}

fn der_rdn(oid: &[u8], value: &str) -> Vec<u8> {
    let attr = der_sequence(&[der_tlv(0x06, oid), der_tlv(0x0c, value.as_bytes())]);
    der_tlv(0x31, &attr)
}

fn encode_pem(label: &str, der: &[u8]) -> String {
    let b64 = BASE64_STD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    // Base64 is ASCII: every 64-byte chunk is a whole line of text.
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// Generates a 3-day self-signed ECDSA P-256 placeholder certificate for `host`.
pub fn generate_self_signed_placeholder(host: &str) -> Result<CertificatePairPem, TlsError> {
    let now = Utc::now();
    generate_self_signed_with_window(
        host,
        &[host],
        now - ChronoDuration::minutes(5),
        now + ChronoDuration::days(3),
    )
}

/// Generates a self-signed ECDSA P-256 X.509v3 certificate with explicit SANs and validity window.
pub fn generate_self_signed_with_window(
    common_name: &str,
    san_entries: &[&str],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
) -> Result<CertificatePairPem, TlsError> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).map_err(
        failed("ECDSA P-256 key generation failed", TlsError::Certificate),
    )?;
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(failed("ECDSA P-256 key load failed", TlsError::Certificate))?;

    // A positive serial number of 16 random bytes whose first is 1..=127, so it is its own
    // minimal DER INTEGER: no sign byte to add, no leading zero to strip.
    let mut serial = [0u8; 16];
    aws_lc_rs::rand::SecureRandom::fill(&rng, &mut serial)
        .map_err(failed("CSPRNG failure", TlsError::Certificate))?;
    serial[0] = (serial[0] & 0x7f).max(1);

    // ecdsa-with-SHA256: 1.2.840.10045.4.3.2
    let ecdsa_sha256_alg = der_sequence(&[der_tlv(
        0x06,
        &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02],
    )]);

    // id-ecPublicKey (1.2.840.10045.2.1) + prime256v1 (1.2.840.10045.3.1.7)
    let spki_alg = der_sequence(&[
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]),
    ]);
    let spki = der_sequence(&[spki_alg, der_bit_string(key_pair.public_key().as_ref())]);

    let clean_cn = common_name
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let dn = der_sequence(&[
        der_rdn(OID_ORGANIZATION, "OneUptime"),
        der_rdn(
            OID_COMMON_NAME,
            if clean_cn.is_empty() {
                "localhost"
            } else {
                clean_cn
            },
        ),
    ]);

    let validity = der_sequence(&[der_time(not_before), der_time(not_after)]);

    // Build SAN GeneralNames
    let mut san_items = Vec::new();
    for entry in san_entries {
        let clean = entry.trim().trim_start_matches('[').trim_end_matches(']');
        if clean.is_empty() {
            continue;
        }
        match clean.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) => san_items.push(der_tlv(0x87, &v4.octets())),
            Ok(IpAddr::V6(v6)) => san_items.push(der_tlv(0x87, &v6.octets())),
            Err(_) => san_items.push(der_tlv(0x82, clean.as_bytes())),
        }
    }
    let mut extensions = Vec::new();
    if !san_items.is_empty() {
        let san_seq = der_sequence(&san_items);
        let san_ext = der_sequence(&[der_tlv(0x06, OID_SUBJECT_ALT_NAME), der_tlv(0x04, &san_seq)]);
        extensions.push(san_ext);
    }
    // ExtendedKeyUsage: id-kp-serverAuth (1.3.6.1.5.5.7.3.1)
    let eku_seq = der_sequence(&[der_tlv(
        0x06,
        &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01],
    )]);
    let eku_ext = der_sequence(&[der_tlv(0x06, &[0x55, 0x1d, 0x25]), der_tlv(0x04, &eku_seq)]);
    extensions.push(eku_ext);

    let ext_block = der_tlv(0xa3, &der_sequence(&extensions));
    let version_v3 = der_tlv(0xa0, &der_tlv(0x02, &[0x02]));

    let tbs = der_sequence(&[
        version_v3,
        der_tlv(0x02, &serial),
        ecdsa_sha256_alg.clone(),
        dn.clone(),
        validity,
        dn,
        spki,
        ext_block,
    ]);

    let sig = key_pair.sign(&rng, &tbs).map_err(failed(
        "self-signed certificate signing failed",
        TlsError::Certificate,
    ))?;

    let cert_der = der_sequence(&[tbs, ecdsa_sha256_alg, der_bit_string(sig.as_ref())]);

    Ok(CertificatePairPem {
        certificate_pem: encode_pem("CERTIFICATE", &cert_der),
        private_key_pem: encode_pem("PRIVATE KEY", pkcs8.as_ref()),
    })
}

// ============================================================================
// Primary-Host Own-Certificate Validator & 60s Hot-Reload
// ============================================================================

/// Severity of an own-certificate validation finding (mirrors `HostCertificate.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CertFindingLevel {
    /// Prevents the pair from being served.
    Stop,
    /// Servable, but needs operator attention (e.g. expiring within 14 days).
    Warn,
    /// Healthy certificate pair.
    Ok,
}

/// A single structured finding produced by own-certificate validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertFinding {
    /// Stable kebab-case finding ID (`own-certificate-*`).
    pub id: String,
    /// Severity level (`stop`, `warn`, `ok`).
    pub level: CertFindingLevel,
    /// Human-readable description (never includes private key bytes).
    pub message: String,
}

/// Result of validating a primary-host certificate and key pair.
#[derive(Debug)]
pub struct OwnCertValidation {
    /// All findings in evaluation order.
    pub findings: Vec<CertFinding>,
    /// Compiled `CertifiedKey` if zero `Stop` findings were reported.
    pub certified_key: Option<Arc<CertifiedKey>>,
    /// Expiration timestamp of the leaf certificate, if parsed.
    pub expires_at: Option<DateTime<Utc>>,
}

impl OwnCertValidation {
    /// Returns `true` if no `Stop` finding occurred and a valid `CertifiedKey` was compiled.
    pub fn is_servable(&self) -> bool {
        self.certified_key.is_some()
            && !self
                .findings
                .iter()
                .any(|f| f.level == CertFindingLevel::Stop)
    }

    /// Returns `true` if a finding with the given `id` is present.
    pub fn has_finding(&self, id: &str) -> bool {
        self.findings.iter().any(|f| f.id == id)
    }
}

/// Normalizes a `HOST` or `Host` header value: lower-case, port stripped, bracketed IPv6 preserved.
pub fn normalize_hostname(host: &str) -> String {
    let trimmed = host.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('[') {
        return match trimmed.find(']') {
            Some(end) => trimmed[..=end].to_string(),
            None => trimmed,
        };
    }
    if trimmed.matches(':').count() > 1 {
        return trimmed;
    }
    match trimmed.rfind(':') {
        Some(colon) => trimmed[..colon].to_string(),
        None => trimmed,
    }
}

/// Whether `text` has a BEGIN line naming a private key in capitals, digits and spaces, as
/// `HostCertificate.js`'s PEM_PRIVATE_KEY finds one.
fn has_private_key_begin_line(text: &str) -> bool {
    text.match_indices("-----BEGIN ").any(|(at, begin)| {
        let after = &text[at + begin.len()..];
        let name = after
            .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' '))
            .unwrap_or(after.len());
        after[..name].ends_with("PRIVATE KEY") && after[name..].starts_with("-----")
    })
}

/// The private key a PEM text holds, or the finding that says why there is none, as
/// `HostCertificate.js` finds it: a passphrase before anything else, no key without a BEGIN
/// line naming one, and a key that cannot be read for the rest. A key of a kind this
/// ingress cannot sign with (DSA) is unreadable, where `HostCertificate.js` reads it and
/// finds it is not the certificate's: this ingress could not serve it either way.
fn parse_private_key_pem(key_pem: &str) -> Result<PrivateKeyDer<'static>, &'static str> {
    if key_pem.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || key_pem.contains("Proc-Type: 4,ENCRYPTED")
    {
        return Err("own-certificate-key-passphrase");
    }
    if !has_private_key_begin_line(key_pem) {
        return Err("own-certificate-no-key");
    }
    let blocks = parse_pem_blocks(key_pem);
    for (label, decoded) in blocks {
        if !label.ends_with("PRIVATE KEY") {
            continue;
        }
        let Ok(der) = decoded else {
            return Err("own-certificate-key-unreadable");
        };
        return match label.as_str() {
            "PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der))),
            "EC PRIVATE KEY" => Ok(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der))),
            "RSA PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs1(der.into())),
            _ => Err("own-certificate-key-unreadable"),
        };
    }
    // A BEGIN line without a block to it: cut short, or ended for another kind of key.
    Err("own-certificate-key-unreadable")
}

/// Compiles a PEM certificate chain and private key into a verified `Arc<CertifiedKey>`.
pub fn compile_certified_key(cert_pem: &str, key_pem: &str) -> Result<Arc<CertifiedKey>, TlsError> {
    let mut certs = Vec::new();
    for (label, decoded) in parse_pem_blocks(cert_pem) {
        if label == "CERTIFICATE" {
            let der = decoded?;
            certs.push(CertificateDer::from(der));
        }
    }
    if certs.is_empty() {
        return Err(TlsError::Certificate(
            "no PEM certificate blocks found".to_string(),
        ));
    }
    let key_der = parse_private_key_pem(key_pem)
        .map_err(failed("private key invalid", TlsError::Certificate))?;
    let signing_key = rustls_aws_lc::sign::any_supported_type(&key_der)
        .map_err(failed("unsupported private key", TlsError::Certificate))?;
    let certified = CertifiedKey::new(certs, signing_key);
    certified.keys_match().map_err(|_| {
        TlsError::Certificate("private key does not match leaf certificate".to_string())
    })?;
    Ok(Arc::new(certified))
}

/// Whether JavaScript's `\s` matches `c`.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// The certificate blocks `HostCertificate.js`'s PEM_CERTIFICATE finds, decoded: a BEGIN
/// CERTIFICATE line, base64 and whitespace alone (JavaScript's `\s`), then the END
/// CERTIFICATE line. A block with anything else in it (a truncated copy, a stray character)
/// is no block at all, so a whole certificate after it is still found. A block is decoded
/// as OpenSSL decodes it, skipping spaces, tabs and line breaks alone.
fn certificate_blocks(text: &str) -> Vec<Result<Vec<u8>, TlsError>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(BEGIN) {
        let body = &rest[at + BEGIN.len()..];
        let length = body
            .find(|c: char| {
                !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=') || is_js_space(c))
            })
            .unwrap_or(body.len());
        if length > 0 && body[length..].starts_with(END) {
            let base64: String = body[..length]
                .chars()
                .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                .collect();
            blocks.push(
                BASE64_STD
                    .decode(base64)
                    .map_err(failed("invalid PEM base64", TlsError::Certificate)),
            );
            rest = &body[length + END.len()..];
        } else {
            // As a regular expression goes on: from the character after this BEGIN line's
            // first, where another may start.
            rest = &rest[at + 1..];
        }
    }
    blocks
}

/// `count` and the word for it, as HostCertificate.js says a number: "1 day", "0 days".
fn plural(count: u64, one: &str, several: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { several })
}

/// The names a certificate covers, or "no name", as HostCertificate.js lists them.
fn names_or_none(info: &ParsedX509Info) -> String {
    let names = info.covered_names();
    if names.is_empty() {
        "no name".to_string()
    } else {
        names.join(", ")
    }
}

/// Validates a PEM certificate chain and private key for `hostname` at timestamp `now`,
/// finding what `HostCertificate.js` finds, in its words.
pub fn validate_own_cert_pem(
    cert_pem: &str,
    key_pem: &str,
    hostname: &str,
    cert_label: &str,
    key_label: &str,
    now: DateTime<Utc>,
) -> OwnCertValidation {
    let mut findings = Vec::new();
    let normalized_host = normalize_hostname(hostname);

    let mut cert_ders: Vec<CertificateDer<'static>> = Vec::new();
    let mut parsed_certs: Vec<ParsedX509Info> = Vec::new();
    let mut unreadable = 0usize;

    for decoded in certificate_blocks(cert_pem) {
        match decoded.and_then(|der| {
            let info = parse_x509_der(&der)?;
            Ok((CertificateDer::from(der), info))
        }) {
            Ok((der, info)) => {
                cert_ders.push(der);
                parsed_certs.push(info);
            }
            Err(_) => {
                unreadable += 1;
            }
        }
    }

    if cert_ders.is_empty() && unreadable == 0 {
        findings.push(CertFinding {
            id: "own-certificate-no-certificate".to_string(),
            level: CertFindingLevel::Stop,
            message: format!(
                "{cert_label} (SSL_CERTIFICATE_FILE) holds no certificate in PEM form (-----BEGIN CERTIFICATE-----)."
            ),
        });
    } else if unreadable > 0 {
        findings.push(CertFinding {
            id: "own-certificate-unreadable".to_string(),
            level: CertFindingLevel::Stop,
            message: format!(
                "{cert_label} (SSL_CERTIFICATE_FILE) holds {} marked as a certificate that cannot be read as one.",
                plural(unreadable as u64, "block", "blocks")
            ),
        });
    }

    let leaf = if unreadable == 0 {
        parsed_certs.first()
    } else {
        None
    };

    if let Some(info) = leaf {
        if info.not_after <= now {
            findings.push(CertFinding {
                id: "own-certificate-expired".to_string(),
                level: CertFindingLevel::Stop,
                message: format!(
                    "The certificate in {cert_label} expired on {}, so browsers refuse it.",
                    info.not_after.format("%Y-%m-%d")
                ),
            });
        } else if info.not_before > now {
            findings.push(CertFinding {
                id: "own-certificate-not-yet-valid".to_string(),
                level: CertFindingLevel::Stop,
                message: format!(
                    "The certificate in {cert_label} is valid only from {}, so browsers refuse it until then.",
                    info.not_before.format("%Y-%m-%d")
                ),
            });
        }

        if !normalized_host.is_empty() && !certificate_covers_host(info, &normalized_host) {
            let listed = names_or_none(info);
            findings.push(CertFinding {
                id: "own-certificate-wrong-name".to_string(),
                level: CertFindingLevel::Stop,
                message: format!(
                    "The certificate in {cert_label} is for {listed}, which does not cover {normalized_host}, HOST's name, so browsers refuse it."
                ),
            });
        }
    }

    let signing_key = match parse_private_key_pem(key_pem) {
        Ok(key_der) => match rustls_aws_lc::sign::any_supported_type(&key_der) {
            Ok(sk) => Some(sk),
            Err(_) => {
                findings.push(CertFinding {
                    id: "own-certificate-key-unreadable".to_string(),
                    level: CertFindingLevel::Stop,
                    message: format!(
                        "{key_label} (SSL_CERTIFICATE_KEY_FILE) cannot be read as a private key."
                    ),
                });
                None
            }
        },
        Err(code) => {
            let message = match code {
                "own-certificate-key-passphrase" => format!(
                    "The private key in {key_label} (SSL_CERTIFICATE_KEY_FILE) needs a passphrase, which nginx cannot type."
                ),
                "own-certificate-no-key" => format!(
                    "{key_label} (SSL_CERTIFICATE_KEY_FILE) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----)."
                ),
                _ => format!(
                    "{key_label} (SSL_CERTIFICATE_KEY_FILE) cannot be read as a private key."
                ),
            };
            findings.push(CertFinding {
                id: code.to_string(),
                level: CertFindingLevel::Stop,
                message,
            });
            None
        }
    };

    let mut compiled: Option<Arc<CertifiedKey>> = None;
    if let (Some(_info), Some(sk)) = (leaf, signing_key) {
        let candidate = CertifiedKey::new(cert_ders.clone(), Arc::clone(&sk));
        if candidate.keys_match().is_ok() {
            compiled = Some(Arc::new(candidate));
        } else {
            let matches_later = cert_ders.iter().skip(1).any(|c| {
                CertifiedKey::new(vec![c.clone()], Arc::clone(&sk))
                    .keys_match()
                    .is_ok()
            });
            if matches_later {
                findings.push(CertFinding {
                    id: "own-certificate-not-first".to_string(),
                    level: CertFindingLevel::Stop,
                    message: format!(
                        "The private key in {key_label} belongs to a certificate after the first one in {cert_label}, and nginx serves the first: HOST's certificate has to come first, then its chain."
                    ),
                });
            } else {
                findings.push(CertFinding {
                    id: "own-certificate-key-mismatch".to_string(),
                    level: CertFindingLevel::Stop,
                    message: format!(
                        "The private key in {key_label} is not the key of the certificate in {cert_label}, so nginx cannot serve them."
                    ),
                });
            }
        }
    }

    let has_stop = findings.iter().any(|f| f.level == CertFindingLevel::Stop);
    let expires_at = leaf.map(|i| i.not_after);
    if let Some(info) = leaf {
        if !has_stop {
            let days = (info.not_after - now).num_days();
            if days <= EXPIRY_WARN_DAYS {
                findings.push(CertFinding {
                    id: "own-certificate-expiring".to_string(),
                    level: CertFindingLevel::Warn,
                    message: format!(
                        "The certificate in {cert_label} expires on {}, in {}.",
                        info.not_after.format("%Y-%m-%d"),
                        plural(days.max(0) as u64, "day", "days")
                    ),
                });
            }
            findings.push(CertFinding {
                id: "own-certificate-valid".to_string(),
                level: CertFindingLevel::Ok,
                message: format!(
                    "HOST ({normalized_host}) is served with the certificate in {cert_label}, issued by {} for {}; it expires on {}.",
                    info.issuer_display(),
                    names_or_none(info),
                    info.not_after.format("%Y-%m-%d")
                ),
            });
        }
    }

    OwnCertValidation {
        findings,
        certified_key: if has_stop { None } else { compiled },
        expires_at,
    }
}

/// Reads a file `setting` names, as `HostCertificate.js` does, or the finding that says why
/// it cannot be: what the OS says of an error, where `HostCertificate.js` gives its code
/// (EACCES), as Rust's `std::io::Error` has the words and not the code.
fn read_bounded_pem_file(path: &Path, setting: &str) -> Result<String, CertFinding> {
    let meta = fs::metadata(path).map_err(|err| {
        // HostCertificate.js: ENOENT, or ENOTDIR for a path through a file, names nothing.
        let (id, which) = if matches!(
            err.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ) {
            ("own-certificate-file-missing", "does not exist".to_string())
        } else {
            (
                "own-certificate-file-unreadable",
                format!("cannot be read ({err})"),
            )
        };
        CertFinding {
            id: id.to_string(),
            level: CertFindingLevel::Stop,
            message: format!("{setting} names {}, which {which}.", path.display()),
        }
    })?;
    if !meta.is_file() {
        return Err(CertFinding {
            id: "own-certificate-not-a-file".to_string(),
            level: CertFindingLevel::Stop,
            message: format!("{setting} names {}, which is not a file.", path.display()),
        });
    }
    if meta.len() > MAXIMUM_CERT_FILE_BYTES {
        return Err(CertFinding {
            id: "own-certificate-file-too-large".to_string(),
            level: CertFindingLevel::Stop,
            message: format!(
                "{setting} names {}, which is larger than 1 MB: no certificate or key is.",
                path.display()
            ),
        });
    }
    // As UTF-8 that takes any byte, as HostCertificate.js reads it: OpenSSL reads the PEM
    // blocks of a file whatever text is around them, in whatever encoding.
    let bytes = fs::read(path).map_err(|err| CertFinding {
        id: "own-certificate-file-unreadable".to_string(),
        level: CertFindingLevel::Stop,
        message: format!(
            "{setting} names {}, which cannot be read ({err}).",
            path.display()
        ),
    })?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads and validates primary-host certificate and key files on disk (`<= 1 MiB` each).
pub fn validate_own_cert_files(
    cert_path: &Path,
    key_path: &Path,
    hostname: &str,
    now: DateTime<Utc>,
) -> OwnCertValidation {
    let mut findings = Vec::new();
    let cert_text = match read_bounded_pem_file(cert_path, "SSL_CERTIFICATE_FILE") {
        Ok(t) => Some(t),
        Err(f) => {
            findings.push(f);
            None
        }
    };
    let key_text = match read_bounded_pem_file(key_path, "SSL_CERTIFICATE_KEY_FILE") {
        Ok(t) => Some(t),
        Err(f) => {
            findings.push(f);
            None
        }
    };
    match (cert_text, key_text) {
        (Some(c), Some(k)) => validate_own_cert_pem(
            &c,
            &k,
            hostname,
            &cert_path.display().to_string(),
            &key_path.display().to_string(),
            now,
        ),
        _ => OwnCertValidation {
            findings,
            certified_key: None,
            expires_at: None,
        },
    }
}

// ============================================================================
// Dynamic SNI Certificate Resolver, Precedence, NDJSON Sync & Readiness
// ============================================================================

/// Certificate source with strict override precedence:
/// `AcmeCertificate` < `StatusPageDomain` < `DashboardDomain` < `FormDomain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CertificateSource {
    /// Automated ACME certificate (`AcmeCertificate` table).
    AcmeCertificate = 0,
    /// Customer-uploaded certificate on `StatusPageDomain`.
    StatusPageDomain = 1,
    /// Customer-uploaded certificate on `DashboardDomain`.
    DashboardDomain = 2,
    /// Customer-uploaded certificate on `FormDomain`.
    FormDomain = 3,
}

/// Validates a certificate domain name (`^[a-z0-9_-]+(?:\.[a-z0-9_-]+)*$`, `<= 253` chars).
pub fn is_valid_cert_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    })
}

/// A single NDJSON record streamed by `/api/ingress/certificates`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NdjsonCertRecord {
    /// Domain name covered by this certificate.
    pub domain: String,
    /// PEM certificate chain.
    pub certificate: String,
    /// PEM private key.
    pub private_key: String,
    /// Source table / precedence tier.
    #[serde(default = "default_cert_source")]
    pub source: CertificateSource,
    /// Internal ACME account key marker — MUST NEVER be served over TLS.
    #[serde(default)]
    pub is_account_key: bool,
}

impl std::fmt::Debug for NdjsonCertRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NdjsonCertRecord")
            .field("domain", &self.domain)
            .field("certificate", &self.certificate)
            .field("private_key", &"[REDACTED]")
            .field("source", &self.source)
            .field("is_account_key", &self.is_account_key)
            .finish()
    }
}

fn default_cert_source() -> CertificateSource {
    CertificateSource::AcmeCertificate
}

/// Parses an NDJSON certificate stream, filtering out internal ACME account key records
/// and invalid domain names.
pub fn parse_certificate_ndjson(body: &str) -> Vec<NdjsonCertRecord> {
    let mut records = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(mut rec) = serde_json::from_str::<NdjsonCertRecord>(trimmed) else {
            continue;
        };
        rec.domain = rec.domain.trim().to_ascii_lowercase();
        if rec.is_account_key
            || ou_admin::certificates::is_internal_record_domain(&rec.domain)
            || rec.domain == "acme-account"
            || rec.domain == "__acme_account__"
            || !is_valid_cert_domain(&rec.domain)
        {
            continue;
        }
        records.push(rec);
    }
    records
}

/// Result of fetching `/api/ingress/certificates` with SHA-256 ETag support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateSyncResult {
    /// Upstream answered `304 Not Modified`.
    NotModified,
    /// Fresh NDJSON stream decoded with updated ETag.
    Updated {
        /// Response `ETag` (or computed SHA-256 hex if absent).
        etag: String,
        /// Filtered certificate records.
        records: Vec<NdjsonCertRecord>,
    },
}

/// Fetches the NDJSON certificate feed from the internal app server using `CLUSTER_KEY_HEADER`
/// with redirects disabled (`reqwest::redirect::Policy::none()`).
pub async fn fetch_certificates_ndjson(
    endpoint_url: &str,
    cluster_secret: &str,
    if_none_match: Option<&str>,
    timeout: Duration,
) -> Result<CertificateSyncResult, TlsError> {
    let encoded_secret = encode_cluster_key_header_value(cluster_secret)
        .map_err(|e| TlsError::Sync(e.to_string()))?;
    let client = trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(failed("HTTP client setup failed", TlsError::Sync))?;

    let mut req = client
        .get(endpoint_url)
        .header(CLUSTER_KEY_HEADER, encoded_secret);
    if let Some(etag) = if_none_match.filter(|s| !s.is_empty()) {
        req = req.header(http::header::IF_NONE_MATCH, etag);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| TlsError::Sync(e.to_string()))?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(CertificateSyncResult::NotModified);
    }
    if !resp.status().is_success() {
        return Err(TlsError::Sync(format!(
            "certificate feed returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    let header_etag = resp
        .headers()
        .get(http::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let body = resp
        .text()
        .await
        .map_err(|e| TlsError::Sync(e.to_string()))?;
    let etag = header_etag.unwrap_or_else(|| {
        let mut hasher = Sha256::new();
        hasher.update(body.as_bytes());
        format!("\"{}\"", hex::encode(hasher.finalize()))
    });
    let records = parse_certificate_ndjson(&body);
    Ok(CertificateSyncResult::Updated { etag, records })
}

/// Startup certificate-sync readiness & independent liveness state.
#[derive(Debug)]
pub struct IngressReadiness {
    started_at: Instant,
    first_sync_completed: AtomicBool,
    grace: Duration,
}

impl IngressReadiness {
    /// Creates a new readiness tracker with the default `FIRST_COPY_GRACE` (`5m`).
    pub fn new() -> Self {
        Self::with_grace(FIRST_COPY_GRACE)
    }

    /// Creates a readiness tracker with a custom startup grace window.
    pub fn with_grace(grace: Duration) -> Self {
        Self {
            started_at: Instant::now(),
            first_sync_completed: AtomicBool::new(false),
            grace,
        }
    }

    /// Marks the initial certificate sync complete.
    pub fn mark_synced(&self) {
        self.first_sync_completed.store(true, Ordering::Release);
    }

    /// Liveness is ALWAYS `true` and never depends on Postgres or external certificate sync.
    pub fn is_live(&self) -> bool {
        true
    }

    /// Readiness is `true` once the first sync succeeds or the startup grace window has elapsed.
    pub fn is_ready(&self) -> bool {
        self.first_sync_completed.load(Ordering::Acquire) || self.started_at.elapsed() >= self.grace
    }

    /// Returns whether the first certificate sync has completed.
    pub fn has_completed_first_sync(&self) -> bool {
        self.first_sync_completed.load(Ordering::Acquire)
    }
}

impl Default for IngressReadiness {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
struct StoredCertEntry {
    source: CertificateSource,
    key: Arc<CertifiedKey>,
}

/// Dynamic `rustls::server::ResolvesServerCert` supporting:
/// - primary-host own-cert (with 60s hot-reload that never overwrites a valid cert with an invalid one),
/// - ACME / NDJSON certificate store,
/// - 3-day self-signed placeholder fallback,
/// - custom-domain precedence (`StatusPageDomain` -> `DashboardDomain` -> `FormDomain` overriding `AcmeCertificate`),
/// - `moka` cache (`max = 2000`, `ttl = 5m`, `tti = 60s`).
pub struct SniCertResolver {
    primary_host: String,
    own_cert: RwLock<Option<Arc<CertifiedKey>>>,
    placeholder: Arc<CertifiedKey>,
    domain_entries: RwLock<HashMap<String, StoredCertEntry>>,
    cache: SyncCache<String, Arc<CertifiedKey>>,
    readiness: Arc<IngressReadiness>,
}

impl fmt::Debug for SniCertResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SniCertResolver")
            .field("primary_host", &self.primary_host)
            .field("has_own_cert", &self.own_cert.read().is_some())
            .field("domain_count", &self.domain_entries.read().len())
            .field("cache_entries", &self.cache.entry_count())
            .finish()
    }
}

impl SniCertResolver {
    /// Creates a new `SniCertResolver` for `primary_host` with an automatic 3-day placeholder fallback.
    pub fn new(primary_host: &str) -> Result<Self, TlsError> {
        let normalized = normalize_hostname(primary_host);
        let placeholder_host = if normalized.is_empty() {
            "localhost".to_string()
        } else {
            normalized.clone()
        };
        let placeholder_pem = generate_self_signed_placeholder(&placeholder_host)?;
        let placeholder = compile_certified_key(
            &placeholder_pem.certificate_pem,
            &placeholder_pem.private_key_pem,
        )?;
        let cache = SyncCache::builder()
            .max_capacity(SNI_CERT_CACHE_MAX_ENTRIES)
            .time_to_live(SNI_CERT_CACHE_TTL)
            .time_to_idle(SNI_CERT_CACHE_TTI)
            .build();
        Ok(Self {
            primary_host: placeholder_host,
            own_cert: RwLock::new(None),
            placeholder,
            domain_entries: RwLock::new(HashMap::new()),
            cache,
            readiness: Arc::new(IngressReadiness::new()),
        })
    }

    /// Returns the shared readiness/liveness handle.
    pub fn readiness(&self) -> Arc<IngressReadiness> {
        Arc::clone(&self.readiness)
    }

    /// Returns the normalized primary host name.
    pub fn primary_host(&self) -> &str {
        &self.primary_host
    }

    /// Returns `true` when an own certificate is active for the primary host (ACME should skip `HOST`).
    pub fn has_own_cert(&self) -> bool {
        self.own_cert.read().is_some()
    }

    /// Validates and hot-reloads the primary-host own certificate from disk.
    /// If validation reports any `Stop` finding, any previously installed valid certificate
    /// is preserved untouched.
    pub fn reload_own_cert_from_files(
        &self,
        cert_path: &Path,
        key_path: &Path,
        now: DateTime<Utc>,
    ) -> OwnCertValidation {
        let validation = validate_own_cert_files(cert_path, key_path, &self.primary_host, now);
        if let Some(ref valid_key) = validation.certified_key {
            self.serve_own_cert(valid_key);
        }
        validation
    }

    /// Validates and installs an in-memory own certificate for the primary host.
    /// Never overwrites an existing good certificate if validation fails.
    pub fn install_own_cert_pem(
        &self,
        cert_pem: &str,
        key_pem: &str,
        now: DateTime<Utc>,
    ) -> OwnCertValidation {
        let validation = validate_own_cert_pem(
            cert_pem,
            key_pem,
            &self.primary_host,
            "inline-cert",
            "inline-key",
            now,
        );
        if let Some(ref valid_key) = validation.certified_key {
            self.serve_own_cert(valid_key);
        }
        validation
    }

    /// Serves `key` as HOST's own certificate from now on, as nginx's reload does: to HOST,
    /// localhost and ingress, and to every name without a certificate of its own, so none
    /// of them keeps what the cache held.
    fn serve_own_cert(&self, key: &Arc<CertifiedKey>) {
        *self.own_cert.write() = Some(Arc::clone(key));
        self.cache.invalidate_all();
    }

    /// Inserts or updates a domain certificate while respecting source precedence:
    /// `FormDomain >= DashboardDomain >= StatusPageDomain > AcmeCertificate`.
    /// Rejects invalid domains and internal ACME account keys.
    pub fn upsert_domain_cert(
        &self,
        domain: &str,
        source: CertificateSource,
        cert_pem: &str,
        key_pem: &str,
    ) -> Result<bool, TlsError> {
        let normalized = domain.trim().to_ascii_lowercase();
        if ou_admin::certificates::is_internal_record_domain(&normalized)
            || normalized == "acme-account"
            || normalized == "__acme_account__"
            || !is_valid_cert_domain(&normalized)
        {
            return Err(TlsError::Certificate(format!(
                "invalid certificate domain '{domain}'"
            )));
        }
        let compiled = compile_certified_key(cert_pem, key_pem)?;
        let mut guard = self.domain_entries.write();
        if let Some(existing) = guard.get(&normalized) {
            if source < existing.source {
                return Ok(false);
            }
        }
        guard.insert(
            normalized.clone(),
            StoredCertEntry {
                source,
                key: compiled,
            },
        );
        // localhost and ingress are served what HOST is.
        if normalized == self.primary_host {
            self.cache.invalidate("localhost");
            self.cache.invalidate("ingress");
        }
        self.cache.invalidate(&normalized);
        Ok(true)
    }

    /// Applies a full batch of NDJSON certificate records atomically with exact precedence
    /// (`StatusPageDomain` -> `DashboardDomain` -> `FormDomain` overriding `AcmeCertificate`),
    /// then marks startup readiness synced.
    pub fn apply_ndjson_records(&self, records: &[NdjsonCertRecord]) -> usize {
        let mut next_map: HashMap<String, StoredCertEntry> = HashMap::new();
        for rec in records {
            if rec.is_account_key || !is_valid_cert_domain(&rec.domain) {
                continue;
            }
            let Ok(compiled) = compile_certified_key(&rec.certificate, &rec.private_key) else {
                continue;
            };
            let should_replace = next_map
                .get(&rec.domain)
                .is_none_or(|existing| rec.source >= existing.source);
            if should_replace {
                next_map.insert(
                    rec.domain.clone(),
                    StoredCertEntry {
                        source: rec.source,
                        key: compiled,
                    },
                );
            }
        }
        let count = next_map.len();
        *self.domain_entries.write() = next_map;
        self.cache.invalidate_all();
        self.readiness.mark_synced();
        count
    }

    /// Resolves the certificate for a given SNI hostname (or primary host fallback).
    pub fn resolve_for_host(&self, sni: Option<&str>) -> Arc<CertifiedKey> {
        let lookup = sni
            .map(normalize_hostname)
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| self.primary_host.clone());

        if let Some(cached) = self.cache.get(&lookup) {
            return cached;
        }

        let resolved =
            if lookup == self.primary_host || lookup == "localhost" || lookup == "ingress" {
                if let Some(own) = self.own_cert.read().as_ref() {
                    Arc::clone(own)
                } else if let Some(entry) = self.domain_entries.read().get(&self.primary_host) {
                    Arc::clone(&entry.key)
                } else {
                    Arc::clone(&self.placeholder)
                }
            } else if let Some(entry) = self.domain_entries.read().get(&lookup) {
                Arc::clone(&entry.key)
            } else if let Some(own) = self.own_cert.read().as_ref() {
                Arc::clone(own)
            } else {
                Arc::clone(&self.placeholder)
            };

        self.cache.insert(lookup, Arc::clone(&resolved));
        resolved
    }
}

impl ResolvesServerCert for SniCertResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.resolve_for_host(client_hello.server_name()))
    }
}

// ============================================================================
// Built-in ACME v2 (RFC 8555) Client, HTTP-01 Store & DNS-01 Providers
// ============================================================================

/// ACME v2 client configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct AcmeConfig {
    /// HTTPS-only ACME directory URL.
    pub directory_url: String,
    /// Optional contact email (`mailto:...`).
    pub contact_email: Option<String>,
    /// Optional External Account Binding Key ID (`ACME_EAB_KID`).
    pub eab_kid: Option<String>,
    /// Optional External Account Binding base64url HMAC key (`ACME_EAB_HMAC_KEY`).
    pub eab_hmac_key: Option<String>,
}

/// The binding's HMAC key is a secret: it is said to be set, never printed.
impl fmt::Debug for AcmeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeConfig")
            .field("directory_url", &self.directory_url)
            .field("contact_email", &self.contact_email)
            .field("eab_kid", &self.eab_kid)
            .field("has_eab_hmac_key", &self.eab_hmac_key.is_some())
            .finish()
    }
}

impl Default for AcmeConfig {
    fn default() -> Self {
        Self {
            directory_url: DEFAULT_ACME_DIRECTORY_URL.to_string(),
            contact_email: None,
            eab_kid: None,
            eab_hmac_key: None,
        }
    }
}

impl AcmeConfig {
    /// The directory's URL, or what to change (Node's `AcmeServer.read`): one that is no URL or
    /// not https://, or only one half of the external account binding set. An order would only
    /// fail, later and in other words.
    pub fn validate(&self) -> Result<Url, TlsError> {
        let configured = self.directory_url.trim();
        let parsed = Url::parse(configured)
            .ok()
            .filter(|url| url.host_str().is_some())
            .ok_or_else(|| {
                TlsError::Acme(format!(
                    "ACME_DIRECTORY_URL is \"{configured}\", which is not a URL. Set it to the directory URL of your ACME server, such as https://ca.example.internal/acme/acme/directory, or leave it empty to order from Let's Encrypt."
                ))
            })?;
        if parsed.scheme() != "https" {
            return Err(TlsError::Acme(format!(
                "ACME_DIRECTORY_URL is \"{configured}\": an ACME server is asked over HTTPS alone. Set it to its https:// directory URL."
            )));
        }
        let is_set = |value: &Option<String>| {
            value
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
        };
        match (is_set(&self.eab_kid), is_set(&self.eab_hmac_key)) {
            (true, false) => Err(TlsError::Acme(
                "ACME_EAB_KID is set, and ACME_EAB_HMAC_KEY is empty: set the external account binding's HMAC key too, as your ACME server gives it, or clear ACME_EAB_KID.".to_string(),
            )),
            (false, true) => Err(TlsError::Acme(
                "ACME_EAB_HMAC_KEY is set, and ACME_EAB_KID is empty: set the external account binding's key ID too, as your ACME server gives it, or clear ACME_EAB_HMAC_KEY.".to_string(),
            )),
            _ => Ok(parsed),
        }
    }

    /// Returns `true` iff the Let's Encrypt 300/3h order budget applies (`*.api.letsencrypt.org`).
    pub fn uses_lets_encrypt_budget(&self) -> bool {
        Url::parse(self.directory_url.trim())
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|h| h.ends_with(".api.letsencrypt.org"))
    }
}

/// Thread-safe store backing `GET /.well-known/acme-challenge/:token` on port 7849.
#[derive(Debug, Default, Clone)]
pub struct AcmeChallengeStore {
    tokens: Arc<RwLock<HashMap<String, String>>>,
}

impl AcmeChallengeStore {
    /// Creates an empty HTTP-01 challenge store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a challenge `token` -> `key_authorization` pair.
    pub fn set(&self, token: impl Into<String>, key_authorization: impl Into<String>) {
        self.tokens
            .write()
            .insert(token.into(), key_authorization.into());
    }

    /// Looks up the `key_authorization` for `token`.
    pub fn get(&self, token: &str) -> Option<String> {
        self.tokens.read().get(token).cloned()
    }

    /// Removes `token` after verification completes.
    pub fn remove(&self, token: &str) {
        self.tokens.write().remove(token);
    }
}

/// DNS-01 `_acme-challenge.<HOST>` TXT record lifecycle provider trait.
#[async_trait]
pub trait Dns01Provider: Send + Sync + fmt::Debug {
    /// Creates the `_acme-challenge.<domain>` TXT record with `txt_value` and returns a record ID.
    async fn create_txt_record(&self, domain: &str, txt_value: &str) -> Result<String, TlsError>;
    /// Verifies that the TXT record is visible.
    async fn verify_txt_record(&self, domain: &str, txt_value: &str) -> Result<bool, TlsError>;
    /// Deletes the TXT record created earlier.
    async fn delete_txt_record(&self, domain: &str, record_id: &str) -> Result<(), TlsError>;
}

/// Builds the RFC 8555 DNS-01 TXT record name (`_acme-challenge.<host>`).
pub fn acme_dns01_record_name(domain: &str) -> String {
    let clean = normalize_hostname(domain)
        .trim_start_matches("*.")
        .trim_end_matches('.')
        .to_string();
    format!("_acme-challenge.{clean}")
}

/// Computes the base64url(SHA-256(key_authorization)) DNS-01 TXT record value.
pub fn acme_dns01_txt_value(key_authorization: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(key_authorization.as_bytes());
    BASE64_URL.encode(hasher.finalize())
}

/// Cloudflare DNS-01 TXT record provider (`ACME_DNS_PROVIDER=cloudflare`).
#[derive(Debug, Clone)]
pub struct CloudflareDns01Provider {
    api_base: String,
    zone_id: String,
    api_token: String,
    client: reqwest::Client,
}

impl CloudflareDns01Provider {
    /// Creates a Cloudflare DNS-01 provider targeting `zone_id` (defaults to `https://api.cloudflare.com/client/v4`).
    pub fn new(
        zone_id: impl Into<String>,
        api_token: impl Into<String>,
        api_base: Option<String>,
    ) -> Result<Self, TlsError> {
        let client = trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(failed("HTTP client setup failed", TlsError::Acme))?;
        Ok(Self {
            api_base: api_base
                .unwrap_or_else(|| "https://api.cloudflare.com/client/v4".to_string()),
            zone_id: zone_id.into(),
            api_token: api_token.into(),
            client,
        })
    }
}

#[async_trait]
impl Dns01Provider for CloudflareDns01Provider {
    async fn create_txt_record(&self, domain: &str, txt_value: &str) -> Result<String, TlsError> {
        let name = acme_dns01_record_name(domain);
        let url = format!("{}/zones/{}/dns_records", self.api_base, self.zone_id);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_token)
            .json(&serde_json::json!({
                "type": "TXT",
                "name": name,
                "content": txt_value,
                "ttl": 120
            }))
            .send()
            .await
            .map_err(failed("Cloudflare create TXT failed", TlsError::Acme))?;
        if !resp.status().is_success() {
            return Err(TlsError::Acme(format!(
                "Cloudflare create TXT HTTP {}",
                resp.status().as_u16()
            )));
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(failed("Cloudflare response JSON error", TlsError::Acme))?;
        let id = body["result"]["id"]
            .as_str()
            .ok_or_else(|| TlsError::Acme("Cloudflare response missing result.id".to_string()))?;
        Ok(id.to_string())
    }

    async fn verify_txt_record(&self, domain: &str, txt_value: &str) -> Result<bool, TlsError> {
        let name = acme_dns01_record_name(domain);
        let url = format!(
            "{}/zones/{}/dns_records?type=TXT&name={}",
            self.api_base, self.zone_id, name
        );
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.api_token)
            .send()
            .await
            .map_err(failed("Cloudflare verify TXT failed", TlsError::Acme))?;
        if !resp.status().is_success() {
            return Ok(false);
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(failed("Cloudflare verify JSON error", TlsError::Acme))?;
        let found = body["result"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|r| r["content"].as_str() == Some(txt_value)));
        Ok(found)
    }

    async fn delete_txt_record(&self, _domain: &str, record_id: &str) -> Result<(), TlsError> {
        let url = format!(
            "{}/zones/{}/dns_records/{}",
            self.api_base, self.zone_id, record_id
        );
        let resp = self
            .client
            .delete(&url)
            .bearer_auth(&self.api_token)
            .send()
            .await
            .map_err(failed("Cloudflare delete TXT failed", TlsError::Acme))?;
        if !resp.status().is_success() {
            return Err(TlsError::Acme(format!(
                "Cloudflare delete TXT HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }
}

/// AWS Route53 DNS-01 TXT record provider (`ACME_DNS_PROVIDER=route53`).
#[derive(Debug, Clone)]
pub struct Route53Dns01Provider {
    endpoint_base: String,
    hosted_zone_id: String,
    access_key_id: String,
    secret_access_key: String,
    client: reqwest::Client,
}

impl Route53Dns01Provider {
    /// Creates a Route53 DNS-01 provider for `hosted_zone_id`.
    pub fn new(
        hosted_zone_id: impl Into<String>,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        endpoint_base: Option<String>,
    ) -> Result<Self, TlsError> {
        let client = trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(failed("HTTP client setup failed", TlsError::Acme))?;
        Ok(Self {
            endpoint_base: endpoint_base
                .unwrap_or_else(|| "https://route53.amazonaws.com".to_string()),
            hosted_zone_id: hosted_zone_id.into(),
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            client,
        })
    }

    fn build_change_batch_xml(&self, action: &str, fqdn: &str, txt_value: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><ChangeResourceRecordSetsRequest xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><ChangeBatch><Changes><Change><Action>{action}</Action><ResourceRecordSet><Name>{fqdn}.</Name><Type>TXT</Type><TTL>60</TTL><ResourceRecords><ResourceRecord><Value>"{txt_value}"</Value></ResourceRecord></ResourceRecords></ResourceRecordSet></Change></Changes></ChangeBatch></ChangeResourceRecordSetsRequest>"#
        )
    }

    fn sign_sigv4(
        &self,
        method: &str,
        url_str: &str,
        payload: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, String), TlsError> {
        let parsed =
            Url::parse(url_str).map_err(failed("invalid Route53 request URL", TlsError::Acme))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| TlsError::Acme("Route53 URL missing host".to_string()))?;
        let host_header = match parsed.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };
        let canonical_uri = parsed.path();
        let mut query_pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        query_pairs.sort();
        let canonical_query = query_pairs
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    percent_encoding::utf8_percent_encode(k, percent_encoding::NON_ALPHANUMERIC),
                    percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC),
                )
            })
            .collect::<Vec<_>>()
            .join("&");

        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let payload_hash = hex::encode(Sha256::digest(payload.as_bytes()));
        let canonical_headers = format!("host:{host_header}\nx-amz-date:{amz_date}\n");
        let signed_headers = "host;x-amz-date";
        let canonical_request = format!(
            "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let credential_scope = format!("{date_stamp}/us-east-1/route53/aws4_request");
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
            hex::encode(Sha256::digest(canonical_request.as_bytes()))
        );

        let hmac_sha256 = |key: &[u8], data: &[u8]| -> Result<Vec<u8>, TlsError> {
            let mut mac = Hmac::<Sha256>::new_from_slice(key)
                .map_err(failed("Route53 SigV4 HMAC init failed", TlsError::Acme))?;
            mac.update(data);
            Ok(mac.finalize().into_bytes().to_vec())
        };
        let k_secret = format!("AWS4{}", self.secret_access_key);
        let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes())?;
        let k_region = hmac_sha256(&k_date, b"us-east-1")?;
        let k_service = hmac_sha256(&k_region, b"route53")?;
        let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

        let auth_header = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key_id
        );
        Ok((amz_date, auth_header))
    }
}

#[async_trait]
impl Dns01Provider for Route53Dns01Provider {
    async fn create_txt_record(&self, domain: &str, txt_value: &str) -> Result<String, TlsError> {
        let name = acme_dns01_record_name(domain);
        let xml = self.build_change_batch_xml("UPSERT", &name, txt_value);
        let url = format!(
            "{}/2013-04-01/hostedzone/{}/rrset/",
            self.endpoint_base, self.hosted_zone_id
        );
        let (amz_date, auth) = self.sign_sigv4("POST", &url, &xml, Utc::now())?;
        let resp = self
            .client
            .post(&url)
            .header(http::header::CONTENT_TYPE, "application/xml")
            .header("x-amz-date", amz_date)
            .header(http::header::AUTHORIZATION, auth)
            .body(xml)
            .send()
            .await
            .map_err(failed("Route53 UPSERT TXT failed", TlsError::Acme))?;
        if !resp.status().is_success() {
            return Err(TlsError::Acme(format!(
                "Route53 UPSERT TXT HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(txt_value.to_string())
    }

    async fn verify_txt_record(&self, domain: &str, txt_value: &str) -> Result<bool, TlsError> {
        let name = acme_dns01_record_name(domain);
        let url = format!(
            "{}/2013-04-01/hostedzone/{}/rrset?name={name}.&type=TXT",
            self.endpoint_base, self.hosted_zone_id
        );
        let (amz_date, auth) = self.sign_sigv4("GET", &url, "", Utc::now())?;
        let resp = self
            .client
            .get(&url)
            .header("x-amz-date", amz_date)
            .header(http::header::AUTHORIZATION, auth)
            .send()
            .await
            .map_err(failed("Route53 list TXT failed", TlsError::Acme))?;
        if !resp.status().is_success() {
            return Ok(false);
        }
        let body = resp
            .text()
            .await
            .map_err(failed("Route53 body read error", TlsError::Acme))?;
        Ok(body.contains(&format!("\"{txt_value}\"")))
    }

    async fn delete_txt_record(&self, domain: &str, record_id: &str) -> Result<(), TlsError> {
        let name = acme_dns01_record_name(domain);
        let xml = self.build_change_batch_xml("DELETE", &name, record_id);
        let url = format!(
            "{}/2013-04-01/hostedzone/{}/rrset/",
            self.endpoint_base, self.hosted_zone_id
        );
        let (amz_date, auth) = self.sign_sigv4("POST", &url, &xml, Utc::now())?;
        let resp = self
            .client
            .post(&url)
            .header(http::header::CONTENT_TYPE, "application/xml")
            .header("x-amz-date", amz_date)
            .header(http::header::AUTHORIZATION, auth)
            .body(xml)
            .send()
            .await
            .map_err(failed("Route53 DELETE TXT failed", TlsError::Acme))?;
        if !resp.status().is_success() {
            return Err(TlsError::Acme(format!(
                "Route53 DELETE TXT HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }
}

/// Outcome of requesting an on-demand ACME certificate order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcmeOrderDecision {
    /// Order permitted and acquired the non-blocking domain lock.
    Proceed,
    /// Another worker already holds the per-domain order lock.
    LockedByPeer,
    /// Domain was already ordered within the 15-minute on-demand cooldown window.
    InCooldownWindow,
    /// Let's Encrypt 300 orders / 3 hours budget exhausted.
    BudgetExhausted,
}

/// Built-in ACME v2 (RFC 8555) client with non-blocking per-domain locking,
/// 15-minute on-demand cooldown, optional EAB, HTTP-01 challenge store, DNS-01 provider,
/// and Let's Encrypt-only 300/3h sliding budget.
pub struct AcmeClient {
    config: AcmeConfig,
    challenges: AcmeChallengeStore,
    dns_provider: Option<Arc<dyn Dns01Provider>>,
    lock: Arc<dyn DistributedLock>,
    domain_attempts: RwLock<HashMap<String, Instant>>,
    le_order_timestamps: RwLock<VecDeque<Instant>>,
}

impl fmt::Debug for AcmeClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeClient")
            .field("directory_url", &self.config.directory_url)
            .field("uses_le_budget", &self.config.uses_lets_encrypt_budget())
            .field("has_dns_provider", &self.dns_provider.is_some())
            .finish()
    }
}

impl AcmeClient {
    /// Creates and validates a new `AcmeClient`.
    pub fn new(
        config: AcmeConfig,
        challenges: AcmeChallengeStore,
        lock: Arc<dyn DistributedLock>,
        dns_provider: Option<Arc<dyn Dns01Provider>>,
    ) -> Result<Self, TlsError> {
        config.validate()?;
        Ok(Self {
            config,
            challenges,
            dns_provider,
            lock,
            domain_attempts: RwLock::new(HashMap::new()),
            le_order_timestamps: RwLock::new(VecDeque::new()),
        })
    }

    /// Returns a reference to the validated ACME configuration.
    pub fn config(&self) -> &AcmeConfig {
        &self.config
    }

    /// Returns a reference to the HTTP-01 challenge store.
    pub fn challenges(&self) -> &AcmeChallengeStore {
        &self.challenges
    }

    /// Builds an RFC 8555 External Account Binding JWS payload if EAB is configured.
    pub fn build_eab_jws(
        &self,
        account_jwk_json: &str,
    ) -> Result<Option<serde_json::Value>, TlsError> {
        let (Some(kid), Some(hmac_b64)) = (
            self.config.eab_kid.as_deref(),
            self.config.eab_hmac_key.as_deref(),
        ) else {
            return Ok(None);
        };
        let key_bytes = BASE64_URL.decode(hmac_b64.as_bytes()).map_err(failed(
            "invalid ACME_EAB_HMAC_KEY base64url",
            TlsError::Acme,
        ))?;
        let protected = serde_json::json!({
            "alg": "HS256",
            "kid": kid,
            "url": format!("{}/new-account", self.config.directory_url.trim_end_matches('/'))
        });
        let protected_b64 = BASE64_URL.encode(protected.to_string());
        let payload_b64 = BASE64_URL.encode(account_jwk_json.as_bytes());
        let signing_input = format!("{protected_b64}.{payload_b64}");
        let mut mac = Hmac::<Sha256>::new_from_slice(&key_bytes)
            .map_err(failed("EAB HMAC error", TlsError::Acme))?;
        mac.update(signing_input.as_bytes());
        let signature_b64 = BASE64_URL.encode(mac.finalize().into_bytes());
        Ok(Some(serde_json::json!({
            "protected": protected_b64,
            "payload": payload_b64,
            "signature": signature_b64
        })))
    }

    /// Checks on-demand cooldown, Let's Encrypt 300/3h budget (ONLY for `*.api.letsencrypt.org`),
    /// and attempts a non-blocking per-domain lock.
    pub async fn try_begin_order(
        &self,
        domain: &str,
        now: Instant,
    ) -> Result<(AcmeOrderDecision, Option<ou_cache::LockLease>), TlsError> {
        let normalized = normalize_hostname(domain);
        if !is_valid_cert_domain(&normalized) {
            return Err(TlsError::Acme(format!("invalid ACME domain '{domain}'")));
        }

        // Check 15-minute per-domain on-demand window
        {
            let attempts = self.domain_attempts.read();
            if let Some(&last) = attempts.get(&normalized) {
                if now.saturating_duration_since(last) < ACME_ON_DEMAND_WINDOW {
                    return Ok((AcmeOrderDecision::InCooldownWindow, None));
                }
            }
        }

        // Check Let's Encrypt 300/3h sliding budget ONLY when targeting *.api.letsencrypt.org
        if self.config.uses_lets_encrypt_budget() {
            let mut ts = self.le_order_timestamps.write();
            while let Some(&front) = ts.front() {
                if now.saturating_duration_since(front) >= LETS_ENCRYPT_ORDER_WINDOW {
                    ts.pop_front();
                } else {
                    break;
                }
            }
            if ts.len() >= LETS_ENCRYPT_ORDER_BUDGET {
                return Ok((AcmeOrderDecision::BudgetExhausted, None));
            }
        }

        // Acquire non-blocking per-domain lock
        let lock_key = format!("acme:order:{normalized}");
        let lease = self
            .lock
            .acquire(&lock_key, Duration::from_secs(120))
            .await
            .map_err(failed("ACME lock error", TlsError::Acme))?;
        let Some(lease) = lease else {
            return Ok((AcmeOrderDecision::LockedByPeer, None));
        };

        self.domain_attempts.write().insert(normalized, now);
        if self.config.uses_lets_encrypt_budget() {
            self.le_order_timestamps.write().push_back(now);
        }
        Ok((AcmeOrderDecision::Proceed, Some(lease)))
    }

    /// Runs the DNS-01 TXT lifecycle (`create` -> `verify` -> `delete`) via the configured provider.
    pub async fn run_dns01_lifecycle(
        &self,
        domain: &str,
        key_authorization: &str,
    ) -> Result<bool, TlsError> {
        let provider = self
            .dns_provider
            .as_ref()
            .ok_or_else(|| TlsError::Acme("no ACME DNS-01 provider configured".to_string()))?;
        let txt_val = acme_dns01_txt_value(key_authorization);
        let record_id = provider.create_txt_record(domain, &txt_val).await?;
        let verified = provider.verify_txt_record(domain, &txt_val).await;
        let cleanup = provider.delete_txt_record(domain, &record_id).await;
        let is_ok = verified?;
        cleanup?;
        Ok(is_ok)
    }

    /// Creates a real RFC 8555 [`crate::acme::AcmeOrderExecutor`] sharing this client's validated
    /// configuration, HTTP-01 challenge store, and optional DNS-01 provider.
    pub fn order_executor(&self) -> Result<crate::acme::AcmeOrderExecutor, TlsError> {
        crate::acme::AcmeOrderExecutor::new(
            self.config.clone(),
            self.challenges.clone(),
            self.dns_provider.clone(),
        )
    }

    /// Acquires the per-domain lock, checks cooldown & Let's Encrypt budget, and executes a real
    /// RFC 8555 certificate order or renewal via [`crate::acme::AcmeOrderExecutor`].
    #[allow(clippy::too_many_arguments)]
    pub async fn order_or_renew_certificate(
        &self,
        domain: &str,
        storage: &dyn crate::acme::AcmeStorage,
        renewal_lead: ChronoDuration,
        force_reissue: bool,
        now_utc: DateTime<Utc>,
        now_instant: Instant,
        options: &crate::acme::AcmeOrderOptions,
    ) -> Result<Option<crate::acme::EnsureCertificateOutcome>, crate::acme::AcmeOrderError> {
        let norm = normalize_hostname(domain);
        if let Some(existing) = storage.get_certificate(&norm).await? {
            if !force_reissue
                && !crate::acme::certificate_needs_renewal(
                    Some(existing.issued_at),
                    existing.expires_at,
                    renewal_lead,
                    now_utc,
                )
            {
                return Ok(Some(crate::acme::EnsureCertificateOutcome::StillValid(
                    existing,
                )));
            }
        }
        let (decision, lease) = self.try_begin_order(&norm, now_instant).await?;
        if decision != AcmeOrderDecision::Proceed {
            return Ok(None);
        }
        let executor = self.order_executor()?;
        let outcome = executor
            .ensure_certificate_for_domain(
                &norm,
                storage,
                renewal_lead,
                force_reissue,
                now_utc,
                options,
            )
            .await;
        if let Some(ref l) = lease {
            let _ = self.lock.release(l).await;
        }
        outcome.map(Some)
    }
}

// ============================================================================
// PROXY Protocol v1/v2 Parser, CIDR Allowlist & Listener Topology
// ============================================================================

/// PROXY protocol header version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyProtocolVersion {
    /// Text-based PROXY protocol v1.
    V1,
    /// Binary PROXY protocol v2.
    V2,
}

/// Decoded PROXY protocol header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyProtocolHeader {
    /// Protocol version (`V1` or `V2`).
    pub version: ProxyProtocolVersion,
    /// Proxied client socket address: `None` for v1 `UNKNOWN`, and for a v2 header that is
    /// not PROXY over TCP on IPv4 or IPv6, where the connection keeps its own address.
    pub client_addr: Option<SocketAddr>,
    /// Proxied destination socket address, `None` when `client_addr` is.
    pub server_addr: Option<SocketAddr>,
    /// Exact number of header bytes consumed from the input buffer.
    pub consumed_bytes: usize,
}

const PROXY_V2_SIGNATURE: &[u8; 12] = b"\r\n\r\n\x00\r\nQUIT\n";

/// Parses a PROXY protocol v1 or v2 header from the beginning of `buf`.
pub fn parse_proxy_protocol(buf: &[u8]) -> Result<ProxyProtocolHeader, TlsError> {
    if buf.starts_with(PROXY_V2_SIGNATURE) {
        return parse_proxy_v2(buf);
    }
    if buf.starts_with(b"PROXY ") {
        return parse_proxy_v1(buf);
    }
    Err(TlsError::ProxyProtocol(
        "connection does not start with PROXY protocol v1 or v2 header".to_string(),
    ))
}

fn parse_proxy_v1(buf: &[u8]) -> Result<ProxyProtocolHeader, TlsError> {
    let max_scan = buf.len().min(107);
    let crlf_pos = buf[..max_scan]
        .windows(2)
        .position(|w| w == b"\r\n")
        .ok_or_else(|| TlsError::ProxyProtocol("PROXY v1 header missing CRLF".to_string()))?;
    let line = std::str::from_utf8(&buf[..crlf_pos])
        .map_err(|_| TlsError::ProxyProtocol("PROXY v1 header is not valid UTF-8".to_string()))?;
    // The fields after "PROXY", which parse_proxy_protocol has seen the line start with.
    let mut fields = line.split(' ').skip(1);
    let protocol = fields.next().unwrap_or_default();
    if protocol == "UNKNOWN" {
        return Ok(ProxyProtocolHeader {
            version: ProxyProtocolVersion::V1,
            client_addr: None,
            server_addr: None,
            consumed_bytes: crlf_pos + 2,
        });
    }
    let addresses: Vec<&str> = fields.collect();
    let [source, destination, source_port, destination_port] = addresses[..] else {
        return Err(TlsError::ProxyProtocol(
            "PROXY v1 TCP line must have 6 fields".to_string(),
        ));
    };
    let src_port: u16 = source_port
        .parse()
        .map_err(|_| TlsError::ProxyProtocol("invalid PROXY v1 source port".to_string()))?;
    let dst_port: u16 = destination_port
        .parse()
        .map_err(|_| TlsError::ProxyProtocol("invalid PROXY v1 destination port".to_string()))?;
    let (src_ip, dst_ip) = match protocol {
        "TCP4" => {
            let s: Ipv4Addr = source
                .parse()
                .map_err(|_| TlsError::ProxyProtocol("invalid PROXY v1 IPv4 src".to_string()))?;
            let d: Ipv4Addr = destination
                .parse()
                .map_err(|_| TlsError::ProxyProtocol("invalid PROXY v1 IPv4 dst".to_string()))?;
            (IpAddr::V4(s), IpAddr::V4(d))
        }
        "TCP6" => {
            let s: Ipv6Addr = source
                .parse()
                .map_err(|_| TlsError::ProxyProtocol("invalid PROXY v1 IPv6 src".to_string()))?;
            let d: Ipv6Addr = destination
                .parse()
                .map_err(|_| TlsError::ProxyProtocol("invalid PROXY v1 IPv6 dst".to_string()))?;
            (IpAddr::V6(s), IpAddr::V6(d))
        }
        other => {
            return Err(TlsError::ProxyProtocol(format!(
                "unsupported PROXY v1 transport '{other}'"
            )));
        }
    };
    Ok(ProxyProtocolHeader {
        version: ProxyProtocolVersion::V1,
        client_addr: Some(SocketAddr::new(src_ip, src_port)),
        server_addr: Some(SocketAddr::new(dst_ip, dst_port)),
        consumed_bytes: crlf_pos + 2,
    })
}

fn parse_proxy_v2(buf: &[u8]) -> Result<ProxyProtocolHeader, TlsError> {
    if buf.len() < 16 {
        return Err(TlsError::ProxyProtocol(
            "truncated PROXY v2 header".to_string(),
        ));
    }
    let ver_cmd = buf[12];
    if (ver_cmd & 0xf0) != 0x20 {
        return Err(TlsError::ProxyProtocol(
            "invalid PROXY v2 version nibble".to_string(),
        ));
    }
    let cmd = ver_cmd & 0x0f;
    let fam_proto = buf[13];
    let payload_len = usize::from(u16::from_be_bytes([buf[14], buf[15]]));
    let total = 16 + payload_len;
    if buf.len() < total {
        return Err(TlsError::ProxyProtocol(
            "truncated PROXY v2 payload".to_string(),
        ));
    }
    let unaddressed = ProxyProtocolHeader {
        version: ProxyProtocolVersion::V2,
        client_addr: None,
        server_addr: None,
        consumed_bytes: total,
    };
    // As nginx reads it: a command other than PROXY (LOCAL is 0x0), a transport other than
    // STREAM (UDP is 0x2), or a family other than AF_INET and AF_INET6 (AF_UNSPEC, AF_UNIX)
    // makes a header to read past, and the connection keeps its own address.
    if cmd != 0x01 || fam_proto & 0x0f != 0x01 {
        return Ok(unaddressed);
    }
    let payload = &buf[16..total];
    match fam_proto & 0xf0 {
        // AF_INET (4+4+2+2 = 12 bytes)
        0x10 => {
            if payload.len() < 12 {
                return Err(TlsError::ProxyProtocol(
                    "truncated PROXY v2 IPv4 addresses".to_string(),
                ));
            }
            let src_ip = Ipv4Addr::new(payload[0], payload[1], payload[2], payload[3]);
            let dst_ip = Ipv4Addr::new(payload[4], payload[5], payload[6], payload[7]);
            let src_port = u16::from_be_bytes([payload[8], payload[9]]);
            let dst_port = u16::from_be_bytes([payload[10], payload[11]]);
            Ok(ProxyProtocolHeader {
                version: ProxyProtocolVersion::V2,
                client_addr: Some(SocketAddr::new(IpAddr::V4(src_ip), src_port)),
                server_addr: Some(SocketAddr::new(IpAddr::V4(dst_ip), dst_port)),
                consumed_bytes: total,
            })
        }
        // AF_INET6 (16+16+2+2 = 36 bytes)
        0x20 => {
            if payload.len() < 36 {
                return Err(TlsError::ProxyProtocol(
                    "truncated PROXY v2 IPv6 addresses".to_string(),
                ));
            }
            let mut s = [0u8; 16];
            let mut d = [0u8; 16];
            s.copy_from_slice(&payload[0..16]);
            d.copy_from_slice(&payload[16..32]);
            let src_port = u16::from_be_bytes([payload[32], payload[33]]);
            let dst_port = u16::from_be_bytes([payload[34], payload[35]]);
            Ok(ProxyProtocolHeader {
                version: ProxyProtocolVersion::V2,
                client_addr: Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(s)), src_port)),
                server_addr: Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(d)), dst_port)),
                consumed_bytes: total,
            })
        }
        _ => Ok(unaddressed),
    }
}

/// An IPv4 or IPv6 CIDR entry for `NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CidrEntry {
    /// IPv4 network address and prefix length (`0..=32`).
    V4 {
        /// Base IPv4 address.
        addr: Ipv4Addr,
        /// Prefix length (`0..=32`).
        prefix: u8,
    },
    /// IPv6 network address and prefix length (`0..=128`).
    V6 {
        /// Base IPv6 address.
        addr: Ipv6Addr,
        /// Prefix length (`0..=128`).
        prefix: u8,
    },
}

impl CidrEntry {
    /// Parses an IP address or CIDR range as `envsubst-on-templates.sh`'s
    /// `is_address_or_range` takes it, and `set_real_ip_from` after it: four numbers of up
    /// to three digits from 0 to 255 separated by dots, leading zeros read as decimal, or
    /// eight groups of up to four hex digits separated by colons (fewer around one "::"),
    /// without an IPv4 address written in them; either with a prefix length of up to three
    /// digits, at most 32 or 128, after one slash.
    pub fn parse(raw: &str) -> Option<Self> {
        let entry = raw.trim_matches([' ', '\t', '\n']);
        let (address, prefix) = match entry.split_once('/') {
            Some((address, prefix)) => {
                if prefix.is_empty()
                    || prefix.len() > 3
                    || !prefix.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                (address, Some(prefix.parse::<u8>().ok()?))
            }
            None => (entry, None),
        };
        if address.contains(':') {
            if !address.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
                return None;
            }
            let prefix = prefix.unwrap_or(128);
            (prefix <= 128).then_some(Self::V6 {
                addr: address.parse().ok()?,
                prefix,
            })
        } else {
            let mut octets = [0u8; 4];
            let mut numbers = address.split('.');
            for octet in &mut octets {
                let number = numbers.next()?;
                if number.is_empty()
                    || number.len() > 3
                    || !number.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                *octet = number.parse().ok()?;
            }
            let prefix = prefix.unwrap_or(32);
            (numbers.next().is_none() && prefix <= 32).then_some(Self::V4 {
                addr: Ipv4Addr::from(octets),
                prefix,
            })
        }
    }

    /// Returns `true` if `ip` falls inside this CIDR entry, as nginx's `ngx_cidr_match` has
    /// it: an IPv4-mapped IPv6 address (an IPv4 client of a dual-stack socket) is the IPv4
    /// address it maps, matched against IPv4 entries alone.
    pub fn contains(self, ip: IpAddr) -> bool {
        match (self, ip.to_canonical()) {
            (Self::V4 { addr, prefix }, IpAddr::V4(candidate)) => {
                if prefix == 0 {
                    return true;
                }
                let mask = u32::MAX << (32 - u32::from(prefix));
                (u32::from(addr) & mask) == (u32::from(candidate) & mask)
            }
            (Self::V6 { addr, prefix }, IpAddr::V6(candidate)) => {
                if prefix == 0 {
                    return true;
                }
                let mask = u128::MAX << (128 - u32::from(prefix));
                (u128::from(addr) & mask) == (u128::from(candidate) & mask)
            }
            _ => false,
        }
    }
}

/// Trusted load-balancer CIDR allowlist for PROXY protocol (`NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxyAllowlist {
    entries: Vec<CidrEntry>,
    warnings: Vec<String>,
}

impl TrustedProxyAllowlist {
    /// Parses NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES as `envsubst-on-templates.sh` does: IP
    /// addresses and CIDR ranges separated by commas, spaces, tabs or line breaks, with its
    /// warning for each entry it leaves out.
    pub fn parse_env(raw: Option<&str>) -> Self {
        let mut entries = Vec::new();
        let mut warnings = Vec::new();
        let Some(text) = raw else {
            return Self { entries, warnings };
        };
        for token in text.split([',', ' ', '\t', '\n']).filter(|s| !s.is_empty()) {
            match CidrEntry::parse(token) {
                Some(entry) => entries.push(entry),
                None => warnings.push(format!(
                    "NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names \"{token}\", which is no IP address or CIDR range, so it is left out."
                )),
            }
        }
        Self { entries, warnings }
    }

    /// Returns parsed CIDR entries.
    pub fn entries(&self) -> &[CidrEntry] {
        &self.entries
    }

    /// Returns parse warnings for malformed entries.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Returns `true` if `peer_ip` matches at least one trusted entry.
    pub fn is_trusted(&self, peer_ip: IpAddr) -> bool {
        self.entries.iter().any(|e| e.contains(peer_ip))
    }

    /// Resolves the effective client IP: accepts `header.client_addr` ONLY when `tcp_peer` is trusted;
    /// otherwise preserves `tcp_peer`.
    pub fn resolve_client_ip(
        &self,
        tcp_peer: IpAddr,
        header: Option<&ProxyProtocolHeader>,
    ) -> IpAddr {
        if self.is_trusted(tcp_peer) {
            if let Some(h) = header {
                if let Some(proxied) = h.client_addr {
                    return proxied.ip();
                }
            }
        }
        tcp_peer
    }
}

/// Ingress listener port & dual-stack topology configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerTopology {
    /// Optional explicit bind address (`NGINX_LISTEN_ADDRESS`); when `None`, binds `0.0.0.0` (+ `[::]` if kernel supports IPv6).
    pub explicit_bind_addr: Option<IpAddr>,
    /// Whether IPv6 dual-stack sockets should be opened when `explicit_bind_addr` is `None`.
    pub enable_ipv6: bool,
    /// HTTP port (default `7849`).
    pub http_port: u16,
    /// HTTPS / HTTP/2 port (default `7850`).
    pub https_port: u16,
    /// OTLP port without TLS (default `4317`, active whenever `otlp_grpc_enabled`): gRPC over
    /// `h2c` while `http2_enabled`, OTLP over HTTP/1.1 always.
    pub otlp_grpc_port: u16,
    /// Whether the cleartext OTLP gRPC (`4317`) listener is enabled (`NGINX_OTLP_GRPC`).
    pub otlp_grpc_enabled: bool,
    /// Whether HTTP/2 is enabled (`NGINX_HTTP2 != off`) on the HTTPS and OTLP ports.
    pub http2_enabled: bool,
    /// Local plaintext bypass port (default `7848`, active only when `proxy_protocol_enabled`).
    pub local_bypass_port: u16,
    /// Whether PROXY protocol is required on external ports `7849`, `7850`, `4317`.
    pub proxy_protocol_enabled: bool,
    /// Hard graceful shutdown drain timeout (default `10s`).
    pub graceful_shutdown_timeout: Duration,
}

impl Default for ListenerTopology {
    fn default() -> Self {
        Self {
            explicit_bind_addr: None,
            enable_ipv6: Path::new("/proc/net/if_inet6").exists(),
            http_port: DEFAULT_HTTP_PORT,
            https_port: DEFAULT_HTTPS_PORT,
            otlp_grpc_port: DEFAULT_OTLP_GRPC_PORT,
            otlp_grpc_enabled: false,
            http2_enabled: true,
            local_bypass_port: DEFAULT_LOCAL_BYPASS_PORT,
            proxy_protocol_enabled: false,
            graceful_shutdown_timeout: GRACEFUL_SHUTDOWN_CEILING,
        }
    }
}

/// Role of a planned bind socket in `ListenerTopology`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ListenerRole {
    /// Port `7849` HTTP/1.1 listener.
    Http,
    /// Port `7850` HTTPS / HTTP/2 TLS listener.
    Https,
    /// Port `4317` OTLP listener without TLS: gRPC over `h2c` while HTTP/2 is on.
    OtlpGrpcH2c,
    /// Port `7848` local plaintext bypass (skips PROXY protocol).
    LocalBypass,
}

/// A resolved socket bind specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedListener {
    /// Listener functional role.
    pub role: ListenerRole,
    /// Socket address to bind.
    pub addr: SocketAddr,
    /// Whether this socket requires a PROXY protocol header on every connection.
    pub requires_proxy_protocol: bool,
}

impl ListenerTopology {
    /// Computes the exact set of sockets to bind, matching `envsubst-on-templates.sh`.
    pub fn planned_listeners(&self) -> Vec<PlannedListener> {
        let addrs_for_port = |port: u16| -> Vec<SocketAddr> {
            match self.explicit_bind_addr {
                Some(ip) => vec![SocketAddr::new(ip, port)],
                None => {
                    let mut list = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port)];
                    if self.enable_ipv6 {
                        list.push(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port));
                    }
                    list
                }
            }
        };

        let mut planned = Vec::new();
        for addr in addrs_for_port(self.http_port) {
            planned.push(PlannedListener {
                role: ListenerRole::Http,
                addr,
                requires_proxy_protocol: self.proxy_protocol_enabled,
            });
        }
        for addr in addrs_for_port(self.https_port) {
            planned.push(PlannedListener {
                role: ListenerRole::Https,
                addr,
                requires_proxy_protocol: self.proxy_protocol_enabled,
            });
        }
        // Whenever NGINX_OTLP_GRPC is on, as its nginx server: NGINX_HTTP2=off turns HTTP/2
        // off there, not the port, and OTLP over HTTP keeps working on it.
        if self.otlp_grpc_enabled {
            for addr in addrs_for_port(self.otlp_grpc_port) {
                planned.push(PlannedListener {
                    role: ListenerRole::OtlpGrpcH2c,
                    addr,
                    requires_proxy_protocol: self.proxy_protocol_enabled,
                });
            }
        }
        // nginx's `listen ${NGINX_LISTEN_ADDRESS}7848`: every IPv4 address unless
        // NGINX_LISTEN_ADDRESS names one, and no IPv6 twin. Docker Compose publishes it on the
        // host's 127.0.0.1 alone, which reaches the container on its own address, not on its
        // loopback.
        if self.proxy_protocol_enabled {
            let ip = self
                .explicit_bind_addr
                .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
            planned.push(PlannedListener {
                role: ListenerRole::LocalBypass,
                addr: SocketAddr::new(ip, self.local_bypass_port),
                requires_proxy_protocol: false,
            });
        }
        planned
    }
}

/// Summary map of TLS and listener policy state for health diagnostics.
pub fn summarize_tls_policy(policy: &TlsPolicy) -> BTreeMap<&'static str, String> {
    let mut map = BTreeMap::new();
    map.insert(
        "protocols",
        match policy.protocols {
            TlsProtocolPolicy::Tls12And13 => "TLSv1.2 TLSv1.3".to_string(),
            TlsProtocolPolicy::Tls13Only => "TLSv1.3".to_string(),
        },
    );
    map.insert(
        "groups",
        policy
            .kx_groups
            .iter()
            .map(|g| g.as_str())
            .collect::<Vec<_>>()
            .join(":"),
    );
    map.insert("http2", policy.http2_enabled.to_string());
    map
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn ndjson_cert_record_redacts_private_key_in_debug() {
        let rec = NdjsonCertRecord {
            domain: "status.example.com".to_string(),
            certificate: "-----BEGIN CERTIFICATE-----\nCERT".to_string(),
            private_key: "-----BEGIN PRIVATE KEY-----\nTOPSECRETKEYDATA".to_string(),
            source: CertificateSource::AcmeCertificate,
            is_account_key: false,
        };
        let printed = format!("{rec:?}");
        assert!(printed.contains("[REDACTED]"));
        assert!(!printed.contains("TOPSECRETKEYDATA"));
    }

    #[test]
    fn acme_config_debug_never_prints_the_eab_hmac_key() {
        let config = AcmeConfig {
            directory_url: "https://acme.example/directory".to_string(),
            contact_email: None,
            eab_kid: Some("kid-1".to_string()),
            eab_hmac_key: Some("TOPSECRETHMACKEY".to_string()),
        };
        let printed = format!("{config:?}");
        assert!(printed.contains("has_eab_hmac_key: true"), "{printed}");
        assert!(!printed.contains("TOPSECRETHMACKEY"), "{printed}");
    }
}
