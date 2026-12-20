use super::*;

// ============================================================================
// ConfigSettings.js & SettingValues.js
// ============================================================================

const ONE_RUN_SETTINGS: [(&str, &str); 7] = [
    ("ONEUPTIME_ALLOW_MAJOR_SKIP", "npm run update"),
    ("ONEUPTIME_RUN_BACKUP", "npm run update"),
    ("ONEUPTIME_SETUP_WAIT_SECONDS", "npm run finish-setup"),
    ("ONEUPTIME_SKIP_BACKUP", "npm run update"),
    ("ONEUPTIME_UPGRADE_ACCEPT_FINDINGS", "npm run upgrade"),
    ("ONEUPTIME_UPDATE_TO", "npm run update"),
    ("ONEUPTIME_UPDATE_BUNDLE", "npm run update"),
];

const RENAMED_OLD_NAMES: [&str; 9] = [
    "REDIS_HOST",
    "REDIS_PORT",
    "REDIS_DB",
    "REDIS_USERNAME",
    "REDIS_PASSWORD",
    "REDIS_TLS_CA",
    "REDIS_TLS_CERT",
    "REDIS_TLS_KEY",
    "REDIS_TLS_SENTINEL_MODE",
];

const NAME_HINTS: [(&str, &str); 9] = [
    ("PORT", "ONEUPTIME_HTTP_PORT"),
    ("HTTP_PORT", "ONEUPTIME_HTTP_PORT"),
    ("ONEUPTIME_PORT", "ONEUPTIME_HTTP_PORT"),
    ("DOMAIN", "HOST"),
    ("HOSTNAME", "HOST"),
    ("HOST_NAME", "HOST"),
    ("ONEUPTIME_HOST", "HOST"),
    ("SSL", "PROVISION_SSL"),
    ("HTTPS", "PROVISION_SSL"),
];

const NOT_AN_INSTALLS_COMPOSE_FILES: [&str; 1] = ["docker-compose.rust.yml"];

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn settings_compose_reads(compose_text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let lines: Vec<&str> = compose_text.split('\n').collect();
    if let Some(start) = lines
        .iter()
        .position(|l| l.starts_with("x-settings-by-name:"))
    {
        for line in &lines[start + 1..] {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                continue;
            }
            let Some(rest) = line.strip_prefix("  ") else {
                break;
            };
            let Some(name) = rest.trim_end().strip_suffix(':') else {
                break;
            };
            if !name.is_empty()
                && name.as_bytes().first().is_some_and(|&b| is_ident_start(b))
                && name.bytes().all(is_ident_byte)
            {
                names.insert(name.to_string());
            } else {
                break;
            }
        }
    }
    let bytes = compose_text.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'$' && bytes[i + 1] == b'{' && (i == 0 || bytes[i - 1] != b'$') {
            let start = i + 2;
            if start < bytes.len() && is_ident_start(bytes[start]) {
                let mut end = start + 1;
                while end < bytes.len() && is_ident_byte(bytes[end]) {
                    end += 1;
                }
                names.insert(compose_text[start..end].to_string());
                i = end;
                continue;
            }
        }
        i += 1;
    }
    names
}

fn is_compose_yaml_name(name: &str) -> bool {
    let rest = name.strip_prefix("docker-").unwrap_or(name);
    let Some(middle) = rest.strip_prefix("compose") else {
        return false;
    };
    let Some(stem) = middle
        .strip_suffix(".yml")
        .or_else(|| middle.strip_suffix(".yaml"))
    else {
        return false;
    };
    stem.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Computes the set of setting names read by OneUptime in `cwd` (`ConfigSettings.js::knownSettingNames`).
/// Returns `None` if `config.example.env` or `docker-compose.base.yml` is absent.
pub fn known_setting_names(cwd: &Path, settings: &Settings) -> Option<HashSet<String>> {
    let template = fs::read_to_string(cwd.join("config.example.env")).ok()?;
    let base = fs::read_to_string(cwd.join("docker-compose.base.yml")).ok()?;
    let mut known: HashSet<String> = HashSet::new();

    for line in template.split('\n') {
        if let Some((key, _)) = line.split_once('=') {
            if !key.is_empty()
                && key.as_bytes().first().is_some_and(|&b| is_ident_start(b))
                && key.bytes().all(is_ident_byte)
            {
                known.insert(key.to_string());
            }
        }
    }
    known.extend(settings_compose_reads(&base));

    let mut compose_files: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(cwd) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            if is_compose_yaml_name(&name)
                && !NOT_AN_INSTALLS_COMPOSE_FILES.contains(&name.as_str())
            {
                compose_files.push(cwd.join(name));
            }
        }
    }
    let cf = settings.trimmed("COMPOSE_FILE");
    if !cf.is_empty() {
        let sep = {
            let s = settings.trimmed("COMPOSE_PATH_SEPARATOR");
            if s.is_empty() {
                ":".to_string()
            } else {
                s
            }
        };
        for entry in cf.split(&sep) {
            let trimmed = entry.trim();
            if !trimmed.is_empty() {
                let path = cwd.join(trimmed);
                if !compose_files.contains(&path) {
                    compose_files.push(path);
                }
            }
        }
    }
    for file in compose_files {
        if let Ok(text) = fs::read_to_string(&file) {
            known.extend(settings_compose_reads(&text));
        }
    }
    for old in RENAMED_OLD_NAMES {
        known.insert(old.to_string());
    }
    for def in settings_list() {
        if def.owner == SettingOwner::OneUptime {
            known.insert(def.name.clone());
        }
    }
    Some(known)
}

fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

/// Suggests the closest known setting name (`ConfigSettings.js::closestName`).
pub fn closest_name(name: &str, known: &HashSet<String>) -> Option<String> {
    let upper = name.to_ascii_uppercase();
    if upper != name && known.contains(&upper) {
        return Some(upper);
    }
    if let Some((_, hint)) = NAME_HINTS.iter().find(|(k, _)| *k == upper) {
        if known.contains(*hint) {
            return Some((*hint).to_string());
        }
    }
    let allowed = if upper.len() < 8 { 1 } else { 2 };
    let mut sorted: Vec<&String> = known.iter().collect();
    sorted.sort();
    let mut best: Option<String> = None;
    let mut best_distance = allowed + 1;
    for candidate in sorted {
        if candidate.len().abs_diff(upper.len()) > allowed {
            continue;
        }
        let dist = damerau_levenshtein(&upper, candidate);
        if dist < best_distance {
            best = Some(candidate.clone());
            best_distance = dist;
        }
    }
    best
}

fn shell_value_of(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@%+,=-".contains(&b))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn not_passed_kind(name: &str) -> Option<&'static str> {
    if let Some(def) = setting_definition(name) {
        return match def.owner {
            SettingOwner::Platform => Some("platform"),
            SettingOwner::Internal => Some("internal"),
            SettingOwner::OneUptime => None,
        };
    }
    if name.starts_with("OTEL_") || name.starts_with("AWS_") {
        return Some("platform");
    }
    if name.starts_with("ENTERPRISE_MARKETPLACE") {
        return Some("internal");
    }
    if name.starts_with("PROBE_") {
        return Some("probe");
    }
    if name.starts_with("ONEUPTIME_RUNNER_") {
        return Some("runner");
    }
    None
}

/// Checks for one-run-only, no-longer-read, not-passed, and unknown setting names (`ConfigSettings.js`).
pub fn setting_name_findings(settings: &Settings, known: Option<&HashSet<String>>) -> Vec<Finding> {
    let Some(known) = known else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    for name in settings.keys() {
        if let Some((_, command)) = ONE_RUN_SETTINGS.iter().find(|(k, _)| *k == name) {
            let value = settings.trimmed(name);
            if !value.is_empty() {
                let sv = shell_value_of(&value);
                let mut finding = Finding::warn(
                    "setting-for-one-run",
                    format!("{name} in {CONFIG_FILE} does nothing: {command} reads it only from the shell it runs in, for that one run, as in {name}={sv} {command}."),
                    format!("Delete {name} from {CONFIG_FILE}, and give it to the run that needs it: {name}={sv} {command}."),
                );
                finding.component = Some(name.clone());
                findings.push(finding);
            }
            continue;
        }
        if let Some(not_read) = setting_not_read(name) {
            if not_read.is_set_by(&settings.trimmed(name)) {
                let last = not_read
                    .last_shipped_in
                    .map(|v| format!(" {v} was the last release with it."))
                    .unwrap_or_default();
                let mut finding = Finding::warn(
                    "setting-no-longer-read",
                    format!(
                        "{name} in {CONFIG_FILE} does nothing: {}{last}",
                        not_read.why
                    ),
                    format!("Delete {name} from {CONFIG_FILE}."),
                );
                finding.component = Some(name.clone());
                findings.push(finding);
            }
            continue;
        }
        if known.contains(name) || name.starts_with("COMPOSE_") || name.starts_with("DOCKER_") {
            continue;
        }
        let closest = closest_name(name, known);
        if let Some(kind) = not_passed_kind(name).filter(|_| closest.is_none()) {
            let (msg, fix) = match kind {
                "platform" => (
                    format!("{name} in {CONFIG_FILE} does not reach OneUptime: Docker Compose passes OneUptime's containers only OneUptime's own settings, and {name} is set by the system they run on."),
                    format!("Delete {name} from {CONFIG_FILE}. To set it in a container anyway, add it to that service's environment in a docker-compose.override.yml."),
                ),
                "internal" => (
                    format!("{name} in {CONFIG_FILE} does nothing: OneUptime's compose files set {name} for each container themselves."),
                    format!("Delete {name} from {CONFIG_FILE}."),
                ),
                "probe" => (
                    format!("{name} in {CONFIG_FILE} does not reach the probes Docker Compose runs: they take the GLOBAL_PROBE_1_... and GLOBAL_PROBE_2_... settings in {CONFIG_FILE}."),
                    format!("To set {name} for a probe, add it to that probe's environment (probe-1 or probe-2) in a docker-compose.override.yml, and delete it from {CONFIG_FILE}."),
                ),
                "runner" => (
                    format!("{name} in {CONFIG_FILE} does not reach the runner Docker Compose runs: it takes the GLOBAL_RUNNER_... settings in {CONFIG_FILE}."),
                    format!("To set {name} for the runner, add it to the global-runner service's environment in a docker-compose.override.yml, and delete it from {CONFIG_FILE}."),
                ),
                _ => continue,
            };
            let mut finding = Finding::warn("setting-not-passed", msg, fix);
            finding.component = Some(name.clone());
            findings.push(finding);
            continue;
        }
        let (msg, fix) = match closest {
            Some(ref suggestion) => (
                format!("{name} in {CONFIG_FILE} is not a setting OneUptime reads, so it does nothing. Did you mean {suggestion}?"),
                format!("Rename {name} to {suggestion} in {CONFIG_FILE}, then run npm start."),
            ),
            None => (
                format!("{name} in {CONFIG_FILE} is not a setting OneUptime reads, so it does nothing."),
                format!("Check the name against {SETTINGS_REFERENCE_URL}, which lists every setting, or delete the line."),
            ),
        };
        let mut finding = Finding::warn("setting-unknown", msg, fix);
        finding.component = Some(name.clone());
        findings.push(finding);
    }
    findings
}

/// Validates every setting value in `settings` against `ou_config`'s setting registry (`SettingValues.js`).
pub fn setting_value_findings(
    settings: &Settings,
    where_text: &str,
    apply_text: &str,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (name, raw) in settings.pairs() {
        let Some(def) = setting_definition(&name) else {
            continue;
        };
        if setting_not_read(&name).is_some() {
            continue;
        }
        let read = read_setting_value(def, Some(&raw));
        let shown = if def.is_secret {
            name.clone()
        } else {
            format!("{name}={}", raw.trim())
        };
        match read.state {
            SettingValueState::Invalid => {
                let fallback = match def.default_value.as_deref().filter(|s| !s.is_empty()) {
                    Some(_) if def.is_secret => "its default",
                    Some(default) => default,
                    None => "nothing",
                };
                let reason = read.reason.as_deref().unwrap_or("invalid value");
                let expected = read.expected.unwrap_or_default();
                let is_word = matches!(def.kind, SettingType::Boolean | SettingType::Enum);
                let fix = if is_word {
                    let choices: Vec<String> =
                        expected.iter().map(|v| format!("{name}={v}")).collect();
                    format!(
                        "Write {} {where_text}, {apply_text}.",
                        listed_values(&choices)
                    )
                } else {
                    format!(
                        "Set {name} {where_text} to {}, {apply_text}.",
                        expected.first().map_or("a valid value", String::as_str),
                    )
                };
                let mut finding = Finding::warn(
                    "invalid-environment-config",
                    format!("{shown} {where_text} is not a value OneUptime reads ({reason}), so it uses {fallback} instead."),
                    fix,
                );
                finding.component = Some(name);
                findings.push(finding);
            }
            SettingValueState::Respelled if !def.is_secret => {
                let canonical = read.value.unwrap_or_default();
                let mut finding = Finding::new(
                    "setting-value-respelled",
                    Level::Note,
                    format!("{shown} {where_text} works, as {canonical}."),
                    Some(format!(
                        "Write it {name}={canonical}, as OneUptime spells it."
                    )),
                );
                finding.component = Some(name);
                findings.push(finding);
            }
            _ => {}
        }
    }
    findings
}

fn bytes_in_words(bytes: u64) -> String {
    let units: [(u64, &str); 3] = [
        (1_000_000_000_000, "TB"),
        (1_000_000_000, "GB"),
        (1_000_000, "MB"),
    ];
    for (size, unit) in units {
        if bytes >= size {
            let rounded = ((bytes as f64 / size as f64) * 10.0).round() / 10.0;
            return format!("{rounded} {unit}");
        }
    }
    format!("{bytes} bytes")
}

/// Checks agreement between configured budgets and server disk (`SettingValues.js::settingAgreementFindings`).
pub fn setting_agreement_findings(settings: &Settings, disk: Option<&DiskInfo>) -> Vec<Finding> {
    let Some(disk) = disk.filter(|d| d.free_bytes > 0) else {
        return Vec::new();
    };
    let running_value = |name: &str| -> Option<String> {
        let def = setting_definition(name)?;
        let read = read_setting_value(def, settings.get(name));
        match read.state {
            SettingValueState::Valid | SettingValueState::Respelled => read.value,
            _ => def.default_value.clone(),
        }
    };
    let is_recording = running_value("SESSION_REPLAY_INGEST_ENABLED").as_deref() != Some("false");
    let budget = running_value("SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY")
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(budget) = budget.filter(|&b| is_recording && b >= disk.free_bytes) {
        let mount = if disk.mount_point.is_empty() {
            String::new()
        } else {
            format!(" ({})", disk.mount_point)
        };
        let mut finding = Finding::warn(
            "session-replay-budget-exceeds-disk",
            format!(
                "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY lets one project's session recordings take {} a day, and the disk ClickHouse keeps them on{mount} has {} free: one day of them could fill it, and stop the databases on it.",
                bytes_in_words(budget),
                bytes_in_words(disk.free_bytes),
            ),
            format!("Set SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY in {CONFIG_FILE} to a small part of the disk's free space, in bytes, then run npm start."),
        );
        finding.component = Some("SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY".to_string());
        return vec![finding];
    }
    Vec::new()
}

// ============================================================================
// Preflight.js::dnsFindings
// ============================================================================

/// Outcome of a DNS lookup for `HOST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsLookup {
    /// Hostname resolved.
    Found,
    /// Hostname definitely did not resolve (`NXDOMAIN` / not found).
    NotFound,
    /// Lookup timed out or could not determine.
    Unknown,
}

/// Performs a bounded (3s) system DNS lookup for `hostname` (`Preflight.js::defaultLookup`).
pub fn default_lookup_host(hostname: &str) -> DnsLookup {
    let target = format!("{hostname}:80");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let outcome = match target.to_socket_addrs() {
            Ok(mut iter) => {
                if iter.next().is_some() {
                    DnsLookup::Found
                } else {
                    DnsLookup::NotFound
                }
            }
            Err(error) => {
                let text = error.to_string().to_ascii_lowercase();
                if text.contains("name or service not known")
                    || text.contains("nodename nor servname")
                    || text.contains("no address associated")
                    || text.contains("non-recoverable failure")
                    || text.contains("does not exist")
                {
                    DnsLookup::NotFound
                } else {
                    DnsLookup::Unknown
                }
            }
        };
        let _ = tx.send(outcome);
    });
    rx.recv_timeout(Duration::from_secs(3))
        .unwrap_or(DnsLookup::Unknown)
}

/// Checks whether a domain-name `HOST` resolves in DNS (`Preflight.js::dnsFindings`).
pub fn dns_findings(settings: &Settings, lookup: &dyn Fn(&str) -> DnsLookup) -> Vec<Finding> {
    let host = settings.trimmed("HOST");
    if host.is_empty() {
        return Vec::new();
    }
    // If host_findings already reports a stop/fix problem for HOST's shape, skip DNS.
    if host_findings(settings)
        .iter()
        .any(|f| f.level == Level::Fix)
    {
        return Vec::new();
    }
    let (hostname, _) = split_host(&host);
    if LOOPBACK_HOSTS.contains(&hostname.to_ascii_lowercase().as_str())
        || is_ip_address(&hostname)
        || EVERY_ADDRESS.contains(&hostname.as_str())
        || !hostname.contains('.')
    {
        return Vec::new();
    }
    if lookup(&hostname) != DnsLookup::NotFound {
        return Vec::new();
    }
    let ssl_clause = if settings.trimmed("PROVISION_SSL") == "true" {
        ", and Let's Encrypt cannot issue its certificate"
    } else {
        ""
    };
    vec![Finding::new(
        "host-dns-not-found",
        Level::Warn,
        format!(
            "HOST is {host}, and {hostname} does not resolve yet. People cannot open OneUptime by that name until a DNS record points it at this server{ssl_clause}."
        ),
        None,
    )]
}

/// Deduplicated sorted list of non-loopback IPv4 addresses on this host (for wizard default suggestion).
pub fn detected_local_ipv4() -> Option<String> {
    let mut found: BTreeSet<String> = BTreeSet::new();
    if let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("1.1.1.1:80").is_ok() {
            if let Ok(addr) = socket.local_addr() {
                if let IpAddr::V4(ip) = addr.ip() {
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        found.insert(ip.to_string());
                    }
                }
            }
        }
    }
    found.into_iter().next()
}

/// Formats a finding as `Preflight.js` prints it: message followed by fix if present.
pub fn preflight_message_of(finding: &Finding) -> String {
    match finding.fix.as_deref().filter(|s| !s.is_empty()) {
        Some(fix) => format!("{} {fix}", finding.message),
        None => finding.message.clone(),
    }
}

/// Reference link for Docker Compose guide (re-exported for convenience).
pub const PREFLIGHT_DOCS_URL: &str = DOCS_URL;
