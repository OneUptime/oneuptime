//! Browser Web Push (VAPID), UnifiedPush, Expo Push + OneUptime Relay routing,
//! `InstanceVapidKey` persistence, dead-device cleanup (`DeviceNotRegistered`),
//! and Expo Push receipt polling (`#14453` Findings 1–6).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::encoding::AsBigEndian;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_http_kit::SsrfPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::messaging_push::{
    is_expo_push_token, parse_unified_push_subscription, scrub_expo_push_tokens, send_unified_push,
    send_web_push, ExpoPlatform, ExpoPushClient, ExpoPushTarget, MessagingError, PushDeliveryLevel,
    PushEndpointOutcome, EXPO_DEVICE_NOT_REGISTERED, EXPO_DEVICE_NOT_REGISTERED_EXPLANATION,
};
use crate::notification_records::{record_provider_report, PROVIDER_REPORT_MOVES_ON_FROM};
use crate::sending_health::{
    record_server_sending_outcome, ServerSendingChannel, ServerSendingFailureScope,
    ServerSendingOutcome,
};

/// Default OneUptime push relay send URL used by self-hosted servers when
/// `EXPO_ACCESS_TOKEN` is not configured (`EnvironmentConfig.ts:3046-3048`).
pub const DEFAULT_PUSH_NOTIFICATION_RELAY_URL: &str =
    "https://oneuptime.com/api/notification/push-relay/send";

/// Direct Expo Push API send endpoint (used when `EXPO_ACCESS_TOKEN` is set).
pub const EXPO_DIRECT_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";

/// Direct Expo Push API receipts endpoint (used when `EXPO_ACCESS_TOKEN` is set).
pub const EXPO_DIRECT_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

/// Default VAPID contact subject when `VAPID_SUBJECT` is not configured.
pub const DEFAULT_VAPID_SUBJECT: &str = "mailto:notifications@oneuptime.com";

/// Valkey cache key storing pending Expo push tickets awaiting receipt checks
/// (`ExpoPushReceiptQueue`, `#14453` Findings 3 & 5).
pub const EXPO_PUSH_PENDING_KEY: &str = "expo-push-pending-tickets";

/// Minimum age (in milliseconds) before polling Expo for a ticket's receipt (~15 minutes,
/// matching Node's `ExpoPushReceiptService.ts`).
pub const EXPO_RECEIPT_MIN_AGE_MS: i64 = 15 * 60 * 1000;

/// Maximum age (in milliseconds) after which unready tickets expire from the queue (24 hours).
pub const EXPO_RECEIPT_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;

/// Canonical critical alert sounds bundled by the OneUptime mobile app
/// (`Common/Types/PushNotification/CriticalAlertSound.ts`, `#14453` Finding 4).
pub const CRITICAL_ALERT_SOUND_NAMES: [&str; 6] = [
    "default",
    "klaxon",
    "siren",
    "digital",
    "smoke_alarm",
    "rising",
];

/// Returns `true` if `sound` is a recognized critical alert sound name.
pub fn is_valid_critical_alert_sound(sound: &str) -> bool {
    let trimmed = sound.trim();
    CRITICAL_ALERT_SOUND_NAMES.contains(&trimmed)
}

/// Computes the deterministic SHA-256 hex fingerprint of a push device token.
pub fn hash_push_device_token(device_token: &str) -> String {
    hex::encode(Sha256::digest(device_token.trim().as_bytes()))
}

/// Where the push relay answers receipts: its send address with `/receipts` in place of
/// `/send` (Node `PushNotificationService.getRelayReceiptsUrl`).
pub fn push_relay_receipts_url(send_url: &str) -> String {
    let receipts_path = |path: &str| {
        let path = path.trim_end_matches('/');
        format!("{}/receipts", path.strip_suffix("/send").unwrap_or(path))
    };
    match url::Url::parse(send_url.trim()) {
        Ok(mut url) => {
            let path = receipts_path(url.path());
            url.set_path(&path);
            url.into()
        }
        Err(_) => receipts_path(send_url.trim()),
    }
}

/// The client pushes to phones are sent with: straight to Expo when `EXPO_ACCESS_TOKEN` is set,
/// else through OneUptime's push relay (`relay_url`, or [`DEFAULT_PUSH_NOTIFICATION_RELAY_URL`]).
pub fn build_expo_push_client(
    expo_access_token: Option<&str>,
    relay_url: Option<&str>,
) -> ExpoPushClient {
    let set = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    if let Some(token) = set(expo_access_token) {
        return ExpoPushClient::new(EXPO_DIRECT_SEND_URL, EXPO_DIRECT_RECEIPTS_URL, Some(token));
    }
    let send_url = set(relay_url).unwrap_or_else(|| DEFAULT_PUSH_NOTIFICATION_RELAY_URL.to_owned());
    let receipts_url = push_relay_receipts_url(&send_url);
    ExpoPushClient::through_relay(send_url, receipts_url)
}

// ============================================================================
// VAPID Key Pair Generation & `InstanceVapidKey` Persistence (#14453 Finding 6)
// ============================================================================

/// Browser Web Push VAPID key pair (URL-safe base64 without padding + PKCS#8 DER).
#[derive(Clone)]
pub struct VapidKeyPair {
    /// 65-byte uncompressed P-256 public key as base64url (no padding).
    pub public_key: String,
    /// 32-byte raw P-256 private scalar as base64url (no padding).
    pub private_key: String,
    /// RFC 5958 PKCS#8 DER document for [`crate::messaging_push::build_vapid_authorization`].
    pub pkcs8_der: Vec<u8>,
}

impl std::fmt::Debug for VapidKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VapidKeyPair")
            .field("public_key", &self.public_key)
            .field("private_key", &"[REDACTED]")
            .finish()
    }
}

/// Generates a fresh P-256 VAPID key pair matching Node's `VapidKeys.generateKeyPair()`.
pub fn generate_vapid_key_pair() -> Result<VapidKeyPair, MessagingError> {
    let rng = SystemRandom::new();
    let doc =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).map_err(|_| {
            MessagingError::Crypto("Failed to generate P-256 VAPID key pair".to_owned())
        })?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, doc.as_ref())
        .map_err(|_| MessagingError::Crypto("Generated P-256 key pair was invalid".to_owned()))?;
    let priv_bytes = pair
        .private_key()
        .as_be_bytes()
        .map_err(|_| MessagingError::Crypto("Failed to extract VAPID private scalar".to_owned()))?;
    let pub_b64 = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
    let priv_b64 = URL_SAFE_NO_PAD.encode(priv_bytes.as_ref());
    Ok(VapidKeyPair {
        public_key: pub_b64,
        private_key: priv_b64,
        pkcs8_der: doc.as_ref().to_vec(),
    })
}

/// Encodes a 32-byte P-256 private scalar and 65-byte uncompressed public point into
/// an RFC 5958 PKCS#8 DER document accepted by `aws-lc-rs`.
pub fn encode_p256_pkcs8_der(
    raw_private_32: &[u8],
    raw_public_65: &[u8],
) -> Result<Vec<u8>, MessagingError> {
    if raw_private_32.len() != 32 {
        return Err(MessagingError::Validation(format!(
            "VAPID private key must decode to 32 bytes (got {})",
            raw_private_32.len()
        )));
    }
    if raw_public_65.len() != 65 || raw_public_65[0] != 0x04 {
        return Err(MessagingError::Validation(
            "VAPID public key must be a 65-byte uncompressed P-256 point".to_owned(),
        ));
    }
    let mut der = Vec::with_capacity(138);
    // SEQUENCE (135 bytes)
    der.extend_from_slice(&[0x30, 0x81, 0x87]);
    // version INTEGER 0
    der.extend_from_slice(&[0x02, 0x01, 0x00]);
    // AlgorithmIdentifier: id-ecPublicKey + prime256v1
    der.extend_from_slice(&[
        0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
    ]);
    // privateKey OCTET STRING (109 bytes) -> ECPrivateKey SEQUENCE (107 bytes)
    der.extend_from_slice(&[0x04, 0x6d, 0x30, 0x6b]);
    // ECPrivateKey version INTEGER 1
    der.extend_from_slice(&[0x02, 0x01, 0x01]);
    // privateKey OCTET STRING (32 bytes)
    der.extend_from_slice(&[0x04, 0x20]);
    der.extend_from_slice(raw_private_32);
    // [1] publicKey BIT STRING (65 bytes, 0 unused bits)
    der.extend_from_slice(&[0xa1, 0x44, 0x03, 0x42, 0x00]);
    der.extend_from_slice(raw_public_65);
    Ok(der)
}

/// Decodes a base64url VAPID `(public_key, private_key)` pair (from env or `InstanceVapidKey`)
/// and validates that both halves form a usable P-256 signing key pair.
pub fn vapid_key_pair_from_b64url(
    public_key: &str,
    private_key: &str,
) -> Result<VapidKeyPair, MessagingError> {
    let pub_trimmed = public_key.trim().trim_end_matches('=');
    let priv_trimmed = private_key.trim().trim_end_matches('=');
    let raw_pub = URL_SAFE_NO_PAD.decode(pub_trimmed).map_err(|e| {
        MessagingError::Validation(format!("Invalid VAPID public key base64url: {e}"))
    })?;
    let raw_priv = URL_SAFE_NO_PAD.decode(priv_trimmed).map_err(|e| {
        MessagingError::Validation(format!("Invalid VAPID private key base64url: {e}"))
    })?;
    let pkcs8_der = encode_p256_pkcs8_der(&raw_priv, &raw_pub)?;
    // Verify the key pair actually loads and matches the supplied public key.
    let parsed = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8_der)
        .map_err(|_| MessagingError::Crypto("VAPID key pair failed P-256 validation".to_owned()))?;
    if parsed.public_key().as_ref() != raw_pub.as_slice() {
        return Err(MessagingError::Validation(
            "VAPID public key does not match private key".to_owned(),
        ));
    }
    Ok(VapidKeyPair {
        public_key: pub_trimmed.to_owned(),
        private_key: priv_trimmed.to_owned(),
        pkcs8_der,
    })
}

/// Loads browser push VAPID keys from environment (`VAPID_PUBLIC_KEY` + `VAPID_PRIVATE_KEY`)
/// or, when neither is set, loads or creates the installation's singleton row in
/// `"InstanceVapidKey"` (`_id = 00000000-0000-0000-0000-000000000000`) via [`PgService`]
/// (which encrypts `privateKey` at rest identically to Node's `InstanceVapidKeyService.ts`,
/// `#14453` Finding 6).
///
/// If only one of the two env vars is set, logs a warning and returns `Ok(None)`.
pub async fn load_or_create_vapid_keys_via_service(
    service: &Arc<PgService>,
    env_public_key: Option<&str>,
    env_private_key: Option<&str>,
) -> Result<Option<VapidKeyPair>, MessagingError> {
    let env_pub = env_public_key.map(str::trim).filter(|s| !s.is_empty());
    let env_priv = env_private_key.map(str::trim).filter(|s| !s.is_empty());

    match (env_pub, env_priv) {
        (Some(p), Some(k)) => return Ok(Some(vapid_key_pair_from_b64url(p, k)?)),
        (Some(_), None) => {
            tracing::warn!(
                "VAPID_PUBLIC_KEY is set but VAPID_PRIVATE_KEY is not, so browser push is disabled until both halves are set."
            );
            return Ok(None);
        }
        (None, Some(_)) => {
            tracing::warn!(
                "VAPID_PRIVATE_KEY is set but VAPID_PUBLIC_KEY is not, so browser push is disabled until both halves are set."
            );
            return Ok(None);
        }
        (None, None) => {}
    }

    let Some(table) = find_table("InstanceVapidKey") else {
        return Err(MessagingError::Validation(
            "InstanceVapidKey table missing from schema registry".to_owned(),
        ));
    };

    if let Some(pair) = read_stored_vapid_keys_via_service(service).await? {
        return Ok(Some(pair));
    }

    let made = generate_vapid_key_pair()?;
    let mut data = Map::new();
    data.insert("_id".to_owned(), Value::String(Uuid::nil().to_string()));
    data.insert(
        "publicKey".to_owned(),
        Value::String(made.public_key.clone()),
    );
    data.insert(
        "privateKey".to_owned(),
        Value::String(made.private_key.clone()),
    );
    // Another replica may have inserted first; ignore unique-key conflicts and re-read.
    if let Err(err) = service
        .create(table, data, &InteractionProps::root(), Vec::new())
        .await
    {
        tracing::debug!(error = %err, "InstanceVapidKey insert raced or conflicted; re-reading stored row");
    }

    match read_stored_vapid_keys_via_service(service).await? {
        Some(pair) => Ok(Some(pair)),
        None => Err(MessagingError::Crypto(
            "The InstanceVapidKey table holds no usable browser push key pair.".to_owned(),
        )),
    }
}

async fn read_stored_vapid_keys_via_service(
    service: &Arc<PgService>,
) -> Result<Option<VapidKeyPair>, MessagingError> {
    let Some(table) = find_table("InstanceVapidKey") else {
        return Ok(None);
    };
    let row = service
        .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
        .await
        .map_err(|e: DbError| MessagingError::Transport(e.to_string()))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let pub_key = row
        .get("publicKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let priv_key = row
        .get("privateKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (Some(pub_key), Some(priv_key)) = (pub_key, priv_key) else {
        return Err(MessagingError::Crypto(
            "Stored InstanceVapidKey row is missing publicKey or privateKey.".to_owned(),
        ));
    };
    Ok(Some(vapid_key_pair_from_b64url(pub_key, priv_key)?))
}

/// Loads or creates the installation's VAPID key pair using a raw `PgPool` and
/// caller-supplied encrypt/decrypt functions (for callers like `ou-app` / `ou-workers`
/// that hold `PgPool` + `ou-crypto` directly, `#14453` Finding 6).
pub async fn load_or_create_vapid_keys_with_pool<E, D>(
    pool: &PgPool,
    env_public_key: Option<&str>,
    env_private_key: Option<&str>,
    encrypt_private_key: E,
    decrypt_private_key: D,
) -> Result<Option<VapidKeyPair>, MessagingError>
where
    E: Fn(&str) -> Result<String, String>,
    D: Fn(&str) -> Result<String, String>,
{
    let env_pub = env_public_key.map(str::trim).filter(|s| !s.is_empty());
    let env_priv = env_private_key.map(str::trim).filter(|s| !s.is_empty());

    match (env_pub, env_priv) {
        (Some(p), Some(k)) => return Ok(Some(vapid_key_pair_from_b64url(p, k)?)),
        (Some(_), None) | (None, Some(_)) => return Ok(None),
        (None, None) => {}
    }

    if let Some(pair) = read_stored_vapid_keys_with_pool(pool, &decrypt_private_key).await? {
        return Ok(Some(pair));
    }

    let made = generate_vapid_key_pair()?;
    let encrypted_priv = encrypt_private_key(&made.private_key)
        .map_err(|e| MessagingError::Crypto(format!("Failed to encrypt VAPID private key: {e}")))?;

    sqlx::query(
        r#"INSERT INTO "InstanceVapidKey" ("_id", "publicKey", "privateKey", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 1, NOW(), NOW())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .bind(&made.public_key)
    .bind(&encrypted_priv)
    .execute(pool)
    .await
    .map_err(|e| MessagingError::Transport(e.to_string()))?;

    match read_stored_vapid_keys_with_pool(pool, &decrypt_private_key).await? {
        Some(pair) => Ok(Some(pair)),
        None => Err(MessagingError::Crypto(
            "The InstanceVapidKey table holds no usable browser push key pair.".to_owned(),
        )),
    }
}

async fn read_stored_vapid_keys_with_pool<D>(
    pool: &PgPool,
    decrypt_private_key: &D,
) -> Result<Option<VapidKeyPair>, MessagingError>
where
    D: Fn(&str) -> Result<String, String>,
{
    let row: Option<(String, String)> = sqlx::query_as(
        r#"SELECT "publicKey", "privateKey"
           FROM "InstanceVapidKey"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await
    .map_err(|e| MessagingError::Transport(e.to_string()))?;

    let Some((pub_key, raw_priv)) = row else {
        return Ok(None);
    };
    let priv_key = decrypt_private_key(&raw_priv)
        .map_err(|e| MessagingError::Crypto(format!("Failed to decrypt stored VAPID key: {e}")))?;
    Ok(Some(vapid_key_pair_from_b64url(&pub_key, &priv_key)?))
}

// ============================================================================
// Multi-Transport Push Dispatch (Web Push, UnifiedPush, Expo / Relay)
// ============================================================================

/// Parsed browser Web Push subscription JSON stored inside `UserPush.deviceToken`.
#[derive(Debug, Clone, Deserialize)]
pub struct BrowserPushSubscription {
    pub endpoint: String,
    pub keys: BrowserPushKeys,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BrowserPushKeys {
    pub p256dh: String,
    pub auth: String,
}

/// Normalized push transport kind derived from `UserPush.deviceType` and token shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushTransportKind {
    WebPush,
    UnifiedPush,
    ExpoIos,
    ExpoAndroid,
}

/// Classifies a `UserPush` row by `deviceType` (and subscription JSON shape fallback).
pub fn classify_push_device_type(
    device_type: Option<&str>,
    device_token: &str,
) -> PushTransportKind {
    let dt = device_type.unwrap_or("").trim().to_ascii_lowercase();
    if dt == "web" || dt == "browser" || dt == "webpush" || dt == "web push" {
        return PushTransportKind::WebPush;
    }
    if dt == "unifiedpush" || dt == "unified_push" || dt == "unified push" {
        return PushTransportKind::UnifiedPush;
    }
    if dt == "ios" || dt == "iphone" || dt == "ipad" || dt == "apple" {
        return PushTransportKind::ExpoIos;
    }
    if dt == "android" {
        return PushTransportKind::ExpoAndroid;
    }
    // Fallback heuristic if deviceType was left empty: JSON subscriptions with endpoint/keys are Web Push.
    let trimmed = device_token.trim();
    if trimmed.starts_with('{') {
        if serde_json::from_str::<BrowserPushSubscription>(trimmed).is_ok() {
            return PushTransportKind::WebPush;
        }
        if parse_unified_push_subscription(trimmed).is_ok() {
            return PushTransportKind::UnifiedPush;
        }
    }
    PushTransportKind::ExpoAndroid
}

/// Outcome of sending one push notification to a single `UserPush` device.
#[derive(Debug, Clone)]
pub struct SinglePushDispatchResult {
    pub accepted: bool,
    pub provider_label: &'static str,
    pub status_message: String,
    pub ticket_id: Option<String>,
    pub device_gone: bool,
    pub via_relay: bool,
    /// How the server itself failed, when it did: `None` for a push that went, and for one that
    /// failed for its device's or its message's sake (Node `PushFailureOwner`).
    pub server_failure: Option<ServerSendingFailureScope>,
    pub error_code: Option<String>,
}

impl SinglePushDispatchResult {
    /// What this push says of the server's own pushes, for `GlobalConfig.serverSendingHealth`
    /// (Node `PushNotificationService.recordServerOutcome`): nothing when only the device or the
    /// message was at fault.
    pub fn server_outcome(&self) -> Option<ServerSendingOutcome> {
        if self.accepted {
            return Some(ServerSendingOutcome::success(ServerSendingChannel::Push));
        }
        let scope = self.server_failure?;
        let mut outcome = ServerSendingOutcome::failure(
            ServerSendingChannel::Push,
            self.status_message.clone(),
            self.error_code.clone(),
        );
        outcome.scope = scope;
        Some(outcome)
    }
}

/// What a push went out through, as `notification.send.count` names it: a browser's push
/// service, a UnifiedPush distributor, or Expo, with this server's token or through OneUptime's
/// push relay (`PushNotificationService`'s providers).
pub fn push_provider(result: &SinglePushDispatchResult) -> ou_delivery_ledger::DeliveryProvider {
    use ou_delivery_ledger::DeliveryProvider;
    match result.provider_label {
        "Web Push" => DeliveryProvider::WebPush,
        "UnifiedPush" => DeliveryProvider::UnifiedPush,
        _ if result.via_relay => DeliveryProvider::PushRelay,
        _ => DeliveryProvider::Expo,
    }
}

/// Why a push was not sent, as OneUptime Health > Delivery counts it: Expo's code for a
/// ticket it refused (`PushSendFailure`'s `expoCode`). `None` for a push that went, and for a
/// browser's or a UnifiedPush distributor's refusal, which carry no code of Expo's.
pub fn push_failure_reason(result: &SinglePushDispatchResult) -> Option<String> {
    if result.accepted || matches!(result.provider_label, "Web Push" | "UnifiedPush") {
        return None;
    }
    result.error_code.as_deref().and_then(|code| {
        ou_delivery_ledger::reason::of(ou_delivery_ledger::reason::ReasonSource::Expo, code)
    })
}

/// Default icon URL for Browser Web Push and UnifiedPush notifications
/// (`PushNotificationUtil.DEFAULT_ICON`).
pub const DEFAULT_WEB_PUSH_ICON: &str = "/dashboard/assets/img/OneUptimePNG/1.png";

/// Default badge URL for Browser Web Push and UnifiedPush notifications
/// (`PushNotificationUtil.DEFAULT_BADGE`).
pub const DEFAULT_WEB_PUSH_BADGE: &str = "/dashboard/assets/img/OneUptimePNG/6.png";

/// Default browser notification tag when no caller sets one
/// (`PushNotificationService.sendWebPushNotification`).
pub const DEFAULT_WEB_PUSH_TAG: &str = "oneuptime-notification";

/// Input for sending one push notification to any `UserPush` device type.
#[derive(Debug, Clone)]
pub struct DevicePushMessage<'a> {
    pub device_token: &'a str,
    pub device_type: Option<&'a str>,
    pub title: &'a str,
    pub body: &'a str,
    pub url: Option<&'a str>,
    pub level: PushDeliveryLevel,
    pub sound_name: Option<&'a str>,
    pub volume: Option<f32>,
    pub category_id: Option<&'a str>,
    pub data: BTreeMap<String, String>,
    /// Browser notification replacement tag (`PushNotificationMessage.tag`).
    pub tag: Option<&'a str>,
    /// Optional icon URL (`PushNotificationMessage.icon`, defaults to [`DEFAULT_WEB_PUSH_ICON`]).
    pub icon: Option<&'a str>,
    /// Optional badge URL (`PushNotificationMessage.badge`, defaults to [`DEFAULT_WEB_PUSH_BADGE`]).
    pub badge: Option<&'a str>,
    /// Whether the browser keeps the notification visible until dismissed
    /// (`PushNotificationMessage.requireInteraction`).
    pub require_interaction: bool,
}

/// Sends a push notification to one registered device, selecting Browser Web Push
/// (RFC 8291 + VAPID), UnifiedPush (RFC 8291), or Expo Push (direct or OneUptime Relay)
/// according to `UserPush.deviceType` (`#14453` Findings 1, 2, 3).
pub async fn send_push_to_device(
    msg: &DevicePushMessage<'_>,
    expo_client: &ExpoPushClient,
    vapid_keys: Option<&VapidKeyPair>,
    vapid_subject: &str,
    enforce_web_push_allowlist: bool,
    unified_push_ssrf_policy: &SsrfPolicy,
) -> SinglePushDispatchResult {
    match classify_push_device_type(msg.device_type, msg.device_token) {
        PushTransportKind::WebPush => {
            let Some(vapid) = vapid_keys else {
                return SinglePushDispatchResult {
                    accepted: false,
                    provider_label: "Web Push",
                    status_message:
                        "Browser push notifications are not configured (missing VAPID keys)."
                            .to_owned(),
                    ticket_id: None,
                    device_gone: false,
                    via_relay: false,
                    server_failure: Some(ServerSendingFailureScope::Server),
                    error_code: None,
                };
            };
            let sub: BrowserPushSubscription = match serde_json::from_str(msg.device_token.trim()) {
                Ok(s) => s,
                Err(err) => {
                    return SinglePushDispatchResult {
                        accepted: false,
                        provider_label: "Web Push",
                        status_message: format!("Invalid browser push subscription: {err}"),
                        ticket_id: None,
                        device_gone: false,
                        via_relay: false,
                        server_failure: None,
                        error_code: None,
                    };
                }
            };
            let icon = msg
                .icon
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_WEB_PUSH_ICON);
            let badge = msg
                .badge
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_WEB_PUSH_BADGE);
            let tag = msg
                .tag
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_WEB_PUSH_TAG);
            let mut payload = json!({
                "title": msg.title,
                "body": msg.body,
                "icon": icon,
                "badge": badge,
                "data": msg.data,
                "tag": tag,
                "requireInteraction": msg.require_interaction,
                "actions": [],
            });
            if let Some(u) = msg.url.filter(|s| !s.is_empty()) {
                payload["url"] = Value::String(u.to_owned());
                if let Some(obj) = payload.get_mut("data").and_then(Value::as_object_mut) {
                    obj.insert("url".to_owned(), Value::String(u.to_owned()));
                }
            }
            let payload_bytes = payload.to_string().into_bytes();
            let subject = if vapid_subject.trim().is_empty() {
                DEFAULT_VAPID_SUBJECT
            } else {
                vapid_subject.trim()
            };
            match send_web_push(
                &sub.endpoint,
                &sub.keys.p256dh,
                &sub.keys.auth,
                &payload_bytes,
                subject,
                &vapid.pkcs8_der,
                enforce_web_push_allowlist,
            )
            .await
            {
                Ok(PushEndpointOutcome::Delivered) => SinglePushDispatchResult {
                    accepted: true,
                    provider_label: "Web Push",
                    status_message: "Browser push notification sent.".to_owned(),
                    ticket_id: None,
                    device_gone: false,
                    via_relay: false,
                    server_failure: None,
                    error_code: None,
                },
                Ok(PushEndpointOutcome::UnverifySubscription(status)) => SinglePushDispatchResult {
                    accepted: false,
                    provider_label: "Web Push",
                    status_message: format!("The push service no longer accepts this browser's subscription (HTTP {status}): it expired or was revoked. The device is marked as not receiving notifications; register the browser again to receive them."),
                    ticket_id: None,
                    device_gone: true,
                    via_relay: false,
                    server_failure: None,
                    error_code: Some("DeviceNotRegistered".to_owned()),
                },
                Err(err) => SinglePushDispatchResult {
                    accepted: false,
                    provider_label: "Web Push",
                    status_message: clip_text(&err.to_string(), 500),
                    ticket_id: None,
                    device_gone: false,
                    via_relay: false,
                    server_failure: Some(ServerSendingFailureScope::Server),
                    error_code: None,
                },
            }
        }
        PushTransportKind::UnifiedPush => {
            send_unified_push_to_device(msg, unified_push_ssrf_policy).await
        }
        PushTransportKind::ExpoIos | PushTransportKind::ExpoAndroid => {
            let platform = if matches!(
                classify_push_device_type(msg.device_type, msg.device_token),
                PushTransportKind::ExpoIos
            ) {
                ExpoPlatform::Ios
            } else {
                ExpoPlatform::Android
            };
            let target = ExpoPushTarget {
                to: msg.device_token.to_owned(),
                title: msg.title.to_owned(),
                body: msg.body.to_owned(),
                url: msg.url.map(str::to_owned),
                level: msg.level,
                sound_name: msg.sound_name.map(str::to_owned),
                volume: msg.volume,
                platform,
                category_id: msg.category_id.map(str::to_owned),
                data: msg.data.clone(),
            };
            send_expo_push_to_device(&target, expo_client).await
        }
    }
}

/// Sends one push to a phone, through Expo or the push relay, whichever `expo_client` is for.
async fn send_expo_push_to_device(
    target: &ExpoPushTarget,
    expo_client: &ExpoPushClient,
) -> SinglePushDispatchResult {
    let via_relay = expo_client.is_relay();
    let mut result = SinglePushDispatchResult {
        accepted: false,
        provider_label: if via_relay {
            "OneUptime Push Relay"
        } else {
            "Expo"
        },
        status_message: String::new(),
        ticket_id: None,
        device_gone: false,
        via_relay,
        server_failure: None,
        error_code: None,
    };
    if !is_expo_push_token(&target.to) {
        result.status_message =
            "This device has no valid push token. Open the mobile app on it to register it again."
                .to_owned();
        return result;
    }
    let sent = expo_client.send_batch(std::slice::from_ref(target)).await;
    let ticket = match sent.map(|tickets| tickets.into_iter().next()) {
        Ok(Some(ticket)) => ticket,
        Ok(None) => {
            result.status_message = "Push service returned no delivery ticket.".to_owned();
            result.server_failure = Some(ServerSendingFailureScope::Server);
            return result;
        }
        Err(error) => {
            result.status_message = clip_text(&scrub_expo_push_tokens(&error.to_string()), 500);
            result.server_failure = Some(match error {
                MessagingError::Provider {
                    status_code: 429, ..
                } => ServerSendingFailureScope::Throttled,
                _ => ServerSendingFailureScope::Server,
            });
            return result;
        }
    };
    result.ticket_id = ticket.id;
    if ticket.status.eq_ignore_ascii_case("ok") {
        result.accepted = true;
        result.status_message = "Push notification sent.".to_owned();
        return result;
    }
    let code = ticket.error_code.filter(|code| !code.is_empty());
    result.device_gone = code.as_deref() == Some(EXPO_DEVICE_NOT_REGISTERED);
    result.status_message = if result.device_gone {
        format!("{EXPO_DEVICE_NOT_REGISTERED_EXPLANATION} The device is marked as not receiving notifications; open the mobile app on it to register it again.")
    } else {
        let said = ticket.message.filter(|said| !said.is_empty());
        let said = said.or_else(|| code.clone()).unwrap_or_default();
        clip_text(&format!("Expo push notification failed: {said}"), 500)
    };
    // Node `getExpoRefusalOwner`: the phone's, the message's, or the server's for the rest.
    result.server_failure = match code.as_deref() {
        Some(EXPO_DEVICE_NOT_REGISTERED | "MessageRateExceeded" | "MessageTooBig") => None,
        _ => Some(ServerSendingFailureScope::Server),
    };
    result.error_code = code;
    result
}

async fn send_unified_push_to_device(
    msg: &DevicePushMessage<'_>,
    unified_push_ssrf_policy: &SsrfPolicy,
) -> SinglePushDispatchResult {
    let sub = match parse_unified_push_subscription(msg.device_token.trim()) {
        Ok(s) => s,
        Err(err) => {
            return SinglePushDispatchResult {
                accepted: false,
                provider_label: "UnifiedPush",
                status_message: format!("Invalid UnifiedPush subscription: {err}"),
                ticket_id: None,
                device_gone: false,
                via_relay: false,
                server_failure: None,
                error_code: None,
            };
        }
    };
    let icon = msg
        .icon
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_WEB_PUSH_ICON);
    let badge = msg
        .badge
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_WEB_PUSH_BADGE);
    let tag = msg
        .tag
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_WEB_PUSH_TAG);
    let mut payload = json!({
        "title": msg.title,
        "body": msg.body,
        "icon": icon,
        "badge": badge,
        "data": msg.data,
        "tag": tag,
        "requireInteraction": msg.require_interaction,
    });
    if let Some(u) = msg.url.filter(|s| !s.is_empty()) {
        payload["url"] = Value::String(u.to_owned());
    }
    let payload_bytes = payload.to_string().into_bytes();
    if let Err(err) = unified_push_ssrf_policy.validate_url(&sub.endpoint) {
        return SinglePushDispatchResult {
            accepted: false,
            provider_label: "UnifiedPush",
            status_message: clip_text(&err.to_string(), 500),
            ticket_id: None,
            device_gone: false,
            via_relay: false,
            server_failure: Some(ServerSendingFailureScope::Server),
            error_code: None,
        };
    }
    let resolved_ips = match resolve_endpoint_ips(&sub.endpoint).await {
        Ok(ips) => ips,
        Err(err) => {
            return SinglePushDispatchResult {
                accepted: false,
                provider_label: "UnifiedPush",
                status_message: clip_text(&err, 500),
                ticket_id: None,
                device_gone: false,
                via_relay: false,
                server_failure: Some(ServerSendingFailureScope::Server),
                error_code: None,
            };
        }
    };
    if let Err(err) = unified_push_ssrf_policy.validate_url_and_ips(&sub.endpoint, &resolved_ips) {
        return SinglePushDispatchResult {
            accepted: false,
            provider_label: "UnifiedPush",
            status_message: clip_text(&err.to_string(), 500),
            ticket_id: None,
            device_gone: false,
            via_relay: false,
            server_failure: Some(ServerSendingFailureScope::Server),
            error_code: None,
        };
    }
    let urgency = match msg.level {
        PushDeliveryLevel::Critical => "high",
        PushDeliveryLevel::Standard => "normal",
    };
    match send_unified_push(
        unified_push_ssrf_policy,
        &sub,
        resolved_ips,
        &payload_bytes,
        urgency,
    )
    .await
    {
        Ok(PushEndpointOutcome::Delivered) => SinglePushDispatchResult {
            accepted: true,
            provider_label: "UnifiedPush",
            status_message: "UnifiedPush notification sent.".to_owned(),
            ticket_id: None,
            device_gone: false,
            via_relay: false,
            server_failure: None,
            error_code: None,
        },
        Ok(PushEndpointOutcome::UnverifySubscription(status)) => SinglePushDispatchResult {
            accepted: false,
            provider_label: "UnifiedPush",
            status_message: format!("The UnifiedPush distributor no longer accepts this device's endpoint (HTTP {status}). The device is marked as not receiving notifications; open the mobile app on it to register it again."),
            ticket_id: None,
            device_gone: true,
            via_relay: false,
            server_failure: None,
            error_code: Some("DeviceNotRegistered".to_owned()),
        },
        Err(err) => SinglePushDispatchResult {
            accepted: false,
            provider_label: "UnifiedPush",
            status_message: clip_text(&err.to_string(), 500),
            ticket_id: None,
            device_gone: false,
            via_relay: false,
            server_failure: Some(ServerSendingFailureScope::Server),
            error_code: None,
        },
    }
}

async fn resolve_endpoint_ips(raw_url: &str) -> Result<Vec<std::net::IpAddr>, String> {
    let parsed = url::Url::parse(raw_url).map_err(|e| format!("Invalid push endpoint URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "Push endpoint URL has no host".to_owned())?;
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        return Ok(vec![ip]);
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addrs = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|e| format!("Failed to resolve push host '{bare}': {e}"))?;
    let mut ips = Vec::new();
    for addr in addrs {
        if !ips.contains(&addr.ip()) {
            ips.push(addr.ip());
        }
    }
    if ips.is_empty() {
        return Err(format!("Push host '{bare}' resolved to no IP addresses"));
    }
    Ok(ips)
}

// ============================================================================
// Dead-Device Cleanup & Expo Push Receipt Queue (#14453 Findings 3 & 5)
// ============================================================================

/// Marks `UserPush` rows matching `device_token` as unverified (`isVerified = FALSE`)
/// ONLY when the device was NOT re-registered after `sent_at` (an iPhone keeps its Expo
/// push token across reinstalls, so re-registering renews it).
///
/// Crucially matches by `"deviceToken" = $1` directly — NEVER using a correlated subquery
/// against `PushNotificationLog` (which has no `"deviceToken"` column and would unverify
/// every phone on the server!).
pub async fn deactivate_gone_push_device(
    pool: &PgPool,
    device_token: &str,
    sent_at: Option<DateTime<Utc>>,
) -> Result<u64, sqlx::Error> {
    let trimmed = device_token.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let res = if let Some(cutoff) = sent_at {
        sqlx::query(
            r#"UPDATE "UserPush"
               SET "isVerified" = FALSE,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "deviceToken" = $1
                 AND "isVerified" = TRUE
                 AND "deletedAt" IS NULL
                 AND "updatedAt" <= $2"#,
        )
        .bind(trimmed)
        .bind(cutoff)
        .execute(pool)
        .await?
    } else {
        sqlx::query(
            r#"UPDATE "UserPush"
               SET "isVerified" = FALSE,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "deviceToken" = $1
                 AND "isVerified" = TRUE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(trimmed)
        .execute(pool)
        .await?
    };
    Ok(res.rows_affected())
}

/// One pending Expo push ticket queued for receipt polling (`ExpoPushReceiptQueue`,
/// `#14453` Findings 3 & 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingExpoPushReceipt {
    pub ticket_id: String,
    pub device_token: String,
    #[serde(default)]
    pub push_log_id: Option<String>,
    #[serde(default)]
    pub user_on_call_log_timeline_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    pub sent_at_ms: i64,
    #[serde(default)]
    pub via_relay: bool,
    #[serde(default)]
    pub relay_url: Option<String>,
}

/// Appends one or more pending Expo push receipts into Valkey under [`EXPO_PUSH_PENDING_KEY`].
pub async fn enqueue_pending_expo_push_receipts(
    cache: &Arc<dyn CacheBackend>,
    entries: &[PendingExpoPushReceipt],
) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    let existing_raw = cache.get(EXPO_PUSH_PENDING_KEY).await.unwrap_or_default();
    let mut list: Vec<PendingExpoPushReceipt> = existing_raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    for entry in entries {
        if !entry.ticket_id.trim().is_empty()
            && !list.iter().any(|e| e.ticket_id == entry.ticket_id)
        {
            list.push(entry.clone());
        }
    }

    // Bound queue size defensively while preserving newest entries.
    if list.len() > 10_000 {
        let drop_count = list.len() - 10_000;
        list.drain(0..drop_count);
    }

    let serialized = serde_json::to_string(&list).map_err(|e| e.to_string())?;
    cache
        .set(
            EXPO_PUSH_PENDING_KEY,
            serialized,
            Duration::from_secs(24 * 3600),
        )
        .await
        .map_err(|e| e.to_string())
}

/// Summary of one Expo Push receipt-polling pass (`process_pending_expo_push_receipts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpoReceiptSweepSummary {
    pub checked: usize,
    pub delivered: usize,
    pub errors: usize,
    pub devices_unverified: u64,
    pub remaining: usize,
}

/// Polls Expo (or OneUptime's Push Relay `/receipts`) for every due pending ticket in
/// [`EXPO_PUSH_PENDING_KEY`], updates `PushNotificationLog`, `UserOnCallLogTimeline`,
/// deactivates `DeviceNotRegistered` devices in `UserPush` by exact `deviceToken`,
/// and reports credential errors / successes to `GlobalConfig.serverSendingHealth`
/// (`#14453` Findings 3 & 5).
///
/// With `service`, a push not delivered is written on its on-call page's notification through
/// the records' service, as Node's `recordProviderReport` writes it, so the table's hooks tell
/// the record's feed, the step's channel list and the run's chat message.
pub async fn process_pending_expo_push_receipts(
    pool: &PgPool,
    service: Option<&PgService>,
    cache: &Arc<dyn CacheBackend>,
    expo_access_token: Option<&str>,
    default_relay_url: Option<&str>,
    now: DateTime<Utc>,
    min_age_ms: i64,
) -> Result<ExpoReceiptSweepSummary, String> {
    let raw = cache.get(EXPO_PUSH_PENDING_KEY).await.unwrap_or_default();
    let all_entries: Vec<PendingExpoPushReceipt> = raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    if all_entries.is_empty() {
        return Ok(ExpoReceiptSweepSummary::default());
    }

    let now_ms = now.timestamp_millis();
    let mut keep_for_later: Vec<PendingExpoPushReceipt> = Vec::new();
    let mut due_direct: Vec<PendingExpoPushReceipt> = Vec::new();
    let mut due_by_relay: BTreeMap<String, Vec<PendingExpoPushReceipt>> = BTreeMap::new();

    for entry in all_entries {
        let age = now_ms.saturating_sub(entry.sent_at_ms);
        if age > EXPO_RECEIPT_MAX_AGE_MS {
            continue;
        }
        if age < min_age_ms {
            keep_for_later.push(entry);
            continue;
        }
        if entry.via_relay {
            let url = entry
                .relay_url
                .as_deref()
                .or(default_relay_url)
                .unwrap_or(DEFAULT_PUSH_NOTIFICATION_RELAY_URL)
                .to_owned();
            due_by_relay.entry(url).or_default().push(entry);
        } else {
            due_direct.push(entry);
        }
    }

    let mut summary = ExpoReceiptSweepSummary::default();

    if !due_direct.is_empty() {
        let client = ExpoPushClient::new(
            EXPO_DIRECT_SEND_URL,
            EXPO_DIRECT_RECEIPTS_URL,
            expo_access_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        );
        poll_and_settle_receipt_group(
            pool,
            service,
            &client,
            due_direct,
            &mut keep_for_later,
            &mut summary,
        )
        .await;
    }

    for (relay_send_url, group) in due_by_relay {
        let client = build_expo_push_client(None, Some(&relay_send_url));
        poll_and_settle_receipt_group(
            pool,
            service,
            &client,
            group,
            &mut keep_for_later,
            &mut summary,
        )
        .await;
    }

    summary.remaining = keep_for_later.len();
    if keep_for_later.is_empty() {
        let _ = cache.delete(EXPO_PUSH_PENDING_KEY).await;
    } else if let Ok(serialized) = serde_json::to_string(&keep_for_later) {
        let _ = cache
            .set(
                EXPO_PUSH_PENDING_KEY,
                serialized,
                Duration::from_secs(24 * 3600),
            )
            .await;
    }

    Ok(summary)
}

async fn poll_and_settle_receipt_group(
    pool: &PgPool,
    service: Option<&PgService>,
    client: &ExpoPushClient,
    group: Vec<PendingExpoPushReceipt>,
    keep_for_later: &mut Vec<PendingExpoPushReceipt>,
    summary: &mut ExpoReceiptSweepSummary,
) {
    let ids: Vec<String> = group.iter().map(|e| e.ticket_id.clone()).collect();
    let receipts = match client.poll_receipts(&ids).await {
        Ok(r) => r,
        // Older than receipts, or of another making: asking again would not help.
        Err(MessagingError::Provider {
            status_code: 404 | 405,
            ..
        }) if client.is_relay() => {
            tracing::warn!("The push relay (PUSH_NOTIFICATION_RELAY_URL) does not answer receipts, so whether the {} pushes it took were delivered is not known.", ids.len());
            return;
        }
        Err(err) => {
            tracing::warn!(error = %err, "Failed to poll Expo push receipts; keeping entries for next sweep");
            keep_for_later.extend(group);
            return;
        }
    };

    let receipt_map: std::collections::HashMap<&str, &crate::messaging_push::ExpoPushReceipt> =
        receipts.iter().map(|r| (r.ticket_id.as_str(), r)).collect();

    for entry in group {
        let Some(receipt) = receipt_map.get(entry.ticket_id.as_str()) else {
            // Receipt not ready yet; retry on next sweep until EXPO_RECEIPT_MAX_AGE_MS.
            keep_for_later.push(entry);
            continue;
        };
        summary.checked += 1;
        // What Apple or Google did with it, for OneUptime Health > Delivery: each receipt is
        // read once, as its entry leaves the queue.
        crate::delivery_reports::count_push_receipt(
            receipt.status.eq_ignore_ascii_case("ok"),
            receipt.error_code.as_deref(),
            entry.via_relay,
            entry.user_on_call_log_timeline_id.is_some(),
            entry.project_id.as_deref(),
        );
        if receipt.status.eq_ignore_ascii_case("ok") {
            summary.delivered += 1;
            if let Err(err) = record_server_sending_outcome(
                pool,
                &ServerSendingOutcome::success(ServerSendingChannel::Push),
            )
            .await
            {
                tracing::warn!(error = %err, "Failed recording push server sending health success");
            }
            continue;
        }

        summary.errors += 1;
        let err_code = receipt.error_code.as_deref().unwrap_or("Error");
        let status_msg = clip_text(
            &format!("Push notification was not delivered ({err_code})."),
            500,
        );

        if err_code == "DeviceNotRegistered" {
            let sent_at = DateTime::from_timestamp_millis(entry.sent_at_ms);
            match deactivate_gone_push_device(pool, &entry.device_token, sent_at).await {
                Ok(deactivated) => summary.devices_unverified += deactivated,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "Failed deactivating gone push device after DeviceNotRegistered receipt"
                    );
                }
            }
        } else if matches!(
            err_code,
            "InvalidCredentials" | "MismatchSenderId" | "InvalidProviderToken"
        ) {
            if let Err(err) = record_server_sending_outcome(
                pool,
                &ServerSendingOutcome::failure(
                    ServerSendingChannel::Push,
                    status_msg.clone(),
                    Some(err_code.to_owned()),
                ),
            )
            .await
            {
                tracing::warn!(
                    error = %err,
                    err_code,
                    "Failed recording push server sending health failure"
                );
            }
        }

        if let Some(log_id) = entry
            .push_log_id
            .as_deref()
            .and_then(|s| Uuid::try_parse(s).ok())
        {
            if let Err(err) = sqlx::query(
                r#"UPDATE "PushNotificationLog"
                   SET "status" = 'Error',
                       "statusMessage" = $2,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(log_id)
            .bind(&status_msg)
            .execute(pool)
            .await
            {
                tracing::warn!(
                    error = %err,
                    push_log_id = %log_id,
                    "Failed updating PushNotificationLog after Expo error receipt"
                );
            }
        }

        if let (Some(tl_id), Some(service)) = (
            entry
                .user_on_call_log_timeline_id
                .as_deref()
                .and_then(|s| Uuid::try_parse(s).ok()),
            service,
        ) {
            if let Err(err) = record_provider_report(
                service,
                tl_id,
                "Error",
                &status_msg,
                &PROVIDER_REPORT_MOVES_ON_FROM[..2],
            )
            .await
            {
                tracing::warn!(error = %err, "Could not write an undelivered push on its on-call notification");
            }
        } else if let Some(tl_id) = entry
            .user_on_call_log_timeline_id
            .as_deref()
            .and_then(|s| Uuid::try_parse(s).ok())
        {
            if let Err(err) = sqlx::query(
                r#"UPDATE "UserOnCallLogTimeline"
                   SET "status" = 'Error',
                       "statusMessage" = $2,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "deletedAt" IS NULL
                     AND "status" IN ('Sending', 'Sent')"#,
            )
            .bind(tl_id)
            .bind(&status_msg)
            .execute(pool)
            .await
            {
                tracing::warn!(
                    error = %err,
                    timeline_id = %tl_id,
                    "Failed updating UserOnCallLogTimeline after Expo error receipt"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messaging_push::build_vapid_authorization;
    use axum::routing::post;
    use axum::{Json, Router};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[test]
    fn generated_vapid_key_pair_round_trips_and_signs_valid_vapid_header(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let generated = generate_vapid_key_pair()?;
        let reloaded = vapid_key_pair_from_b64url(&generated.public_key, &generated.private_key)?;
        assert_eq!(reloaded.public_key, generated.public_key);
        let header = build_vapid_authorization(
            "https://fcm.googleapis.com/fcm/send/abc",
            DEFAULT_VAPID_SUBJECT,
            &reloaded.pkcs8_der,
            1_700_000_000,
        )?;
        assert!(header.starts_with("vapid t="));
        assert!(header.ends_with(&format!(", k={}", generated.public_key)));
        Ok(())
    }

    #[test]
    fn relay_url_is_used_when_expo_access_token_is_absent() {
        let client = build_expo_push_client(None, None);
        assert!(client.is_relay());
        assert_eq!(client.send_url, DEFAULT_PUSH_NOTIFICATION_RELAY_URL);
        assert_eq!(
            client.receipts_url,
            "https://oneuptime.com/api/notification/push-relay/receipts"
        );
        assert!(client.access_token.is_none());

        let direct = build_expo_push_client(Some("expo-tok-1"), None);
        assert!(!direct.is_relay());
        assert_eq!(direct.send_url, EXPO_DIRECT_SEND_URL);
        assert_eq!(direct.receipts_url, EXPO_DIRECT_RECEIPTS_URL);
        assert_eq!(direct.access_token.as_deref(), Some("expo-tok-1"));
    }

    #[test]
    fn critical_alert_sound_list_matches_mobile_app() {
        for sound in [
            "default",
            "klaxon",
            "siren",
            "digital",
            "smoke_alarm",
            "rising",
        ] {
            assert!(is_valid_critical_alert_sound(sound));
        }
        assert!(!is_valid_critical_alert_sound("alarm"));
        assert!(!is_valid_critical_alert_sound("chime"));
        assert!(!is_valid_critical_alert_sound("urgent"));
    }

    #[tokio::test]
    async fn vapid_mismatch_unified_push_detection_dns_and_receipt_queue_bounds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Invalid VAPID private key base64url & mismatched public/private key pair
        let pair_a = generate_vapid_key_pair()?;
        let pair_b = generate_vapid_key_pair()?;
        assert!(vapid_key_pair_from_b64url(&pair_a.public_key, "!!!not-base64!!!").is_err());
        assert!(
            vapid_key_pair_from_b64url(&pair_a.public_key, &pair_b.private_key)
                .is_err_and(|e| e.to_string().contains("failed P-256 validation"))
        );

        // classify_push_device_type for UnifiedPush explicit type, WebPush JSON fallback, and unknown JSON fallback
        let up_sub = serde_json::json!({
            "endpoint": "https://ntfy.example.com/up/abc",
            "keys": { "p256dh": pair_a.public_key, "auth": "AAAAAAAAAAAAAAAAAAAAAA" }
        })
        .to_string();
        assert_eq!(
            classify_push_device_type(Some("unified_push"), &up_sub),
            PushTransportKind::UnifiedPush
        );
        assert_eq!(
            classify_push_device_type(None, &up_sub),
            PushTransportKind::WebPush
        );
        assert_eq!(
            classify_push_device_type(None, r#"{"endpoint":"https://ntfy.example.com/up/abc"}"#),
            PushTransportKind::ExpoAndroid
        );

        // resolve_endpoint_ips for localhost & nonexistent host
        let ips = resolve_endpoint_ips("http://localhost:8080/push").await?;
        assert!(!ips.is_empty());
        assert!(
            resolve_endpoint_ips("https://nonexistent.invalid.oneuptime.test/push")
                .await
                .is_err()
        );

        // enqueue_pending_expo_push_receipts enforces 10,000 cap
        let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
        let mut entries = Vec::with_capacity(10_005);
        for i in 0..10_005 {
            entries.push(PendingExpoPushReceipt {
                ticket_id: format!("t-{i}"),
                device_token: "ExponentPushToken[x]".to_owned(),
                project_id: None,
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                user_id: None,
                sent_at_ms: 1,
                via_relay: false,
                relay_url: None,
            });
        }
        enqueue_pending_expo_push_receipts(&cache, &entries).await?;
        let raw = cache
            .get(EXPO_PUSH_PENDING_KEY)
            .await?
            .ok_or("expected cached queue")?;
        let kept: Vec<PendingExpoPushReceipt> = serde_json::from_str(&raw)?;
        assert_eq!(kept.len(), 10_000);

        // UnifiedPush DNS failure & SSRF IP refusal in send_unified_push_to_device
        let pair_up = generate_vapid_key_pair()?;
        let bad_dns_token = json!({
            "endpoint": "https://nonexistent.invalid.oneuptime.test/up",
            "keys": { "p256dh": pair_up.public_key, "auth": "AAAAAAAAAAAAAAAAAAAAAA" }
        })
        .to_string();
        let up_msg_dns = DevicePushMessage {
            device_token: &bad_dns_token,
            device_type: Some("unified_push"),
            title: "Alert",
            body: "Down",
            data: BTreeMap::new(),
            url: Some("https://app.test/1"),
            tag: Some("t1"),
            icon: None,
            badge: None,
            level: PushDeliveryLevel::Critical,
            category_id: None,
            sound_name: None,
            volume: None,
            require_interaction: true,
        };
        let up_dns_res = send_unified_push_to_device(&up_msg_dns, &SsrfPolicy::default()).await;
        assert!(!up_dns_res.accepted);
        assert!(up_dns_res.server_failure.is_some());

        let local_token = json!({
            "endpoint": "https://localhost/up",
            "keys": { "p256dh": pair_up.public_key, "auth": "AAAAAAAAAAAAAAAAAAAAAA" }
        })
        .to_string();
        let up_msg_ssrf = DevicePushMessage {
            device_token: &local_token,
            ..up_msg_dns
        };
        let up_ssrf_res = send_unified_push_to_device(&up_msg_ssrf, &SsrfPolicy::default()).await;
        assert!(!up_ssrf_res.accepted);
        assert!(up_ssrf_res.server_failure.is_some());

        // Live-PG receipt settlement (DeviceNotRegistered + InvalidCredentials + record_provider_report + SQL fallback)
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

        let mock_expo = Router::new().route(
            "/receipts",
            post(|| async {
                Json(json!({
                    "data": {
                        "t-gone": { "status": "error", "message": "gone", "details": { "error": "DeviceNotRegistered" } },
                        "t-cred": { "status": "error", "message": "bad cred", "details": { "error": "InvalidCredentials" } }
                    }
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_expo).await;
        });

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let log_id_1 = Uuid::new_v4();
        let log_id_2 = Uuid::new_v4();
        let tl_id_1 = Uuid::new_v4();
        let tl_id_2 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'PushF1', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("pf1-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Push User', 'pf1@test.example', $2, NOW(), NOW(), 1)"#,
        )
        .bind(user_id)
        .bind(format!("pu-{}", user_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken", "deviceName", "deviceType", "isVerified", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'ExponentPushToken[gone-f1]', 'Phone', 'Expo', TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        for lid in [log_id_1, log_id_2] {
            sqlx::query(
                r#"INSERT INTO "PushNotificationLog" ("_id", "projectId", "title", "body", "deviceName", "deviceType", "status", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'T', 'B', 'Phone', 'Expo', 'Sent', NOW(), NOW(), 1)"#,
            )
            .bind(lid)
            .bind(project_id)
            .execute(&pool)
            .await?;
        }

        let expo_client = ExpoPushClient::new(
            format!("{base}/send"),
            format!("{base}/receipts"),
            Some("tok".to_owned()),
        );
        let due_1 = vec![PendingExpoPushReceipt {
            ticket_id: "t-gone".to_owned(),
            device_token: "ExponentPushToken[gone-f1]".to_owned(),
            project_id: Some(project_id.to_string()),
            push_log_id: Some(log_id_1.to_string()),
            user_on_call_log_timeline_id: Some(tl_id_1.to_string()),
            user_id: Some(user_id.to_string()),
            sent_at_ms: Utc::now().timestamp_millis(),
            via_relay: false,
            relay_url: None,
        }];
        let mut keep = Vec::new();
        let mut summary = ExpoReceiptSweepSummary::default();
        poll_and_settle_receipt_group(
            &pool,
            Some(&service),
            &expo_client,
            due_1,
            &mut keep,
            &mut summary,
        )
        .await;
        assert_eq!(summary.errors, 1);
        assert_eq!(summary.devices_unverified, 1);

        // Second pass with service = None to exercise the direct SQL UserOnCallLogTimeline fallback + InvalidCredentials health failure
        let due_2 = vec![PendingExpoPushReceipt {
            ticket_id: "t-cred".to_owned(),
            device_token: "ExponentPushToken[cred-f1]".to_owned(),
            project_id: Some(project_id.to_string()),
            push_log_id: Some(log_id_2.to_string()),
            user_on_call_log_timeline_id: Some(tl_id_2.to_string()),
            user_id: Some(user_id.to_string()),
            sent_at_ms: Utc::now().timestamp_millis(),
            via_relay: false,
            relay_url: None,
        }];
        poll_and_settle_receipt_group(&pool, None, &expo_client, due_2, &mut keep, &mut summary)
            .await;
        assert_eq!(summary.errors, 2);

        // InstanceVapidKey empty/corrupt row keyed at Uuid::nil() exercises both pool and service error paths
        sqlx::query(
            r#"INSERT INTO "InstanceVapidKey" ("_id", "publicKey", "privateKey", "createdAt", "updatedAt", "version")
               VALUES ($1, '', '', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        assert!(load_or_create_vapid_keys_with_pool(
            &pool,
            None,
            None,
            |s| Ok(s.to_owned()),
            |s| Ok(s.to_owned()),
        )
        .await
        .is_err());
        assert!(load_or_create_vapid_keys_via_service(&service, None, None)
            .await
            .is_err());

        srv.abort();
        Ok(())
    }
}
