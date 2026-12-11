//! Server-side geolocation:
//! 1. Opt-in fail-closed trusted CDN/proxy header parsing matching
//!    `packages/Common/Server/Utils/RequestOrigin/RequestLocation.ts` and
//!    `SessionReplayIngest.ts`.
//! 2. MaxMind `.mmdb` database lookup (`maxminddb`) for offline IP-to-location resolution.

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use thiserror::Error;

const MAX_HEADER_VALUE_LENGTH: usize = 512;
const MAX_PLACE_NAME_LENGTH: usize = 64;

/// GeoIP database errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum GeoIpError {
    /// Opening or parsing a `.mmdb` database failed.
    #[error("failed to load MaxMind database: {0}")]
    LoadFailed(String),
}

/// Validates an operator-declared trusted geo header name (`/^[a-z0-9_-]{1,128}$/`).
pub fn normalize_trusted_header_name(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        Some(trimmed)
    } else {
        None
    }
}

/// Sanitizes a trusted proxy place-name header matching `RequestLocation.readPlaceName`:
/// - Truncates to 512 bytes
/// - Decodes `%XX` percent-encoding when valid UTF-8
/// - Strips control/format characters, collapses whitespace, trims
/// - Enforces length `1..=64` and allowed place-name characters
pub fn sanitize_place_name(raw: &str) -> Option<String> {
    let bounded = if raw.len() > MAX_HEADER_VALUE_LENGTH {
        let mut end = MAX_HEADER_VALUE_LENGTH;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        &raw[..end]
    } else {
        raw
    };

    let decoded = if bounded.contains('%') {
        percent_decode_str(bounded)
            .decode_utf8()
            .map_or_else(|_| bounded.to_string(), |c| c.into_owned())
    } else {
        bounded.to_string()
    };

    let mut collapsed = String::with_capacity(decoded.len());
    let mut prev_space = true;
    for ch in decoded.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_PLACE_NAME_LENGTH {
        return None;
    }
    let valid = trimmed.chars().all(|ch| {
        ch.is_alphanumeric() || matches!(ch, ' ' | '.' | ',' | '\'' | '\u{2019}' | '(' | ')' | '-')
    });
    if valid {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Expands a 2-letter ISO country code or `"T1"` (`"Tor network"`), rejecting `"XX"`/`"ZZ"`.
pub fn describe_country(place: &str) -> Option<String> {
    let upper = place.to_ascii_uppercase();
    if upper == "T1" {
        return Some("Tor network".to_string());
    }
    if upper.len() != 2 || !upper.bytes().all(|b| b.is_ascii_uppercase()) {
        return Some(place.to_string());
    }
    if matches!(upper.as_str(), "XX" | "ZZ") {
        return None;
    }
    let expanded = match upper.as_str() {
        "US" => "United States",
        "GB" => "United Kingdom",
        "CA" => "Canada",
        "DE" => "Germany",
        "FR" => "France",
        "IN" => "India",
        "JP" => "Japan",
        "SG" => "Singapore",
        "AU" => "Australia",
        "NL" => "Netherlands",
        "BR" => "Brazil",
        "IE" => "Ireland",
        "SE" => "Sweden",
        "NO" => "Norway",
        "DK" => "Denmark",
        _ => return Some(upper),
    };
    Some(expanded.to_string())
}

/// Configuration specifying opt-in trusted proxy geo header names (all `None` = fail closed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedGeoHeaderConfig {
    /// `TRUSTED_GEO_COUNTRY_HEADER` (e.g. `cf-ipcountry`).
    pub country_header: Option<String>,
    /// `TRUSTED_GEO_REGION_HEADER` (e.g. `cf-region`).
    pub region_header: Option<String>,
    /// `TRUSTED_GEO_CITY_HEADER` (e.g. `cf-ipcity`).
    pub city_header: Option<String>,
}

/// Extracts a deduplicated `"City, Region, Country"` string from HTTP headers using
/// operator-declared trusted header names (matching `RequestLocation.fromHeaders`).
pub fn request_location_from_headers(
    headers: &BTreeMap<String, String>,
    cfg: &TrustedGeoHeaderConfig,
) -> Option<String> {
    let read = |header_opt: &Option<String>| -> Option<String> {
        let name = normalize_trusted_header_name(header_opt.as_deref())?;
        let raw = headers.get(&name)?;
        sanitize_place_name(raw)
    };

    let city = read(&cfg.city_header);
    let region = read(&cfg.region_header);
    let country = read(&cfg.country_header).and_then(|c| describe_country(&c));

    let mut parts: Vec<String> = Vec::new();
    for item in [city, region, country].into_iter().flatten() {
        if !parts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&item))
        {
            parts.push(item);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

/// Reads the 2-letter session-replay country code from an operator-declared header
/// (`SESSION_REPLAY_TRUSTED_GEO_HEADER`), rejecting `"XX"` and `"T1"`.
pub fn read_session_replay_country_code(
    headers: &BTreeMap<String, String>,
    trusted_header: Option<&str>,
) -> Option<String> {
    let header_name = normalize_trusted_header_name(trusted_header)?;
    let value = headers.get(&header_name)?.trim().to_ascii_uppercase();
    if value.len() == 2
        && value.bytes().all(|b| b.is_ascii_uppercase())
        && !matches!(value.as_str(), "XX" | "T1")
    {
        Some(value)
    } else {
        None
    }
}

/// Structured geolocation lookup result returned by `GeoIpDatabase`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeoIpLocation {
    /// Two-letter ISO 3166-1 country code (e.g. `"US"`).
    pub country_iso_code: Option<String>,
    /// English country name, if present in the `.mmdb` record.
    pub country_name: Option<String>,
    /// English primary subdivision/region name, if present.
    pub region_name: Option<String>,
    /// English city name, if present.
    pub city_name: Option<String>,
}

/// MaxMind `.mmdb` geolocation reader.
pub struct GeoIpDatabase {
    reader: maxminddb::Reader<Vec<u8>>,
}

impl std::fmt::Debug for GeoIpDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeoIpDatabase")
            .field("database_type", &self.reader.metadata.database_type)
            .field("ip_version", &self.reader.metadata.ip_version)
            .finish()
    }
}

impl GeoIpDatabase {
    /// Opens a `.mmdb` database file from disk.
    pub fn open_file(path: &Path) -> Result<Self, GeoIpError> {
        let reader = maxminddb::Reader::open_readfile(path)
            .map_err(|e| GeoIpError::LoadFailed(e.to_string()))?;
        Ok(Self { reader })
    }

    /// Loads a `.mmdb` database directly from an owned byte buffer.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, GeoIpError> {
        let reader = maxminddb::Reader::from_source(bytes)
            .map_err(|e| GeoIpError::LoadFailed(e.to_string()))?;
        Ok(Self { reader })
    }

    /// Looks up city/region/country metadata for `ip`.
    pub fn lookup(&self, ip: IpAddr) -> Option<GeoIpLocation> {
        let city: maxminddb::geoip2::City<'_> = self.reader.lookup(ip).ok()?;
        let country_iso_code = city
            .country
            .as_ref()
            .and_then(|c| c.iso_code)
            .map(ToString::to_string);
        let country_name = city
            .country
            .as_ref()
            .and_then(|c| c.names.as_ref())
            .and_then(|n| n.get("en"))
            .map(|s| (*s).to_string());
        let region_name = city
            .subdivisions
            .as_ref()
            .and_then(|subs| subs.first())
            .and_then(|s| s.names.as_ref())
            .and_then(|n| n.get("en"))
            .map(|s| (*s).to_string());
        let city_name = city
            .city
            .as_ref()
            .and_then(|c| c.names.as_ref())
            .and_then(|n| n.get("en"))
            .map(|s| (*s).to_string());
        Some(GeoIpLocation {
            country_iso_code,
            country_name,
            region_name,
            city_name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use tempfile::tempdir;

    /// Builds a valid minimal MaxMind DB v2 binary containing a single City record
    /// mapped to every IPv4/IPv6 address, exercising the real `maxminddb::Reader` decoder.
    fn build_minimal_mmdb() -> Vec<u8> {
        // Minimal 1-node search tree (record_size = 24 bits -> 6 bytes per node):
        // Both left & right records point directly to data offset 0 (record = node_count + 16 + 0 = 17).
        let mut buf = Vec::new();
        // Node 0: left = 17 (0x000011), right = 17 (0x000011)
        buf.extend_from_slice(&[0x00, 0x00, 0x11, 0x00, 0x00, 0x11]);
        // 16-byte zero data-section separator
        buf.extend_from_slice(&[0u8; 16]);

        // Helper encoders for MMDB binary data format:
        fn push_utf8(out: &mut Vec<u8>, s: &str) {
            // type 2 (UTF8 string): (2 << 5) | len
            out.push((2 << 5) | (s.len() as u8));
            out.extend_from_slice(s.as_bytes());
        }
        fn push_map(out: &mut Vec<u8>, len: u8) {
            // type 7 (map): (7 << 5) | len
            out.push((7 << 5) | len);
        }
        fn push_array(out: &mut Vec<u8>, len: u8) {
            // extended type 11 (array): type_num = 0, payload = len, next byte = 11 - 7 = 4
            out.push(len);
            out.push(4);
        }
        fn push_uint16(out: &mut Vec<u8>, val: u16) {
            // type 5 (uint16)
            out.push((5 << 5) | 2);
            out.extend_from_slice(&val.to_be_bytes());
        }
        fn push_uint32(out: &mut Vec<u8>, val: u32) {
            // type 6 (uint32)
            out.push((6 << 5) | 4);
            out.extend_from_slice(&val.to_be_bytes());
        }
        fn push_uint64(out: &mut Vec<u8>, val: u64) {
            // extended type 9 (uint64): next byte = 9 - 7 = 2
            out.push(8);
            out.push(2);
            out.extend_from_slice(&val.to_be_bytes());
        }

        // Data record at offset 0: { "country": { "iso_code": "US", "names": { "en": "United States" } },
        //   "subdivisions": [ { "names": { "en": "California" } } ],
        //   "city": { "names": { "en": "San Francisco" } } }
        push_map(&mut buf, 3);
        push_utf8(&mut buf, "country");
        push_map(&mut buf, 2);
        push_utf8(&mut buf, "iso_code");
        push_utf8(&mut buf, "US");
        push_utf8(&mut buf, "names");
        push_map(&mut buf, 1);
        push_utf8(&mut buf, "en");
        push_utf8(&mut buf, "United States");

        push_utf8(&mut buf, "subdivisions");
        push_array(&mut buf, 1);
        push_map(&mut buf, 1);
        push_utf8(&mut buf, "names");
        push_map(&mut buf, 1);
        push_utf8(&mut buf, "en");
        push_utf8(&mut buf, "California");

        push_utf8(&mut buf, "city");
        push_map(&mut buf, 1);
        push_utf8(&mut buf, "names");
        push_map(&mut buf, 1);
        push_utf8(&mut buf, "en");
        push_utf8(&mut buf, "San Francisco");

        // Metadata marker: \xab\xcd\xefMaxMind.com
        buf.extend_from_slice(b"\xab\xcd\xefMaxMind.com");
        push_map(&mut buf, 9);
        push_utf8(&mut buf, "node_count");
        push_uint32(&mut buf, 1);
        push_utf8(&mut buf, "record_size");
        push_uint16(&mut buf, 24);
        push_utf8(&mut buf, "ip_version");
        push_uint16(&mut buf, 6);
        push_utf8(&mut buf, "database_type");
        push_utf8(&mut buf, "GeoLite2-City");
        push_utf8(&mut buf, "languages");
        push_array(&mut buf, 1);
        push_utf8(&mut buf, "en");
        push_utf8(&mut buf, "description");
        push_map(&mut buf, 1);
        push_utf8(&mut buf, "en");
        push_utf8(&mut buf, "Test");
        push_utf8(&mut buf, "binary_format_major_version");
        push_uint16(&mut buf, 2);
        push_utf8(&mut buf, "binary_format_minor_version");
        push_uint16(&mut buf, 0);
        push_utf8(&mut buf, "build_epoch");
        push_uint64(&mut buf, 1_700_000_000);
        buf
    }

    #[test]
    fn trusted_header_parsing_and_session_replay_geo() {
        assert_eq!(normalize_trusted_header_name(None), None);
        assert_eq!(normalize_trusted_header_name(Some("  ")), None);
        assert_eq!(normalize_trusted_header_name(Some("bad header!")), None);
        assert_eq!(
            normalize_trusted_header_name(Some(" CF-IPCountry ")),
            Some("cf-ipcountry".to_string())
        );

        // Sanitization, percent-decoding, truncation, control stripping
        assert_eq!(
            sanitize_place_name("San%20Francisco"),
            Some("San Francisco".to_string())
        );
        assert_eq!(
            sanitize_place_name("San\t\x07Jose"),
            Some("San Jose".to_string())
        );
        assert_eq!(sanitize_place_name("bad<script>"), None);
        assert_eq!(sanitize_place_name(&"a".repeat(600)), None);
        assert_eq!(sanitize_place_name("100%ZZ"), None);
        assert_eq!(sanitize_place_name("bad%FFutf8"), None);
        assert_eq!(sanitize_place_name("   "), None);
        // Multi-byte UTF-8 truncation at char boundary
        let utf8_long = "é".repeat(300);
        assert_eq!(sanitize_place_name(&utf8_long), None);

        // Country expansion
        assert_eq!(describe_country("T1"), Some("Tor network".to_string()));
        assert_eq!(describe_country("XX"), None);
        assert_eq!(describe_country("ZZ"), None);
        assert_eq!(describe_country("US"), Some("United States".to_string()));
        assert_eq!(describe_country("GB"), Some("United Kingdom".to_string()));
        assert_eq!(describe_country("CA"), Some("Canada".to_string()));
        assert_eq!(describe_country("DE"), Some("Germany".to_string()));
        assert_eq!(describe_country("FR"), Some("France".to_string()));
        assert_eq!(describe_country("IN"), Some("India".to_string()));
        assert_eq!(describe_country("JP"), Some("Japan".to_string()));
        assert_eq!(describe_country("SG"), Some("Singapore".to_string()));
        assert_eq!(describe_country("AU"), Some("Australia".to_string()));
        assert_eq!(describe_country("NL"), Some("Netherlands".to_string()));
        assert_eq!(describe_country("BR"), Some("Brazil".to_string()));
        assert_eq!(describe_country("IE"), Some("Ireland".to_string()));
        assert_eq!(describe_country("SE"), Some("Sweden".to_string()));
        assert_eq!(describe_country("NO"), Some("Norway".to_string()));
        assert_eq!(describe_country("DK"), Some("Denmark".to_string()));
        assert_eq!(describe_country("NZ"), Some("NZ".to_string()));
        assert_eq!(
            describe_country("Switzerland"),
            Some("Switzerland".to_string())
        );

        // Deduplication ("Singapore, Singapore" -> "Singapore")
        let mut headers = BTreeMap::new();
        headers.insert("cf-ipcountry".to_string(), "SG".to_string());
        headers.insert("cf-region".to_string(), "Singapore".to_string());
        headers.insert("cf-ipcity".to_string(), "Singapore".to_string());
        let cfg = TrustedGeoHeaderConfig {
            country_header: Some("cf-ipcountry".to_string()),
            region_header: Some("cf-region".to_string()),
            city_header: Some("cf-ipcity".to_string()),
        };
        assert_eq!(
            request_location_from_headers(&headers, &cfg),
            Some("Singapore".to_string())
        );

        // Fail-closed when no headers configured
        assert_eq!(
            request_location_from_headers(&headers, &TrustedGeoHeaderConfig::default()),
            None
        );

        // Full city, region, country
        let mut us_headers = BTreeMap::new();
        us_headers.insert("cf-ipcountry".to_string(), "us".to_string());
        us_headers.insert("cf-region".to_string(), "California".to_string());
        us_headers.insert("cf-ipcity".to_string(), "San%20Francisco".to_string());
        assert_eq!(
            request_location_from_headers(&us_headers, &cfg),
            Some("San Francisco, California, United States".to_string())
        );

        // Session replay country code
        assert_eq!(
            read_session_replay_country_code(&us_headers, Some("cf-ipcountry")),
            Some("US".to_string())
        );
        us_headers.insert("cf-ipcountry".to_string(), "T1".to_string());
        assert_eq!(
            read_session_replay_country_code(&us_headers, Some("cf-ipcountry")),
            None
        );
        assert_eq!(read_session_replay_country_code(&us_headers, None), None);
    }

    #[test]
    fn maxmind_mmdb_database_loading_and_lookup() -> Result<(), Box<dyn std::error::Error>> {
        let bytes = build_minimal_mmdb();
        let db = GeoIpDatabase::from_bytes(bytes.clone())?;
        let _ = format!("{db:?}");

        let expected = GeoIpLocation {
            country_iso_code: Some("US".to_string()),
            country_name: Some("United States".to_string()),
            region_name: Some("California".to_string()),
            city_name: Some("San Francisco".to_string()),
        };
        assert_eq!(
            db.lookup(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))),
            Some(expected.clone())
        );
        assert_eq!(db.lookup(IpAddr::V6(Ipv6Addr::LOCALHOST)), Some(expected));

        // File loading & error handling
        let dir = tempdir()?;
        let path = dir.path().join("test.mmdb");
        std::fs::write(&path, &bytes)?;
        let from_file = GeoIpDatabase::open_file(&path)?;
        assert!(from_file
            .lookup(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)))
            .is_some());

        assert!(GeoIpDatabase::open_file(&dir.path().join("missing.mmdb")).is_err());
        assert!(GeoIpDatabase::from_bytes(b"not-a-valid-mmdb".to_vec()).is_err());
        // Multi-byte UTF-8 boundary truncation
        let long_city = format!("{}é", "a".repeat(MAX_HEADER_VALUE_LENGTH - 1));
        assert!(sanitize_place_name(&long_city).is_none());
        Ok(())
    }
}
