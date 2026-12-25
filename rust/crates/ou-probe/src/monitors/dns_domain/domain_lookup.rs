//! Domain normalization, RDAP/WHOIS parsing, RDAP bootstrap cache, and WHOIS referrals.

use super::*;

// ---------------------------------------------------------------------------

/// Normalizes a domain name (`DomainName.ts`): trims, lowercases, strips any pasted
/// scheme/path/query/fragment/credentials/port/trailing dots, and converts Unicode IDN
/// labels to ASCII punycode (A-labels).
pub fn normalize_domain(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    // Strip a scheme (`^[a-z][a-z0-9+.-]*://`), if pasted along with the name.
    if let Some((scheme, rest)) = s.split_once("://") {
        let mut chars = scheme.chars();
        if chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        {
            s = rest.to_string();
        }
    }
    // Path, query, and fragment go first (an `@` can appear in a path).
    for sep in ['/', '?', '#'] {
        if let Some((before, _)) = s.split_once(sep) {
            s = before.to_string();
        }
    }
    // Strip credentials (`user:pass@host`).
    if let Some((_, after)) = s.rsplit_once('@') {
        s = after.to_string();
    }
    // Strip port (`host:443`).
    if let Some((host, _)) = s.split_once(':') {
        s = host.to_string();
    }
    let trimmed = s.trim_end_matches('.');
    if trimmed.is_empty() {
        return String::new();
    }
    // Convert IDN U-labels ("münchen.de") to A-labels ("xn--mnchen-3ya.de").
    if !trimmed.is_ascii() {
        if let Ok(url::Host::Domain(ascii)) = url::Host::parse(trimmed) {
            return ascii.trim_end_matches('.').to_ascii_lowercase();
        }
    }
    trimmed.to_string()
}

/// Validates a domain name has at least two RFC 1035 labels and a non-numeric TLD
/// (`DomainName.ts`).
pub fn is_valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let valid_labels = labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    if !valid_labels {
        return false;
    }
    // The last label (TLD) is never all-numeric (that would be an IPv4 address).
    let tld = labels.last().copied().unwrap_or_default();
    !tld.bytes().all(|b| b.is_ascii_digit())
}

/// Returns longest-first trailing-label candidates for RFC 9224 IANA RDAP bootstrap lookup
/// (`"a.b.example.com"` -> `["a.b.example.com", "b.example.com", "example.com", "com"]`).
pub fn domain_suffix_candidates(domain: &str) -> Vec<String> {
    let labels: Vec<&str> = domain.split('.').filter(|l| !l.is_empty()).collect();
    (0..labels.len()).map(|i| labels[i..].join(".")).collect()
}

/// Spelled-out EPP and ccTLD statuses matched longest-first (`DomainRecord.ts`).
pub(super) const SPELLED_OUT_STATUS_PHRASES: &[&str] = &[
    "sponsoring registrar change forbidden",
    "client transfer prohibited",
    "server transfer prohibited",
    "client delete prohibited",
    "server delete prohibited",
    "client update prohibited",
    "server update prohibited",
    "client renew prohibited",
    "server renew prohibited",
    "redemption period",
    "auto renew period",
    "paid and in zone",
    "delete candidate",
    "transfer period",
    "pending transfer",
    "pending restore",
    "pending delete",
    "pending create",
    "pending update",
    "no object found",
    "pending renew",
    "not delegated",
    "renew period",
    "client hold",
    "server hold",
    "add period",
    "in transit",
    "associated",
    "inactive",
    "outzone",
    "expired",
    "connect",
    "active",
    "free",
    "ok",
];

/// Statuses that mean "there is no registration here" (`DomainRecord.ts`).
pub(super) const NOT_REGISTERED_STATUSES: &[&str] = &[
    "free",
    "available",
    "notregistered",
    "noobjectfound",
    "nomatch",
    "notfound",
    "nonexistent",
];

/// Strips any `http://...` or `https://...` URL tokens from a WHOIS/RDAP status string.
pub(super) fn strip_http_urls(input: &str) -> String {
    input
        .split_whitespace()
        .filter(|tok| {
            let lower = tok.to_ascii_lowercase();
            !lower.starts_with("http://") && !lower.starts_with("https://")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalizes an RDAP/WHOIS domain status into EPP camelCase (`DomainRecord.ts:normalizeDomainStatus`):
/// `"client transfer prohibited"` -> `"clientTransferProhibited"`,
/// `"clientDeleteProhibited https://icann.org/epp#clientDeleteProhibited"` -> `"clientDeleteProhibited"`.
pub fn normalize_domain_status(value: &str) -> String {
    let without_url = strip_http_urls(value);
    let trimmed = without_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !trimmed.chars().any(char::is_whitespace) {
        return trimmed.to_string();
    }
    let mut out = String::new();
    for (idx, word) in trimmed.split_whitespace().enumerate() {
        let lower = word.to_ascii_lowercase();
        if idx == 0 {
            out.push_str(&lower);
        } else {
            let mut chars = lower.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
        }
    }
    out
}

pub(super) fn split_whois_status_piece(piece: &str) -> Vec<String> {
    let mut remaining: String = piece.split_whitespace().collect::<Vec<_>>().join(" ");
    if remaining.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    loop {
        let lower = remaining.to_ascii_lowercase();
        let mut matched = false;
        for &phrase in SPELLED_OUT_STATUS_PHRASES {
            if lower == phrase
                || (lower.starts_with(phrase) && lower.as_bytes().get(phrase.len()) == Some(&b' '))
            {
                found.push(remaining[..phrase.len()].to_string());
                remaining = remaining[phrase.len()..].trim().to_string();
                matched = true;
                break;
            }
        }
        if !matched || remaining.is_empty() {
            break;
        }
    }
    if remaining.is_empty() {
        return found;
    }
    let tokens: Vec<&str> = remaining.split(' ').collect();
    let is_spelled_out = tokens.len() > 1
        && tokens
            .iter()
            .all(|tok| !tok.is_empty() && tok.bytes().all(|b| b.is_ascii_lowercase()));
    if is_spelled_out {
        found.push(remaining);
    } else {
        found.extend(tokens.into_iter().map(ToString::to_string));
    }
    found
}

/// Parses a WHOIS `Domain Status:` / `Status:` / `State:` value into normalized EPP status names.
pub(super) fn parse_whois_domain_status_line(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for segment in value.split(['\n', ',', ';']) {
        // Split at EPP URLs and parentheses/brackets (`".ee: ok (paid and in zone)"`).
        let mut pieces = Vec::new();
        let mut current = String::new();
        for tok in segment.split_whitespace() {
            let lower = tok.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                if !current.trim().is_empty() {
                    pieces.push(std::mem::take(&mut current));
                }
                continue;
            }
            for ch in tok.chars() {
                if matches!(ch, '(' | ')' | '[' | ']') {
                    if !current.trim().is_empty() {
                        pieces.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
            current.push(' ');
        }
        if !current.trim().is_empty() {
            pieces.push(current);
        }
        for piece in pieces {
            for phrase in split_whois_status_piece(&piece) {
                let norm = normalize_domain_status(&phrase);
                if !norm.is_empty() && !out.contains(&norm) {
                    out.push(norm);
                }
            }
        }
    }
    out
}

pub(super) fn month_name_to_number(s: &str) -> Option<u32> {
    match s.to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

pub(super) fn parse_hms(s: &str) -> Option<NaiveTime> {
    let clean = s
        .trim()
        .trim_end_matches('Z')
        .trim_end_matches('z')
        .trim_end_matches(" UTC")
        .trim_end_matches(" utc")
        .trim_end_matches(" GMT")
        .trim_end_matches(" gmt")
        .trim();
    let main = clean.split('.').next().unwrap_or(clean);
    let mut parts = main.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let sec: u32 = match parts.next() {
        Some(sv) => sv.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    NaiveTime::from_hms_opt(h, m, sec)
}

pub(super) fn format_utc_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Normalizes RDAP and WHOIS registry date strings into ISO 8601 UTC (`DomainRecord.ts:normalizeDate`).
/// Returns `None` when unparseable so invalid strings are dropped rather than poisoning expiry criteria.
pub fn normalize_domain_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip trailing record id (`"19960424 #7137"` from registro.br).
    let cleaned = match trimmed.rfind(" #") {
        Some(idx) if !trimmed[idx + 2..].contains(char::is_whitespace) => trimmed[..idx].trim(),
        _ => trimmed,
    };
    if cleaned.is_empty() {
        return None;
    }

    // 1. Standard RFC 3339 (covers RDAP and most modern gTLD WHOIS).
    if let Ok(dt) = DateTime::parse_from_rfc3339(cleaned) {
        return Some(format_utc_iso(dt.with_timezone(&Utc)));
    }
    // 2. RFC 2822 (e.g. `"Mon, 14 Feb 2027 00:00:00 GMT"`).
    if let Ok(dt) = DateTime::parse_from_rfc2822(cleaned) {
        return Some(format_utc_iso(dt.with_timezone(&Utc)));
    }
    // 3. Space-separated ISO-ish dates with optional timezone (`"2027-02-14 12:30:00 UTC"`, `"2027-02-14 12:30:00+0000"`).
    for fmt in [
        "%Y-%m-%d %H:%M:%S %z",
        "%Y-%m-%d %H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%d %H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(cleaned, fmt) {
            return Some(format_utc_iso(dt.with_timezone(&Utc)));
        }
    }
    // Strip trailing ` UTC` / ` GMT` / ` Z` / `Z` for naive UTC formats.
    let without_tz = cleaned
        .strip_suffix(" UTC")
        .or_else(|| cleaned.strip_suffix(" utc"))
        .or_else(|| cleaned.strip_suffix(" GMT"))
        .or_else(|| cleaned.strip_suffix(" gmt"))
        .or_else(|| cleaned.strip_suffix(" Z"))
        .or_else(|| cleaned.strip_suffix('Z'))
        .or_else(|| cleaned.strip_suffix('z'))
        .unwrap_or(cleaned)
        .trim();

    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y.%m.%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%d-%b-%Y %H:%M:%S",
        "%d-%B-%Y %H:%M:%S",
        "%d %b %Y %H:%M:%S",
        "%b %d %H:%M:%S %Y",
        "%a %b %d %H:%M:%S %Y",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(without_tz, fmt) {
            return Some(format_utc_iso(ndt.and_utc()));
        }
    }

    for fmt in [
        "%Y-%m-%d", "%Y.%m.%d", "%Y/%m/%d", "%d-%b-%Y", "%d-%B-%Y", "%d %b %Y", "%b %d %Y",
    ] {
        if let Ok(nd) = NaiveDate::parse_from_str(without_tz, fmt) {
            if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
                return Some(format_utc_iso(ndt.and_utc()));
            }
        }
    }

    // 4. Compact YYYYMMDD (`19960424`, registro.br).
    if without_tz.len() == 8 && without_tz.bytes().all(|b| b.is_ascii_digit()) {
        let y: i32 = without_tz[0..4].parse().ok()?;
        let m: u32 = without_tz[4..6].parse().ok()?;
        let d: u32 = without_tz[6..8].parse().ok()?;
        let nd = NaiveDate::from_ymd_opt(y, m, d)?;
        let ndt = nd.and_hms_opt(0, 0, 0)?;
        return Some(format_utc_iso(ndt.and_utc()));
    }

    // 5. Day-first with 4-digit year (`16-11-2035`, `31.8.2027 00:00:00`, `14/02/2027 12:30`).
    let (date_part, time_part) = match without_tz.split_once([' ', 'T']) {
        Some((dp, tp)) => (dp.trim(), Some(tp.trim())),
        None => (without_tz, None),
    };
    for sep in ['-', '.', '/'] {
        let parts: Vec<&str> = date_part.split(sep).collect();
        if parts.len() == 3 && parts[2].len() == 4 && parts[2].bytes().all(|b| b.is_ascii_digit()) {
            let day: u32 = parts[0].parse().ok()?;
            let month: u32 = parts[1]
                .parse()
                .ok()
                .or_else(|| month_name_to_number(parts[1]))?;
            let year: i32 = parts[2].parse().ok()?;
            let nd = NaiveDate::from_ymd_opt(year, month, day)?;
            let time = match time_part {
                Some(tp) if !tp.is_empty() => parse_hms(tp)?,
                _ => NaiveTime::from_hms_opt(0, 0, 0)?,
            };
            return Some(format_utc_iso(NaiveDateTime::new(nd, time).and_utc()));
        }
    }

    None
}

/// Parses an RFC 9083 RDAP domain JSON response into `DomainMonitorResponse`.
pub fn parse_rdap_json(
    domain_name: &str,
    rdap: &Value,
    response_time_in_ms: f64,
) -> DomainMonitorResponse {
    let mut registrar: Option<String> = None;
    let mut registrar_url: Option<String> = None;

    if let Some(entities) = rdap.get("entities").and_then(Value::as_array) {
        for ent in entities {
            let is_registrar = ent
                .get("roles")
                .and_then(Value::as_array)
                .is_some_and(|roles| roles.iter().any(|r| r.as_str() == Some("registrar")));
            if !is_registrar {
                continue;
            }
            if let Some(vcard) = ent
                .get("vcardArray")
                .and_then(Value::as_array)
                .and_then(|a| a.get(1))
                .and_then(Value::as_array)
            {
                for prop in vcard {
                    if let Some(arr) = prop.as_array() {
                        let key = arr.first().and_then(Value::as_str).unwrap_or("");
                        if key == "fn" {
                            registrar = arr.get(3).and_then(Value::as_str).map(ToString::to_string);
                        } else if key == "url" {
                            registrar_url =
                                arr.get(3).and_then(Value::as_str).map(ToString::to_string);
                        }
                    }
                }
            }
            if registrar_url.is_none() {
                if let Some(links) = ent.get("links").and_then(Value::as_array) {
                    registrar_url = links
                        .first()
                        .and_then(|l| l.get("href"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                }
            }
        }
    }

    let mut created_date = None;
    let mut updated_date = None;
    let mut expires_date = None;
    if let Some(events) = rdap.get("events").and_then(Value::as_array) {
        for ev in events {
            let action = ev.get("eventAction").and_then(Value::as_str).unwrap_or("");
            let date = ev
                .get("eventDate")
                .and_then(Value::as_str)
                .and_then(normalize_domain_date);
            match action {
                "registration" => created_date = date,
                "last changed" | "last update of RDAP database" if updated_date.is_none() => {
                    updated_date = date;
                }
                "expiration" => expires_date = date,
                _ => {}
            }
        }
    }

    let name_servers: Vec<String> = rdap
        .get("nameservers")
        .and_then(Value::as_array)
        .map(|arr| {
            let mut out = Vec::new();
            for ns in arr {
                if let Some(host) = ns.get("ldhName").and_then(Value::as_str) {
                    let norm = normalize_domain(host);
                    if !norm.is_empty() && !looks_like_ip_glue(&norm) && !out.contains(&norm) {
                        out.push(norm);
                    }
                }
            }
            out
        })
        .unwrap_or_default();

    let domain_status: Vec<String> = rdap
        .get("status")
        .and_then(Value::as_array)
        .map(|arr| {
            let mut out = Vec::new();
            for s in arr.iter().filter_map(Value::as_str) {
                let norm = normalize_domain_status(s);
                if !norm.is_empty() && !out.contains(&norm) {
                    out.push(norm);
                }
            }
            out
        })
        .unwrap_or_default();

    let dnssec = rdap
        .pointer("/secureDNS/delegationSigned")
        .and_then(Value::as_bool)
        .map(|signed| {
            if signed {
                "signedDelegation".to_string()
            } else {
                "unsigned".to_string()
            }
        });

    DomainMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        domain_name: normalize_domain(domain_name),
        registrar,
        registrar_url,
        created_date,
        updated_date,
        expires_date,
        name_servers: if name_servers.is_empty() {
            None
        } else {
            Some(name_servers)
        },
        dnssec,
        domain_status: if domain_status.is_empty() {
            None
        } else {
            Some(domain_status)
        },
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        lookup_method: Some(DomainLookupMethod::Rdap),
    }
}

pub(super) fn looks_like_ip_glue(value: &str) -> bool {
    value.contains(':')
        || (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

/// Parses plain-text WHOIS output into `DomainMonitorResponse` (`WhoisLookup.ts` + `DomainRecord.ts`).
pub fn parse_whois_text(
    domain_name: &str,
    raw_text: &str,
    response_time_in_ms: f64,
) -> DomainMonitorResponse {
    let mut registrar = None;
    let mut registrar_url = None;
    let mut created_date = None;
    let mut updated_date = None;
    let mut expires_date = None;
    let mut name_servers = Vec::new();
    let mut dnssec = None;
    let mut domain_status = Vec::new();

    for line in raw_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('%') || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = raw_key
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let val = raw_val.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "registrar" | "registrar name" | "sponsoring registrar" if registrar.is_none() => {
                registrar = Some(val.to_string());
            }
            "registrar url" | "referral url" if registrar_url.is_none() => {
                registrar_url = Some(val.to_string());
            }
            "creation date"
            | "created date"
            | "created"
            | "created on"
            | "registered"
            | "registration time"
            | "domain registration date"
                if created_date.is_none() =>
            {
                created_date = normalize_domain_date(val);
            }
            "updated date" | "last updated" | "last modified" | "changed"
                if updated_date.is_none() =>
            {
                updated_date = normalize_domain_date(val);
            }
            "registrar registration expiration date"
            | "registry expiry date"
            | "expiration date"
            | "expires date"
            | "expires"
            | "expires on"
            | "expiry date"
            | "expiration time"
            | "paid-till"
            | "renewal date"
            | "valid until"
                if expires_date.is_none() =>
            {
                expires_date = normalize_domain_date(val);
            }
            "name server" | "name servers" | "nameservers" | "nserver" => {
                for tok in val.split(|c: char| c.is_whitespace() || c == ',') {
                    let ns = normalize_domain(tok);
                    if !ns.is_empty() && !looks_like_ip_glue(&ns) && !name_servers.contains(&ns) {
                        name_servers.push(ns);
                    }
                }
            }
            "dnssec" if dnssec.is_none() => dnssec = Some(val.to_string()),
            "domain status" | "status" | "state" => {
                for code in parse_whois_domain_status_line(val) {
                    if !domain_status.contains(&code) {
                        domain_status.push(code);
                    }
                }
            }
            _ => {}
        }
    }

    DomainMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        domain_name: normalize_domain(domain_name),
        registrar,
        registrar_url,
        created_date,
        updated_date,
        expires_date,
        name_servers: if name_servers.is_empty() {
            None
        } else {
            Some(name_servers)
        },
        dnssec,
        domain_status: if domain_status.is_empty() {
            None
        } else {
            Some(domain_status)
        },
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        lookup_method: Some(DomainLookupMethod::Whois),
    }
}

/// Parses an RFC 9224 IANA RDAP DNS bootstrap document (`RdapBootstrap.ts`) into a suffix ->
/// ordered base-URL map (HTTPS URLs preferred over HTTP, all normalized with trailing `/`).
pub fn parse_rdap_bootstrap_document(json: &Value) -> BTreeMap<String, Vec<String>> {
    let mut registry: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(services) = json.get("services").and_then(Value::as_array) else {
        return registry;
    };
    for service in services {
        let Some(pair) = service.as_array() else {
            continue;
        };
        let (Some(suffixes), Some(urls)) = (
            pair.first().and_then(Value::as_array),
            pair.get(1).and_then(Value::as_array),
        ) else {
            continue;
        };
        let mut https_urls = Vec::new();
        let mut http_urls = Vec::new();
        for url_val in urls {
            let Some(raw_url) = url_val.as_str() else {
                continue;
            };
            let trimmed = raw_url.trim();
            if trimmed.is_empty() {
                continue;
            }
            let with_slash = if trimmed.ends_with('/') {
                trimmed.to_string()
            } else {
                format!("{trimmed}/")
            };
            let lower = with_slash.to_ascii_lowercase();
            if lower.starts_with("https://") {
                https_urls.push(with_slash);
            } else if lower.starts_with("http://") {
                http_urls.push(with_slash);
            }
        }
        https_urls.extend(http_urls);
        if https_urls.is_empty() {
            continue;
        }
        for suffix_val in suffixes {
            let Some(raw_suffix) = suffix_val.as_str() else {
                continue;
            };
            let key = raw_suffix.trim().trim_matches('.').to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            registry
                .entry(key)
                .or_default()
                .extend(https_urls.iter().cloned());
        }
    }
    registry
}

#[derive(Default)]
pub(super) struct RdapBootstrapCacheEntry {
    registry: Option<BTreeMap<String, Vec<String>>>,
    cached_at: Option<Instant>,
    last_failed_at: Option<Instant>,
}

pub(super) fn rdap_bootstrap_cache() -> &'static Mutex<HashMap<String, RdapBootstrapCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, RdapBootstrapCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub(super) fn seed_rdap_bootstrap_cache_entry(
    bootstrap_url: &str,
    registry: Option<BTreeMap<String, Vec<String>>>,
    cached_at: Option<Instant>,
    last_failed_at: Option<Instant>,
) {
    rdap_bootstrap_cache().lock().insert(
        bootstrap_url.to_string(),
        RdapBootstrapCacheEntry {
            registry,
            cached_at,
            last_failed_at,
        },
    );
}

pub(super) struct RdapBootstrapResult {
    pub(super) is_registry_available: bool,
    pub(super) service_urls: Vec<String>,
}

pub(super) async fn resolve_rdap_service_urls(
    domain_name: &str,
    bootstrap_url: &str,
    timeout: Duration,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
) -> RdapBootstrapResult {
    let now = Instant::now();
    {
        let cache = rdap_bootstrap_cache().lock();
        if let Some(entry) = cache.get(bootstrap_url) {
            if let (Some(reg), Some(at)) = (&entry.registry, entry.cached_at) {
                if now.saturating_duration_since(at) < RDAP_BOOTSTRAP_CACHE_TTL {
                    return lookup_in_bootstrap_registry(reg, domain_name);
                }
            }
            if let Some(failed_at) = entry.last_failed_at {
                if now.saturating_duration_since(failed_at) < RDAP_BOOTSTRAP_FAILURE_TTL {
                    return match &entry.registry {
                        Some(stale) => lookup_in_bootstrap_registry(stale, domain_name),
                        None => RdapBootstrapResult {
                            is_registry_available: false,
                            service_urls: Vec::new(),
                        },
                    };
                }
            }
        }
    }

    let fetch_timeout = timeout.max(RDAP_BOOTSTRAP_FETCH_TIMEOUT);
    let loaded = async {
        let (status, body) = fetch_rdap_bytes(
            bootstrap_url,
            fetch_timeout,
            RDAP_BOOTSTRAP_MAX_BYTES,
            trusted_cas,
            proxy,
            ssrf_policy,
            private_network_hint,
        )
        .await
        .ok()?;
        if !status.is_success() {
            return None;
        }
        let json: Value = serde_json::from_slice(&body).ok()?;
        let reg = parse_rdap_bootstrap_document(&json);
        (!reg.is_empty()).then_some(reg)
    }
    .await;

    let mut cache = rdap_bootstrap_cache().lock();
    let entry = cache.entry(bootstrap_url.to_string()).or_default();
    match loaded {
        Some(reg) => {
            let result = lookup_in_bootstrap_registry(&reg, domain_name);
            entry.registry = Some(reg);
            entry.cached_at = Some(Instant::now());
            entry.last_failed_at = None;
            result
        }
        None => {
            entry.last_failed_at = Some(Instant::now());
            match &entry.registry {
                Some(stale) => lookup_in_bootstrap_registry(stale, domain_name),
                None => RdapBootstrapResult {
                    is_registry_available: false,
                    service_urls: Vec::new(),
                },
            }
        }
    }
}

pub(super) fn lookup_in_bootstrap_registry(
    registry: &BTreeMap<String, Vec<String>>,
    domain_name: &str,
) -> RdapBootstrapResult {
    let lower = domain_name.to_ascii_lowercase();
    for candidate in domain_suffix_candidates(&lower) {
        if let Some(urls) = registry.get(&candidate) {
            if !urls.is_empty() {
                return RdapBootstrapResult {
                    is_registry_available: true,
                    service_urls: urls.clone(),
                };
            }
        }
    }
    RdapBootstrapResult {
        is_registry_available: true,
        service_urls: Vec::new(),
    }
}

/// Why a domain's registration could not be read (`DomainLookupError`): what happened,
/// whether it ran out of time, and whether it may be the probe's network's doing (a registry
/// that answered the domain does not exist has shown the network works).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct DomainLookupFailure {
    /// The failure cause.
    pub message: String,
    /// Whether the lookup ran out of time.
    pub is_timeout: bool,
    /// Whether the failure may be transient, the probe's network's included.
    pub is_retryable: bool,
}

impl From<Unreadable> for DomainLookupFailure {
    fn from(unreadable: Unreadable) -> Self {
        Self {
            message: unreadable.to_string(),
            is_timeout: false,
            is_retryable: true,
        }
    }
}

/// Fetches a domain record from an RDAP endpoint URL (e.g. `https://rdap.verisign.com/com/v1/domain/example.com`),
/// enforcing the default strict [`SsrfPolicy`], manual redirect re-validation, and a 2 MiB body cap.
pub async fn query_rdap_url(
    domain_name: &str,
    rdap_url: &str,
    timeout: Duration,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let policy = SsrfPolicy::default();
    query_rdap_url_with_policy(
        domain_name,
        rdap_url,
        timeout,
        trusted_cas,
        proxy,
        &policy,
        None,
    )
    .await
}

/// Fetches a domain record from an RDAP endpoint URL under `ssrf_policy`, pinning DNS,
/// re-validating every redirect hop, and capping the response body at [`RDAP_MAX_RESPONSE_BYTES`].
pub(super) async fn query_rdap_url_with_policy(
    domain_name: &str,
    rdap_url: &str,
    timeout: Duration,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let start = Instant::now();
    let (status, body) = fetch_rdap_bytes(
        rdap_url,
        timeout,
        RDAP_MAX_RESPONSE_BYTES,
        trusted_cas,
        proxy,
        ssrf_policy,
        private_network_hint,
    )
    .await?;
    if !status.is_success() {
        return Err(DomainLookupFailure {
            message: format!("RDAP returned HTTP {status}"),
            is_timeout: false,
            // The registry answered that the domain is not registered.
            is_retryable: status != http::StatusCode::NOT_FOUND,
        });
    }
    let json: Value = serde_json::from_slice(&body).map_err(|e| DomainLookupFailure {
        message: format!("RDAP invalid JSON: {e}"),
        is_timeout: false,
        is_retryable: true,
    })?;
    Ok(parse_rdap_json(
        domain_name,
        &json,
        start.elapsed().as_secs_f64() * 1000.0,
    ))
}

/// Whether `message` is a deterministic SSRF / WHOIS-port / redirect / size-limit policy refusal
/// that must never be retried.
fn is_domain_policy_refusal(message: &str) -> bool {
    message.starts_with("RDAP request refused:")
        || message.starts_with("WHOIS request refused:")
        || message.contains("only port 43 is permitted")
        || message.starts_with("RDAP exceeded maximum redirects")
        || message.starts_with("RDAP response exceeded")
}

/// Looks `domain_name` up according to `lookup_method` (`Auto`: IANA RDAP bootstrap ->
/// registry RDAP with WHOIS fallback when TLD has no RDAP or RDAP fails transiently;
/// `Rdap`: RDAP only; `Whois`: WHOIS only), matching `DomainMonitorUtil.query` in
/// `packages/Probe/Utils/Monitors/MonitorTypes/DomainMonitor.ts`.
pub(crate) async fn lookup_domain(
    domain_name: &str,
    rdap_url_override: Option<&str>,
    timeout: Duration,
    retries: u32,
    lookup_method: DomainLookupMethod,
    online_check: Option<&OnlineCheck>,
    egress: RdapEgress<'_>,
) -> Option<DomainMonitorResponse> {
    let mut attempts = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let started = Instant::now();
        let result = lookup_domain_once(
            domain_name,
            rdap_url_override,
            timeout,
            lookup_method,
            egress,
        )
        .await;
        let response_time_in_ms = started.elapsed().as_secs_f64() * 1000.0;
        let failure = match result {
            Ok(mut record) => {
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(response_time_in_ms),
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
                record.total_attempts = Some(attempt_number);
                record.probe_attempts = Some(attempts);
                return Some(record);
            }
            Err(failure) => failure,
        };
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(response_time_in_ms),
            response_code: None,
            is_online: false,
            failure_cause: Some(failure.message.clone()),
        });
        // Match Node `DomainMonitor.ts:158-173`: retry registry/lookup failures within the
        // configured `retries` budget (even non-retryable registry responses like 404 or
        // unsupported-TLD), using `failure.is_retryable` only to gate `OnlineCheck` below.
        // Deterministic policy refusals (SSRF, non-43 WHOIS port, size/redirect cap) never retry.
        if !is_domain_policy_refusal(&failure.message) && can_retry(attempt_number, retries) {
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        if let Some(online_check) = online_check.filter(|_| failure.is_retryable) {
            if !online_check.can_probe_website_monitors().await {
                return None;
            }
        }
        return Some(DomainMonitorResponse {
            is_online: false,
            response_time_in_ms,
            failure_cause: if failure.is_timeout {
                probe_timeout_failure_cause(attempt_number)
            } else {
                failure.message
            },
            domain_name: domain_name.to_string(),
            registrar: None,
            registrar_url: None,
            created_date: None,
            updated_date: None,
            expires_date: None,
            name_servers: None,
            dnssec: None,
            domain_status: None,
            is_timeout: Some(failure.is_timeout),
            probe_attempts: Some(attempts),
            total_attempts: Some(attempt_number),
            lookup_method: Some(lookup_method),
        });
    }
}

/// Outcome of the RDAP half of a domain lookup, distinguishing TLD-unsupported (falls back to
/// WHOIS in `Auto`, fails permanently in `Rdap`) from authoritative 404 not-registered and
/// transient failures.
pub(super) enum RdapLookupOutcome {
    Found(Box<DomainMonitorResponse>),
    AuthoritativeNotFound(DomainLookupFailure),
    UnsupportedTld(DomainLookupFailure),
    TransientError(DomainLookupFailure),
}

pub(super) async fn query_rdap_for_domain(
    domain_name: &str,
    rdap_url_override: Option<&str>,
    timeout: Duration,
    egress: RdapEgress<'_>,
) -> RdapLookupOutcome {
    if let Some(url) = rdap_url_override {
        return match query_rdap_url_with_policy(
            domain_name,
            url,
            timeout,
            egress.trusted_cas,
            egress.proxy,
            egress.ssrf_policy,
            egress.private_network_hint,
        )
        .await
        {
            Ok(rec) => RdapLookupOutcome::Found(Box::new(rec)),
            Err(err) if !err.is_retryable => RdapLookupOutcome::AuthoritativeNotFound(err),
            Err(err) => RdapLookupOutcome::TransientError(err),
        };
    }

    let bootstrap_url = egress.rdap_bootstrap_url.unwrap_or(IANA_RDAP_BOOTSTRAP_URL);
    let bootstrap = resolve_rdap_service_urls(
        domain_name,
        bootstrap_url,
        timeout,
        egress.trusted_cas,
        egress.proxy,
        egress.ssrf_policy,
        egress.private_network_hint,
    )
    .await;

    if !bootstrap.is_registry_available {
        return RdapLookupOutcome::TransientError(DomainLookupFailure {
            message: format!("Could not reach the IANA RDAP bootstrap registry ({bootstrap_url})."),
            is_timeout: false,
            is_retryable: true,
        });
    }

    if bootstrap.service_urls.is_empty() {
        let tld = domain_name.rsplit('.').next().unwrap_or(domain_name);
        return RdapLookupOutcome::UnsupportedTld(DomainLookupFailure {
            message: format!(
                "The .{tld} registry does not publish an RDAP service. Switch this monitor's lookup method to Auto or WHOIS."
            ),
            is_timeout: false,
            is_retryable: false,
        });
    }

    let mut last_err = DomainLookupFailure {
        message: format!("No RDAP server answered for {domain_name}."),
        is_timeout: false,
        is_retryable: true,
    };
    for base in &bootstrap.service_urls {
        let url = format!("{base}domain/{domain_name}");
        match query_rdap_url_with_policy(
            domain_name,
            &url,
            timeout,
            egress.trusted_cas,
            egress.proxy,
            egress.ssrf_policy,
            egress.private_network_hint,
        )
        .await
        {
            Ok(rec) => return RdapLookupOutcome::Found(Box::new(rec)),
            Err(err) if !err.is_retryable => return RdapLookupOutcome::AuthoritativeNotFound(err),
            Err(err) => last_err = err,
        }
    }
    RdapLookupOutcome::TransientError(last_err)
}

/// [`query_rdap_for_domain`], whose answer may be one that the probe cannot read. WHOIS is asked
/// then as after any other answer that is of no use.
async fn ask_rdap(
    domain_name: &str,
    rdap_url_override: Option<&str>,
    timeout: Duration,
    egress: RdapEgress<'_>,
) -> RdapLookupOutcome {
    let asked = query_rdap_for_domain(domain_name, rdap_url_override, timeout, egress);
    unreadable::attempt("The RDAP server", async { Ok(asked.await) })
        .await
        .unwrap_or_else(RdapLookupOutcome::TransientError)
}

pub(super) async fn lookup_domain_once(
    domain_name: &str,
    rdap_url_override: Option<&str>,
    timeout: Duration,
    lookup_method: DomainLookupMethod,
    egress: RdapEgress<'_>,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    match lookup_method {
        DomainLookupMethod::Rdap => {
            match ask_rdap(domain_name, rdap_url_override, timeout, egress).await {
                RdapLookupOutcome::Found(record) => Ok(*record),
                RdapLookupOutcome::AuthoritativeNotFound(err)
                | RdapLookupOutcome::UnsupportedTld(err)
                | RdapLookupOutcome::TransientError(err) => Err(err),
            }
        }
        DomainLookupMethod::Whois => {
            let server = egress.whois_server.unwrap_or(DEFAULT_WHOIS_SERVER);
            query_whois_with_referrals_with_policy(
                domain_name,
                server,
                timeout,
                egress.ssrf_policy,
                egress.private_network_hint,
                egress.whois_port_policy(),
            )
            .await
        }
        DomainLookupMethod::Auto => {
            match ask_rdap(domain_name, rdap_url_override, timeout, egress).await {
                RdapLookupOutcome::Found(record) => Ok(*record),
                // Authoritative RDAP 404 (domain not registered) does NOT fall back to WHOIS.
                RdapLookupOutcome::AuthoritativeNotFound(err) => Err(err),
                // TLD publishes no RDAP service (e.g. .io, .co, .de): WHOIS is the authoritative lookup.
                RdapLookupOutcome::UnsupportedTld(rdap_err) => {
                    let Some(whois_server) = egress.whois_server else {
                        return Err(rdap_err);
                    };
                    query_whois_with_referrals_with_policy(
                        domain_name,
                        whois_server,
                        timeout,
                        egress.ssrf_policy,
                        egress.private_network_hint,
                        egress.whois_port_policy(),
                    )
                    .await
                }
                RdapLookupOutcome::TransientError(rdap_err) => {
                    let Some(whois_server) = egress.whois_server else {
                        return Err(rdap_err);
                    };
                    match query_whois_with_referrals_with_policy(
                        domain_name,
                        whois_server,
                        timeout,
                        egress.ssrf_policy,
                        egress.private_network_hint,
                        egress.whois_port_policy(),
                    )
                    .await
                    {
                        Ok(record) => Ok(record),
                        Err(whois_err) => Err(DomainLookupFailure {
                            message: format!(
                                "Could not read registration data for {domain_name}. RDAP: {} WHOIS: {}",
                                rdap_err.message, whois_err.message
                            ),
                            is_timeout: rdap_err.is_timeout && whois_err.is_timeout,
                            is_retryable: rdap_err.is_retryable || whois_err.is_retryable,
                        }),
                    }
                }
            }
        }
    }
}

/// Controls which TCP ports WHOIS lookups may connect to.
/// Production code strictly permits TCP port 43 only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum WhoisPortPolicy {
    /// Strictly permit TCP port 43 only (production default).
    #[default]
    OnlyPort43,
    /// Test-only: allow an ephemeral local port on the initial configured mock WHOIS server,
    /// while still enforcing TCP port 43 on every referral returned by that server.
    #[cfg(test)]
    AllowEphemeralInitial,
    /// Test-only: allow ephemeral local ports on both initial and referral mock WHOIS servers.
    #[cfg(test)]
    AllowEphemeralAll,
}

impl WhoisPortPolicy {
    fn allows_non_standard_port(self, _hop: usize) -> bool {
        match self {
            Self::OnlyPort43 => false,
            #[cfg(test)]
            Self::AllowEphemeralInitial => _hop == 0,
            #[cfg(test)]
            Self::AllowEphemeralAll => true,
        }
    }
}

/// How a Domain check's RDAP and WHOIS requests go out: trusting `trusted_cas` beside the
/// public certificate authorities, through `proxy`, checked against `ssrf_policy`,
/// bootstrapping RDAP via `rdap_bootstrap_url` (defaulting to IANA's RFC 9224 registry),
/// and falling back to `whois_server`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RdapEgress<'a> {
    pub(crate) trusted_cas: &'a TrustedCas,
    pub(crate) proxy: &'a ProbeProxy,
    pub(crate) ssrf_policy: &'a SsrfPolicy,
    pub(crate) private_network_hint: Option<&'a str>,
    pub(crate) whois_server: Option<&'a str>,
    pub(crate) rdap_bootstrap_url: Option<&'a str>,
    #[cfg(test)]
    pub(super) whois_port_policy: WhoisPortPolicy,
}

impl<'a> RdapEgress<'a> {
    /// Constructs a production `RdapEgress` enforcing `ssrf_policy` and WHOIS port 43.
    pub(crate) fn new(
        trusted_cas: &'a TrustedCas,
        proxy: &'a ProbeProxy,
        ssrf_policy: &'a SsrfPolicy,
        private_network_hint: Option<&'a str>,
        whois_server: Option<&'a str>,
        rdap_bootstrap_url: Option<&'a str>,
    ) -> Self {
        Self {
            trusted_cas,
            proxy,
            ssrf_policy,
            private_network_hint,
            whois_server,
            rdap_bootstrap_url,
            #[cfg(test)]
            whois_port_policy: WhoisPortPolicy::OnlyPort43,
        }
    }

    fn whois_port_policy(&self) -> WhoisPortPolicy {
        #[cfg(test)]
        {
            self.whois_port_policy
        }
        #[cfg(not(test))]
        {
            WhoisPortPolicy::OnlyPort43
        }
    }
}

fn is_rdap_redirect(status: http::StatusCode) -> bool {
    matches!(
        status,
        http::StatusCode::MOVED_PERMANENTLY
            | http::StatusCode::FOUND
            | http::StatusCode::SEE_OTHER
            | http::StatusCode::TEMPORARY_REDIRECT
            | http::StatusCode::PERMANENT_REDIRECT
    )
}

/// Fetches an RDAP or IANA bootstrap URL through [`SsrfPolicy`] + [`PinnedRequest`], manually
/// following up to [`RDAP_MAX_REDIRECTS`] HTTP/HTTPS redirects (re-validating every hop) and
/// capping the response body at `max_bytes`.
async fn fetch_rdap_bytes(
    initial_url: &str,
    timeout: Duration,
    max_bytes: usize,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
) -> Result<(http::StatusCode, Bytes), DomainLookupFailure> {
    let mut http_policy = ssrf_policy.clone();
    http_policy.allowed_protocols = vec!["http".to_string(), "https".to_string()];

    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::ACCEPT,
        http::HeaderValue::from_static("application/rdap+json, application/json"),
    );

    let deadline = Instant::now() + timeout;
    let mut url = initial_url.to_string();
    let mut redirects = 0usize;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "RDAP request timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }

        let (approved, addresses, _) = tokio::time::timeout(
            remaining,
            resolve_and_validate_ssrf(&url, &http_policy, private_network_hint, RDAP_TARGET_LABEL),
        )
        .await
        .map_err(|_| DomainLookupFailure {
            message: "RDAP request timed out".to_string(),
            is_timeout: true,
            is_retryable: true,
        })?
        .map_err(|failure| {
            let is_refusal = failure.is_refusal();
            DomainLookupFailure {
                message: if is_refusal {
                    format!("RDAP request refused: {}", failure.failure_cause)
                } else {
                    format!("RDAP request failed: {}", failure.failure_cause)
                },
                is_timeout: failure.is_timeout,
                is_retryable: !is_refusal,
            }
        })?;

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "RDAP request timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }

        let hop = tokio::time::timeout(
            remaining,
            PinnedRequest::prepare(
                trusted_cas.trusted_by(Client::builder()),
                &approved,
                &addresses,
                headers.clone(),
                proxy,
                trusted_cas.certificates(),
                remaining,
            ),
        )
        .await
        .map_err(|_| DomainLookupFailure {
            message: "RDAP request timed out".to_string(),
            is_timeout: true,
            is_retryable: true,
        })?
        .map_err(|failure| DomainLookupFailure {
            message: format!("RDAP request failed: {}", failure.failure_cause),
            is_timeout: failure.is_timeout,
            is_retryable: true,
        })?;

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "RDAP request timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }

        let response = tokio::time::timeout(
            remaining,
            hop.client
                .get(hop.url.clone())
                .headers(hop.headers.clone())
                .send(),
        )
        .await
        .map_err(|_| DomainLookupFailure {
            message: "RDAP request timed out".to_string(),
            is_timeout: true,
            is_retryable: true,
        })?
        .map_err(|err| {
            let failure = hop.failure(err, remaining);
            DomainLookupFailure {
                message: format!("RDAP request failed: {}", failure.failure_cause),
                is_timeout: failure.is_timeout,
                is_retryable: true,
            }
        })?;

        let status = response.status();
        if is_rdap_redirect(status) {
            if redirects >= RDAP_MAX_REDIRECTS {
                return Err(DomainLookupFailure {
                    message: format!("RDAP exceeded maximum redirects ({RDAP_MAX_REDIRECTS})"),
                    is_timeout: false,
                    is_retryable: false,
                });
            }
            let location = response
                .headers()
                .get(http::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| DomainLookupFailure {
                    message: format!("RDAP returned HTTP {status} without Location header"),
                    is_timeout: false,
                    is_retryable: false,
                })?;
            let next_url = approved.join(location).map_err(|e| DomainLookupFailure {
                message: format!("RDAP redirect URL is invalid: {e}"),
                is_timeout: false,
                is_retryable: false,
            })?;
            url = next_url.to_string();
            redirects += 1;
            continue;
        }

        if !status.is_success() {
            return Ok((status, Bytes::new()));
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "RDAP request timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }
        let body = tokio::time::timeout(remaining, read_bounded_bytes(response, max_bytes))
            .await
            .map_err(|_| DomainLookupFailure {
                message: "RDAP request timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            })?
            .map_err(|failure| {
                let too_large = failure.error_code.as_deref() == Some(RESPONSE_TOO_LARGE);
                DomainLookupFailure {
                    message: if too_large {
                        format!("RDAP response exceeded {max_bytes} bytes limit")
                    } else {
                        format!("RDAP request failed: {}", failure.failure_cause)
                    },
                    is_timeout: failure.is_timeout,
                    is_retryable: !too_large,
                }
            })?;
        return Ok((status, body));
    }
}

/// Largest WHOIS response read; anything after it is ignored.
pub(super) const WHOIS_MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// Maps an I/O error of WHOIS exchange `step` (`connect`, `write`, `read`) to a failure cause.
pub(super) fn whois_io_error(step: &'static str) -> impl FnOnce(std::io::Error) -> String {
    move |e| format!("WHOIS {step} failed: {e}")
}

/// Queries a WHOIS TCP server (`host:port`, normally port 43) for `domain_name`.
pub async fn query_whois_server(
    domain_name: &str,
    server: SocketAddr,
    timeout: Duration,
) -> Result<DomainMonitorResponse, String> {
    let start = Instant::now();
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(server))
        .await
        .map_err(|_| format!("WHOIS connect to {server} timed out"))?
        .map_err(whois_io_error("connect"))?;

    let query = format!("{}\r\n", normalize_domain(domain_name));
    stream
        .write_all(query.as_bytes())
        .await
        .map_err(whois_io_error("write"))?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match tokio::time::timeout_at(deadline, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() >= WHOIS_MAX_RESPONSE_BYTES {
                    break;
                }
            }
            Ok(Err(e)) => return Err(whois_io_error("read")(e)),
            Err(_) => return Err("WHOIS read timed out".to_string()),
        }
    }

    let text = String::from_utf8_lossy(&raw);
    Ok(parse_whois_text(
        domain_name,
        &text,
        start.elapsed().as_secs_f64() * 1000.0,
    ))
}

/// Sends a single raw WHOIS TCP query across one or more pinned addresses (falling back across
/// addresses on connect failure, e.g. IPv6 -> IPv4) and returns the UTF-8 response text.
pub(super) async fn query_whois_raw(
    domain_name: &str,
    servers: &[SocketAddr],
    timeout: Duration,
) -> Result<String, DomainLookupFailure> {
    let deadline = tokio::time::Instant::now() + timeout;
    let attempt_timeout = CONNECT_ATTEMPT_TIMEOUT.min(timeout);
    let mut stream = tokio::time::timeout_at(deadline, connect_in_order(servers, attempt_timeout))
        .await
        .map_err(|_| {
            let label = match servers {
                [only] => only.to_string(),
                _ => servers
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            DomainLookupFailure {
                message: format!("WHOIS connect to {label} timed out"),
                is_timeout: true,
                is_retryable: true,
            }
        })?
        .map_err(|errors| {
            let message = match errors.as_slice() {
                [only] => format!("WHOIS connect failed: {}", only.error),
                _ => format!("WHOIS connect failed: {}", describe_attempts(&errors)),
            };
            DomainLookupFailure {
                message,
                is_timeout: false,
                is_retryable: true,
            }
        })?;

    let query = format!("{}\r\n", normalize_domain(domain_name));
    tokio::time::timeout_at(deadline, stream.write_all(query.as_bytes()))
        .await
        .map_err(|_| DomainLookupFailure {
            message: "WHOIS write timed out".to_string(),
            is_timeout: true,
            is_retryable: true,
        })?
        .map_err(|e| DomainLookupFailure {
            message: whois_io_error("write")(e),
            is_timeout: false,
            is_retryable: true,
        })?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match tokio::time::timeout_at(deadline, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() >= WHOIS_MAX_RESPONSE_BYTES {
                    break;
                }
            }
            Ok(Err(e)) => {
                return Err(DomainLookupFailure {
                    message: whois_io_error("read")(e),
                    is_timeout: false,
                    is_retryable: true,
                });
            }
            Err(_) => {
                return Err(DomainLookupFailure {
                    message: "WHOIS read timed out".to_string(),
                    is_timeout: true,
                    is_retryable: true,
                });
            }
        }
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

/// Splits a WHOIS server specifier (`"host:port"`, `"[::1]:43"`, `"[2001:db8::1]"`, or bare
/// `"whois.iana.org"`) into `(bare_host, port)`.
fn parse_whois_server_spec(spec: &str) -> Result<(String, u16), DomainLookupFailure> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(DomainLookupFailure {
            message: "WHOIS server is empty".to_string(),
            is_timeout: false,
            is_retryable: false,
        });
    }
    if let Ok(sa) = trimmed.parse::<SocketAddr>() {
        return Ok((sa.ip().to_string(), sa.port()));
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok((ip.to_string(), WHOIS_PORT));
    }
    if let Some(bracketed) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if let Ok(ip) = bracketed.parse::<Ipv6Addr>() {
            return Ok((ip.to_string(), WHOIS_PORT));
        }
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if !host.contains(':') {
            let host = host.trim();
            if host.is_empty() {
                return Err(DomainLookupFailure {
                    message: format!("WHOIS server '{trimmed}' is missing a hostname"),
                    is_timeout: false,
                    is_retryable: false,
                });
            }
            let port = port_str.parse::<u16>().map_err(|_| DomainLookupFailure {
                message: format!("WHOIS server '{trimmed}' has an invalid port"),
                is_timeout: false,
                is_retryable: false,
            })?;
            return Ok((host.to_string(), port));
        }
    }
    if trimmed.contains(':') || trimmed.contains('/') {
        return Err(DomainLookupFailure {
            message: format!("WHOIS server '{trimmed}' is invalid"),
            is_timeout: false,
            is_retryable: false,
        });
    }
    Ok((trimmed.to_string(), WHOIS_PORT))
}

/// Resolves a WHOIS server specifier (`"host:port"`, `"[::1]:43"`, or bare `"whois.iana.org"`),
/// enforcing TCP port 43 (unless allowed for local tests), validating the host and ALL resolved
/// IPs against `ssrf_policy`, and returning all pinned `SocketAddr`s in interleaved family order.
pub(super) async fn resolve_whois_server_with_resolver(
    spec: &str,
    timeout: Duration,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    allow_non_standard_port: bool,
    resolver: &dyn HostResolver,
) -> Result<Vec<SocketAddr>, DomainLookupFailure> {
    let trimmed = spec.trim();
    let (bare_host, port) = parse_whois_server_spec(trimmed)?;
    if port != WHOIS_PORT && !allow_non_standard_port {
        return Err(DomainLookupFailure {
            message: format!(
                "WHOIS server '{trimmed}' specifies disallowed port {port}; only port {WHOIS_PORT} is permitted."
            ),
            is_timeout: false,
            is_retryable: false,
        });
    }
    match validate_target_host(
        &bare_host,
        port,
        ssrf_policy,
        private_network_hint,
        WHOIS_TARGET_LABEL,
        resolver,
        timeout,
    )
    .await
    {
        TargetHostCheck::Allowed(ips) => {
            let addrs: Vec<SocketAddr> = ips
                .into_iter()
                .map(|ip| SocketAddr::new(ip, port))
                .collect();
            let ordered = connection_order(&addrs);
            if ordered.is_empty() {
                return Err(DomainLookupFailure {
                    message: format!("WHOIS DNS lookup for {trimmed} returned no addresses"),
                    is_timeout: false,
                    is_retryable: true,
                });
            }
            Ok(ordered)
        }
        TargetHostCheck::Refused(reason) => Err(DomainLookupFailure {
            message: format!("WHOIS request refused: {reason}"),
            is_timeout: false,
            is_retryable: false,
        }),
        TargetHostCheck::Unresolved { timed_out } => Err(DomainLookupFailure {
            message: if timed_out {
                format!("WHOIS DNS lookup for {trimmed} timed out")
            } else {
                format!("WHOIS DNS lookup for {trimmed} failed")
            },
            is_timeout: timed_out,
            is_retryable: true,
        }),
        TargetHostCheck::Unreachable => Err(DomainLookupFailure {
            message: format!("WHOIS request to {trimmed} failed: {OPAQUE_TARGET_FAILURE}"),
            is_timeout: false,
            is_retryable: true,
        }),
    }
}

/// Extracts a WHOIS referral server (`refer:`, `whois:`, `registrar whois server:`).
pub(super) fn extract_whois_referral(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('%') || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "refer" | "whois" | "whois server" | "registrar whois server"
        ) {
            let candidate = raw_val
                .trim()
                .trim_start_matches("whois://")
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/');
            if !candidate.is_empty() {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

pub(super) fn whois_has_registration_data(rec: &DomainMonitorResponse) -> bool {
    rec.registrar.is_some()
        || rec.created_date.is_some()
        || rec.updated_date.is_some()
        || rec.expires_date.is_some()
        || rec.name_servers.as_ref().is_some_and(|ns| !ns.is_empty())
        || rec.domain_status.as_ref().is_some_and(|st| !st.is_empty())
}

pub(super) fn whois_is_not_registered(rec: &DomainMonitorResponse) -> bool {
    let Some(statuses) = rec.domain_status.as_ref() else {
        return false;
    };
    if statuses.is_empty() {
        return false;
    }
    let joined: String = statuses
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    if NOT_REGISTERED_STATUSES.contains(&joined.as_str()) {
        return true;
    }
    statuses.iter().any(|s| {
        let lower = s.trim().to_ascii_lowercase();
        NOT_REGISTERED_STATUSES.contains(&lower.as_str())
    })
}

/// Performs a WHOIS lookup starting at `initial_server`, following up to
/// [`MAX_WHOIS_REFERRALS`] referral hops on TCP port 43 under the default strict [`SsrfPolicy`],
/// and validating that registration data was returned (`WhoisLookup.lookup`).
pub async fn query_whois_with_referrals(
    domain_name: &str,
    initial_server: &str,
    timeout: Duration,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let policy = SsrfPolicy::default();
    query_whois_with_referrals_with_policy(
        domain_name,
        initial_server,
        timeout,
        &policy,
        None,
        WhoisPortPolicy::OnlyPort43,
    )
    .await
}

pub(super) async fn query_whois_with_referrals_with_policy(
    domain_name: &str,
    initial_server: &str,
    timeout: Duration,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    port_policy: WhoisPortPolicy,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let lookup = query_whois_with_referrals_with_resolver(
        domain_name,
        initial_server,
        timeout,
        ssrf_policy,
        private_network_hint,
        port_policy,
        &SystemResolver,
    );
    unreadable::attempt("The WHOIS server", lookup).await
}

pub(super) async fn query_whois_with_referrals_with_resolver(
    domain_name: &str,
    initial_server: &str,
    timeout: Duration,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    port_policy: WhoisPortPolicy,
    resolver: &dyn HostResolver,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let started = Instant::now();
    let deadline = Instant::now() + timeout;
    let mut visited = BTreeSet::new();
    let mut current_spec = initial_server.to_string();
    let mut hop_texts = Vec::new();

    for hop in 0..=MAX_WHOIS_REFERRALS {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "WHOIS lookup timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }
        let key = current_spec.to_ascii_lowercase();
        if !visited.insert(key) {
            break;
        }
        let addrs = resolve_whois_server_with_resolver(
            &current_spec,
            remaining,
            ssrf_policy,
            private_network_hint,
            port_policy.allows_non_standard_port(hop),
            resolver,
        )
        .await?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "WHOIS lookup timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }
        let text = query_whois_raw(domain_name, &addrs, remaining).await?;
        let referral = extract_whois_referral(&text);
        hop_texts.push(text);
        if hop < MAX_WHOIS_REFERRALS {
            if let Some(next_server) = referral {
                if !visited.contains(&next_server.to_ascii_lowercase()) {
                    current_spec = next_server;
                    continue;
                }
            }
        }
        break;
    }

    // Parse from most specific (final referral hop) back to earlier hops so registrar/registry
    // fields win over IANA headers.
    let merged_text = hop_texts.into_iter().rev().collect::<Vec<_>>().join("\n");
    let record = parse_whois_text(
        domain_name,
        &merged_text,
        started.elapsed().as_secs_f64() * 1000.0,
    );
    if whois_is_not_registered(&record) {
        let statuses = record.domain_status.unwrap_or_default().join(", ");
        return Err(DomainLookupFailure {
            message: format!(
                "The WHOIS server for {domain_name} reports that this domain is not registered (status: {statuses})."
            ),
            is_timeout: false,
            is_retryable: false,
        });
    }
    if !whois_has_registration_data(&record) {
        return Err(DomainLookupFailure {
            message: format!(
                "The WHOIS server for {domain_name} answered without any registration data. The TLD's WHOIS service may be unavailable, rate limiting, or no longer supported - try the RDAP or Auto lookup method."
            ),
            is_timeout: false,
            is_retryable: true,
        });
    }
    Ok(record)
}
