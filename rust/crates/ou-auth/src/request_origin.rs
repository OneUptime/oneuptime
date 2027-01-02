//! Request origin, device extraction, `User-Agent` parsing, CDN geolocation,
//! and per-session sign-in records (`UserSession.additionalInfo`), matching
//! Node's `Express.extractDeviceInfo`, `UserAgentDevice`, `RequestLocation`,
//! `RequestOriginUtil`, and `SessionSignIn` (#14043, #13939, #13904, #13891).

use crate::crypto_tokens::TokenSigningKey;
use chrono::{DateTime, Utc};
use http::HeaderMap;
use ou_config::EnvSource;
use ou_db_pg::session_audit::SIGN_IN_LINK_METHOD;
pub use ou_db_pg::RequestOrigin;
use ou_i18n::countries::country_name_in_english;
use ou_i18n::node_dates::date_for_reader;
use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_security::ClientIpResolver;
use percent_encoding::percent_decode_str;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::net::IpAddr;
use subtle::ConstantTimeEq;

/// Maximum length of `ipAddress`, `deviceName`, `deviceType`, `deviceOS`,
/// `deviceBrowser`, and `SessionSignIn` text fields (`SHORT_TEXT_LIMIT = 100`).
pub const SHORT_TEXT_LIMIT: usize = 100;

/// Maximum characters inspected from a `User-Agent` or client-hint header
/// (`MAX_USER_AGENT_LENGTH = 512`).
pub const MAX_USER_AGENT_LENGTH: usize = 512;

/// Maximum digits accepted for a browser major version.
const MAX_VERSION_DIGITS: usize = 5;

/// Maximum characters of a cleaned city/region/country name (`MAX_PLACE_NAME_LENGTH`).
pub const MAX_PLACE_NAME_LENGTH: usize = 64;

/// Maximum raw bytes decoded from a geo header (`MAX_HEADER_VALUE_LENGTH`).
const MAX_GEO_HEADER_VALUE_LENGTH: usize = 512;

/// Fallback device wording in security emails when no known browser/program
/// matched (`RequestOriginUtil.UNKNOWN_DEVICE`).
pub const UNKNOWN_DEVICE: &str = "Unknown device";

/// Reauthentication confirmation window in minutes (`REAUTHENTICATION_WINDOW_IN_MINUTES`).
pub const REAUTHENTICATION_WINDOW_IN_MINUTES: i64 = 10;

/// Clock skew allowed when comparing IdP `auth_time`/`AuthnInstant` against
/// the moment Sign In Again sent the user (`SIGN_IN_AGAIN_CLOCK_SKEW_IN_SECONDS`).
pub const SIGN_IN_AGAIN_CLOCK_SKEW_IN_SECONDS: i64 = 60;

/// Truncates `value` to at most `max_utf16` UTF-16 code units (matching Node's
/// `Text.truncate`), returning `None` for empty/absent values.
pub fn truncate_short_text(value: Option<&str>, max_utf16: usize) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() || max_utf16 == 0 {
        return None;
    }
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in raw.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    let slice = &raw[..end];
    (!slice.is_empty()).then(|| slice.to_string())
}

// ============================================================================
// 1. Explicit Client Device Metadata (`Express.extractDeviceInfo`)
// ============================================================================

/// Device metadata sent explicitly via `x-device-*` headers or request body
/// (`Express.extractDeviceInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestDeviceInfo {
    /// Device name (`x-device-name` / `deviceName`).
    pub device_name: Option<String>,
    /// Device type (`x-device-type` / `deviceType`).
    pub device_type: Option<String>,
    /// Device OS (`x-device-os` / `deviceOs` / `deviceOS`).
    pub device_os: Option<String>,
    /// Device browser (`x-device-browser` / `deviceBrowser`).
    pub device_browser: Option<String>,
}

fn non_empty_header(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(name)?.to_str().ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn value_as_non_empty_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Array(arr) => arr.first().and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }),
        _ => None,
    }
}

/// Extracts `deviceName`, `deviceType`, `deviceOS`, `deviceBrowser` from HTTP
/// headers and optional JSON request body, matching Node's `extractDeviceInfo`
/// priority order:
/// 1. `x-<kebab-key>` header
/// 2. `body[camelKey]` (plus `deviceOS` fallback for `device-os`)
/// 3. `body.data[camelKey]`
/// 4. `body[kebab-key]`
/// 5. `body.data[kebab-key]`
///
/// Each value is truncated to [`SHORT_TEXT_LIMIT`] (100 chars) as `UserSessionService` does.
pub fn extract_device_info(headers: &HeaderMap, body: Option<&Value>) -> RequestDeviceInfo {
    let data = body.and_then(|b| b.get("data")).filter(|v| v.is_object());

    let get_value = |kebab: &str, camel: &str, alt_camel: Option<&str>| -> Option<String> {
        let header_key = format!("x-{kebab}");
        let raw = non_empty_header(headers, &header_key)
            .or_else(|| value_as_non_empty_string(body.and_then(|b| b.get(camel))))
            .or_else(|| {
                alt_camel.and_then(|alt| value_as_non_empty_string(body.and_then(|b| b.get(alt))))
            })
            .or_else(|| value_as_non_empty_string(data.and_then(|d| d.get(camel))))
            .or_else(|| {
                alt_camel.and_then(|alt| value_as_non_empty_string(data.and_then(|d| d.get(alt))))
            })
            .or_else(|| value_as_non_empty_string(body.and_then(|b| b.get(kebab))))
            .or_else(|| value_as_non_empty_string(data.and_then(|d| d.get(kebab))));
        truncate_short_text(raw.as_deref(), SHORT_TEXT_LIMIT)
    };

    RequestDeviceInfo {
        device_name: get_value("device-name", "deviceName", None),
        device_type: get_value("device-type", "deviceType", None),
        device_os: get_value("device-os", "deviceOs", Some("deviceOS")),
        device_browser: get_value("device-browser", "deviceBrowser", None),
    }
}

// ============================================================================
// 2. Hardened User-Agent & Client-Hints Parser (`UserAgentDevice`)
// ============================================================================

/// Device category (`UserAgentDevice.DeviceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceKind {
    /// Desktop / laptop computer.
    Desktop,
    /// Phone.
    Phone,
    /// Tablet.
    Tablet,
}

impl DeviceKind {
    /// Exact lowercase string used in `/sessions` `deviceType` fallback.
    pub const fn as_lower_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Phone => "phone",
            Self::Tablet => "tablet",
        }
    }
}

/// Operating system name (`UserAgentDevice.OperatingSystem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperatingSystem {
    /// Windows.
    Windows,
    /// macOS.
    MacOS,
    /// iOS.
    IOS,
    /// iPadOS.
    IPadOS,
    /// Android.
    Android,
    /// ChromeOS.
    ChromeOS,
    /// Linux.
    Linux,
}

impl OperatingSystem {
    /// Display spelling matching Node's `OperatingSystem` enum values.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacOS => "macOS",
            Self::IOS => "iOS",
            Self::IPadOS => "iPadOS",
            Self::Android => "Android",
            Self::ChromeOS => "ChromeOS",
            Self::Linux => "Linux",
        }
    }
}

/// Parsed browser/OS/device details built exclusively from allowlisted names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceDetails {
    /// Allowlisted browser name (e.g. `"Chrome"`, `"Safari"`).
    pub browser: Option<&'static str>,
    /// Major version digits (e.g. `"130"`).
    pub browser_version: Option<String>,
    /// Allowlisted operating system.
    pub operating_system: Option<OperatingSystem>,
    /// Allowlisted device kind.
    pub device_kind: Option<DeviceKind>,
    /// Allowlisted non-browser program (e.g. `"curl"`, `"A Python script"`).
    pub program: Option<&'static str>,
}

/// Chromium low-entropy client hints (`Sec-CH-UA*`).
#[derive(Debug, Clone, Default)]
pub struct UserAgentClientHints<'a> {
    /// `Sec-CH-UA`.
    pub brands: Option<&'a str>,
    /// `Sec-CH-UA-Mobile`.
    pub mobile: Option<&'a str>,
    /// `Sec-CH-UA-Platform`.
    pub platform: Option<&'a str>,
}

struct NamedTokens {
    name: &'static str,
    tokens: &'static [&'static str],
}

const PROGRAMS: &[NamedTokens] = &[
    NamedTokens {
        name: "curl",
        tokens: &["curl/"],
    },
    NamedTokens {
        name: "Wget",
        tokens: &["Wget/"],
    },
    NamedTokens {
        name: "Postman",
        tokens: &["PostmanRuntime/"],
    },
    NamedTokens {
        name: "Insomnia",
        tokens: &["insomnia/"],
    },
    NamedTokens {
        name: "HTTPie",
        tokens: &["HTTPie/"],
    },
    NamedTokens {
        name: "PowerShell",
        tokens: &["PowerShell/", "WindowsPowerShell/"],
    },
    NamedTokens {
        name: "A Python script",
        tokens: &[
            "python-requests/",
            "python-urllib3/",
            "Python-urllib/",
            "python-httpx/",
            "aiohttp/",
        ],
    },
    NamedTokens {
        name: "A Go program",
        tokens: &["Go-http-client/"],
    },
    NamedTokens {
        name: "A Node.js script",
        tokens: &["node-fetch/", "axios/", "undici/"],
    },
    NamedTokens {
        name: "A Java program",
        tokens: &["Java/", "Apache-HttpClient/"],
    },
    NamedTokens {
        name: "An app on Android",
        tokens: &["okhttp/", "Dalvik/"],
    },
    NamedTokens {
        name: "An app on an Apple device",
        tokens: &["CFNetwork/"],
    },
];

const BROWSERS: &[NamedTokens] = &[
    NamedTokens {
        name: "Microsoft Edge",
        tokens: &["Edg/", "EdgA/", "EdgiOS/", "Edge/"],
    },
    NamedTokens {
        name: "Opera Mini",
        tokens: &["Opera Mini/"],
    },
    NamedTokens {
        name: "Opera",
        tokens: &["OPR/", "OPT/", "OPiOS/"],
    },
    NamedTokens {
        name: "Samsung Internet",
        tokens: &["SamsungBrowser/"],
    },
    NamedTokens {
        name: "Yandex Browser",
        tokens: &["YaBrowser/"],
    },
    NamedTokens {
        name: "UC Browser",
        tokens: &["UCBrowser/"],
    },
    NamedTokens {
        name: "Vivaldi",
        tokens: &["Vivaldi/"],
    },
    NamedTokens {
        name: "DuckDuckGo",
        tokens: &["DuckDuckGo/", "Ddg/"],
    },
    NamedTokens {
        name: "Firefox",
        tokens: &["Firefox/", "FxiOS/"],
    },
    NamedTokens {
        name: "Headless Chrome",
        tokens: &["HeadlessChrome/"],
    },
    NamedTokens {
        name: "Chromium",
        tokens: &["Chromium/"],
    },
    NamedTokens {
        name: "Chrome",
        tokens: &["Chrome/", "CriOS/"],
    },
];

const CLIENT_HINT_BRANDS: &[NamedTokens] = &[
    NamedTokens {
        name: "Brave",
        tokens: &["Brave"],
    },
    NamedTokens {
        name: "Microsoft Edge",
        tokens: &["Microsoft Edge"],
    },
    NamedTokens {
        name: "Opera",
        tokens: &["Opera", "Opera GX"],
    },
    NamedTokens {
        name: "Samsung Internet",
        tokens: &["Samsung Internet"],
    },
    NamedTokens {
        name: "Yandex Browser",
        tokens: &["YaBrowser", "Yandex"],
    },
    NamedTokens {
        name: "Vivaldi",
        tokens: &["Vivaldi"],
    },
    NamedTokens {
        name: "DuckDuckGo",
        tokens: &["DuckDuckGo"],
    },
    NamedTokens {
        name: "Chrome",
        tokens: &["Google Chrome"],
    },
    NamedTokens {
        name: "Headless Chrome",
        tokens: &["HeadlessChrome"],
    },
    NamedTokens {
        name: "Chromium",
        tokens: &["Chromium"],
    },
];

struct PlatformHint {
    platform: &'static str,
    operating_system: OperatingSystem,
    device_kind: Option<DeviceKind>,
}

const PLATFORM_HINTS: &[PlatformHint] = &[
    PlatformHint {
        platform: "windows",
        operating_system: OperatingSystem::Windows,
        device_kind: Some(DeviceKind::Desktop),
    },
    PlatformHint {
        platform: "macos",
        operating_system: OperatingSystem::MacOS,
        device_kind: Some(DeviceKind::Desktop),
    },
    PlatformHint {
        platform: "linux",
        operating_system: OperatingSystem::Linux,
        device_kind: Some(DeviceKind::Desktop),
    },
    PlatformHint {
        platform: "chrome os",
        operating_system: OperatingSystem::ChromeOS,
        device_kind: Some(DeviceKind::Desktop),
    },
    PlatformHint {
        platform: "chromeos",
        operating_system: OperatingSystem::ChromeOS,
        device_kind: Some(DeviceKind::Desktop),
    },
    PlatformHint {
        platform: "chromium os",
        operating_system: OperatingSystem::ChromeOS,
        device_kind: Some(DeviceKind::Desktop),
    },
    PlatformHint {
        platform: "android",
        operating_system: OperatingSystem::Android,
        device_kind: None,
    },
    PlatformHint {
        platform: "ios",
        operating_system: OperatingSystem::IOS,
        device_kind: None,
    },
];

fn slice_max_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

fn find_token(text: &str, token: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut offset = 0usize;
    while let Some(rel) = text[offset..].find(token) {
        let idx = offset + rel;
        if idx == 0 || !is_ascii_word_byte(bytes[idx - 1]) {
            return Some(idx);
        }
        offset = idx + 1;
    }
    None
}

fn has_token(text: &str, token: &str) -> bool {
    find_token(text, token).is_some()
}

fn read_version_at(text: &str, start: usize) -> Option<String> {
    let tail = text.get(start..)?;
    let digit_count = tail
        .bytes()
        .take(MAX_VERSION_DIGITS + 1)
        .take_while(u8::is_ascii_digit)
        .count();
    if digit_count == 0 || digit_count > MAX_VERSION_DIGITS {
        return None;
    }
    let digits = tail.get(..digit_count)?;
    let parsed: u64 = digits.parse().ok()?;
    Some(parsed.to_string())
}

fn read_token_version(text: &str, tokens: &[&str]) -> (bool, Option<String>) {
    for token in tokens {
        if let Some(idx) = find_token(text, token) {
            return (true, read_version_at(text, idx + token.len()));
        }
    }
    (false, None)
}

/// Hardened `User-Agent` and `Sec-CH-UA*` parser (`UserAgentDevice`).
#[derive(Debug, Clone, Copy)]
pub struct UserAgentDevice;

impl UserAgentDevice {
    /// Reads allowlisted device details from `user_agent` and `client_hints`.
    pub fn read(
        user_agent: Option<&str>,
        client_hints: Option<&UserAgentClientHints<'_>>,
    ) -> DeviceDetails {
        let ua = slice_max_chars(user_agent.unwrap_or_default(), MAX_USER_AGENT_LENGTH).trim();
        let mut device = DeviceDetails::default();

        if let Some(program) = Self::read_program(ua) {
            device.program = Some(program);
            return device;
        }

        Self::read_browser(ua, &mut device);
        Self::read_operating_system(ua, &mut device);
        if let Some(hints) = client_hints {
            Self::read_client_hints(hints, &mut device);
        }
        device
    }

    /// Formats a human-readable description (e.g. `"Chrome 130 on macOS"`, `"curl"`),
    /// or `None` when nothing recognized was present.
    pub fn describe(device: &DeviceDetails) -> Option<String> {
        if let Some(program) = device.program {
            return Some(program.to_string());
        }
        let place = Self::describe_place(device);
        if let Some(browser) = device.browser {
            let browser_text = match &device.browser_version {
                Some(ver) => format!("{browser} {ver}"),
                None => browser.to_string(),
            };
            return Some(match place {
                Some(place) => format!("{browser_text} on {place}"),
                None => browser_text,
            });
        }
        place.map(|p| format!("Unknown browser on {p}"))
    }

    /// Reads and describes the device from an HTTP `HeaderMap`.
    pub fn describe_request(headers: &HeaderMap) -> Option<String> {
        let ua = headers
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok());
        let brands = headers.get("sec-ch-ua").and_then(|v| v.to_str().ok());
        let mobile = headers
            .get("sec-ch-ua-mobile")
            .and_then(|v| v.to_str().ok());
        let platform = headers
            .get("sec-ch-ua-platform")
            .and_then(|v| v.to_str().ok());
        let hints = UserAgentClientHints {
            brands,
            mobile,
            platform,
        };
        Self::describe(&Self::read(ua, Some(&hints)))
    }

    fn read_program(ua: &str) -> Option<&'static str> {
        if ua.eq_ignore_ascii_case("node") || ua.eq_ignore_ascii_case("undici") {
            return Some("A Node.js script");
        }
        for program in PROGRAMS {
            if program.tokens.iter().any(|t| has_token(ua, t)) {
                return Some(program.name);
            }
        }
        None
    }

    fn read_browser(ua: &str, device: &mut DeviceDetails) {
        for browser in BROWSERS {
            let (found, version) = read_token_version(ua, browser.tokens);
            if found {
                device.browser = Some(browser.name);
                device.browser_version = version;
                return;
            }
        }
        if has_token(ua, "Safari/") {
            let (found, version) = read_token_version(ua, &["Version/"]);
            if found {
                device.browser = Some("Safari");
                device.browser_version = version;
                return;
            }
        }
        let (msie_found, msie_version) = read_token_version(ua, &["MSIE "]);
        if msie_found {
            device.browser = Some("Internet Explorer");
            device.browser_version = msie_version;
            return;
        }
        if has_token(ua, "Trident/") {
            device.browser = Some("Internet Explorer");
            device.browser_version = read_token_version(ua, &["rv:"]).1;
        }
    }

    fn read_operating_system(ua: &str, device: &mut DeviceDetails) {
        if has_token(ua, "iPad") {
            device.operating_system = Some(OperatingSystem::IPadOS);
            device.device_kind = Some(DeviceKind::Tablet);
            return;
        }
        if has_token(ua, "iPhone") || has_token(ua, "iPod") {
            device.operating_system = Some(OperatingSystem::IOS);
            device.device_kind = Some(DeviceKind::Phone);
            return;
        }
        if has_token(ua, "Android") {
            device.operating_system = Some(OperatingSystem::Android);
            device.device_kind = Some(if has_token(ua, "Mobile") {
                DeviceKind::Phone
            } else {
                DeviceKind::Tablet
            });
            return;
        }
        if has_token(ua, "CrOS") {
            device.operating_system = Some(OperatingSystem::ChromeOS);
            device.device_kind = Some(DeviceKind::Desktop);
            return;
        }
        if has_token(ua, "Macintosh") || has_token(ua, "Mac OS X") {
            device.operating_system = Some(OperatingSystem::MacOS);
            device.device_kind = Some(DeviceKind::Desktop);
            return;
        }
        if has_token(ua, "Windows") {
            device.operating_system = Some(OperatingSystem::Windows);
            device.device_kind = Some(DeviceKind::Desktop);
            return;
        }
        if has_token(ua, "Linux") || has_token(ua, "X11") {
            device.operating_system = Some(OperatingSystem::Linux);
            device.device_kind = Some(DeviceKind::Desktop);
        }
    }

    fn read_client_hints(hints: &UserAgentClientHints<'_>, device: &mut DeviceDetails) {
        if matches!(device.browser, None | Some("Chrome") | Some("Chromium")) {
            let mut brands: Vec<(String, Option<String>)> = Vec::new();
            if let Some(raw_brands) = hints.brands {
                for entry in slice_max_chars(raw_brands, MAX_USER_AGENT_LENGTH).split(',') {
                    let Some(open) = entry.find('"') else {
                        continue;
                    };
                    let rest = &entry[open + 1..];
                    let Some(rel_close) = rest.find('"') else {
                        continue;
                    };
                    let close = open + 1 + rel_close;
                    let brand = entry[open + 1..close].trim().to_string();
                    let version = entry[close..]
                        .find("v=\"")
                        .and_then(|rel_v| read_version_at(entry, close + rel_v + 3));
                    brands.push((brand, version));
                }
            }
            'outer: for known in CLIENT_HINT_BRANDS {
                for (brand, version) in &brands {
                    if known.tokens.contains(&brand.as_str()) {
                        device.browser = Some(known.name);
                        if version.is_some() {
                            device.browser_version = version.clone();
                        }
                        break 'outer;
                    }
                }
            }
        }

        let platform = hints
            .platform
            .unwrap_or_default()
            .replace('"', "")
            .trim()
            .to_ascii_lowercase();
        if device.operating_system.is_none() {
            if let Some(hint) = PLATFORM_HINTS.iter().find(|h| h.platform == platform) {
                device.operating_system = Some(hint.operating_system);
                device.device_kind = hint.device_kind;
            }
        }

        let mobile = hints.mobile.unwrap_or_default().trim();
        if device.device_kind.is_none() && (mobile == "?1" || mobile == "?0") {
            device.device_kind = Some(if mobile == "?1" {
                DeviceKind::Phone
            } else if device.operating_system == Some(OperatingSystem::Android) {
                DeviceKind::Tablet
            } else {
                DeviceKind::Desktop
            });
        }
    }

    fn describe_place(device: &DeviceDetails) -> Option<&'static str> {
        match device.operating_system? {
            OperatingSystem::IOS => Some("iPhone"),
            OperatingSystem::IPadOS => Some("iPad"),
            OperatingSystem::Android => Some(if device.device_kind == Some(DeviceKind::Tablet) {
                "Android tablet"
            } else {
                "Android"
            }),
            other => Some(other.as_str()),
        }
    }
}

// ============================================================================
// 3. Trusted CDN Geolocation & Request Origin (`RequestLocation`, `RequestOriginUtil`)
// ============================================================================

/// Operator-configured CDN location header names (`TRUSTED_GEO_*_HEADER`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedGeoHeaderNames {
    /// Header carrying country name or ISO-3166 alpha-2 code.
    pub country: Option<String>,
    /// Header carrying region/state name.
    pub region: Option<String>,
    /// Header carrying city name.
    pub city: Option<String>,
}

impl TrustedGeoHeaderNames {
    /// Reads `TRUSTED_GEO_COUNTRY_HEADER`, `TRUSTED_GEO_REGION_HEADER`, and
    /// `TRUSTED_GEO_CITY_HEADER` from `env`. None are read unless configured.
    pub fn from_env(env: &EnvSource) -> Self {
        let read = |key: &str| {
            env.get_non_empty(key)
                .map(|v| v.trim().to_ascii_lowercase())
                .filter(|v| !v.is_empty())
        };
        Self {
            country: read("TRUSTED_GEO_COUNTRY_HEADER"),
            region: read("TRUSTED_GEO_REGION_HEADER"),
            city: read("TRUSTED_GEO_CITY_HEADER"),
        }
    }
}

fn is_valid_place_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(ch, ' ' | '.' | ',' | '\'' | '\u{2019}' | '(' | ')' | '-')
        || unicode_normalization::char::is_combining_mark(ch)
}

/// What `value` says, a header that a CDN writes the name of a place in: in UTF-8, in Latin-1 or
/// percent-encoded (`decodeHeaderText`).
fn place_header_text(value: &[u8]) -> String {
    let bounded = &value[..value.len().min(MAX_GEO_HEADER_VALUE_LENGTH)];
    let text = match std::str::from_utf8(bounded) {
        Ok(text) => text.to_string(),
        Err(_) => bounded.iter().copied().map(char::from).collect(),
    };
    let decoded = percent_decode_str(&text)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned);
    decoded.unwrap_or(text)
}

fn read_place_name(headers: &HeaderMap, header_name: Option<&str>) -> Option<String> {
    let name = header_name?;
    let cleaned: String = place_header_text(headers.get(name)?.as_bytes())
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    if cleaned.is_empty()
        || cleaned.chars().count() > MAX_PLACE_NAME_LENGTH
        || !cleaned.chars().all(is_valid_place_char)
    {
        return None;
    }
    Some(cleaned)
}

/// The country a header names, as a person reads it (`describeCountry`): by its English name when
/// the header has its code, and as it came otherwise. `None` for the codes of no country.
fn describe_country(value: Option<String>) -> Option<String> {
    let raw = value?;
    match raw.to_ascii_uppercase().as_str() {
        "XX" | "ZZ" => None,
        "T1" => Some("Tor network".to_string()),
        code => Some(country_name_in_english(code).map_or(raw, str::to_string)),
    }
}

/// Extracts `"City, Region, Country"` from operator-named CDN headers.
pub fn location_from_headers(
    headers: &HeaderMap,
    header_names: &TrustedGeoHeaderNames,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for candidate in [
        read_place_name(headers, header_names.city.as_deref()),
        read_place_name(headers, header_names.region.as_deref()),
        describe_country(read_place_name(headers, header_names.country.as_deref())),
    ]
    .into_iter()
    .flatten()
    {
        if !parts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&candidate))
        {
            parts.push(candidate);
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Reads where a request came from (`RequestOriginUtil.fromRequest`), as the server is set up to:
/// how many proxies it trusts (`TRUSTED_PROXY_HOPS`), and which headers its CDN names a place in
/// (`TRUSTED_GEO_*_HEADER`).
#[derive(Debug, Clone, Default)]
pub struct RequestOriginReader {
    client_ip: ClientIpResolver,
    geo_headers: TrustedGeoHeaderNames,
}

impl RequestOriginReader {
    /// The reader `env` sets up.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            client_ip: ClientIpResolver::from_env(env),
            geo_headers: TrustedGeoHeaderNames::from_env(env),
        }
    }

    /// Where a request with `headers`, whose connection came from `peer`, came from.
    pub fn read(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> RequestOrigin {
        let ip_address = self.client_ip.resolve(headers, peer);
        request_origin(headers, ip_address, &self.geo_headers)
    }
}

/// Where a request from `ip_address` came from, with the place and the device its headers name.
pub fn request_origin(
    headers: &HeaderMap,
    ip_address: Option<String>,
    geo_headers: &TrustedGeoHeaderNames,
) -> RequestOrigin {
    RequestOrigin {
        ip_address,
        location: location_from_headers(headers, geo_headers),
        device: UserAgentDevice::describe_request(headers),
    }
}

/// How whoever an email goes to reads a time, as far as they chose it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmailReader<'a> {
    /// Their time zone (`User.timezone`); UTC without one.
    pub timezone: Option<&'a str>,
    /// Their 12- or 24-hour clock (`User.clockFormat`); the 12-hour one without.
    pub clock_format: Option<&'a str>,
    /// Their language, for an email that is written in it; none for one written in English.
    pub language: Option<&'a str>,
}

/// Email detail-card variables built from a [`RequestOrigin`] (`RequestOriginEmailVars`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestOriginEmailVars {
    /// Formatted timestamp string (e.g. `"Dec 15, 2026, 12:30 AM UTC"`).
    pub requested_at: String,
    /// Client IP address, or empty string when unknown.
    pub request_ip_address: String,
    /// Location, or empty string when unknown.
    pub request_location: String,
    /// Device description (or `"Unknown device"` when origin was present without a known UA).
    pub request_device: String,
}

impl RequestOriginEmailVars {
    /// What an email tells `reader` of a request (`RequestOriginUtil.getEmailVars`): when - `at`,
    /// on their own clock - and from which address, place and device. What is not known is empty,
    /// and all three are when there is no request to describe, so the email leaves their rows out.
    pub fn written_for(
        reader: EmailReader<'_>,
        origin: Option<&RequestOrigin>,
        at: DateTime<Utc>,
    ) -> Self {
        let language = reader.language.unwrap_or(DEFAULT_LANGUAGE);
        let known = |value: fn(&RequestOrigin) -> Option<&str>| {
            origin.and_then(value).unwrap_or_default().to_string()
        };
        let device = match origin {
            Some(RequestOrigin { device: None, .. }) => {
                ServerTranslator::plain(Some(language)).translate_text(UNKNOWN_DEVICE)
            }
            _ => known(|origin| origin.device.as_deref()),
        };
        Self {
            requested_at: date_for_reader(at, reader.timezone, reader.clock_format, language),
            request_ip_address: known(|origin| origin.ip_address.as_deref()),
            request_location: known(|origin| origin.location.as_deref()),
            request_device: device,
        }
    }

    /// What it says, under the names the emails' templates read.
    pub fn vars(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("requestedAt", &self.requested_at),
            ("requestIpAddress", &self.request_ip_address),
            ("requestLocation", &self.request_location),
            ("requestDevice", &self.request_device),
        ]
        .into_iter()
        .map(|(name, value)| (name, value.as_str()))
        .filter(|(_, value)| !value.is_empty())
    }
}

// ============================================================================
// 4. Per-Session Sign-In Records (`Types/UserSession/SessionSignIn.ts`)
// ============================================================================

/// How a session signed in (`SignInMethod` in `SessionSignIn.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignInMethod {
    /// Email and password.
    #[serde(rename = "Password")]
    Password,
    /// Magic / sign-in link.
    #[serde(rename = "Sign-in link")]
    SignInLink,
    /// Discoverable passkey.
    #[serde(rename = "Passkey")]
    Passkey,
    /// Continue with Google.
    #[serde(rename = "Google")]
    Google,
    /// Sign in with Microsoft.
    #[serde(rename = "Microsoft")]
    Microsoft,
    /// Sign in from Vercel.
    #[serde(rename = "Vercel")]
    Vercel,
    /// SAML single sign-on.
    #[serde(rename = "SAML single sign-on")]
    Saml,
    /// OpenID Connect single sign-on.
    #[serde(rename = "OpenID Connect single sign-on")]
    OpenIdConnect,
}

impl SignInMethod {
    /// Wire string stored in `UserSession.additionalInfo.signInMethod`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Password => "Password",
            Self::SignInLink => SIGN_IN_LINK_METHOD,
            Self::Passkey => "Passkey",
            Self::Google => "Google",
            Self::Microsoft => "Microsoft",
            Self::Vercel => "Vercel",
            Self::Saml => "SAML single sign-on",
            Self::OpenIdConnect => "OpenID Connect single sign-on",
        }
    }

    /// Parses a wire string back into a [`SignInMethod`].
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "Password" => Some(Self::Password),
            SIGN_IN_LINK_METHOD => Some(Self::SignInLink),
            "Passkey" => Some(Self::Passkey),
            "Google" => Some(Self::Google),
            "Microsoft" => Some(Self::Microsoft),
            "Vercel" => Some(Self::Vercel),
            "SAML single sign-on" => Some(Self::Saml),
            "OpenID Connect single sign-on" => Some(Self::OpenIdConnect),
            _ => None,
        }
    }

    /// Whether this method is SAML or OpenID Connect SSO.
    pub const fn is_single_sign_on(self) -> bool {
        matches!(self, Self::Saml | Self::OpenIdConnect)
    }
}

/// Second factor used during a password or sign-in link sign-in (`SecondFactor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecondFactor {
    /// TOTP authenticator app.
    #[serde(rename = "Authenticator app")]
    AuthenticatorApp,
    /// WebAuthn security key.
    #[serde(rename = "Security key")]
    SecurityKey,
    /// One-time backup code.
    #[serde(rename = "Backup code")]
    BackupCode,
}

impl SecondFactor {
    /// Wire string stored in `UserSession.additionalInfo.secondFactor`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AuthenticatorApp => "Authenticator app",
            Self::SecurityKey => "Security key",
            Self::BackupCode => "Backup code",
        }
    }

    /// Parses a wire string back into a [`SecondFactor`].
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "Authenticator app" => Some(Self::AuthenticatorApp),
            "Security key" => Some(Self::SecurityKey),
            "Backup code" => Some(Self::BackupCode),
            _ => None,
        }
    }
}

/// Why a Sign In Again round trip did not confirm identity (`SignInAgainRefusal`), in the words
/// that the page shows a reason for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignInAgainRefusal {
    /// The IdP signed in with a pre-existing session (`auth_time` / `AuthnInstant` < requestedAt).
    ReusedSession,
    /// The IdP did not say when the person signed in (`auth_time` / `AuthnInstant`), or named a
    /// time still to come.
    NoSignInTime,
}

impl SignInAgainRefusal {
    /// Exact wire string stored in `additionalInfo.signInAgain.refusal`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReusedSession => "ReusedSession",
            Self::NoSignInTime => "NoSignInTime",
        }
    }

    /// Parses wire string back into [`SignInAgainRefusal`].
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "ReusedSession" => Some(Self::ReusedSession),
            "NoSignInTime" => Some(Self::NoSignInTime),
            _ => None,
        }
    }

    /// The reason as the server's log gives it.
    const fn for_the_log(self) -> &'static str {
        match self {
            Self::ReusedSession => "the identity provider signed them in with a session it already had (it did not honor ForceAuthn, or prompt=login)",
            Self::NoSignInTime => "the identity provider did not say when they signed in (no AuthnInstant, or no auth_time claim)",
        }
    }
}

/// Outcome of a Sign In Again authentication (`SessionSignInAgain`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionSignInAgain {
    /// Fresh authentication confirmed at `reauthenticated_at`.
    Confirmed {
        /// Timestamp when the IdP authenticated the user.
        reauthenticated_at: DateTime<Utc>,
    },
    /// The IdP did not confirm a fresh authentication.
    Refused {
        /// Reason the confirmation was refused.
        refusal: SignInAgainRefusal,
    },
}

/// Judges a Sign In Again authentication against `requested_at` and `authenticated_at`
/// (`judgeSignInAgain` in `Types/Accounts/Reauthentication.ts`): confirmed from the moment the
/// provider says it authenticated the person, when that is no earlier than they were sent there,
/// give or take the clocks' skew, and a confirmation from then still lasts. A time still to come
/// says nothing of when they signed in.
fn judge_sign_in_again(
    requested_at: DateTime<Utc>,
    authenticated_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> SessionSignInAgain {
    let refused = |refusal| SessionSignInAgain::Refused { refusal };
    let skew = chrono::Duration::seconds(SIGN_IN_AGAIN_CLOCK_SKEW_IN_SECONDS);
    let window = chrono::Duration::minutes(REAUTHENTICATION_WINDOW_IN_MINUTES);
    let Some(at) = authenticated_at.filter(|at| *at <= now + skew) else {
        return refused(SignInAgainRefusal::NoSignInTime);
    };
    if at < requested_at - skew || at + window <= now {
        return refused(SignInAgainRefusal::ReusedSession);
    }
    SessionSignInAgain::Confirmed {
        reauthenticated_at: at.min(now),
    }
}

/// What a sign-in through a provider proved to the Sign In Again that sent the person there at
/// `requested_at` (`SignInAgain.judge`), and `None` for a sign-in that none started. One that
/// confirmed nothing is told to whoever runs the server, who looks for it when they set a provider
/// up (`SignInAgain.logOutcome`): it names the provider, of `kind`, and never the person.
pub(crate) fn sign_in_again_outcome(
    (kind, provider_id): (&str, &str),
    requested_at: Option<DateTime<Utc>>,
    authenticated_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<SessionSignInAgain> {
    let outcome = judge_sign_in_again(requested_at?, authenticated_at, now);
    if let SessionSignInAgain::Refused { refusal } = &outcome {
        tracing::warn!(
            "A Sign In Again through {kind} {provider_id} did not confirm it was its person: {}.",
            refusal.for_the_log()
        );
    }
    Some(outcome)
}

/// Validates a `signInAgainRequestedAt` millisecond timestamp stored in an
/// OIDC/provider state cookie against `now` (`SignInAgain.readStateRequestedAt`),
/// returning `None` if older than `REAUTHENTICATION_WINDOW_IN_MINUTES` or ahead
/// of `now` by more than `SIGN_IN_AGAIN_CLOCK_SKEW_IN_SECONDS`.
pub fn read_state_requested_at(
    requested_at_ms: Option<i64>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    requested_at_ms.and_then(|ms| to_requested_at(ms, now))
}

/// When this server sent a person to their provider, as it signed it into the sign-in, unless that
/// is longer ago than a confirmation lasts or still to come (`SignInAgain.toRequestedAt`).
fn to_requested_at(ms: i64, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if ms <= 0 {
        return None;
    }
    let window_ms = REAUTHENTICATION_WINDOW_IN_MINUTES * 60 * 1000;
    let skew_ms = SIGN_IN_AGAIN_CLOCK_SKEW_IN_SECONDS * 1000;
    let age = now.timestamp_millis() - ms;
    if age > window_ms || age < -skew_ms {
        return None;
    }
    DateTime::from_timestamp_millis(ms)
}

/// Reads an OIDC ID token's `auth_time` claim (seconds since Unix epoch)
/// (`SignInAgain.readAuthTime`).
pub fn read_auth_time(claims: &Map<String, Value>) -> Option<DateTime<Utc>> {
    let value = claims.get("auth_time")?;
    let seconds = if let Some(i) = value.as_i64() {
        (i > 0).then_some(i as f64)?
    } else {
        let f = value.as_f64()?;
        (f.is_finite() && f > 0.0).then_some(f)?
    };
    let ms = (seconds * 1000.0).round() as i64;
    DateTime::from_timestamp_millis(ms)
}

/// Prefix for SAML `AuthnRequest` IDs carrying a signed `SignInAgain` timestamp
/// (`SamlSignInAgainRequest.ts`, #13891).
pub const SAML_SIGN_IN_AGAIN_REQUEST_PREFIX: &str = "ONEUPTIME_SIGN_IN_AGAIN_";

/// Purpose label used to derive the HMAC key for SAML `SignInAgain` request IDs.
const SAML_SIGN_IN_AGAIN_PURPOSE: &str = "saml-sign-in-again-request";

/// Creates a signed SAML `AuthnRequest` ID for the provider `provider_id` encoding
/// `requested_at` (epoch ms in base36), an 8-byte random nonce, and a 32-hex-char HMAC-SHA256
/// signature over the provider, the time and the nonce (Node's `SignInAgain.createSamlRequestId`):
/// a response of another provider names no request of this one.
pub fn create_saml_sign_in_again_request_id(
    key: &TokenSigningKey,
    provider_id: &str,
    requested_at: DateTime<Utc>,
) -> String {
    let ms = u64::try_from(requested_at.timestamp_millis().max(0)).unwrap_or(0);
    let ts_b36 = encode_base36(ms);
    let mut nonce = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let nonce_hex = hex::encode(nonce);
    let sig = sign_saml_request_parts(key, provider_id, &ts_b36, &nonce_hex);
    format!("{SAML_SIGN_IN_AGAIN_REQUEST_PREFIX}{ts_b36}_{nonce_hex}_{sig}")
}

/// Verifies a SAML `InResponseTo` request ID created by
/// [`create_saml_sign_in_again_request_id`] for the provider `provider_id` in constant time and
/// returns its `requested_at` timestamp, or `None` if invalid, tampered, another provider's, sent
/// longer ago than `REAUTHENTICATION_WINDOW_IN_MINUTES` or ahead of `now` (Node's
/// `SignInAgain.readSamlRequestId`).
pub fn read_saml_sign_in_again_request_id(
    key: &TokenSigningKey,
    provider_id: &str,
    request_id: &str,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let rest = request_id
        .trim()
        .strip_prefix(SAML_SIGN_IN_AGAIN_REQUEST_PREFIX)?;
    let mut parts = rest.split('_');
    let ts_b36 = parts.next()?;
    let nonce_hex = parts.next()?;
    let sig = parts.next()?;
    if parts.next().is_some()
        || ts_b36.is_empty()
        || nonce_hex.len() != 16
        || !nonce_hex.bytes().all(|b| b.is_ascii_hexdigit())
        || sig.len() != 32
        || !sig.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let expected = sign_saml_request_parts(key, provider_id, ts_b36, nonce_hex);
    if !bool::from(
        expected
            .as_bytes()
            .ct_eq(sig.to_ascii_lowercase().as_bytes()),
    ) {
        return None;
    }
    let ms = u64::from_str_radix(ts_b36, 36).ok()?;
    to_requested_at(i64::try_from(ms).ok()?, now)
}

/// HMAC-SHA256 under the key of this purpose alone over the provider (lowercase), the time and
/// the nonce, the first 32 hex characters (Node's `SignInAgain.signSamlRequestId`).
fn sign_saml_request_parts(
    key: &TokenSigningKey,
    provider_id: &str,
    ts_b36: &str,
    nonce_hex: &str,
) -> String {
    let purpose_key = ou_crypto::derive_purpose_key(key.active_key(), SAML_SIGN_IN_AGAIN_PURPOSE);
    let message = format!(
        "{}|{ts_b36}|{nonce_hex}",
        provider_id.trim().to_ascii_lowercase()
    );
    let tag = aws_lc_rs::hmac::sign(
        &aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &purpose_key),
        message.as_bytes(),
    );
    hex::encode(&tag.as_ref()[..16])
}

fn encode_base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_string();
    }
    let mut buf = Vec::new();
    while value > 0 {
        buf.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    buf.reverse();
    String::from_utf8(buf).unwrap_or_else(|_| "0".to_string())
}

/// Per-session sign-in record stored in `UserSession.additionalInfo` (`SessionSignIn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSignIn {
    /// Primary sign-in method.
    pub method: SignInMethod,
    /// Optional second factor.
    pub second_factor: Option<SecondFactor>,
    /// Optional SSO provider display name (SAML/OIDC only).
    pub sso_provider_name: Option<String>,
    /// Optional SSO provider UUID (SAML/OIDC only).
    pub sso_provider_id: Option<String>,
    /// Optional owning project UUID (project SAML/OIDC only).
    pub sso_project_id: Option<String>,
    /// Optional Sign In Again outcome.
    pub sign_in_again: Option<SessionSignInAgain>,
}

impl SessionSignIn {
    /// Simple non-SSO sign-in record without a second factor.
    pub fn simple(method: SignInMethod) -> Self {
        Self {
            method,
            second_factor: None,
            sso_provider_name: None,
            sso_provider_id: None,
            sso_project_id: None,
            sign_in_again: None,
        }
    }

    /// Sign-in record with a second factor.
    pub fn with_second_factor(method: SignInMethod, second_factor: SecondFactor) -> Self {
        Self {
            method,
            second_factor: Some(second_factor),
            sso_provider_name: None,
            sso_provider_id: None,
            sso_project_id: None,
            sign_in_again: None,
        }
    }
}

fn sanitize_sign_in_text(value: Option<&str>) -> Option<String> {
    let raw = value?;
    let bounded = slice_max_chars(raw, SHORT_TEXT_LIMIT * 4);
    let one_line = bounded
        .split(['\r', '\n', '\t'])
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = one_line.trim();
    if trimmed.is_empty() {
        return None;
    }
    truncate_short_text(Some(trimmed), SHORT_TEXT_LIMIT).map(|s| s.trim().to_string())
}

/// Builds the `additionalInfo` JSON object stored on `UserSession`
/// (`toSessionSignInInfo` merged with `isGlobalLogin`).
pub fn build_session_additional_info(
    is_global_login: bool,
    sign_in: Option<&SessionSignIn>,
    origin: Option<&RequestOrigin>,
) -> Value {
    let mut map = session_sign_in_info(sign_in, origin);
    map.insert("isGlobalLogin".to_string(), Value::Bool(is_global_login));
    Value::Object(map)
}

/// What the `additionalInfo` of any session says of its sign-in: how somebody signed in, on
/// which device and where (`toSessionSignInInfo`).
pub(crate) fn session_sign_in_info(
    sign_in: Option<&SessionSignIn>,
    origin: Option<&RequestOrigin>,
) -> Map<String, Value> {
    let mut map = Map::new();
    if let Some(sign_in) = sign_in {
        map.insert(
            "signInMethod".to_string(),
            Value::String(sign_in.method.as_str().to_string()),
        );
        if let Some(sf) = sign_in.second_factor {
            map.insert(
                "secondFactor".to_string(),
                Value::String(sf.as_str().to_string()),
            );
        }
        if sign_in.method.is_single_sign_on() {
            if let Some(name) = sanitize_sign_in_text(sign_in.sso_provider_name.as_deref()) {
                map.insert("ssoProviderName".to_string(), Value::String(name));
            }
            if let Some(provider_id) = &sign_in.sso_provider_id {
                if !provider_id.is_empty() {
                    map.insert(
                        "ssoProviderId".to_string(),
                        Value::String(provider_id.clone()),
                    );
                }
            }
            if let Some(project_id) = &sign_in.sso_project_id {
                if !project_id.is_empty() {
                    map.insert("projectId".to_string(), Value::String(project_id.clone()));
                }
            }
        }
        if let Some(again) = &sign_in.sign_in_again {
            let obj = match again {
                SessionSignInAgain::Confirmed { reauthenticated_at } => {
                    let mut m = Map::new();
                    m.insert(
                        "reauthenticatedAt".to_string(),
                        Value::String(
                            reauthenticated_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                        ),
                    );
                    Value::Object(m)
                }
                SessionSignInAgain::Refused { refusal } => {
                    let mut m = Map::new();
                    m.insert(
                        "refusal".to_string(),
                        Value::String(refusal.as_str().to_string()),
                    );
                    Value::Object(m)
                }
            };
            map.insert("signInAgain".to_string(), obj);
        }
    }
    if let Some(origin) = origin {
        if let Some(device) = sanitize_sign_in_text(origin.device.as_deref()) {
            map.insert("signInDevice".to_string(), Value::String(device));
        }
        if let Some(location) = sanitize_sign_in_text(origin.location.as_deref()) {
            map.insert("signInLocation".to_string(), Value::String(location));
        }
    }
    map
}

/// Where a session was signed in to from, as its row keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignedInFrom {
    /// The `User-Agent` of its browser or app.
    pub user_agent: Option<String>,
    /// The place the server's CDN named (`signInLocation`), its country last.
    pub location: Option<String>,
}

impl SignedInFrom {
    /// Whether an account that was signed in to from `before` knows this kind of device and this
    /// country. A browser's version says nothing, as it changes every few weeks, and nor does a
    /// place that nobody named.
    pub fn is_known_from(&self, before: &[Self]) -> bool {
        let countries: Vec<&str> = before.iter().filter_map(Self::country).collect();
        let is_known_country = self
            .country()
            .is_none_or(|country| countries.is_empty() || countries.contains(&country));
        is_known_country
            && before
                .iter()
                .any(|earlier| earlier.device() == self.device())
    }

    fn country(&self) -> Option<&str> {
        self.location.as_deref()?.rsplit(", ").next()
    }

    fn device(&self) -> DeviceDetails {
        DeviceDetails {
            browser_version: None,
            ..UserAgentDevice::read(self.user_agent.as_deref(), None)
        }
    }
}

/// Reads a confirmed `signInAgain.reauthenticatedAt` timestamp from
/// `UserSession.additionalInfo`, if present and valid.
pub fn read_sign_in_again_reauthenticated_at(
    additional_info: Option<&Value>,
) -> Option<DateTime<Utc>> {
    let raw = additional_info?
        .get("signInAgain")?
        .get("reauthenticatedAt")?
        .as_str()?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Reads back a [`SessionSignIn`] from `UserSession.additionalInfo`.
pub fn read_session_sign_in(additional_info: Option<&Value>) -> Option<SessionSignIn> {
    let info = additional_info?.as_object()?;
    let method = SignInMethod::from_wire(info.get("signInMethod")?.as_str()?)?;
    let second_factor = info
        .get("secondFactor")
        .and_then(Value::as_str)
        .and_then(SecondFactor::from_wire);
    let (sso_provider_name, sso_provider_id, sso_project_id) = if method.is_single_sign_on() {
        (
            sanitize_sign_in_text(info.get("ssoProviderName").and_then(Value::as_str)),
            info.get("ssoProviderId")
                .and_then(Value::as_str)
                .filter(|s| uuid::Uuid::parse_str(s).is_ok())
                .map(str::to_string),
            info.get("projectId")
                .and_then(Value::as_str)
                .filter(|s| uuid::Uuid::parse_str(s).is_ok())
                .map(str::to_string),
        )
    } else {
        (None, None, None)
    };
    let sign_in_again = info.get("signInAgain").and_then(|v| {
        if let Some(at) = v
            .get("reauthenticatedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        {
            return Some(SessionSignInAgain::Confirmed {
                reauthenticated_at: at.with_timezone(&Utc),
            });
        }
        v.get("refusal")
            .and_then(Value::as_str)
            .and_then(SignInAgainRefusal::from_wire)
            .map(|refusal| SessionSignInAgain::Refused { refusal })
    });
    Some(SessionSignIn {
        method,
        second_factor,
        sso_provider_name,
        sso_provider_id,
        sso_project_id,
        sign_in_again,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;
    use serde_json::json;

    #[test]
    fn extract_device_info_respects_node_precedence_and_truncates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert("x-device-name", HeaderValue::from_static("Work MacBook"));
        headers.insert("x-device-os", HeaderValue::from_static("macOS 15"));
        let body = json!({
            "deviceName": "Ignored Body Name",
            "deviceType": "desktop",
            "data": {
                "deviceBrowser": "Chrome 130",
                "device-os": "Ignored OS",
            }
        });
        let info = extract_device_info(&headers, Some(&body));
        assert_eq!(info.device_name.as_deref(), Some("Work MacBook"));
        assert_eq!(info.device_type.as_deref(), Some("desktop"));
        assert_eq!(info.device_os.as_deref(), Some("macOS 15"));
        assert_eq!(info.device_browser.as_deref(), Some("Chrome 130"));

        // Truncates at 100 chars.
        let long = "a".repeat(150);
        let long_body = json!({ "device-name": long });
        let truncated = extract_device_info(&HeaderMap::new(), Some(&long_body));
        assert_eq!(
            truncated.device_name.as_deref().map(str::len),
            Some(SHORT_TEXT_LIMIT)
        );
        Ok(())
    }

    #[test]
    fn user_agent_device_matches_node_allowlist() -> Result<(), Box<dyn std::error::Error>> {
        let chrome_mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(Some(chrome_mac), None)).as_deref(),
            Some("Chrome 130 on macOS")
        );

        let brave_hints = UserAgentClientHints {
            brands: Some(r#""Chromium";v="130", "Brave";v="130", "Not?A_Brand";v="99""#),
            mobile: Some("?0"),
            platform: Some(r#""macOS""#),
        };
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(Some(chrome_mac), Some(&brave_hints)))
                .as_deref(),
            Some("Brave 130 on macOS")
        );

        let safari_iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1";
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(Some(safari_iphone), None)).as_deref(),
            Some("Safari 18 on iPhone")
        );

        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(Some("curl/8.7.1"), None)).as_deref(),
            Some("curl")
        );
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(Some("node"), None)).as_deref(),
            Some("A Node.js script")
        );
        // Untrusted arbitrary text never echoes back.
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Your account is locked. Call +1-555-0100"),
                None
            )),
            None
        );
        Ok(())
    }

    /// What `JudgeSignInAgain.test.ts` holds `judgeSignInAgain` to, for somebody sent to their
    /// provider forty seconds ago.
    #[test]
    fn a_sign_in_again_is_judged_by_when_the_provider_signed_the_person_in() {
        let now =
            DateTime::<Utc>::from_timestamp_millis(1_795_168_800_000).unwrap_or_else(Utc::now);
        let seconds = chrono::Duration::seconds;
        let a_moment = chrono::Duration::milliseconds(1);
        let (skew, window) = (seconds(60), seconds(600));
        let confirmed = |at| SessionSignInAgain::Confirmed {
            reauthenticated_at: at,
        };
        let refused = |refusal| SessionSignInAgain::Refused { refusal };
        let sent = now - seconds(40);
        for (signed_in, proves) in [
            (Some(sent + seconds(15)), confirmed(sent + seconds(15))),
            (Some(sent), confirmed(sent)),
            // The provider's clock a little behind, or ahead: never from a time to come.
            (Some(sent - skew), confirmed(sent - skew)),
            (Some(now + skew / 2), confirmed(now)),
            (Some(now + skew), confirmed(now)),
            // A session the provider already had.
            (
                Some(sent - skew - a_moment),
                refused(SignInAgainRefusal::ReusedSession),
            ),
            (
                Some(sent - seconds(8 * 60 * 60)),
                refused(SignInAgainRefusal::ReusedSession),
            ),
            // No time, or one that has not happened.
            (None, refused(SignInAgainRefusal::NoSignInTime)),
            (
                Some(now + skew + a_moment),
                refused(SignInAgainRefusal::NoSignInTime),
            ),
        ] {
            assert_eq!(
                judge_sign_in_again(sent, signed_in, now),
                proves,
                "{signed_in:?}"
            );
        }
        // Signed in longer ago than a confirmation lasts, whenever they were sent there.
        let sent = now - window - seconds(60);
        assert_eq!(
            judge_sign_in_again(sent, Some(now - window), now),
            refused(SignInAgainRefusal::ReusedSession)
        );
        let still_lasts = now - window + seconds(1);
        assert_eq!(
            judge_sign_in_again(sent, Some(still_lasts), now),
            confirmed(still_lasts)
        );
    }

    /// The page shows a reason for the words it knows, and says nothing to any other.
    #[test]
    fn a_sign_in_again_says_why_in_the_words_the_page_knows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let page = include_str!("../../../../packages/Common/Types/Accounts/Reauthentication.ts");
        let (_, known) = page
            .split_once("export enum SignInAgainRefusal {")
            .ok_or("the page's reasons have moved")?;
        let (known, _) = known
            .split_once('}')
            .ok_or("the page's reasons do not end")?;
        let known: Vec<&str> = known
            .lines()
            .filter_map(|line| line.trim().strip_suffix("\",")?.split_once(" = \""))
            .map(|(_, word)| word)
            .collect();
        let ours = [
            SignInAgainRefusal::ReusedSession,
            SignInAgainRefusal::NoSignInTime,
        ];
        assert_eq!(known, ours.map(SignInAgainRefusal::as_str));
        for refusal in ours {
            let word = refusal.as_str();
            assert_eq!(SignInAgainRefusal::from_wire(word), Some(refusal));
            assert_eq!(serde_json::to_value(refusal)?, json!(word));
        }
        assert_eq!(SignInAgainRefusal::from_wire("other"), None);
        Ok(())
    }

    #[test]
    fn a_session_keeps_how_it_was_signed_in() {
        let provider_id = "11111111-1111-4111-8111-111111111111".to_string();
        let project_id = "22222222-2222-4222-8222-222222222222".to_string();
        let sign_in = SessionSignIn {
            method: SignInMethod::OpenIdConnect,
            second_factor: None,
            sso_provider_name: Some("Okta".to_string()),
            sso_provider_id: Some(provider_id.clone()),
            sso_project_id: Some(project_id.clone()),
            sign_in_again: Some(SessionSignInAgain::Confirmed {
                reauthenticated_at: Utc::now(),
            }),
        };
        let origin = RequestOrigin {
            ip_address: Some("203.0.113.7".to_string()),
            location: Some("Berlin, Germany".to_string()),
            device: Some("Chrome 130 on macOS".to_string()),
        };
        let info = build_session_additional_info(false, Some(&sign_in), Some(&origin));
        assert_eq!(info["isGlobalLogin"], json!(false));
        assert_eq!(info["signInMethod"], json!("OpenID Connect single sign-on"));
        assert_eq!(info["ssoProviderName"], json!("Okta"));
        assert_eq!(info["ssoProviderId"], json!(provider_id));
        assert_eq!(info["projectId"], json!(project_id));
        assert_eq!(info["signInDevice"], json!("Chrome 130 on macOS"));
        assert_eq!(info["signInLocation"], json!("Berlin, Germany"));
        assert!(read_sign_in_again_reauthenticated_at(Some(&info)).is_some());

        let decoded = read_session_sign_in(Some(&info));
        assert_eq!(
            decoded.as_ref().map(|s| s.method),
            Some(SignInMethod::OpenIdConnect)
        );
        assert_eq!(
            decoded
                .as_ref()
                .and_then(|s| s.sso_provider_name.as_deref()),
            Some("Okta")
        );
    }

    #[test]
    fn saml_sign_in_again_request_id_round_trips_and_rejects_tampering() {
        let key = TokenSigningKey::from_encryption_secret(Some("test-saml-sign-in-again-key-99"));
        let other =
            TokenSigningKey::from_encryption_secret(Some("other-saml-sign-in-again-key-00"));
        let now =
            DateTime::<Utc>::from_timestamp_millis(1_730_000_123_456).unwrap_or_else(Utc::now);
        let provider = "5e000000-0000-4000-8000-0000000000aa";
        let id = create_saml_sign_in_again_request_id(&key, provider, now);
        assert!(id.starts_with(SAML_SIGN_IN_AGAIN_REQUEST_PREFIX));
        let read = |key: &TokenSigningKey, provider: &str, id: &str| {
            read_saml_sign_in_again_request_id(key, provider, id, now)
        };
        assert_eq!(read(&key, provider, &id), Some(now));
        assert_eq!(read(&key, &provider.to_ascii_uppercase(), &id), Some(now));
        assert_eq!(read(&other, provider, &id), None);
        // Another provider of the same server names no request of this one.
        let another = "5e000000-0000-4000-8000-0000000000bb";
        assert_eq!(read(&key, another, &id), None);
        let mut tampered = id.clone();
        tampered.pop();
        tampered.push(if id.ends_with('a') { 'b' } else { 'a' });
        assert_eq!(read(&key, provider, &tampered), None);
        assert_eq!(read(&key, provider, "_plain_id"), None);
        // Answered longer after it was sent than a confirmation lasts, or before it was sent, give
        // or take the clocks' skew.
        for (seconds, requested_at) in [
            (10 * 60, Some(now)),
            (10 * 60 + 1, None),
            (-60, Some(now)),
            (-61, None),
        ] {
            let answered = now + chrono::Duration::seconds(seconds);
            assert_eq!(
                read_saml_sign_in_again_request_id(&key, provider, &id, answered),
                requested_at,
                "{seconds}"
            );
        }
    }

    #[test]
    fn device_ua_client_hints_geo_headers_and_sign_in_enums_exhaustive() {
        // Truncate edge cases & value_as_non_empty_string Array/Number forms.
        assert_eq!(truncate_short_text(Some("abc"), 0), None);
        assert_eq!(truncate_short_text(Some("   "), 10), None);
        let arr_body = json!({
            "deviceName": ["ArrayDevice", "Second"],
            "deviceType": [""],
            "deviceOs": 123,
            "deviceBrowser": "  "
        });
        let arr_info = extract_device_info(&HeaderMap::new(), Some(&arr_body));
        assert_eq!(arr_info.device_name.as_deref(), Some("ArrayDevice"));
        assert_eq!(arr_info.device_type, None);
        assert_eq!(arr_info.device_os, None);
        assert_eq!(arr_info.device_browser, None);

        // DeviceKind & OperatingSystem string forms.
        assert_eq!(DeviceKind::Desktop.as_lower_str(), "desktop");
        assert_eq!(DeviceKind::Phone.as_lower_str(), "phone");
        assert_eq!(DeviceKind::Tablet.as_lower_str(), "tablet");
        for (os, name) in [
            (OperatingSystem::Windows, "Windows"),
            (OperatingSystem::MacOS, "macOS"),
            (OperatingSystem::IOS, "iOS"),
            (OperatingSystem::IPadOS, "iPadOS"),
            (OperatingSystem::Android, "Android"),
            (OperatingSystem::ChromeOS, "ChromeOS"),
            (OperatingSystem::Linux, "Linux"),
        ] {
            assert_eq!(os.as_str(), name);
        }

        // Browsers, OSes, version edge cases, token word boundary, and UA length cap.
        let long_ua = format!("{} Chrome/130", "x".repeat(600));
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(Some(&long_ua), None)),
            None
        );
        // Word-char before token is skipped; >5 digit version returns no version.
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("MyChrome/99 Chrome/123456"),
                None
            ))
            .as_deref(),
            Some("Chrome")
        );
        // Safari without Version/, MSIE, Trident rv:, OSes (iPad, Android phone/tablet, CrOS, Windows, Linux).
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Mozilla/5.0 (iPad; CPU OS 17_0 like Mac OS X) Safari/604.1"),
                None
            ))
            .as_deref(),
            Some("Unknown browser on iPad")
        );
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Mozilla/5.0 (compatible; MSIE 10.0; Windows NT 6.1)"),
                None
            ))
            .as_deref(),
            Some("Internet Explorer 10 on Windows")
        );
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Mozilla/5.0 (Windows NT 6.3; Trident/7.0; rv:11.0) like Gecko"),
                None
            ))
            .as_deref(),
            Some("Internet Explorer 11 on Windows")
        );
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Mozilla/5.0 (Linux; Android 14; Pixel 8) Mobile Chrome/129.0"),
                None
            ))
            .as_deref(),
            Some("Chrome 129 on Android")
        );
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Mozilla/5.0 (Linux; Android 14; Tab) Chrome/129.0"),
                None
            ))
            .as_deref(),
            Some("Chrome 129 on Android tablet")
        );
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Mozilla/5.0 (X11; CrOS x86_64) Chrome/128.0"),
                None
            ))
            .as_deref(),
            Some("Chrome 128 on ChromeOS")
        );
        assert_eq!(
            UserAgentDevice::describe(&UserAgentDevice::read(
                Some("Mozilla/5.0 (X11; Linux x86_64) Firefox/127.0"),
                None
            ))
            .as_deref(),
            Some("Firefox 127 on Linux")
        );

        // Client hints: malformed quotes, platform fallback, mobile ?1 / ?0 (Android tablet vs desktop).
        let mut ch_headers = HeaderMap::new();
        ch_headers.insert(
            "sec-ch-ua",
            HeaderValue::from_static(r#"noquote, "unclosed, "Google Chrome";v="131""#),
        );
        ch_headers.insert(
            "sec-ch-ua-platform",
            HeaderValue::from_static(r#""Android""#),
        );
        ch_headers.insert("sec-ch-ua-mobile", HeaderValue::from_static("?0"));
        assert_eq!(
            UserAgentDevice::describe_request(&ch_headers).as_deref(),
            Some("Chrome 131 on Android tablet")
        );
        let phone_hints = UserAgentClientHints {
            brands: None,
            mobile: Some("?1"),
            platform: Some(r#""iOS""#),
        };
        let phone_dev = UserAgentDevice::read(None, Some(&phone_hints));
        assert_eq!(phone_dev.device_kind, Some(DeviceKind::Phone));
        let desk_hints = UserAgentClientHints {
            brands: None,
            mobile: Some("?0"),
            platform: Some(r#""iOS""#),
        };
        let desk_dev = UserAgentDevice::read(None, Some(&desk_hints));
        assert_eq!(desk_dev.device_kind, Some(DeviceKind::Desktop));

        // TrustedGeoHeaderNames::from_env + location_from_headers percent decoding, Tor/XX/ZZ, dedup, invalid chars.
        let geo_env = EnvSource::from_pairs([
            ("TRUSTED_GEO_COUNTRY_HEADER", "CF-IPCountry"),
            ("TRUSTED_GEO_REGION_HEADER", "CF-Region"),
            ("TRUSTED_GEO_CITY_HEADER", "CF-City"),
        ]);
        let geo_names = TrustedGeoHeaderNames::from_env(&geo_env);
        let mut geo_headers = HeaderMap::new();
        geo_headers.insert("cf-city", HeaderValue::from_static("S%C3%A3o%20Paulo"));
        geo_headers.insert("cf-region", HeaderValue::from_static("s%C3%A3o%20paulo"));
        geo_headers.insert("cf-ipcountry", HeaderValue::from_static("T1"));
        assert_eq!(
            location_from_headers(&geo_headers, &geo_names).as_deref(),
            Some("São Paulo, Tor network")
        );
        let mut bad_geo = HeaderMap::new();
        bad_geo.insert(
            "cf-city",
            HeaderValue::from_static("<script>alert(1)</script>"),
        );
        bad_geo.insert("cf-region", HeaderValue::from_static("%FF%FE"));
        bad_geo.insert("cf-ipcountry", HeaderValue::from_static("XX"));
        assert_eq!(location_from_headers(&bad_geo, &geo_names), None);
        bad_geo.insert("cf-ipcountry", HeaderValue::from_static("ZZ"));
        assert_eq!(location_from_headers(&bad_geo, &geo_names), None);

        // RequestOriginReader::read and what an email says of it, in its reader's zone, clock and
        // language, and with no request to describe.
        geo_headers.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.1"));
        let origin = RequestOriginReader::from_env(&geo_env).read(&geo_headers, None);
        let at = DateTime::from_timestamp(1_798_035_240, 0).unwrap_or_default();
        let written = |reader, origin| {
            let vars = RequestOriginEmailVars::written_for(reader, origin, at);
            [
                vars.requested_at,
                vars.request_ip_address,
                vars.request_location,
                vars.request_device,
            ]
        };
        let berlin = EmailReader {
            timezone: Some("Europe/Berlin"),
            clock_format: Some("24-hour"),
            language: Some("de"),
        };
        assert_eq!(
            written(EmailReader::default(), Some(&origin)),
            [
                "Dec 23, 2026, 2:14 PM UTC",
                "198.51.100.1",
                "São Paulo, Tor network",
                UNKNOWN_DEVICE
            ]
        );
        assert_eq!(
            written(berlin, Some(&origin)),
            [
                "23. Dez. 2026, 15:14 CET",
                "198.51.100.1",
                "São Paulo, Tor network",
                "Unbekanntes Gerät"
            ]
        );
        assert_eq!(
            written(berlin, None),
            ["23. Dez. 2026, 15:14 CET", "", "", ""]
        );

        // SignInMethod, SecondFactor wire round-trips + unknowns.
        for method in [
            SignInMethod::Password,
            SignInMethod::SignInLink,
            SignInMethod::Passkey,
            SignInMethod::Google,
            SignInMethod::Microsoft,
            SignInMethod::Vercel,
            SignInMethod::Saml,
            SignInMethod::OpenIdConnect,
        ] {
            assert_eq!(SignInMethod::from_wire(method.as_str()), Some(method));
        }
        assert_eq!(SignInMethod::from_wire("Unknown"), None);
        for sf in [
            SecondFactor::AuthenticatorApp,
            SecondFactor::SecurityKey,
            SecondFactor::BackupCode,
        ] {
            assert_eq!(SecondFactor::from_wire(sf.as_str()), Some(sf));
        }
        assert_eq!(SecondFactor::from_wire("SMS"), None);

        // read_state_requested_at, read_auth_time, encode_base36(0), SAML request ID malformed inputs.
        let now = Utc::now();
        assert_eq!(read_state_requested_at(None, now), None);
        assert_eq!(read_state_requested_at(Some(0), now), None);
        assert_eq!(
            read_state_requested_at(Some(now.timestamp_millis() - 20 * 60 * 1000), now),
            None
        );
        assert_eq!(
            read_state_requested_at(Some(now.timestamp_millis() + 120 * 1000), now),
            None
        );
        assert!(read_state_requested_at(Some(now.timestamp_millis() - 5000), now).is_some());

        let mut claims = Map::new();
        assert_eq!(read_auth_time(&claims), None);
        claims.insert("auth_time".into(), json!(0));
        assert_eq!(read_auth_time(&claims), None);
        claims.insert("auth_time".into(), json!(1_700_000_000.5));
        assert!(read_auth_time(&claims).is_some());
        claims.insert("auth_time".into(), json!(1_700_000_000_i64));
        assert!(read_auth_time(&claims).is_some());
        assert_eq!(encode_base36(0), "0");

        let key = TokenSigningKey::from_encryption_secret(Some("test-saml-key"));
        assert_eq!(
            read_saml_sign_in_again_request_id(
                &key,
                "p1",
                &format!("{SAML_SIGN_IN_AGAIN_REQUEST_PREFIX}a_b_c_extra"),
                now
            ),
            None
        );
        assert_eq!(
            read_saml_sign_in_again_request_id(
                &key,
                "p1",
                &format!("{SAML_SIGN_IN_AGAIN_REQUEST_PREFIX}a_short_sig"),
                now
            ),
            None
        );

        // SessionSignIn with second_factor + Refused sign_in_again round-trip.
        let mut with_sf =
            SessionSignIn::with_second_factor(SignInMethod::Password, SecondFactor::BackupCode);
        with_sf.sign_in_again = Some(SessionSignInAgain::Refused {
            refusal: SignInAgainRefusal::ReusedSession,
        });
        let info = build_session_additional_info(
            true,
            Some(&with_sf),
            Some(&RequestOrigin {
                ip_address: None,
                location: Some("  \t\n ".into()),
                device: Some("Chrome\n130".into()),
            }),
        );
        assert_eq!(info["signInDevice"], json!("Chrome 130"));
        assert!(info.get("signInLocation").is_none());
        let parsed_sf = read_session_sign_in(Some(&info));
        assert_eq!(parsed_sf, Some(with_sf));
    }

    #[test]
    fn a_place_is_named_as_a_person_reads_it() -> Result<(), Box<dyn std::error::Error>> {
        let names = TrustedGeoHeaderNames {
            country: Some("cf-ipcountry".to_string()),
            region: None,
            city: Some("cf-ipcity".to_string()),
        };
        let cases: [(&[u8], &str, Option<&str>); 11] = [
            // A city past ASCII, in UTF-8, in Latin-1 and percent-encoded.
            ("München".as_bytes(), "DE", Some("München, Germany")),
            ("東京".as_bytes(), "JP", Some("東京, Japan")),
            (b"Malm\xF6", "SE", Some("Malmö, Sweden")),
            (b"S%C3%A3o%20Paulo", "br", Some("São Paulo, Brazil")),
            // A country by its code, and one that came with its name.
            (b"Singapore", "SG", Some("Singapore")),
            (b"Lyon", "France", Some("Lyon, France")),
            (b"", "QQ", Some("QQ")),
            (b"", "T1", Some("Tor network")),
            (b"", "XX", None),
            // What is not written as a place is.
            (b"<b>Berlin</b>", "DE", Some("Germany")),
            (b"100%ZZ", "US", Some("United States")),
        ];
        for (city, country, place) in cases {
            let mut headers = HeaderMap::new();
            headers.insert("cf-ipcity", HeaderValue::from_bytes(city)?);
            headers.insert("cf-ipcountry", HeaderValue::from_str(country)?);
            assert_eq!(location_from_headers(&headers, &names).as_deref(), place);
        }
        Ok(())
    }

    #[test]
    fn a_sign_in_is_known_by_the_devices_and_the_countries_before_it() {
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
        let windows = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
        let phone = "Mozilla/5.0 (Linux; Android 14; Pixel 8) Mobile Chrome/130.0";
        let tablet = "Mozilla/5.0 (Linux; Android 14; Tab) Chrome/130.0";
        let of = |user_agent: Option<&str>, location: Option<&str>| SignedInFrom {
            user_agent: user_agent.map(str::to_string),
            location: location.map(str::to_string),
        };
        let berlin = Some("Berlin, Germany");
        let newer = mac.replace("Chrome/130", "Chrome/143");
        let edge = format!("{mac} Edg/130.0.0.0");
        let at_home = [of(Some(mac), berlin)];
        // (the browser, the place, whether it is known, the case)
        for (user_agent, location, is_known, case) in [
            (Some(mac), berlin, true, "the same"),
            (Some(&*newer), berlin, true, "a newer version"),
            (Some(&*edge), berlin, false, "another browser"),
            (Some(windows), berlin, false, "another system"),
            (Some("curl/8.5.0"), berlin, false, "a program"),
            (None, berlin, false, "a device nobody knows"),
            (Some(mac), Some("Kiel, Germany"), true, "another city"),
            (Some(mac), Some("Germany"), true, "a country without a city"),
            (Some(mac), Some("Paris, France"), false, "abroad"),
            (Some(mac), Some("Tor network"), false, "Tor"),
            (Some(mac), None, true, "a place nobody named"),
            (Some(windows), None, false, "another system there"),
        ] {
            let here = of(user_agent, location);
            assert_eq!(here.is_known_from(&at_home), is_known, "{case}");
        }

        // Each device and each country is known, whichever of them was where. A sign-in from a
        // place that nobody named vouches for no country.
        let travelled = [
            of(Some(mac), berlin),
            of(Some(phone), Some("Paris, France")),
            of(Some(windows), None),
        ];
        for (user_agent, location, is_known) in [
            (mac, Some("Lyon, France"), true),
            (windows, Some("Nice, France"), true),
            (windows, Some("Rome, Italy"), false),
            (phone, None, true),
            (tablet, Some("Paris, France"), false),
        ] {
            let here = of(Some(user_agent), location);
            assert_eq!(here.is_known_from(&travelled), is_known, "{here:?}");
        }

        // The first place that anybody names says nothing: there is none to compare it with.
        let nowhere = [of(Some(mac), None)];
        assert!(of(Some(mac), berlin).is_known_from(&nowhere));
        assert!(!of(Some(windows), berlin).is_known_from(&nowhere));

        for (before, user_agent, is_known) in [
            // Two devices nobody knows are of one kind.
            (None, "Acme-Backup/1", true),
            (Some("curl/8.5.0"), "curl/7.1.2", true),
            (Some("curl/8.5.0"), "Wget/1.21", false),
        ] {
            let here = of(Some(user_agent), None);
            assert_eq!(
                here.is_known_from(&[of(before, None)]),
                is_known,
                "{user_agent} after {before:?}"
            );
        }
    }
}
