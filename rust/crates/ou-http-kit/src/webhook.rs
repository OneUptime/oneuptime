//! Webhook HMAC signing and constant-time verification matching
//! `SignedWebhookPost.ts`, `IncomingRequestSignature.ts`, and `StandardWebhookSignature.ts`.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq;

/// Default replay-window tolerance (`±300s`, 5 minutes).
pub const DEFAULT_TIMESTAMP_TOLERANCE_SECS: i64 = 300;
/// Maximum signature digests checked per inbound header (`MAX_DIGESTS_PER_SIGNATURE`).
pub const MAX_DIGESTS_PER_SIGNATURE: usize = 5;

fn hmac_sha256_bytes(secret: &[u8], payload: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if secret.len() > 64 {
        let hashed = Sha256::digest(secret);
        block[..32].copy_from_slice(&hashed);
    } else {
        block[..secret.len()].copy_from_slice(secret);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block[i];
        opad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(payload);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

fn ct_eq_hex(presented_hex: &str, expected_bytes: &[u8; 32]) -> bool {
    let Ok(presented) = hex::decode(presented_hex.trim()) else {
        return false;
    };
    presented.len() == expected_bytes.len() && bool::from(presented.ct_eq(expected_bytes))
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

/// Signs a timestamped `t=<unix>,v1=<hex>` payload (OneUptime / Stripe scheme).
pub fn sign_timestamped_v1(secret: &str, timestamp_secs: i64, raw_body: &[u8]) -> String {
    let mut msg = format!("{timestamp_secs}.").into_bytes();
    msg.extend_from_slice(raw_body);
    let sig = hex::encode(hmac_sha256_bytes(secret.as_bytes(), &msg));
    format!("t={timestamp_secs},v1={sig}")
}

/// Verifies a timestamped `t=<unix>,v1=<hex>` header (OneUptime / Stripe scheme)
/// within `±tolerance_secs` of `now_secs`.
pub fn verify_timestamped_v1(
    secret: &str,
    raw_body: &[u8],
    header: &str,
    now_secs: i64,
    tolerance_secs: i64,
) -> bool {
    let mut ts: Option<i64> = None;
    let mut sigs: Vec<&str> = Vec::new();
    for part in header.split(',') {
        let trimmed = part.trim();
        if let Some(t_val) = trimmed.strip_prefix("t=") {
            ts = t_val.parse::<i64>().ok();
        } else if let Some(v1) = trimmed.strip_prefix("v1=") {
            if sigs.len() < MAX_DIGESTS_PER_SIGNATURE {
                sigs.push(v1);
            }
        }
    }
    let Some(timestamp) = ts else {
        return false;
    };
    if (now_secs - timestamp).abs() > tolerance_secs || sigs.is_empty() {
        return false;
    }
    let mut msg = format!("{timestamp}.").into_bytes();
    msg.extend_from_slice(raw_body);
    let expected = hmac_sha256_bytes(secret.as_bytes(), &msg);
    sigs.into_iter().any(|cand| ct_eq_hex(cand, &expected))
}

/// Verifies Slack `X-Slack-Signature: v0=<hex>` + `X-Slack-Request-Timestamp` over `v0:<t>:<body>`.
pub fn verify_slack_signature(
    secret: &str,
    raw_body: &[u8],
    timestamp_header: &str,
    signature_header: &str,
    now_secs: i64,
    tolerance_secs: i64,
) -> bool {
    let Ok(ts) = timestamp_header.trim().parse::<i64>() else {
        return false;
    };
    if (now_secs - ts).abs() > tolerance_secs {
        return false;
    }
    let Some(hex_part) = signature_header.trim().strip_prefix("v0=") else {
        return false;
    };
    let mut msg = format!("v0:{ts}:").into_bytes();
    msg.extend_from_slice(raw_body);
    let expected = hmac_sha256_bytes(secret.as_bytes(), &msg);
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
    if (now_secs - ts).abs() > tolerance_secs {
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
                if decoded.len() == expected.len() && bool::from(decoded.ct_eq(&expected)) {
                    return true;
                }
            }
        }
    }
    false
}
