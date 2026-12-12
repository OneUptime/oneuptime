//! What the doctor says of config.env's settings (Doctor.js's
//! `configFindings`, `sslConfigFindings`, `day2ConfigFindings`) and the safe
//! fixes `--fix` makes to it (`applySafeConfigFixes`).

use super::finding::Finding;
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
const INTEGER_SETTING_NAMES: [&str; 13] = [
    "DATABASE_STATEMENT_TIMEOUT_MS",
    "DATABASE_LOCK_TIMEOUT_MS",
    "DATABASE_IDLE_IN_TRANSACTION_SESSION_TIMEOUT_MS",
    "DATABASE_CONNECTION_TIMEOUT_MS",
    "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
    "DATABASE_MAX_OPEN_CONNECTIONS",
    "WORKFLOW_TIMEOUT_IN_MS",
    "CLICKHOUSE_REQUEST_TIMEOUT_MS",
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
        if checked.contains(&key) || !settings.has(key) {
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
            format!("Replace unit suffixes or invalid characters with plain integers (for example milliseconds like DATABASE_STATEMENT_TIMEOUT_MS=30000 or counts like DATABASE_MAX_OPEN_CONNECTIONS=25) in {CONFIG_FILE}, then run npm start."),
        ));
    }
    findings
}

/// Doctor.js's `configFindings`, but Preflight's host, port, PROXY protocol
/// and image registry checks, HTTP/2's, the log level's and the setting
/// registry's (not ported yet).
pub fn config_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = ssl_config_findings(settings);
    findings.extend(placeholder_findings(settings));
    findings.extend(cname_and_backup_findings(settings));
    findings.extend(day2_config_findings(settings));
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
