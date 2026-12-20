//! What the doctor says of config.env's settings (Doctor.js's
//! `configFindings`, `sslConfigFindings`, `day2ConfigFindings`) and the safe
//! fixes `--fix` makes to it (`applySafeConfigFixes`).

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use super::finding::{Finding, Level};
use crate::console::listed;
use crate::preflight_checks::{
    setting_value_findings, tls_setting_in_config_findings, HOST_SETTING_NAMES,
};
use crate::secrets::{
    datastore_password_decisions, replace_placeholder_secrets, Decision, GENERATED_SECRETS,
};
use crate::settings::{
    assigned_key_of, is_placeholder_value, split_line_ending, unquoted, with_new_value, Settings,
};
use crate::{CONFIG_FILE, GUIDES_ORIGIN};

/// The Docker Compose guide.
pub const DOCS_URL: &str = "https://oneuptime.com/docs/installation/docker-compose";
/// What config.example.env ships as custom domains' CNAME target.
pub const SHIPPED_CNAME_PLACEHOLDER: &str = "oneuptime.yourcompany.com";
const CNAME_RECORD_SETTINGS: [&str; 2] = ["STATUS_PAGE_CNAME_RECORD", "DASHBOARD_CNAME_RECORD"];
/// What --fix never changes (DoctorFixes.js).
pub const NEVER_CHANGED_BY_FIX: [&str; 6] = [
    "DATABASE_PASSWORD",
    "ENCRYPTION_SECRET",
    "ONEUPTIME_SECRET",
    "HOST",
    "PROVISION_SSL",
    "SERVER_PRODUCTS",
];
const INTEGER_SETTING_NAMES: [&str; 11] = [
    "DATABASE_STATEMENT_TIMEOUT_MS",
    "DATABASE_LOCK_TIMEOUT_MS",
    "DATABASE_CONNECTION_TIMEOUT_MS",
    "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
    "DATABASE_MAX_OPEN_CONNECTIONS",
    "WORKFLOW_TIMEOUT_IN_MS",
    "VALKEY_CONNECT_TIMEOUT_MS",
    "PROBE_MONITORING_WORKERS",
    "PROBE_MONITOR_FETCH_LIMIT",
    "PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS",
    "PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS",
];
const PROBE_INTEGER_SUFFIXES: [&str; 4] = [
    "MONITORING_WORKERS",
    "MONITOR_FETCH_LIMIT",
    "SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS",
    "CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS",
];

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `GLOBAL_PROBE_<n>_` of a key, when it is one.
fn global_probe_prefix_of(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("GLOBAL_PROBE_")?;
    let digits = rest.find('_').filter(|at| is_digits(&rest[..*at]))?;
    Some(&key[.."GLOBAL_PROBE_".len() + digits + 1])
}

fn is_probe_integer_key(key: &str) -> bool {
    global_probe_prefix_of(key)
        .is_some_and(|prefix| PROBE_INTEGER_SUFFIXES.contains(&&key[prefix.len()..]))
}

/// Preflight.js's `splitHost`: HOST's name and port.
pub fn split_host(host: &str) -> (String, Option<u32>) {
    let text = host.trim();
    let bracketed = text.starts_with('[');
    if let Some(colon) = text.rfind(':').filter(|colon| *colon > 0) {
        let port = &text[colon + 1..];
        let port_ok = (1..=5).contains(&port.len()) && is_digits(port);
        let bracket_ok = !bracketed || text[..colon].ends_with(']');
        let single = bracketed || text.find(':') == Some(colon);
        if port_ok && bracket_ok && single {
            return (text[..colon].to_string(), port.parse().ok());
        }
    }
    (text.to_string(), None)
}

/// Preflight.js's `isIpAddress`: four dotted numbers, or anything with a colon.
pub fn is_ip_address(hostname: &str) -> bool {
    let parts: Vec<&str> = hostname.split('.').collect();
    let ipv4 = parts.len() == 4 && parts.iter().all(|part| part.len() <= 3 && is_digits(part));
    ipv4 || hostname.contains(':')
}

fn is_loopback_hostname(hostname: &str) -> bool {
    let normalized = hostname.trim();
    let normalized = normalized.strip_prefix('[').unwrap_or(normalized);
    let normalized = normalized
        .strip_suffix(']')
        .unwrap_or(normalized)
        .to_lowercase();
    ["localhost", "127.0.0.1", "::1"].contains(&normalized.as_str())
        || normalized.starts_with("127.")
        || normalized.ends_with(".localhost")
}

/// Preflight.js's `isValidLetsEncryptEmail`.
pub fn is_valid_lets_encrypt_email(value: &str) -> bool {
    let email = value.trim();
    let Some(at) = email.rfind('@') else {
        return false;
    };
    let shaped = email.split('@').count() == 2
        && !email.chars().any(char::is_whitespace)
        && at > 0
        && email[at + 1..]
            .char_indices()
            .any(|(dot, character)| character == '.' && dot > 0 && dot + 1 < email.len() - at - 1);
    if !shaped {
        return false;
    }
    let domain = email[at + 1..].to_lowercase();
    !(["example.com", "example.org", "example.net", "invalid"].contains(&domain.as_str())
        || domain.ends_with(".example.com")
        || domain.ends_with(".invalid"))
}

/// ReplacePlaceholderSecrets.js's `isValidLetsEncryptAccountKey`: base64 of a PEM private key.
pub fn is_valid_lets_encrypt_account_key(value: &str) -> bool {
    use base64::engine::{
        general_purpose::GeneralPurpose, DecodePaddingMode, GeneralPurposeConfig,
    };
    use base64::Engine as _;
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let trimmed = value.trim();
    if trimmed.is_empty()
        || is_placeholder_value(trimmed)
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
    {
        return false;
    }
    let decoded = LENIENT
        .decode(trimmed)
        .map(|bytes| String::from_utf8_lossy(&bytes).replace("\\n", "\n"))
        .unwrap_or_default();
    let marked = |edge: &str| {
        decoded.split(&format!("-----{edge} ")).skip(1).any(|rest| {
            rest.split_once("PRIVATE KEY-----")
                .is_some_and(|(kind, _)| {
                    kind.is_empty()
                        || kind.bytes().all(|byte| {
                            byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' '
                        })
                })
        })
    };
    marked("BEGIN") && marked("END")
}

fn ssl_config_findings(settings: &Settings) -> Vec<Finding> {
    if settings.trimmed("PROVISION_SSL") != "true" {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let account_key = settings.trimmed("LETS_ENCRYPT_ACCOUNT_KEY");
    let email = settings.trimmed("LETS_ENCRYPT_NOTIFICATION_EMAIL");
    if !settings.is_value_unused("LETS_ENCRYPT_ACCOUNT_KEY")
        && !account_key.is_empty()
        && !is_valid_lets_encrypt_account_key(&account_key)
    {
        findings.push(Finding::fix(
            "lets-encrypt-account-key-invalid",
            format!("PROVISION_SSL=true, but LETS_ENCRYPT_ACCOUNT_KEY in {CONFIG_FILE} is not a valid base64-encoded PEM private key."),
            format!("Clear it (LETS_ENCRYPT_ACCOUNT_KEY=) in {CONFIG_FILE} and run npm start: OneUptime then makes its own key and keeps it in its database. Or set it to your own, a private key made with openssl, encoded in base64."),
        ));
    }
    if email.is_empty() {
        findings.push(Finding::warn(
            "lets-encrypt-email-missing",
            format!("PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} is empty."),
            format!("Set LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} to an email address you monitor for renewal notices, then run npm start."),
        ));
    } else if !is_valid_lets_encrypt_email(&email) {
        findings.push(Finding::warn(
            "lets-encrypt-email-invalid",
            format!("PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} is {email}, which Let's Encrypt rejects as an invalid contact address."),
            format!("Set LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} to a real email address you monitor, then run npm start."),
        ));
    }
    findings
}

fn is_unexpanded_database_password(value: &str) -> bool {
    matches!(value.trim(), "${DATABASE_PASSWORD}" | "$DATABASE_PASSWORD")
}

fn placeholder_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut placeholders: Vec<String> = GENERATED_SECRETS
        .iter()
        .filter(|name| settings.is_placeholder(name))
        .map(|name| name.to_string())
        .collect();
    let decisions = datastore_password_decisions(settings);
    for (entry, decision) in &decisions {
        if *decision == Decision::Generate {
            for name in entry.password_settings {
                if settings.is_placeholder(name) && !placeholders.iter().any(|known| known == name)
                {
                    placeholders.push(name.to_string());
                }
            }
        }
    }
    let mut covers: Vec<String> = Vec::new();
    for (name, finding) in [
        ("REGISTER_PROBE_KEY", "shipped-probe-key"),
        ("ONEUPTIME_SECRET", "shipped-cluster-key"),
    ] {
        if placeholders.iter().any(|known| known == name) {
            covers.push(finding.to_string());
        }
    }
    let generates = decisions
        .iter()
        .any(|(_, decision)| *decision == Decision::Generate);
    let external = decisions
        .iter()
        .any(|(_, decision)| *decision == Decision::External);
    if (settings.is_placeholder("DATABASE_PASSWORD") || generates) && !external {
        covers.push("shipped-datastore-password".to_string());
    }
    if !placeholders.is_empty() {
        let mut entry = Finding::fix(
            "secrets-placeholder",
            format!(
                "{} in {CONFIG_FILE} {} still the placeholder config.example.env ships, which everybody knows.",
                placeholders.join(", "),
                if placeholders.len() == 1 { "is" } else { "are" }
            ),
            "Run npm start: it gives each its own random value and restarts OneUptime with it.",
        );
        entry.covers.clone_from(&covers);
        findings.push(entry);
    }
    if settings.is_placeholder("DATABASE_PASSWORD") {
        let mut entry = Finding::warn(
            "database-password-placeholder",
            format!("DATABASE_PASSWORD in {CONFIG_FILE} is still the placeholder config.example.env ships, which everybody knows."),
            format!("Change it in PostgreSQL and in {CONFIG_FILE} together: {DOCS_URL}#change-the-database-password"),
        );
        entry.covers = covers;
        findings.push(entry);
    }
    if settings.is_placeholder("ENCRYPTION_SECRET") {
        findings.push(Finding::warn(
            "shipped-encryption-secret",
            format!("ENCRYPTION_SECRET in {CONFIG_FILE} is still the placeholder config.example.env ships, which everybody knows."),
            format!("On a brand-new install before creating data, set ENCRYPTION_SECRET to a long random value (openssl rand -hex 32) and run npm start. On an install that already stores credentials, rotate it with npm run rotate-encryption-secret: changing the value alone makes stored credentials unreadable. {GUIDES_ORIGIN}/docs/self-hosted/secrets#rotate-encryption_secret"),
        ));
    }
    findings
}

fn cname_and_backup_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = Vec::new();
    let (hostname, _) = split_host(&settings.trimmed("HOST"));
    let real_domain = !hostname.is_empty()
        && hostname.to_lowercase() != "localhost"
        && hostname != "127.0.0.1"
        && hostname != "::1"
        && !is_ip_address(&hostname);
    if real_domain {
        let placeholders: Vec<&str> = CNAME_RECORD_SETTINGS
            .iter()
            .copied()
            .filter(|name| settings.trimmed(name).to_lowercase() == SHIPPED_CNAME_PLACEHOLDER)
            .collect();
        if !placeholders.is_empty() {
            let names = placeholders.join(" and ");
            findings.push(Finding::warn(
                "custom-domain-cname-placeholder",
                format!(
                    "{names} in {CONFIG_FILE} still {} at the example placeholder {SHIPPED_CNAME_PLACEHOLDER}, so custom domain verification will instruct users to point at the wrong target.",
                    if placeholders.len() == 1 { "points" } else { "point" }
                ),
                format!("Run npm run doctor -- --fix (or set {names} to {hostname} in {CONFIG_FILE}) and run npm start."),
            ));
        }
    }
    let broken: Vec<&str> = ["DATABASE_BACKUP_PASSWORD", "DATABASE_RESTORE_PASSWORD"]
        .into_iter()
        .filter(|name| {
            let value = settings.trimmed(name);
            is_unexpanded_database_password(&value)
                || (!value.is_empty() && is_placeholder_value(&value))
        })
        .collect();
    if !broken.is_empty() {
        let names = broken.join(" and ");
        findings.push(Finding::warn(
            "backup-password-placeholder",
            format!(
                "{names} in {CONFIG_FILE} {} an unexpanded or placeholder password.",
                if broken.len() == 1 { "holds" } else { "hold" }
            ),
            format!("Run npm run doctor -- --fix (or leave {names} empty in {CONFIG_FILE} so backup.sh and restore.sh inherit DATABASE_PASSWORD automatically)."),
        ));
    }
    findings
}

fn day2_config_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut prefixes: Vec<String> = Vec::new();
    for key in settings.keys() {
        let Some(before) = key.strip_suffix("MONITORING_WORKERS") else {
            continue;
        };
        let prefix = if before == "PROBE_" {
            Some(before)
        } else {
            global_probe_prefix_of(key).filter(|prefix| *prefix == before)
        };
        // Each key is there once, so each prefix is too.
        prefixes.extend(prefix.map(str::to_string));
    }
    for prefix in prefixes {
        let workers_key = format!("{prefix}MONITORING_WORKERS");
        let fetch_key = format!("{prefix}MONITOR_FETCH_LIMIT");
        let workers = settings.trimmed(&workers_key);
        let fetch = settings.trimmed(&fetch_key);
        if !is_digits(&workers) || !is_digits(&fetch) {
            continue;
        }
        let workers: u128 = workers.parse().unwrap_or_default();
        let fetch: u128 = fetch.parse().unwrap_or_default();
        if workers > 10 && fetch < 10 {
            findings.push(Finding::warn(
                "probe-workers-fetch-limit",
                format!("{workers_key}={workers} is paired with {fetch_key}={fetch} in {CONFIG_FILE}: many probe workers with a tiny fetch batch size multiply poll round-trips and starve classic-monitor throughput."),
                format!("Lower {workers_key} (for example 5-10) and raise {fetch_key} (for example 20-100) in {CONFIG_FILE}, then run npm start."),
            ));
        }
    }
    // 2. TLS settings config.env passes to no container (#12974).
    findings.extend(tls_setting_in_config_findings(settings));

    let protocol = settings.trimmed("HTTP_PROTOCOL").to_lowercase();
    let raw_host = settings.trimmed("HOST");
    let (hostname, _) = split_host(&raw_host);
    if protocol == "https" && !hostname.is_empty() && is_loopback_hostname(&hostname) {
        findings.push(Finding::warn(
            "https-with-loopback-host",
            format!("HTTP_PROTOCOL=https is paired with loopback HOST={raw_host} in {CONFIG_FILE}, which breaks Secure sign-in cookies over plain HTTP and can trap browsers in an HSTS redirect loop."),
            format!("Set HTTP_PROTOCOL=http for local testing on {raw_host}, or point HOST at a real domain served over HTTPS in {CONFIG_FILE}, then run npm start."),
        ));
    }
    let mut invalid: Vec<String> = Vec::new();
    let mut checked: Vec<&str> = Vec::new();
    let candidates = INTEGER_SETTING_NAMES.iter().copied().chain(
        settings
            .keys()
            .iter()
            .map(String::as_str)
            .filter(|key| is_probe_integer_key(key)),
    );
    for key in candidates {
        // A setting nothing reads is named as one (`not_read_findings`), not checked.
        if checked.contains(&key)
            || !settings.has(key)
            || ou_config::setting_not_read(key).is_some()
        {
            continue;
        }
        checked.push(key);
        let value = settings.trimmed(key);
        if !value.is_empty() && !is_digits(&value) {
            invalid.push(format!("{key}={value}"));
        }
    }
    if !invalid.is_empty() {
        findings.push(Finding::warn(
            "setting-not-an-integer",
            format!(
                "Non-integer numeric {} in {CONFIG_FILE}: {}. Timeouts and pool/worker limits must be plain integers without units.",
                if invalid.len() == 1 { "setting" } else { "settings" },
                invalid.join(", ")
            ),
            format!("Replace unit suffixes or invalid characters with plain integers (for example milliseconds like DATABASE_CONNECTION_TIMEOUT_MS=30000 or counts like DATABASE_MAX_OPEN_CONNECTIONS=25) in {CONFIG_FILE}, then run npm start."),
        ));
    }
    findings
}

const PROXY_PROTOCOL_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#behind-a-load-balancer-that-sends-the-proxy-protocol";
const IMAGE_REGISTRY_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/air-gapped#use-your-own-registry";

const EVERY_ADDRESS: [&str; 4] = ["", "0.0.0.0", "::", "[::]"];
const LOOPBACK_HOSTS: [&str; 4] = ["localhost", "127.0.0.1", "::1", "[::1]"];

fn is_port_str(text: &str) -> bool {
    (1..=5).contains(&text.len())
        && is_digits(text)
        && text
            .parse::<u32>()
            .is_ok_and(|port| (1..=65535).contains(&port))
}

fn is_ipv4_exact(text: &str) -> bool {
    text.parse::<Ipv4Addr>().is_ok()
}

fn is_ipv6_exact(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        && text.parse::<Ipv6Addr>().is_ok()
}

fn parse_port_setting(value: &str) -> Option<(String, u32)> {
    let text = value.trim();
    if (1..=5).contains(&text.len()) && is_digits(text) {
        return Some((String::new(), text.parse().ok()?));
    }
    let colon = text.rfind(':')?;
    let port_str = &text[colon + 1..];
    if !(1..=5).contains(&port_str.len()) || !is_digits(port_str) {
        return None;
    }
    Some((text[..colon].to_string(), port_str.parse().ok()?))
}

fn is_valid_domain_name(name: &str) -> bool {
    let without_trailing_dot = name.strip_suffix('.').unwrap_or(name);
    if without_trailing_dot.is_empty() {
        return false;
    }
    without_trailing_dot.split('.').all(|part| {
        !part.is_empty()
            && part.len() <= 63
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && !part.starts_with('-')
            && !part.ends_with('-')
    })
}

fn name_problem_of(name: &str) -> Option<String> {
    if is_valid_domain_name(name) {
        return None;
    }
    let mut strangers: Vec<char> = Vec::new();
    for ch in name.chars() {
        if ch != '.'
            && !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            && !strangers.contains(&ch)
        {
            strangers.push(ch);
        }
    }
    if !strangers.is_empty() {
        let quoted: Vec<String> = strangers.iter().map(|c| format!("\"{c}\"")).collect();
        let verb = if strangers.len() == 1 { "is" } else { "are" };
        return Some(format!(
            "a domain name has the letters a to z, digits, hyphens and dots only, and {} {verb} none of them",
            listed(&quoted)
        ));
    }
    if name.starts_with('.') {
        return Some("it starts with a dot".to_string());
    }
    if name.contains("..") {
        return Some("it has two dots in a row".to_string());
    }
    let stripped = name.strip_suffix('.').unwrap_or(name);
    for part in stripped.split('.') {
        if part.starts_with('-') || part.ends_with('-') {
            return Some(format!(
                "no part of a domain name starts or ends with a hyphen, and \"{part}\" does"
            ));
        }
    }
    for part in stripped.split('.') {
        if part.len() > 63 {
            return Some(format!(
                "a part of a domain name between its dots is 63 characters at most, and \"{part}\" has {}",
                part.len()
            ));
        }
    }
    Some("it is not one by the rule the app reads HOST by".to_string())
}

fn cleaned_host(host: &str) -> String {
    let mut text = host.trim();
    if let Some((_, after)) = text.split_once("://") {
        text = after;
    }
    if let Some(pos) = text.find(['/', '?', '#']) {
        text = &text[..pos];
    }
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn bracketed_readings_of(text: &str) -> Vec<(String, Option<String>)> {
    let mut readings = Vec::new();
    if is_ipv6_exact(text) {
        readings.push((format!("[{text}]"), None));
    }
    if let Some((addr, port)) = text.rsplit_once(':') {
        if !addr.is_empty() && is_port_str(port) && is_ipv6_exact(addr) {
            readings.push((format!("[{addr}]:{port}"), Some(port.to_string())));
        }
    }
    readings
}

fn host_lines_for(text: &str) -> String {
    let colons = text.bytes().filter(|&b| b == b':').count();
    let readings = if !text.starts_with('[') && colons >= 2 {
        bracketed_readings_of(text)
    } else {
        Vec::new()
    };
    if readings.is_empty() {
        return format!("HOST={text}");
    }
    let multiple = readings.len() > 1;
    readings
        .into_iter()
        .map(|(host, port)| match port {
            Some(port) if multiple => {
                format!("HOST={host} if {port} is the port people open it on")
            }
            _ => format!("HOST={host}"),
        })
        .collect::<Vec<_>>()
        .join(", or ")
}

fn host_shape_finding(host: &str) -> Option<Finding> {
    let from_line = format!("HOST in {CONFIG_FILE} is {host}");
    if host.starts_with('[') {
        if let Some(close) = host.find(']') {
            let inside = &host[1..close];
            let rest = &host[close + 1..];
            if is_ipv6_exact(inside) {
                if rest.is_empty() {
                    return None;
                }
                if let Some(port) = rest.strip_prefix(':') {
                    if !port.contains(':') && is_port_str(port) {
                        return None;
                    }
                    if !port.contains(':') {
                        let why = if port.is_empty() {
                            "no port follows its last colon".to_string()
                        } else {
                            format!("{port} is not a port")
                        };
                        return Some(Finding::new(
                            "host-invalid",
                            Level::Fix,
                            format!("{from_line}, but {why}. A port is a number from 1 to 65535, such as HOST=[{inside}]:8080; without one, write HOST=[{inside}]."),
                            None,
                        ));
                    }
                }
            }
        }
        return Some(Finding::new(
            "host-invalid",
            Level::Fix,
            format!("{from_line}. Brackets hold an IPv6 address and nothing else, with any port after the closing one, such as HOST=[2001:db8::1] or HOST=[2001:db8::1]:8080. A domain name or an IPv4 address goes without them."),
            None,
        ));
    }

    let colons = host.bytes().filter(|&b| b == b':').count();
    if colons >= 2 {
        let readings = bracketed_readings_of(host);
        if readings.is_empty() {
            return Some(Finding::new(
                "host-invalid",
                Level::Fix,
                format!("{from_line}, which is not an address: a domain name or an IPv4 address has one colon at most, before its port, and an IPv6 address goes in brackets, such as HOST=[2001:db8::1]."),
                None,
            ));
        }
        let what = if readings.len() == 1 && readings[0].1.is_some() {
            "an IPv6 address and a port, without the brackets a web address needs around the address"
        } else {
            "an IPv6 address without the brackets a web address needs around one"
        };
        return Some(Finding::new(
            "host-invalid",
            Level::Fix,
            format!(
                "{from_line}, {what}, so no browser can open OneUptime at it. Write {}.",
                host_lines_for(host)
            ),
            None,
        ));
    }

    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    if let Some(port) = port {
        if name.is_empty() {
            let example_port = if is_port_str(port) { port } else { "8080" };
            return Some(Finding::new(
                "host-invalid",
                Level::Fix,
                format!("{from_line}, a port with no address before it. Write the domain name or IP address people open OneUptime at before the colon, such as HOST=oneuptime.example.com:{example_port}."),
                None,
            ));
        }
        if !is_port_str(port) {
            let why = if port.is_empty() {
                "no port follows its colon".to_string()
            } else {
                format!("{port} is not a port")
            };
            return Some(Finding::new(
                "host-invalid",
                Level::Fix,
                format!("{from_line}, but {why}. A port is a number from 1 to 65535, such as HOST={name}:8080; without one, write HOST={name}."),
                None,
            ));
        }
    }

    let problem = name_problem_of(name)?;
    if !name.is_ascii() {
        if let Ok(url::Host::Domain(ascii)) = url::Host::parse(name) {
            if is_valid_domain_name(&ascii) {
                let port_suffix = port.map(|p| format!(":{p}")).unwrap_or_default();
                return Some(Finding::new(
                    "host-invalid",
                    Level::Fix,
                    format!("{from_line}, a domain name with letters beyond a to z, which OneUptime takes only in the ASCII form DNS writes it in. Write HOST={ascii}{port_suffix}."),
                    None,
                ));
            }
        }
    }
    let prefix = if port.is_none() {
        format!("{from_line}, which")
    } else {
        format!("{from_line}, and {name}")
    };
    Some(Finding::new(
        "host-invalid",
        Level::Fix,
        format!("{prefix} is not a domain name: {problem}."),
        None,
    ))
}

/// Preflight.js's `pickedPortFindings`: ingress ports left to Docker to pick
/// (`127.0.0.1:` or port `0`).
pub fn picked_port_findings(settings: &Settings) -> Vec<Finding> {
    const PICKED: [(&str, u16, &str, &str); 3] = [
        ("ONEUPTIME_HTTP_PORT", 80, "OneUptime's ingress", ""),
        ("STATUS_PAGE_HTTPS_PORT", 443, "OneUptime's HTTPS", ""),
        (
            "ONEUPTIME_OTLP_GRPC_PORT",
            4317,
            "OneUptime's OTLP over gRPC",
            ", or leave it empty to close it",
        ),
    ];
    let mut findings = Vec::new();
    for (setting, default_port, what, or_else) in PICKED {
        let value = settings.trimmed(setting);
        if value.is_empty() {
            continue;
        }
        let (bare, port, has_colon) = match value.rfind(':') {
            Some(colon) => {
                let raw_addr = &value[..colon];
                let bare = raw_addr
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(raw_addr);
                (bare, &value[colon + 1..], true)
            }
            None => ("", value.as_str(), false),
        };
        let names_no_port = has_colon && port.is_empty();
        let is_port_zero =
            (1..=5).contains(&port.len()) && is_digits(port) && port.parse::<u32>() == Ok(0);
        if !(names_no_port || is_port_zero) {
            continue;
        }
        if !bare.is_empty() && !is_ipv4_exact(bare) && !is_ipv6_exact(bare) {
            continue;
        }
        let address = if is_ipv6_exact(bare) {
            format!("[{bare}]:")
        } else if !bare.is_empty() {
            format!("{bare}:")
        } else {
            String::new()
        };
        let mut entry = Finding::new(
            "port-left-to-docker",
            Level::Fix,
            format!("{setting} in {CONFIG_FILE} is {value}, which leaves the port to Docker: it would publish {what} on a port it picks as it starts, and nothing on this server would know which. Name the port, such as {setting}={address}{default_port}{or_else}."),
            None,
        );
        entry.component = Some(setting.to_string());
        findings.push(entry);
    }
    findings
}

/// Preflight.js's `hostFindings`: HOST, HTTP_PROTOCOL, PROVISION_SSL, and
/// missing ingress port in HOST.
pub fn host_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = Vec::new();
    let host = settings.trimmed("HOST");
    let protocol = settings.trimmed("HTTP_PROTOCOL");
    let provision_ssl_value = settings.trimmed("PROVISION_SSL");
    let provision_ssl = provision_ssl_value == "true";
    let example_host = "oneuptime.example.com";

    if host.is_empty() {
        findings.push(Finding::new(
            "host-empty",
            Level::Fix,
            format!("HOST in {CONFIG_FILE} is empty. Set it to the domain name or IP address people will use to reach OneUptime, without http://, such as HOST={example_host}."),
            None,
        ));
        return findings;
    }
    if host.contains('<') || host.contains('>') {
        findings.push(Finding::new(
            "host-placeholder",
            Level::Fix,
            format!("HOST in {CONFIG_FILE} is {host}, which is not an address yet. Replace it with the domain name or IP address people will use to reach OneUptime, without http://, such as HOST={example_host}."),
            None,
        ));
        return findings;
    }
    let cleaned = cleaned_host(&host);
    if cleaned != host {
        let suggested = if cleaned.is_empty() {
            example_host
        } else {
            &cleaned
        };
        findings.push(Finding::new(
            "host-has-scheme-or-path",
            Level::Fix,
            format!("HOST in {CONFIG_FILE} is {host}. Write the address alone, without http:// or a path: {}. HTTP_PROTOCOL says whether people use http or https.", host_lines_for(suggested)),
            None,
        ));
        return findings;
    }
    let (hostname, port) = split_host(&host);
    if EVERY_ADDRESS.contains(&hostname.as_str()) {
        let port_suffix = port.map(|p| format!(":{p}")).unwrap_or_default();
        findings.push(Finding::new(
            "host-listen-address",
            Level::Fix,
            format!("HOST in {CONFIG_FILE} is {host}, an address servers listen on rather than one people open. Set it to this server's domain name or IP address, such as HOST={example_host}{port_suffix}."),
            None,
        ));
        return findings;
    }
    if let Some(shape) = host_shape_finding(&host) {
        findings.push(shape);
        return findings;
    }
    if protocol != "http" && protocol != "https" {
        let shown = if protocol.is_empty() {
            "empty"
        } else {
            &protocol
        };
        findings.push(Finding::new(
            "http-protocol-invalid",
            Level::Warn,
            format!("HTTP_PROTOCOL in {CONFIG_FILE} is {shown}, which OneUptime reads as http. It takes http or https, in lowercase: set HTTP_PROTOCOL=https once people reach OneUptime over HTTPS, and HTTP_PROTOCOL=http until then."),
            None,
        ));
    }
    if !provision_ssl_value.is_empty()
        && provision_ssl_value != "true"
        && provision_ssl_value != "false"
    {
        findings.push(Finding::new(
            "provision-ssl-invalid",
            Level::Warn,
            format!("PROVISION_SSL in {CONFIG_FILE} is {provision_ssl_value}, which OneUptime reads as false, so it orders no certificate for HOST. It takes true or false, in lowercase: set PROVISION_SSL=true to have OneUptime serve HTTPS for HOST."),
            None,
        ));
    }
    let is_loopback = LOOPBACK_HOSTS.contains(&hostname.to_lowercase().as_str());
    if is_loopback {
        findings.push(Finding::new(
            "host-loopback",
            Level::Warn,
            format!("HOST is {host}, so only this computer can open OneUptime. To open it from other computers, set HOST in {CONFIG_FILE} to this server's domain name or IP address, then run npm start again."),
            None,
        ));
    }
    if provision_ssl && (is_loopback || is_ip_address(&hostname)) {
        findings.push(Finding::new(
            "provision-ssl-without-domain",
            Level::Warn,
            format!("PROVISION_SSL=true, but HOST is {host}: Let's Encrypt issues certificates for domain names only. Set HOST to a domain name that points at this server, or PROVISION_SSL=false."),
            None,
        ));
    }
    if provision_ssl && protocol == "http" {
        findings.push(Finding::new(
            "provision-ssl-with-http",
            Level::Warn,
            "PROVISION_SSL=true, but HTTP_PROTOCOL=http: set HTTP_PROTOCOL=https too, so OneUptime's links, sign-in and status pages use the certificate.",
            None,
        ));
    }
    let http_port_raw = settings.trimmed("ONEUPTIME_HTTP_PORT");
    let hops = settings
        .trimmed("TRUSTED_PROXY_HOPS")
        .parse::<i64>()
        .unwrap_or(1);
    if let Some((addr, ingress_port)) = parse_port_setting(&http_port_raw) {
        if ingress_port != 80
            && EVERY_ADDRESS.contains(&addr.as_str())
            && hops < 2
            && port.is_none()
        {
            findings.push(Finding::new(
                "host-missing-ingress-port",
                Level::Warn,
                format!("OneUptime's ingress is on port {ingress_port} (ONEUPTIME_HTTP_PORT={http_port_raw}), but HOST has no port, so its pages call port 80 and signing in fails. If people open it at http://{hostname}:{ingress_port}, set HOST={hostname}:{ingress_port}. If a proxy of yours on port 80 or 443 is in front of it, see {DOCS_URL}#use-your-own-reverse-proxy."),
                None,
            ));
        }
    }
    findings
}

fn is_ip_or_cidr(entry: &str) -> bool {
    let parts: Vec<&str> = entry.split('/').collect();
    if parts.len() > 2 {
        return false;
    }
    let address = parts[0];
    let is_v6 = address.contains(':');
    if let Some(prefix) = parts.get(1) {
        if !(1..=3).contains(&prefix.len()) || !is_digits(prefix) {
            return false;
        }
        let max_bits = if is_v6 { 128u32 } else { 32u32 };
        if prefix.parse::<u32>().is_err_and(|_| true)
            || prefix.parse::<u32>().is_ok_and(|p| p > max_bits)
        {
            return false;
        }
    }
    if is_v6 {
        is_ipv6_exact(address)
    } else {
        is_ipv4_exact(address)
    }
}

/// ProxyProtocolCheck.js's `proxyProtocolFindings`.
pub fn proxy_protocol_findings(settings: &Settings) -> Vec<Finding> {
    let switch_value = settings.trimmed("INGRESS_PROXY_PROTOCOL");
    if switch_value != "true" {
        if !switch_value.is_empty() && switch_value != "false" {
            return vec![Finding::new(
                "proxy-protocol-setting-invalid",
                Level::Warn,
                format!("INGRESS_PROXY_PROTOCOL in {CONFIG_FILE} is \"{switch_value}\", and only true turns the PROXY protocol on, so it stays off. Write INGRESS_PROXY_PROTOCOL=true to turn it on, or leave it empty. See {PROXY_PROTOCOL_DOCS_URL}"),
                None,
            )];
        }
        return Vec::new();
    }
    let raw = settings.trimmed("INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES");
    let entries: Vec<&str> = raw
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|e| !e.is_empty())
        .collect();
    let valid: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|e| is_ip_or_cidr(e))
        .collect();
    let invalid: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|e| !is_ip_or_cidr(e))
        .collect();
    let mut findings = Vec::new();
    if !invalid.is_empty() {
        let quoted = invalid
            .iter()
            .map(|e| format!("\"{e}\""))
            .collect::<Vec<_>>()
            .join(", ");
        findings.push(Finding::new(
            "proxy-protocol-trusted-address-invalid",
            Level::Fix,
            format!("INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES in {CONFIG_FILE} names {quoted}, which is no IP address or CIDR range. Name your load balancer's addresses alone, separated by commas, such as INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8,192.0.2.10. See {PROXY_PROTOCOL_DOCS_URL}"),
            None,
        ));
    } else if valid.is_empty() {
        findings.push(Finding::new(
            "proxy-protocol-trusted-addresses-empty",
            Level::Fix,
            format!("INGRESS_PROXY_PROTOCOL=true in {CONFIG_FILE}, but INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address to take visitors' addresses from, so every visitor would keep the load balancer's. Set it to the addresses your load balancer connects to this server from, such as INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8. See {PROXY_PROTOCOL_DOCS_URL}"),
            None,
        ));
    }
    let every_address: Vec<&str> = valid
        .iter()
        .copied()
        .filter(|entry| {
            entry
                .split_once('/')
                .is_some_and(|(_, prefix)| !prefix.is_empty() && prefix.bytes().all(|b| b == b'0'))
        })
        .collect();
    if !every_address.is_empty() {
        findings.push(Finding::new(
            "proxy-protocol-trusts-every-address",
            Level::Warn,
            format!("INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES in {CONFIG_FILE} trusts every address ({}): anyone who reaches this server's ports without going through the load balancer can name any address as theirs, and so get past sign-in limits and IP allowlists. Name the load balancer's addresses instead, or let nothing but the load balancer reach those ports. See {PROXY_PROTOCOL_DOCS_URL}", every_address.join(", ")),
            None,
        ));
    }
    findings
}

fn is_valid_registry_name(value: &str) -> bool {
    let mut segments = value.split('/');
    let Some(host_port) = segments.next().filter(|s| !s.is_empty()) else {
        return false;
    };
    let host = if host_port.starts_with('[') {
        let Some(close) = host_port.find(']') else {
            return false;
        };
        let rest = &host_port[close + 1..];
        if !rest.is_empty() {
            let Some(port) = rest.strip_prefix(':') else {
                return false;
            };
            if port.is_empty() || !is_digits(port) {
                return false;
            }
        }
        &host_port[1..close]
    } else {
        match host_port.rsplit_once(':') {
            Some((h, port)) => {
                if port.is_empty() || !is_digits(port) {
                    return false;
                }
                h
            }
            None => host_port,
        }
    };
    let host_ok = if host_port.starts_with('[') {
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    } else {
        !host.is_empty()
            && host.split('.').all(|part| {
                !part.is_empty()
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !part.starts_with('-')
                    && !part.ends_with('-')
            })
    };
    if !host_ok {
        return false;
    }
    segments.all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && seg
                .bytes()
                .last()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && seg.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
    })
}

/// ImageRegistry.js's `imageRegistryFindings`.
pub fn image_registry_findings(settings: &Settings) -> Vec<Finding> {
    let value = settings.trimmed("IMAGE_REGISTRY");
    if value.is_empty() {
        return Vec::new();
    }
    if let Some((scheme, rest)) = value.split_once("://") {
        let valid_scheme = scheme
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
        if valid_scheme {
            let bare = rest.trim_end_matches('/');
            let suggested = if bare.is_empty() {
                "registry.example.com"
            } else {
                bare
            };
            return vec![Finding::new(
                "image-registry-invalid",
                Level::Fix,
                format!("IMAGE_REGISTRY in {CONFIG_FILE} is {value}. Write the registry alone, without {scheme}://, as images name it: IMAGE_REGISTRY={suggested}. {IMAGE_REGISTRY_DOCS_URL}"),
                None,
            )];
        }
    }
    if value.ends_with('/') {
        let bare = value.trim_end_matches('/');
        let suggested = if bare.is_empty() {
            "registry.example.com"
        } else {
            bare
        };
        return vec![Finding::new(
            "image-registry-invalid",
            Level::Fix,
            format!("IMAGE_REGISTRY in {CONFIG_FILE} ends with a /, which would put two in front of every image's name. Write it without: IMAGE_REGISTRY={suggested}."),
            None,
        )];
    }
    if !is_valid_registry_name(&value) {
        return vec![Finding::new(
            "image-registry-invalid",
            Level::Fix,
            format!("IMAGE_REGISTRY in {CONFIG_FILE} is {value}, which no image's name can start with. Write the registry's name, with its port and a lowercase path if it has them, such as IMAGE_REGISTRY=registry.example.com:5000/oneuptime. {IMAGE_REGISTRY_DOCS_URL}"),
            None,
        )];
    }
    let first = value.split('/').next().unwrap_or_default();
    let names_registry = first.contains('.')
        || first.contains(':')
        || first == "localhost"
        || first != first.to_lowercase()
        || first.starts_with('[');
    if !names_registry {
        return vec![Finding::new(
            "image-registry-docker-hub-account",
            Level::Warn,
            format!("IMAGE_REGISTRY in {CONFIG_FILE} is {value}, which Docker reads as an account on Docker Hub, not as a registry: the images would come from docker.io/{value}/. Write the registry's full name, such as IMAGE_REGISTRY={first}.example.com, or its port ({first}:5000); for a Docker Hub account, write docker.io/{value}."),
            None,
        )];
    }
    Vec::new()
}

/// Doctor.js's `http2Findings`: `NGINX_HTTP2=off` reminder or unknown value warning.
pub fn http2_findings(settings: &Settings) -> Vec<Finding> {
    let (host, _) = split_host(&settings.trimmed("HOST"));
    if settings.trimmed("PROVISION_SSL") != "true" || host.is_empty() {
        return Vec::new();
    }
    let raw = settings.trimmed("NGINX_HTTP2");
    let normalized: String = raw
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r'))
        .collect::<String>()
        .to_ascii_lowercase();
    match normalized.as_str() {
        "" | "on" | "true" | "yes" | "1" => Vec::new(),
        "off" | "false" | "no" | "0" => {
            let mut note = Finding::note(
                "http2-off",
                format!("HTTP/2 is off for {host} (NGINX_HTTP2={raw} in {CONFIG_FILE}), so OTLP over gRPC to it is refused. Restarts and upgrades keep it off: once OneUptime's ingress runs a fixed nginx, set NGINX_HTTP2=on and run npm start."),
            );
            note.is_reminder = true;
            vec![note]
        }
        _ => vec![Finding::warn(
            "http2-setting-unknown",
            format!("NGINX_HTTP2 in {CONFIG_FILE} is {raw}, which the ingress reads as neither on nor off, so HTTP/2 stays on for {host}."),
            "To turn it off, set NGINX_HTTP2=off, then run npm start. To keep it on, set NGINX_HTTP2=on.",
        )],
    }
}

fn parse_log_level(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_uppercase().as_str() {
        "" => Some("INFO"),
        "DEBUG" => Some("DEBUG"),
        "INFO" => Some("INFO"),
        "WARN" | "WARNING" => Some("WARN"),
        "ERROR" => Some("ERROR"),
        "OFF" => Some("OFF"),
        _ => None,
    }
}

/// LogLevel.js's `logLevelFindings`: notes when `LOG_LEVEL` or per-service
/// `*_LOG_LEVEL` is set to `OFF` or `ERROR`.
pub fn log_level_findings(settings: &Settings) -> Vec<Finding> {
    log_level_findings_for(settings, None, None)
}

/// LogLevel.js's `logLevelFindings(settings, finding, { services, env })`.
pub fn log_level_findings_for(
    settings: &Settings,
    services: Option<&[String]>,
    env: Option<&HashMap<String, String>>,
) -> Vec<Finding> {
    const SERVICES: [(&str, Option<&str>, bool, Option<&str>); 8] = [
        ("app", Some("APP_LOG_LEVEL"), true, None),
        ("probe-1", Some("GLOBAL_PROBE_1_LOG_LEVEL"), true, None),
        ("probe-2", Some("GLOBAL_PROBE_2_LOG_LEVEL"), false, None),
        ("global-runner", Some("GLOBAL_RUNNER_LOG_LEVEL"), true, None),
        ("ingress", None, true, None),
        ("worker", Some("WORKER_LOG_LEVEL"), false, Some("worker")),
        (
            "critical-worker",
            Some("CRITICAL_WORKER_LOG_LEVEL"),
            false,
            Some("critical-worker"),
        ),
        (
            "telemetry-writer",
            Some("TELEMETRY_WRITER_LOG_LEVEL"),
            false,
            Some("telemetry-writer"),
        ),
    ];
    let read_env_or_setting = |name: &str| -> String {
        if let Some(map) = env {
            if let Some(val) = map.get(name) {
                return val.clone();
            }
        }
        settings.get(name).unwrap_or_default().to_string()
    };
    let active: Vec<(&str, Option<&str>)> = if let Some(present) = services {
        let present_trimmed: Vec<&str> = present.iter().map(|s| s.trim()).collect();
        SERVICES
            .iter()
            .filter(|(service, _, _, _)| present_trimmed.contains(service))
            .map(|(service, setting, _, _)| (*service, *setting))
            .collect()
    } else {
        let sep = {
            let s = read_env_or_setting("COMPOSE_PATH_SEPARATOR");
            if s.trim().is_empty() {
                ":".to_string()
            } else {
                s
            }
        };
        let has_scale = read_env_or_setting("COMPOSE_FILE").split(&sep).any(|file| {
            file.trim().replace('\\', "/").rsplit('/').next() == Some("docker-compose.scale.yml")
        });
        let profiles: Vec<String> = read_env_or_setting("COMPOSE_PROFILES")
            .split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();

        SERVICES
            .iter()
            .filter(|(_, _, in_base, scale_profile)| {
                *in_base
                    || (has_scale
                        && scale_profile
                            .is_some_and(|p| profiles.iter().any(|active_p| active_p == p)))
            })
            .map(|(service, setting, _, _)| (*service, *setting))
            .collect()
    };

    let raw_global = settings.trimmed("LOG_LEVEL");
    let global_level = parse_log_level(&raw_global);
    let mut off_entries: Vec<(&str, &str, String, bool)> = Vec::new();
    let mut err_entries: Vec<(&str, &str, String, bool)> = Vec::new();
    for &(service, own_setting) in &active {
        let raw_own = own_setting
            .map(|name| settings.trimmed(name))
            .unwrap_or_default();
        let (source, value, level, is_own) = if !raw_own.is_empty() {
            (
                own_setting.unwrap_or("LOG_LEVEL"),
                raw_own.clone(),
                parse_log_level(&raw_own),
                true,
            )
        } else {
            ("LOG_LEVEL", raw_global.clone(), global_level, false)
        };
        match level {
            Some("OFF") => off_entries.push((service, source, value, is_own)),
            Some("ERROR") => err_entries.push((service, source, value, is_own)),
            _ => {}
        }
    }

    let make_note = |id: &str, level: &str, entries: &[(&str, &str, String, bool)]| -> Finding {
        let uses_global = entries.iter().any(|e| !e.3);
        let own_names: Vec<String> = entries
            .iter()
            .filter(|e| e.3)
            .map(|e| e.1.to_string())
            .collect();
        let all_via_global = entries.len() == active.len() && uses_global;
        let subject = if all_via_global {
            "OneUptime".to_string()
        } else {
            let names: Vec<String> = entries.iter().map(|e| e.0.to_string()).collect();
            listed(&names)
        };
        let one = all_via_global || entries.len() == 1;
        let mut assignments = Vec::new();
        if uses_global {
            assignments.push(format!("LOG_LEVEL={raw_global}"));
        }
        for (_, source, value, is_own) in entries {
            if *is_own {
                assignments.push(format!("{source}={value}"));
            }
        }
        let where_text = format!("{} in {CONFIG_FILE}", listed(&assignments));
        let global_shows_warnings = matches!(global_level, Some("DEBUG" | "INFO" | "WARN"));
        let warn_clause = if level == "ERROR" {
            ", or WARN for warnings without the routine lines"
        } else {
            ""
        };
        let warn_paren = if level == "ERROR" {
            " (or WARN for warnings without the routine lines)"
        } else {
            ""
        };
        let fix_clause = if uses_global {
            let own_clause = if own_names.is_empty() {
                String::new()
            } else {
                format!(", and empty or raise {}", listed(&own_names))
            };
            format!("set LOG_LEVEL=INFO, as config.example.env and the Helm chart do{warn_clause}{own_clause}, then run npm start.")
        } else if global_shows_warnings {
            let names = listed(&own_names);
            if own_names.len() == 1 {
                format!("empty {names} in {CONFIG_FILE} so it follows LOG_LEVEL, or set {names}=INFO{warn_paren}, then run npm start.")
            } else {
                format!("empty {names} in {CONFIG_FILE} so they follow LOG_LEVEL, or set them to INFO{warn_paren}, then run npm start.")
            }
        } else {
            let names = listed(&own_names);
            if own_names.len() == 1 {
                format!("set {names}=INFO in {CONFIG_FILE}{warn_clause}, then run npm start.")
            } else {
                format!("set {names} to INFO in {CONFIG_FILE}{warn_clause}, then run npm start.")
            }
        };
        let message = if level == "OFF" {
            let verb = if one { "logs" } else { "log" };
            let pronoun = if one { "it does" } else { "they do" };
            format!("{subject} {verb} nothing at all ({where_text}), not even a crash. To see what {pronoun}, {fix_clause}")
        } else {
            let verb = if one { "logs" } else { "log" };
            format!("{subject} {verb} errors only ({where_text}), so warnings are left out of the logs. To see them, {fix_clause}")
        };
        Finding::note(id, message)
    };

    let mut findings = Vec::new();
    if !off_entries.is_empty() {
        findings.push(make_note("log-level-off", "OFF", &off_entries));
    }
    if !err_entries.is_empty() {
        findings.push(make_note("log-level-errors-only", "ERROR", &err_entries));
    }
    findings
}

/// ConfigSettings.js's `setting-no-longer-read`: each setting config.env sets
/// that nothing reads any more (#14400), as the server names it when it
/// starts. One still empty, or at a value a release ships, nobody set.
pub fn not_read_findings(settings: &Settings) -> Vec<Finding> {
    settings
        .keys()
        .iter()
        .filter_map(|key| {
            let setting = ou_config::setting_not_read(key)?;
            if !setting.is_set_by(&settings.trimmed(key)) {
                return None;
            }
            let last = setting
                .last_shipped_in
                .map(|last| format!(" {last} was the last release with it."))
                .unwrap_or_default();
            let mut finding = Finding::warn(
                "setting-no-longer-read",
                format!("{key} in {CONFIG_FILE} does nothing: {}{last}", setting.why),
                format!("Delete {key} from {CONFIG_FILE}."),
            );
            finding.component = Some(key.clone());
            Some(finding)
        })
        .collect()
}

const MAX_COMPOSE_ENV_DETAIL_LINES: usize = 12;

fn compose_env_line_problem(raw_line: &str, line_number: usize) -> Option<String> {
    let line = split_line_ending(raw_line).0.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    if line.starts_with("//") {
        return Some(format!(
            "line {line_number}: starts with \"//\" (Docker Compose only accepts \"#\" comments and fails to read .env)"
        ));
    }
    let Some((raw_lhs, raw_rhs)) = line.split_once('=') else {
        return Some(format!(
            "line {line_number}: has no \"=\" (Docker Compose may fail or inherit from the shell instead of skipping it)"
        ));
    };
    let lhs_trimmed = raw_lhs.trim();
    let raw_key = match lhs_trimmed.strip_prefix("export") {
        Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start_matches([' ', '\t']),
        _ => lhs_trimmed,
    };
    let label = if raw_key.is_empty() {
        format!("line {line_number}")
    } else {
        format!("line {line_number} ({raw_key})")
    };
    let value = raw_rhs.trim();
    if value.is_empty() {
        return None;
    }
    let bytes = value.as_bytes();
    let first = bytes[0];
    if first == b'\'' || first == b'"' {
        if bytes.len() < 2 || bytes[bytes.len() - 1] != first {
            return Some(format!(
                "{label}: quote is not closed (Docker Compose refuses unclosed quotes)"
            ));
        }
        let inner = &value[1..value.len() - 1];
        if first == b'\'' {
            if inner.contains('\'') {
                return Some(format!(
                    "{label}: single-quoted value contains \"'\" (Docker Compose stops at the inner quote)"
                ));
            }
            if inner != inner.trim() {
                return Some(format!(
                    "{label}: spaces just inside quotes are trimmed by npm start but kept by Docker Compose"
                ));
            }
            return None;
        }
        let mut escaped = false;
        let mut has_escape = false;
        for ch in inner.chars() {
            if escaped {
                if matches!(ch, 'n' | 'r' | 't' | '\\' | '"') {
                    has_escape = true;
                }
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                return Some(format!(
                    "{label}: double-quoted value contains an unescaped '\"' (Docker Compose stops at the inner quote)"
                ));
            }
        }
        if escaped {
            return Some(format!(
                "{label}: double-quoted value ends with an unescaped \"\\\" (Docker Compose treats the closing quote as escaped)"
            ));
        }
        if inner.contains('$') {
            return Some(format!(
                "{label}: contains \"$\" outside single quotes (Docker Compose expands variables and rejects malformed ${{...}})"
            ));
        }
        if has_escape {
            return Some(format!(
                "{label}: double-quoted value contains backslash escapes that Docker Compose interprets"
            ));
        }
        if inner != inner.trim() {
            return Some(format!(
                "{label}: spaces just inside quotes are trimmed by npm start but kept by Docker Compose"
            ));
        }
        return None;
    }
    if value.contains('$') {
        return Some(format!(
            "{label}: contains \"$\" outside single quotes (Docker Compose expands variables and rejects malformed ${{...}})"
        ));
    }
    if value.contains(" #") || value.contains("\t#") {
        return Some(format!(
            "{label}: unquoted value contains \" #\" (Docker Compose strips the rest of the line as a comment)"
        ));
    }
    None
}

/// Lines of `config.env` that a plain `docker compose` command reads
/// differently from `WithConfig.sh`, or refuses outright, when `.env` links
/// to `config.env` (#14015). Never includes setting values in details.
pub fn compose_env_file_findings(raw: &str) -> Vec<Finding> {
    let mut problems = Vec::new();
    for (idx, line) in raw.split('\n').enumerate() {
        if let Some(problem) = compose_env_line_problem(line, idx + 1) {
            problems.push(problem);
        }
    }
    if problems.is_empty() {
        return Vec::new();
    }
    let mut shown: Vec<String> = problems
        .iter()
        .take(MAX_COMPOSE_ENV_DETAIL_LINES)
        .cloned()
        .collect();
    if problems.len() > MAX_COMPOSE_ENV_DETAIL_LINES {
        shown.push(format!(
            "... and {} more",
            problems.len() - MAX_COMPOSE_ENV_DETAIL_LINES
        ));
    }
    let noun = if problems.len() == 1 { "line" } else { "lines" };
    let mut entry = Finding::warn(
        "config-compose-env-differs",
        format!(
            "{CONFIG_FILE} has {} {noun} that a plain docker compose command reads differently or refuses through the .env link (npm start and oneuptime commands are unaffected).",
            problems.len()
        ),
        format!(
            "Rewrite those lines in {CONFIG_FILE} so Docker Compose and npm start read them alike (use # for comments, wrap values containing $ or \" #\" in single quotes, and avoid unclosed or nested quotes), or run Compose through npm start or sh Scripts/Install/WithConfig.sh docker compose ..."
        ),
    );
    entry.details = shown;
    vec![entry]
}

/// Doctor.js's `valueFindings`: setting value checks excluding settings that
/// have dedicated findings in `day2_config_findings`, `host_findings`, or `http2_findings`.
pub fn value_findings(settings: &Settings) -> Vec<Finding> {
    setting_value_findings(settings, &format!("in {CONFIG_FILE}"), "then run npm start")
        .into_iter()
        .filter(|entry| {
            let name = entry.component.as_deref().unwrap_or_default();
            !INTEGER_SETTING_NAMES.contains(&name)
                && !is_probe_integer_key(name)
                && !HOST_SETTING_NAMES.contains(&name)
                && name != "NGINX_HTTP2"
        })
        .collect()
}

/// Doctor.js's `configFindings` without `log_level_findings` (used by `doctor::check`,
/// which runs `log_level_findings_for` after reading active Compose services).
pub fn config_findings_without_log_level(settings: &Settings) -> Vec<Finding> {
    let mut findings = picked_port_findings(settings);
    findings.extend(host_findings(settings));
    findings.extend(proxy_protocol_findings(settings));
    findings.extend(image_registry_findings(settings));
    findings.extend(ssl_config_findings(settings));
    findings.extend(placeholder_findings(settings));
    findings.extend(cname_and_backup_findings(settings));
    findings.extend(http2_findings(settings));
    findings.extend(day2_config_findings(settings));
    findings.extend(value_findings(settings));
    findings
}

/// Doctor.js's `configFindings`: Preflight's port, host, PROXY protocol, and
/// image registry checks; SSL, placeholder secret, CNAME/backup, day-2,
/// HTTP/2, log-level, and value checks.
pub fn config_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = picked_port_findings(settings);
    findings.extend(host_findings(settings));
    findings.extend(proxy_protocol_findings(settings));
    findings.extend(image_registry_findings(settings));
    findings.extend(ssl_config_findings(settings));
    findings.extend(placeholder_findings(settings));
    findings.extend(cname_and_backup_findings(settings));
    findings.extend(http2_findings(settings));
    findings.extend(day2_config_findings(settings));
    findings.extend(log_level_findings(settings));
    findings.extend(value_findings(settings));
    findings
}

/// What `--fix` made of config.env.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixed {
    /// config.env, fixed.
    pub contents: String,
    /// What it says it fixed.
    pub fixes: Vec<String>,
}

/// PointCnameRecordsAtHost.js's `cnameTargetOfHost`.
pub fn cname_target_of_host(host: &str) -> Option<String> {
    let (hostname, _) = split_host(host);
    (!hostname.is_empty() && hostname.to_lowercase() != "localhost" && !is_ip_address(&hostname))
        .then_some(hostname)
}

/// PointCnameRecordsAtHost.js's `pointCnameRecordsAtHost`: (contents, pointed, target).
pub fn point_cname_records_at_host(contents: &str) -> (String, Vec<String>, Option<String>) {
    let Some(target) =
        cname_target_of_host(Settings::parse(contents).get("HOST").unwrap_or_default())
    else {
        return (contents.to_string(), Vec::new(), None);
    };
    let mut pointed: Vec<String> = Vec::new();
    let lines: Vec<String> = contents
        .split('\n')
        .map(|line| {
            let Some(key) =
                assigned_key_of(line).filter(|key| CNAME_RECORD_SETTINGS.contains(&key.as_str()))
            else {
                return line.to_string();
            };
            let (body, _) = split_line_ending(line);
            let value = unquoted(body.split_once('=').map_or("", |(_, value)| value).trim());
            if value.trim().to_lowercase() != SHIPPED_CNAME_PLACEHOLDER {
                return line.to_string();
            }
            if !pointed.contains(&key) {
                pointed.push(key);
            }
            with_new_value(line, &target)
        })
        .collect();
    (lines.join("\n"), pointed, Some(target))
}

/// DoctorFixes.js's `withLinesKept`: the lines of `keys` as they were.
fn with_lines_kept(before: &str, after: &str, keys: &[&str]) -> String {
    let old: Vec<&str> = before.split('\n').collect();
    after
        .split('\n')
        .enumerate()
        .map(|(index, line)| {
            let key = assigned_key_of(split_line_ending(line).0);
            let kept = key.as_deref().is_some_and(|key| {
                keys.contains(&key)
                    && old.get(index).is_some_and(|was| {
                        assigned_key_of(split_line_ending(was).0).as_deref() == Some(key)
                    })
            });
            if kept {
                old[index].to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Doctor.js's `applySafeConfigFixes`.
pub fn apply_safe_config_fixes(contents: &str, make_secret: &mut dyn FnMut() -> String) -> Fixed {
    let secrets = replace_placeholder_secrets(contents, make_secret);
    let kept = with_lines_kept(contents, &secrets.contents, &NEVER_CHANGED_BY_FIX);
    let replaced: Vec<&String> = secrets
        .replaced
        .iter()
        .filter(|name| !NEVER_CHANGED_BY_FIX.contains(&name.as_str()))
        .collect();
    let mut fixes = Vec::new();
    if !replaced.is_empty() {
        let names: Vec<&str> = replaced.iter().map(|name| name.as_str()).collect();
        fixes.push(format!(
            "Generated values for {} in {CONFIG_FILE}.",
            names.join(", ")
        ));
    }
    if !secrets.cleared.is_empty() {
        fixes.push(format!("Cleared the placeholder in {} in {CONFIG_FILE}: OneUptime makes its own Let's Encrypt account key and keeps it in its database.", secrets.cleared.join(", ")));
    }
    let mut cleared_backup_keys: Vec<String> = Vec::new();
    let updated: Vec<String> = kept
        .split('\n')
        .map(|line| {
            let key = assigned_key_of(line);
            let (body, _) = split_line_ending(line);
            let value = unquoted(body.split_once('=').map_or("", |(_, value)| value).trim());
            match key {
                Some(key)
                    if (key == "DATABASE_BACKUP_PASSWORD"
                        || key == "DATABASE_RESTORE_PASSWORD")
                        && is_unexpanded_database_password(&value) =>
                {
                    if !cleared_backup_keys.contains(&key) {
                        cleared_backup_keys.push(key);
                    }
                    with_new_value(line, "")
                }
                _ => line.to_string(),
            }
        })
        .collect();
    let (contents, pointed, target) = point_cname_records_at_host(&updated.join("\n"));
    if !cleared_backup_keys.is_empty() {
        fixes.push(format!("Cleared unexpanded ${{DATABASE_PASSWORD}} in {} so backup.sh and restore.sh inherit DATABASE_PASSWORD.", cleared_backup_keys.join(", ")));
    }
    if let Some(target) = target.filter(|_| !pointed.is_empty()) {
        fixes.push(format!(
            "Updated {} from {SHIPPED_CNAME_PLACEHOLDER} to {target}.",
            pointed.join(", ")
        ));
    }
    Fixed { contents, fixes }
}
