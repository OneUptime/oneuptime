//! Visitor marketing attribution sanitization, cookie parsing, and email
//! normalization/hashing matching Node's `Common/Types/Marketing/Attribution.ts`
//! and `Common/Server/Utils/Attribution.ts` (#14045).
//!
//! All sanitization uses strict allow-lists and a 500-character UTF-16 value cap
//! (`MAX_ATTRIBUTION_VALUE_LENGTH`) so unauthenticated signup forms and cookies
//! cannot inject arbitrary keys or unbounded payloads into `User` rows.

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// Maximum UTF-16 code-unit length of any stored attribution value
/// (`MaxAttributionValueLength = 500`).
pub const MAX_ATTRIBUTION_VALUE_LENGTH: usize = 500;

/// Cookie set by the sign-in/sign-up buttons before redirecting to Google or
/// Microsoft (`SignInAttributionCookieName`).
pub const SIGN_IN_ATTRIBUTION_COOKIE_NAME: &str = "oneuptime-sign-in-attribution";

/// Path scope for the sign-in attribution cookie (`SignInAttributionCookiePath`).
pub const SIGN_IN_ATTRIBUTION_COOKIE_PATH: &str = "/identity";

/// Allowlisted ad-platform click ID keys (`AdClickIdKeys`).
pub const AD_CLICK_ID_KEYS: [&str; 8] = [
    "gclid",
    "wbraid",
    "gbraid",
    "fbclid",
    "msclkid",
    "li_fat_id",
    "twclid",
    "rdt_cid",
];

/// Mapping of URL snake_case UTM/Google-Ads keys to camelCase `User` column
/// names (`UtmWireKeyToPropertyKey`).
pub const UTM_WIRE_TO_PROPERTY: [(&str, &str); 11] = [
    ("utm_source", "utmSource"),
    ("utm_medium", "utmMedium"),
    ("utm_campaign", "utmCampaign"),
    ("utm_term", "utmTerm"),
    ("utm_content", "utmContent"),
    ("utm_id", "utmId"),
    ("utm_source_platform", "utmSourcePlatform"),
    ("utm_creative_format", "utmCreativeFormat"),
    ("utm_marketing_tactic", "utmMarketingTactic"),
    ("gad_source", "gadSource"),
    ("gad_campaignid", "gadCampaignId"),
];

/// Allowlisted string keys inside `firstTouchAttribution` (`FirstTouchStringKeys`).
pub const FIRST_TOUCH_STRING_KEYS: [&str; 14] = [
    "utmSource",
    "utmMedium",
    "utmCampaign",
    "utmTerm",
    "utmContent",
    "utmId",
    "utmSourcePlatform",
    "utmCreativeFormat",
    "utmMarketingTactic",
    "gadSource",
    "gadCampaignId",
    "landingUrl",
    "referrer",
    "timestamp",
];

/// Slices `input` to at most `max_utf16` UTF-16 code units, matching JavaScript
/// `String.prototype.slice(0, max_utf16)` (without trimming).
fn slice_utf16(input: &str, max_utf16: usize) -> String {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in input.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    input[..end].to_string()
}

/// Sanitizes a single JSON value as a bounded non-empty string, matching
/// Node's `sanitizeStringValue` (also unwrapping typed `{ value: "..." }` if present).
fn sanitize_string_value(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.is_empty() => Some(slice_utf16(s, MAX_ATTRIBUTION_VALUE_LENGTH)),
        Value::Number(n) => {
            let text = n.to_string();
            (!text.is_empty()).then(|| slice_utf16(&text, MAX_ATTRIBUTION_VALUE_LENGTH))
        }
        Value::Object(obj) => match obj.get("value") {
            Some(Value::String(s)) if !s.is_empty() => {
                Some(slice_utf16(s, MAX_ATTRIBUTION_VALUE_LENGTH))
            }
            Some(Value::Number(n)) => {
                let text = n.to_string();
                (!text.is_empty()).then(|| slice_utf16(&text, MAX_ATTRIBUTION_VALUE_LENGTH))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Campaign UTM and Google Ads columns persisted on `User` (`UtmAttribution`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UtmAttribution {
    /// `utmSource`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_source: Option<String>,
    /// `utmMedium`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_medium: Option<String>,
    /// `utmCampaign`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_campaign: Option<String>,
    /// `utmTerm`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_term: Option<String>,
    /// `utmContent`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_content: Option<String>,
    /// `utmId`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_id: Option<String>,
    /// `utmSourcePlatform`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_source_platform: Option<String>,
    /// `utmCreativeFormat`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_creative_format: Option<String>,
    /// `utmMarketingTactic`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_marketing_tactic: Option<String>,
    /// `gadSource`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gad_source: Option<String>,
    /// `gadCampaignId`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gad_campaign_id: Option<String>,
    /// `utmUrl`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utm_url: Option<String>,
}

impl UtmAttribution {
    /// Returns `true` if any of the 11 UTM / Google Ads campaign parameters is set
    /// (matching `Attribution.hasAnyAttribution`'s check of `UtmPropertyKeys`).
    pub fn has_campaign_keys(&self) -> bool {
        self.utm_source.is_some()
            || self.utm_medium.is_some()
            || self.utm_campaign.is_some()
            || self.utm_term.is_some()
            || self.utm_content.is_some()
            || self.utm_id.is_some()
            || self.utm_source_platform.is_some()
            || self.utm_creative_format.is_some()
            || self.utm_marketing_tactic.is_some()
            || self.gad_source.is_some()
            || self.gad_campaign_id.is_some()
    }

    /// Returns `true` if any campaign parameter OR `utm_url` is set.
    pub fn is_empty(&self) -> bool {
        !self.has_campaign_keys() && self.utm_url.is_none()
    }
}

/// Complete sanitized visitor attribution for a new account (`SignUpAttribution`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignUpAttribution {
    /// Campaign UTM and landing URL fields.
    pub utm: UtmAttribution,
    /// Allowlisted ad-platform click identifiers (`User.clickIds`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click_ids: Option<Map<String, Value>>,
    /// Allowlisted first-touch attribution snapshot (`User.firstTouchAttribution`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_touch: Option<Map<String, Value>>,
}

impl SignUpAttribution {
    /// Allowlists known ad-platform click ID keys and caps each value to 500 chars
    /// (`Attribution.sanitizeClickIds`).
    pub fn sanitize_click_ids(value: Option<&Value>) -> Option<Map<String, Value>> {
        let input = value.and_then(Value::as_object)?;
        let mut result = Map::new();
        for key in AD_CLICK_ID_KEYS {
            if let Some(sanitized) = sanitize_string_value(input.get(key)) {
                result.insert(key.to_string(), Value::String(sanitized));
            }
        }
        (!result.is_empty()).then_some(result)
    }

    /// Allowlists the first-touch shape written by the marketing site
    /// (`Attribution.sanitizeFirstTouchAttribution`).
    pub fn sanitize_first_touch(value: Option<&Value>) -> Option<Map<String, Value>> {
        let input = value.and_then(Value::as_object)?;
        let mut result = Map::new();
        for key in FIRST_TOUCH_STRING_KEYS {
            if let Some(sanitized) = sanitize_string_value(input.get(key)) {
                result.insert(key.to_string(), Value::String(sanitized));
            }
        }
        if let Some(click_ids) = Self::sanitize_click_ids(input.get("clickIds")) {
            result.insert("clickIds".to_string(), Value::Object(click_ids));
        }
        (!result.is_empty()).then_some(result)
    }

    /// Extracts campaign UTM fields accepting both camelCase and snake_case
    /// spellings (`Attribution.sanitizeUtm`); camelCase takes precedence.
    pub fn sanitize_utm(value: Option<&Value>) -> UtmAttribution {
        let Some(input) = value.and_then(Value::as_object) else {
            return UtmAttribution::default();
        };
        let pick = |camel: &str, snake: &str| {
            sanitize_string_value(input.get(camel))
                .or_else(|| sanitize_string_value(input.get(snake)))
        };
        let utm_url = sanitize_string_value(input.get("utmUrl"))
            .or_else(|| sanitize_string_value(input.get("utm_url")))
            .or_else(|| sanitize_string_value(input.get("landingUrl")))
            .or_else(|| sanitize_string_value(input.get("landing_url")));

        UtmAttribution {
            utm_source: pick("utmSource", "utm_source"),
            utm_medium: pick("utmMedium", "utm_medium"),
            utm_campaign: pick("utmCampaign", "utm_campaign"),
            utm_term: pick("utmTerm", "utm_term"),
            utm_content: pick("utmContent", "utm_content"),
            utm_id: pick("utmId", "utm_id"),
            utm_source_platform: pick("utmSourcePlatform", "utm_source_platform"),
            utm_creative_format: pick("utmCreativeFormat", "utm_creative_format"),
            utm_marketing_tactic: pick("utmMarketingTactic", "utm_marketing_tactic"),
            gad_source: pick("gadSource", "gad_source"),
            gad_campaign_id: pick("gadCampaignId", "gad_campaignid"),
            utm_url,
        }
    }

    /// Extracts sanitized attribution from a `/signup` JSON request `data` object.
    /// Returns `None` when no attribution columns are present.
    pub fn from_signup_data(data: &Value) -> Option<Self> {
        let obj = data.as_object()?;
        let utm = Self::sanitize_utm(Some(data));
        let click_ids = Self::sanitize_click_ids(obj.get("clickIds"));
        let first_touch = Self::sanitize_first_touch(
            obj.get("firstTouchAttribution")
                .or_else(|| obj.get("firstTouch")),
        );
        let attr = Self {
            utm,
            click_ids,
            first_touch,
        };
        attr.has_stored_values().then_some(attr)
    }

    /// Parses and sanitizes the `oneuptime-sign-in-attribution` cookie value
    /// (`Attribution.fromSignInCookie`). Never errors: malformed cookies return `None`.
    pub fn from_sign_in_cookie(value: Option<&str>) -> Option<Self> {
        let raw = value?.trim();
        if raw.is_empty() {
            return None;
        }
        let parsed: Value = serde_json::from_str(raw).ok().or_else(|| {
            if !raw.contains('%') {
                return None;
            }
            let decoded = percent_decode_str(raw).decode_utf8().ok()?;
            serde_json::from_str(&decoded).ok()
        })?;
        let obj = parsed.as_object()?;
        let utm = Self::sanitize_utm(obj.get("utm"));
        let click_ids = Self::sanitize_click_ids(obj.get("clickIds"));
        let first_touch = Self::sanitize_first_touch(obj.get("firstTouch"));
        let attr = Self {
            utm,
            click_ids,
            first_touch,
        };
        attr.has_stored_values().then_some(attr)
    }

    /// Returns `true` when any UTM campaign key or click ID is set
    /// (`Attribution.hasAnyAttribution`).
    pub fn has_any_attribution(&self) -> bool {
        self.click_ids.as_ref().is_some_and(|m| !m.is_empty()) || self.utm.has_campaign_keys()
    }

    /// Returns `true` when any field worth persisting on `User` is set.
    pub fn has_stored_values(&self) -> bool {
        self.has_any_attribution() || self.utm.utm_url.is_some() || self.first_touch.is_some()
    }
}

/// Normalizes an email address for ad-platform conversion matching:
/// trim + lowercase only (deliberately no Gmail dot/plus folding, matching
/// `Attribution.normalizeEmail`).
pub fn normalize_email(email: &str) -> Option<String> {
    let normalized = email.trim().to_ascii_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

/// SHA-256 hex digest of [`normalize_email`] (`Attribution.hashEmail`).
pub fn hash_email(email: &str) -> Option<String> {
    let normalized = normalize_email(email)?;
    let digest = Sha256::digest(normalized.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitize_click_ids_whitelists_known_keys_and_bounds_length() {
        let long = "g".repeat(600);
        let input = json!({
            "gclid": long,
            "fbclid": "fb-123",
            "rdt_cid": 98765,
            "evil": "drop-me",
            "empty": "",
        });
        let clean = SignUpAttribution::sanitize_click_ids(Some(&input));
        assert!(clean.is_some());
        let map = clean.unwrap_or_default();
        assert_eq!(
            map.get("gclid").and_then(Value::as_str),
            Some("g".repeat(500).as_str())
        );
        assert_eq!(map.get("fbclid").and_then(Value::as_str), Some("fb-123"));
        assert_eq!(map.get("rdt_cid").and_then(Value::as_str), Some("98765"));
        assert!(!map.contains_key("evil"));
        assert!(!map.contains_key("empty"));
    }

    #[test]
    fn sanitize_utm_accepts_camel_and_snake_with_camel_winning() {
        let input = json!({
            "utmSource": "google",
            "utm_source": "bing",
            "utm_medium": "cpc",
            "gad_source": 1,
            "gad_campaignid": "camp-42",
            "landing_url": "https://oneuptime.com/?utm_source=google",
            "unknown": "ignored",
        });
        let utm = SignUpAttribution::sanitize_utm(Some(&input));
        assert_eq!(utm.utm_source.as_deref(), Some("google"));
        assert_eq!(utm.utm_medium.as_deref(), Some("cpc"));
        assert_eq!(utm.gad_source.as_deref(), Some("1"));
        assert_eq!(utm.gad_campaign_id.as_deref(), Some("camp-42"));
        assert_eq!(
            utm.utm_url.as_deref(),
            Some("https://oneuptime.com/?utm_source=google")
        );
    }

    #[test]
    fn from_sign_in_cookie_parses_raw_and_encoded_and_ignores_garbage() {
        let payload = json!({
            "utm": { "utm_source": "linkedin", "utmCampaign": "launch" },
            "clickIds": { "li_fat_id": "li-9", "injected": "nope" },
            "firstTouch": {
                "utmSource": "google",
                "landingUrl": "https://oneuptime.com/",
                "clickIds": { "gclid": "g-1", "extra": "no" },
                "badKey": "no"
            }
        });
        let raw = payload.to_string();
        let encoded =
            percent_encoding::utf8_percent_encode(&raw, percent_encoding::NON_ALPHANUMERIC)
                .to_string();

        for input in [raw.as_str(), encoded.as_str()] {
            let attr = SignUpAttribution::from_sign_in_cookie(Some(input));
            assert!(attr.is_some());
            let attr = attr.unwrap_or_default();
            assert_eq!(attr.utm.utm_source.as_deref(), Some("linkedin"));
            assert_eq!(attr.utm.utm_campaign.as_deref(), Some("launch"));
            assert_eq!(
                attr.click_ids
                    .as_ref()
                    .and_then(|m| m.get("li_fat_id"))
                    .and_then(Value::as_str),
                Some("li-9")
            );
            assert!(attr
                .click_ids
                .as_ref()
                .is_none_or(|m| !m.contains_key("injected")));
            let ft = attr.first_touch.unwrap_or_default();
            assert_eq!(ft.get("utmSource").and_then(Value::as_str), Some("google"));
            assert!(!ft.contains_key("badKey"));
            assert_eq!(
                ft.get("clickIds")
                    .and_then(Value::as_object)
                    .and_then(|c| c.get("gclid"))
                    .and_then(Value::as_str),
                Some("g-1")
            );
        }

        // Malformed / empty / non-object cookies never error and return None.
        assert!(SignUpAttribution::from_sign_in_cookie(None).is_none());
        assert!(SignUpAttribution::from_sign_in_cookie(Some("")).is_none());
        assert!(SignUpAttribution::from_sign_in_cookie(Some("{not-json")).is_none());
        assert!(SignUpAttribution::from_sign_in_cookie(Some("[]")).is_none());
        assert!(SignUpAttribution::from_sign_in_cookie(Some(r#"{"unknown":"x"}"#)).is_none());
    }

    #[test]
    fn normalize_and_hash_email_matches_sha256_without_gmail_folding() {
        assert_eq!(
            normalize_email("  Ada.Lovelace+tag@Example.COM "),
            Some("ada.lovelace+tag@example.com".to_string())
        );
        assert_eq!(normalize_email("   "), None);
        assert_eq!(
            hash_email("User@Example.com").as_deref(),
            Some("b4c9a289323b21a01c3e940f150eb9b8c542587f1abfd8f0e1cc1ffc5e475514")
        );
    }
}
