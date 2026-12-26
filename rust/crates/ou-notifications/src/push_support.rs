//! Browser Web Push (VAPID), UnifiedPush, Expo Push + OneUptime Relay routing,
//! `InstanceVapidKey` persistence, dead-device cleanup (`DeviceNotRegistered`),
//! and Expo Push receipt polling (`#14453` Findings 1–6).

use std::collections::BTreeMap;
use std::sync::Arc;

use aws_lc_rs::encoding::AsBigEndian;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_http_kit::SsrfPolicy;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

use crate::another_try::AnotherTry;
use crate::email_log::clip_text;
use crate::installation_brand::installation_brand;
use crate::messaging_push::{
    is_expo_push_token, parse_unified_push_subscription, scrub_expo_push_tokens, send_unified_push,
    send_web_push, ExpoPlatform, ExpoPushClient, ExpoPushTarget, MessagingError, PushDeliveryLevel,
    PushEndpointOutcome, EXPO_DEVICE_NOT_REGISTERED, EXPO_DEVICE_NOT_REGISTERED_EXPLANATION,
};
use crate::sending_health::{
    ServerSendingChannel, ServerSendingFailureScope, ServerSendingOutcome,
};
use crate::smtp_egress::SystemResolver;
use crate::webhook_address::{mask_webhook_address_in, WEBHOOK_ADDRESS_MASK};
use crate::webhook_target::allowed_webhook_target;

/// Default OneUptime push relay send URL used by self-hosted servers when
/// `EXPO_ACCESS_TOKEN` is not configured (`EnvironmentConfig.ts:3046-3048`).
pub const DEFAULT_PUSH_NOTIFICATION_RELAY_URL: &str =
    "https://oneuptime.com/api/notification/push-relay/send";

/// Direct Expo Push API send endpoint (used when `EXPO_ACCESS_TOKEN` is set).
pub const EXPO_DIRECT_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";

/// Direct Expo Push API receipts endpoint (used when `EXPO_ACCESS_TOKEN` is set).
pub const EXPO_DIRECT_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

/// Where the cache has the pushes whose receipts are still to be read
/// ([`push_receipts`](crate::push_receipts)). The key and what is in it are the Node release's, so
/// that what is open at an update is still read.
pub const EXPO_PUSH_PENDING_KEY: &str = "expo-push-receipts:pending";

/// What a page's notification says once a push service took it (`OnCallSentLine.ts`): the
/// Dashboard reads the line back to say it in the reader's language.
const PUSH_NOTIFICATION_SENT_MESSAGE: &str = "Push notification sent successfully";

/// Where the browsers' push services can reach whoever runs this server, which every browser push
/// says: `VAPID_SUBJECT`, or the server's own address, `https://` and `HOST` (Node's
/// `VapidSubject`).
pub fn vapid_subject(env: &EnvSource) -> String {
    env.get_non_empty("VAPID_SUBJECT").unwrap_or_else(|| {
        let host = env.get_non_empty("HOST");
        format!("https://{}", host.as_deref().unwrap_or("localhost"))
    })
}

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
    // Two keys that are no pair do not load together.
    let no_pair =
        || MessagingError::Validation("VAPID public key does not match private key".to_owned());
    let parsed = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8_der)
        .map_err(|_| no_pair())?;
    if parsed.public_key().as_ref() != raw_pub.as_slice() {
        return Err(no_pair());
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
        .map_err(|e: DbError| MessagingError::NotReached(e.to_string()))?;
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
        r#"INSERT INTO "InstanceVapidKey" ("_id", "publicKey", "privateKey", "version", "createdAt", "updatedAt",
               "createdByActorType")
           VALUES ($1, $2, $3, 1, NOW(), NOW(), 'System')
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .bind(&made.public_key)
    .bind(&encrypted_priv)
    .execute(pool)
    .await
    .map_err(|e| MessagingError::NotReached(e.to_string()))?;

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
    .map_err(|e| MessagingError::NotReached(e.to_string()))?;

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
    /// Whether a push that did not go is worth another try.
    pub another_try: AnotherTry,
}

impl SinglePushDispatchResult {
    /// The push went out through `provider_label`.
    fn taken(provider_label: &'static str, status_message: &str) -> Self {
        Self {
            accepted: true,
            ..Self::refused(provider_label, status_message.to_owned())
        }
    }

    /// The push did not go, for its device's or its message's sake.
    fn refused(provider_label: &'static str, status_message: String) -> Self {
        Self {
            accepted: false,
            provider_label,
            status_message,
            ticket_id: None,
            device_gone: false,
            via_relay: false,
            server_failure: None,
            error_code: None,
            another_try: AnotherTry::Never,
        }
    }

    /// The push did not go: the server cannot send it, or was not answered.
    fn failed(provider_label: &'static str, why: &str, another_try: AnotherTry) -> Self {
        Self {
            server_failure: Some(ServerSendingFailureScope::Server),
            another_try,
            ..Self::refused(provider_label, why.to_owned())
        }
    }

    /// The push did not go to a browser: the server's keys for it could not be read.
    pub fn without_browser_keys(error: &MessagingError) -> Self {
        let why = format!("Could not read this server's keys for browser push: {error}");
        Self::failed("Web Push", &clip_text(&why, 500), error.another_try())
    }

    /// The device takes no more pushes at this address.
    fn device_is_gone(provider_label: &'static str, status_message: String) -> Self {
        Self {
            device_gone: true,
            error_code: Some(EXPO_DEVICE_NOT_REGISTERED.to_owned()),
            ..Self::refused(provider_label, status_message)
        }
    }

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

/// The shortest part of a device's address that is taken for the secret in it.
const SHORTEST_ADDRESS_SECRET: usize = 12;

/// `text` without the address that pushes to the browser or the UnifiedPush phone with this
/// `device_token` go to, which is its owner's secret: an error can quote the whole of it, and a
/// push service the long part that stands for the device.
fn without_device_address(text: &str, device_token: &str) -> String {
    let subscription: Value = serde_json::from_str(device_token.trim()).unwrap_or(Value::Null);
    let address = subscription.get("endpoint").and_then(Value::as_str);
    let address = address.unwrap_or_default();
    let mut said = mask_webhook_address_in(text, address);
    let Ok(url) = Url::parse(address.trim()) else {
        return said;
    };
    let in_query = url.query().unwrap_or_default().split(['&', '=']);
    for part in url.path().split('/').chain(in_query) {
        let is_a_word = part.bytes().all(|byte| byte.is_ascii_lowercase());
        if part.len() >= SHORTEST_ADDRESS_SECRET && !is_a_word {
            let decoded = percent_decode_str(part).decode_utf8_lossy();
            said = said
                .replace(part, WEBHOOK_ADDRESS_MASK)
                .replace(decoded.as_ref(), WEBHOOK_ADDRESS_MASK);
        }
    }
    said
}

/// Sends a push notification to one registered device, and says what became of it. The message
/// never has the address of the device: it is kept in logs that a whole project reads.
pub async fn send_push_to_device(
    msg: &DevicePushMessage<'_>,
    expo_client: &ExpoPushClient,
    vapid_keys: Option<&VapidKeyPair>,
    vapid_subject: &str,
    enforce_web_push_allowlist: bool,
    unified_push_ssrf_policy: &SsrfPolicy,
) -> SinglePushDispatchResult {
    let mut result = send_through_its_service(
        msg,
        expo_client,
        vapid_keys,
        vapid_subject,
        enforce_web_push_allowlist,
        unified_push_ssrf_policy,
    )
    .await;
    let said = without_device_address(&result.status_message, msg.device_token);
    result.status_message = clip_text(&said, 500);
    result
}

/// Sends a push through what its device receives them by: Browser Web Push (RFC 8291 + VAPID),
/// UnifiedPush (RFC 8291), or Expo Push (direct or OneUptime Relay), according to
/// `UserPush.deviceType` (`#14453` Findings 1, 2, 3).
async fn send_through_its_service(
    msg: &DevicePushMessage<'_>,
    expo_client: &ExpoPushClient,
    vapid_keys: Option<&VapidKeyPair>,
    vapid_subject: &str,
    enforce_web_push_allowlist: bool,
    unified_push_ssrf_policy: &SsrfPolicy,
) -> SinglePushDispatchResult {
    let brand = installation_brand();
    let msg = &DevicePushMessage {
        title: &brand.text(msg.title),
        body: &brand.text(msg.body),
        icon: brand.push_icon(msg.icon),
        ..msg.clone()
    };
    match classify_push_device_type(msg.device_type, msg.device_token) {
        PushTransportKind::WebPush => {
            let Some(vapid) = vapid_keys else {
                return SinglePushDispatchResult::failed(
                    "Web Push",
                    "Browser push notifications are not configured (missing VAPID keys).",
                    AnotherTry::Never,
                );
            };
            let sub: BrowserPushSubscription = match serde_json::from_str(msg.device_token.trim()) {
                Ok(s) => s,
                Err(_) => {
                    return SinglePushDispatchResult::refused(
                        "Web Push",
                        "This browser's push subscription cannot be read. Register the browser again to receive notifications.".to_owned(),
                    );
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
            match send_web_push(
                &sub.endpoint,
                &sub.keys.p256dh,
                &sub.keys.auth,
                &payload_bytes,
                vapid_subject,
                &vapid.pkcs8_der,
                enforce_web_push_allowlist,
            )
            .await
            {
                Ok(PushEndpointOutcome::Delivered) => {
                    SinglePushDispatchResult::taken("Web Push", PUSH_NOTIFICATION_SENT_MESSAGE)
                }
                Ok(PushEndpointOutcome::UnverifySubscription(status)) => SinglePushDispatchResult::device_is_gone(
                    "Web Push",
                    format!("The push service no longer accepts this browser's subscription (HTTP {status}): it expired or was revoked. The device is marked as not receiving notifications; register the browser again to receive them."),
                ),
                Err(err) => SinglePushDispatchResult::failed("Web Push", &err.to_string(), err.another_try()),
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
    let label = if via_relay {
        "OneUptime Push Relay"
    } else {
        "Expo"
    };
    let mut result = SinglePushDispatchResult {
        via_relay,
        ..SinglePushDispatchResult::refused(label, String::new())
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
            result.another_try = AnotherTry::Seldom;
            return result;
        }
        Err(error) => {
            result.another_try = error.another_try();
            let is_busy = matches!(
                error,
                MessagingError::Provider {
                    status_code: 429,
                    ..
                }
            );
            let mut said = scrub_expo_push_tokens(&error.to_string());
            if is_busy {
                said = format!(
                    "{} was too busy to take the push: {said}",
                    result.provider_label
                );
            }
            result.status_message = clip_text(&said, 500);
            result.server_failure = Some(if is_busy {
                ServerSendingFailureScope::Throttled
            } else {
                ServerSendingFailureScope::Server
            });
            return result;
        }
    };
    result.ticket_id = ticket.id;
    if ticket.status.eq_ignore_ascii_case("ok") {
        result.accepted = true;
        result.status_message = PUSH_NOTIFICATION_SENT_MESSAGE.to_owned();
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
    // Too many pushes to this one phone in a short time.
    result.another_try = AnotherTry::soon_if(code.as_deref() == Some("MessageRateExceeded"));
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
            return SinglePushDispatchResult::refused(
                "UnifiedPush",
                format!("Invalid UnifiedPush subscription: {err}"),
            );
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
    let checked = allowed_webhook_target(
        unified_push_ssrf_policy,
        &SystemResolver,
        "UnifiedPush endpoint URL",
        &sub.endpoint,
    );
    let resolved_ips = match checked.await {
        Ok((_, addresses)) => addresses,
        Err(refusal) => {
            return SinglePushDispatchResult::failed(
                "UnifiedPush",
                &refusal.words,
                refusal.another_try(),
            );
        }
    };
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
        Ok(PushEndpointOutcome::Delivered) => {
            SinglePushDispatchResult::taken("UnifiedPush", PUSH_NOTIFICATION_SENT_MESSAGE)
        }
        Ok(PushEndpointOutcome::UnverifySubscription(status)) => SinglePushDispatchResult::device_is_gone(
            "UnifiedPush",
            format!("The UnifiedPush distributor no longer accepts this device's endpoint (HTTP {status}). The device is marked as not receiving notifications; open the mobile app on it to register it again."),
        ),
        Err(err) => {
            SinglePushDispatchResult::failed("UnifiedPush", &err.to_string(), err.another_try())
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messaging_push::build_vapid_authorization;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    /// The push services of the browsers write to whoever runs the server.
    #[test]
    fn a_push_names_the_servers_own_address_unless_vapid_subject_says_another() {
        for (pairs, subject) in [
            (
                vec![("HOST", "oneuptime.example.com")],
                "https://oneuptime.example.com",
            ),
            (
                vec![("HOST", "192.0.2.10:8443"), ("VAPID_SUBJECT", " ")],
                "https://192.0.2.10:8443",
            ),
            (
                vec![
                    ("HOST", "oneuptime.example.com"),
                    ("VAPID_SUBJECT", " mailto:ops@example.com "),
                ],
                "mailto:ops@example.com",
            ),
            (vec![], "https://localhost"),
        ] {
            assert_eq!(
                vapid_subject(&EnvSource::from_pairs(pairs.clone())),
                subject,
                "{pairs:?}"
            );
        }
    }

    #[test]
    fn generated_vapid_key_pair_round_trips_and_signs_valid_vapid_header(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let generated = generate_vapid_key_pair()?;
        let reloaded = vapid_key_pair_from_b64url(&generated.public_key, &generated.private_key)?;
        assert_eq!(reloaded.public_key, generated.public_key);
        let header = build_vapid_authorization(
            "https://fcm.googleapis.com/fcm/send/abc",
            "https://oneuptime.example.com",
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
    async fn vapid_mismatch_unified_push_detection_and_dns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Invalid VAPID private key base64url & mismatched public/private key pair
        let pair_a = generate_vapid_key_pair()?;
        let pair_b = generate_vapid_key_pair()?;
        assert!(vapid_key_pair_from_b64url(&pair_a.public_key, "!!!not-base64!!!").is_err());
        assert!(
            vapid_key_pair_from_b64url(&pair_a.public_key, &pair_b.private_key)
                .is_err_and(|e| e.to_string().contains("does not match private key"))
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
        assert_eq!(
            up_dns_res.status_message,
            "UnifiedPush endpoint URL hostname could not be resolved via DNS."
        );
        // A stranger's network is not told of (#17279).
        let hidden = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        assert_eq!(
            send_unified_push_to_device(&up_msg_dns, &hidden)
                .await
                .status_message,
            "UnifiedPush endpoint URL could not be reached."
        );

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

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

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
        Ok(())
    }
}
