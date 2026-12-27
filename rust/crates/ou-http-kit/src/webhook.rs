//! Webhook HMAC signing and constant-time verification matching
//! `SignedWebhookPost.ts`, `IncomingRequestSignature.ts`, and `StandardWebhookSignature.ts`.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_crypto::{constant_time_eq_bytes, constant_time_eq_hex_digest, hmac_sha256_bytes};

/// Default replay-window tolerance (`±300s`, 5 minutes).
pub const DEFAULT_TIMESTAMP_TOLERANCE_SECS: i64 = 300;
/// Maximum signature digests checked per inbound header (`MAX_DIGESTS_PER_SIGNATURE`).
pub const MAX_DIGESTS_PER_SIGNATURE: usize = 5;

/// Returns `true` when `timestamp_secs` is within `±tolerance_secs` of `now_secs`,
/// using overflow-proof unsigned distance (`abs_diff`). A negative `tolerance_secs`
/// always returns `false`.
pub fn is_within_timestamp_tolerance(
    now_secs: i64,
    timestamp_secs: i64,
    tolerance_secs: i64,
) -> bool {
    let Ok(max_skew) = u64::try_from(tolerance_secs) else {
        return false;
    };
    now_secs.abs_diff(timestamp_secs) <= max_skew
}

fn ct_eq_hex(presented_hex: &str, expected_bytes: &[u8; 32]) -> bool {
    constant_time_eq_hex_digest(presented_hex, expected_bytes)
}

/// Signs an outbound OneUptime webhook payload as `sha256=<hex>` (`X-OneUptime-Signature`).
pub fn sign_oneuptime_webhook(secret: &str, raw_body: &[u8]) -> String {
    format!(
        "sha256={}",
        hex::encode(hmac_sha256_bytes(secret.as_bytes(), raw_body))
    )
}

/// Verifies `sha256=<hex>` header (OneUptime outbound webhook or GitHub `X-Hub-Signature-256`).
pub fn verify_sha256_signature(secret: &str, raw_body: &[u8], header: &str) -> bool {
    let Some(hex_part) = header.trim().strip_prefix("sha256=") else {
        return false;
    };
    let expected = hmac_sha256_bytes(secret.as_bytes(), raw_body);
    ct_eq_hex(hex_part, &expected)
}

/// Verifies Standard Webhooks / Svix signature (`v1,<base64>` space-separated entries)
/// with optional `whsec_` prefix stripping (`StandardWebhookSignature.ts`).
pub fn verify_standard_webhook(
    secret: &str,
    webhook_id: &str,
    timestamp_header: &str,
    signature_header: &str,
    raw_body: &[u8],
    now_secs: i64,
    tolerance_secs: i64,
) -> bool {
    let Ok(ts) = timestamp_header.trim().parse::<i64>() else {
        return false;
    };
    if !is_within_timestamp_tolerance(now_secs, ts, tolerance_secs) {
        return false;
    }
    let key_b64 = secret.strip_prefix("whsec_").unwrap_or(secret);
    let Ok(key_bytes) = STANDARD.decode(key_b64) else {
        return false;
    };
    if !(16..=512).contains(&key_bytes.len()) {
        return false;
    }
    let mut msg = format!("{webhook_id}.{ts}.").into_bytes();
    msg.extend_from_slice(raw_body);
    let expected = hmac_sha256_bytes(&key_bytes, &msg);

    for token in signature_header
        .split_whitespace()
        .take(MAX_DIGESTS_PER_SIGNATURE)
    {
        if let Some(b64_sig) = token.strip_prefix("v1,") {
            if let Ok(decoded) = STANDARD.decode(b64_sig) {
                if constant_time_eq_bytes(&decoded, &expected) {
                    return true;
                }
            }
        }
    }
    false
}
