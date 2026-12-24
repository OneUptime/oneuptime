//! Node's `ResourceOutputRedactor` (packages/Common/Utils/AiRemediation/Resource): what a command a
//! resource AI agent ran printed, with its secrets masked, before it leaves the agent, before the
//! server stores it next to an AI run and before a model reads it.
//!
//! Two layers, in this order: the program's own hooks, for material only one tool prints (every
//! value of a `docker inspect` Env list, a Ceph keyring's key, govc's guestinfo, Proxmox's
//! cipassword, credentials on process command lines, OpenStack user data and Fernet tokens, Xen
//! Orchestra tokens); then the generic rules ([`crate::generic`]).
//!
//! Over-masking is accepted; under-masking is not.

use crate::generic::{
    is_credential_key, is_exempt_value, looks_like_credential_name, unquote, OutputRedaction,
    OUTPUT_WITHHELD, REDACTED_MARKER, REDACTED_PREFIX,
};
use crate::js::{self, group, replace_all, replace_lines, Unreadable};
use fancy_regex::Regex;
use ou_resource_policy::AiResourceType;
use std::sync::LazyLock;

/// A hook's answer: its text and how many values it masked.
type Hooked = Result<(String, usize), Unreadable>;

// ---- docker --------------------------------------------------------------------------------

/// The character one escape sequence of an enclosing JSON string stands for, and how many bytes
/// the sequence takes (`decodeJsonEscape`).
fn decode_json_escape(text: &str, index: usize) -> (Option<char>, usize) {
    let Some(next) = text.get(index + 1..).and_then(|rest| rest.chars().next()) else {
        return (None, 1);
    };
    if next == 'u' {
        if let Some(hex) = text.get(index + 2..index + 6) {
            if hex.len() == 4 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                let decoded = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
                return (Some(decoded.unwrap_or('\u{FFFD}')), 6);
            }
        }
    }
    (Some(next), 1 + next.len_utf8())
}

/// Where a JSON string literal's body ends: its closing quote (`"`, or `\"` when the literal is
/// escaped one level inside another JSON string), or the end of the text (`readJsonStringEnd`).
fn read_json_string_end(text: &str, start: usize, is_escaped: bool) -> usize {
    let mut index = start;
    if !is_escaped {
        while let Some(c) = text.get(index..).and_then(|rest| rest.chars().next()) {
            if c == '"' {
                return index;
            }
            if c == '\\' {
                index += 1;
                index += text
                    .get(index..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(0, char::len_utf8);
            } else {
                index += c.len_utf8();
            }
        }
        return text.len();
    }
    let mut inner_escape = false;
    while let Some(c) = text.get(index..).and_then(|rest| rest.chars().next()) {
        if c == '"' {
            return index;
        }
        let (decoded, width) = if c == '\\' {
            decode_json_escape(text, index)
        } else {
            (Some(c), c.len_utf8())
        };
        if inner_escape {
            inner_escape = false;
        } else if decoded == Some('\\') {
            inner_escape = true;
        } else if decoded == Some('"') {
            return index;
        }
        index += width;
    }
    text.len()
}

/// The next `"Env": [` (or `\"Env\": [`) at or after `from`: where it starts, where its list's
/// body starts, and whether it is escaped (`DOCKER_ENV_LIST_REGEX`).
fn next_docker_env_list(text: &str, from: usize) -> Option<(usize, usize, bool)> {
    let mut search = from;
    loop {
        let found = search + text.get(search..)?.find("\"Env")?;
        search = found + 1;
        let candidates = [
            (found.checked_sub(1), "\\\"Env\\\"", true),
            (Some(found), "\"Env\"", false),
        ];
        for (start, literal, escaped) in candidates {
            let Some(start) = start.filter(|start| *start >= from) else {
                continue;
            };
            if !text
                .get(start..)
                .is_some_and(|rest| rest.starts_with(literal))
            {
                continue;
            }
            let mut index = start + literal.len();
            index = skip_spaces(text, index);
            if !text.get(index..).is_some_and(|rest| rest.starts_with(':')) {
                continue;
            }
            index = skip_spaces(text, index + 1);
            if !text.get(index..).is_some_and(|rest| rest.starts_with('[')) {
                continue;
            }
            return Some((start, index + 1, escaped));
        }
    }
}

fn skip_spaces(text: &str, from: usize) -> usize {
    let rest = text.get(from..).unwrap_or_default();
    from + rest.len() - js::trim_start(rest).len()
}

/// Every value of a `docker inspect` `"Env": [...]` list, names kept (`maskDockerEnvValues`).
fn mask_docker_env_values(text: &str) -> Hooked {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut count = 0;
    let mut search = 0;
    while let Some((match_start, body_start, is_escaped)) = next_docker_env_list(text, search) {
        let quote = if is_escaped { "\\\"" } else { "\"" };
        let mut index = body_start;
        out.push_str(text.get(cursor..index).unwrap_or_default());
        while let Some(c) = text.get(index..).and_then(|rest| rest.chars().next()) {
            if c == ']' {
                break;
            }
            if !text
                .get(index..)
                .is_some_and(|rest| rest.starts_with(quote))
            {
                out.push(c);
                index += c.len_utf8();
                continue;
            }
            let entry_start = index + quote.len();
            let entry_end = read_json_string_end(text, entry_start, is_escaped);
            let entry = text.get(entry_start..entry_end).unwrap_or_default();
            match entry.find('=') {
                Some(equals) if equals > 0 && equals < entry.len() - 1 => {
                    out.push_str(quote);
                    out.push_str(entry.get(..=equals).unwrap_or_default());
                    out.push_str(REDACTED_MARKER);
                    count += 1;
                }
                _ => {
                    out.push_str(quote);
                    out.push_str(entry);
                }
            }
            if entry_end >= text.len()
                || !text
                    .get(entry_end..)
                    .is_some_and(|rest| rest.starts_with(quote))
            {
                index = entry_end;
                break;
            }
            out.push_str(quote);
            index = entry_end + quote.len();
        }
        cursor = index;
        search = index.max(match_start + 1);
    }
    out.push_str(text.get(cursor..).unwrap_or_default());
    Ok((out, count))
}

/// The lines the pretty template may start after the Env line (`DOCKER_PRETTY_SECTION_REGEX`).
static DOCKER_PRETTY_SECTION: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r"^(?: (?:Dir|Init|User|Healthcheck):|(?:ID|Capabilities|SysCtls|Ulimits|Mounts|Configs|Secrets|Log Driver|Resources|Networks|Endpoint Mode|Ports):)",
        "",
    )
});

/// `^[A-Za-z_][A-Za-z0-9_.-]*=`: the length of a word's `NAME=`.
fn docker_env_name_length(word: &str) -> Option<usize> {
    let mut chars = word.char_indices();
    let (_, first) = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    for (at, c) in chars {
        if c == '=' {
            return Some(at + 1);
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
            return None;
        }
    }
    None
}

fn mask_docker_pretty_env_entries(entries: &str) -> (String, usize) {
    let mut masked: Vec<String> = Vec::new();
    let mut count = 0;
    for word in entries.split(js::is_space) {
        let Some(name) = docker_env_name_length(word) else {
            continue;
        };
        if word.len() > name {
            count += 1;
            masked.push(format!(
                "{}{REDACTED_MARKER}",
                word.get(..name).unwrap_or_default()
            ));
        } else {
            masked.push(word.to_string());
        }
    }
    (masked.join(" "), count)
}

/// `^([ \t]*Env:[ \t]+)(\S.*?)(\r?)$`: the prefix, the entries and a carriage return.
fn docker_pretty_env_line(line: &str) -> Option<(&str, &str, &str)> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let after_env = line.get(indent..)?.strip_prefix("Env:")?;
    let value = after_env.trim_start_matches([' ', '\t']);
    if value.len() == after_env.len() {
        return None;
    }
    let prefix = line.get(..line.len() - value.len())?;
    let (body, carriage) = match value.strip_suffix('\r') {
        Some(body) => (body, "\r"),
        None => (value, ""),
    };
    let first = body.chars().next()?;
    if js::is_space(first) || body.chars().any(js::is_line_terminator) {
        return None;
    }
    Some((prefix, body, carriage))
}

fn is_docker_container_spec_line(line: &str) -> bool {
    line.strip_prefix("ContainerSpec:").is_some_and(|rest| {
        let rest = rest.strip_suffix('\r').unwrap_or(rest);
        rest.chars().all(|c| c == ' ' || c == '\t')
    })
}

/// `docker service inspect --pretty`'s ` Env:` line, and the lines a multi-line value carried
/// the list onto (`maskDockerPrettyEnvLines`).
fn mask_docker_pretty_env_lines(text: &str) -> Hooked {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut count = 0;
    let mut in_container_spec = false;
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        if is_docker_container_spec_line(line) {
            in_container_spec = true;
        }
        let Some((prefix, entries, carriage)) = docker_pretty_env_line(line) else {
            out.push((*line).to_string());
            index += 1;
            continue;
        };
        let mut block: Vec<&str> = vec![entries];
        // Inside a ContainerSpec, the list runs on over the lines until the next section.
        if in_container_spec {
            while let Some(next) = lines.get(index + 1) {
                if js::test(&DOCKER_PRETTY_SECTION, next) {
                    break;
                }
                index += 1;
                block.push(next);
            }
        }
        let (masked, masked_count) = mask_docker_pretty_env_entries(&block.join(" "));
        count += masked_count;
        out.push(format!("{prefix}{masked}{carriage}"));
        index += 1;
    }
    Ok((out.join("\n"), count))
}

// ---- ceph ----------------------------------------------------------------------------------

static CEPH_KEY_LINE: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"^([ \t]*key[ \t]*[:=][ \t]*)(\S.*)$", ""));
static CEPH_KEY_JSON: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r#"("key"\s*:\s*")((?:[^"\\]|\\.)*)(")"#, ""));

/// A Ceph keyring's secret: `key = AQD...==`, `key: AQD...` and `"key": "AQD..."`.
fn mask_ceph_keys(text: &str) -> Hooked {
    let mut count = 0;
    let text = replace_lines(&CEPH_KEY_LINE, text, |c| {
        if js::trim(group(c, 2)) == REDACTED_MARKER {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}", group(c, 1)))
    })?;
    let text = replace_all(&CEPH_KEY_JSON, &text, |c| {
        let value = group(c, 2);
        if value.is_empty() || value == REDACTED_MARKER {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}{}", group(c, 1), group(c, 3)))
    })?;
    Ok((text, count))
}

static CEPHX_SECRET: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"(^|[^A-Za-z0-9+/])AQ[A-Za-z0-9+/]{30,}={0,2}", ""));
static CEPH_VALUE_JSON: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r#"("(?:val|value)"\s*:\s*")((?:[^"\\]|\\.)*)(")"#, ""));
static CEPH_VALUE_ESCAPED_JSON: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r#"(\\"(?:val|value)\\"\s*:\s*\\")((?:[^"\\]|\\\\\\["\\]|\\\\[^"\\])*)(\\")"#,
        "",
    )
});

/// A bare cephx secret anywhere, and the value of a `"val"` / `"value"` field
/// (`maskCephSecretValues`).
fn mask_ceph_secret_values(text: &str) -> Hooked {
    let mut count = 0;
    let mut mask_value = |c: &fancy_regex::Captures<'_, str>| {
        let value = group(c, 2);
        if value.is_empty() || value == REDACTED_MARKER {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}{}", group(c, 1), group(c, 3)))
    };
    let text = replace_all(&CEPH_VALUE_JSON, text, &mut mask_value)?;
    let text = replace_all(&CEPH_VALUE_ESCAPED_JSON, &text, &mut mask_value)?;
    let mut secrets = 0;
    let text = replace_all(&CEPHX_SECRET, &text, |c| {
        secrets += 1;
        Some(format!("{}{REDACTED_MARKER}", group(c, 1)))
    })?;
    Ok((text, count + secrets))
}

const CEPH_STATUS_DATA_PLACEHOLDER: &str = "ceph-status-usage-section";
const CEPH_STATUS_DATA_HEADER: &str = "  data:";
const CEPH_STATUS_DATA_KEYS: [&str; 5] = ["volumes", "pools", "objects", "usage", "pgs"];

/// `^ {4}id: +<uuid>$`
fn is_ceph_status_fsid_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("    id:") else {
        return false;
    };
    let uuid = rest.trim_start_matches(' ');
    if uuid.len() == rest.len() || uuid.len() != 36 {
        return false;
    }
    uuid.char_indices().all(|(at, c)| {
        if matches!(at, 8 | 13 | 18 | 23) {
            c == '-'
        } else {
            matches!(c, '0'..='9' | 'a'..='f')
        }
    })
}

/// `^ {4}([a-z]+):(?: |$)`: the entry's name.
fn ceph_status_data_entry(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("    ")?;
    let name_end = rest
        .char_indices()
        .find(|(_, c)| !c.is_ascii_lowercase())
        .map_or(rest.len(), |(at, _)| at);
    let name = rest.get(..name_end)?;
    let after = rest.get(name_end..)?.strip_prefix(':')?;
    (!name.is_empty() && (after.is_empty() || after.starts_with(' '))).then_some(name)
}

fn utf16_indent(line: &str) -> usize {
    js::char_len(line) - js::char_len(js::trim_start(line))
}

/// `ceph status`'s usage section, shielded from the generic rules' reading of a `data:` block
/// (`shieldCephStatusDataSection`): the text to redact and the index of the shielded line.
fn shield_ceph_status_data_section(text: &str) -> Option<String> {
    if text.contains(CEPH_STATUS_DATA_PLACEHOLDER) {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let bare: Vec<&str> = lines
        .iter()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let cluster_index = bare.iter().position(|line| *line == "  cluster:")?;
    if !is_ceph_status_fsid_line(bare.get(cluster_index + 1).copied().unwrap_or_default()) {
        return None;
    }
    let services_index = cluster_index
        + bare
            .get(cluster_index..)?
            .iter()
            .position(|line| *line == "  services:")?;
    let data_index = services_index
        + bare
            .get(services_index..)?
            .iter()
            .position(|line| *line == CEPH_STATUS_DATA_HEADER)?;
    let mut entries = 0;
    for line in bare.iter().skip(data_index + 1) {
        if js::trim(line).is_empty() {
            break;
        }
        let indent = utf16_indent(line);
        if indent <= 2 {
            break;
        }
        if indent == 4 {
            let name = ceph_status_data_entry(line)?;
            if !CEPH_STATUS_DATA_KEYS.contains(&name) {
                return None;
            }
            entries += 1;
            continue;
        }
        if indent > 4 && entries > 0 {
            continue;
        }
        return None;
    }
    if entries == 0 {
        return None;
    }
    let mut shielded: Vec<String> = lines.iter().map(|line| (*line).to_string()).collect();
    if let Some(line) = shielded.get_mut(data_index) {
        *line = line.replacen("data:", &format!("{CEPH_STATUS_DATA_PLACEHOLDER}:"), 1);
    }
    Some(shielded.join("\n"))
}

/// The shielded header written back after the generic rules ran.
fn restore_ceph_status_data_section(redacted: &str) -> String {
    let placeholder = format!("  {CEPH_STATUS_DATA_PLACEHOLDER}:");
    redacted
        .split('\n')
        .map(|line| match line.strip_prefix(placeholder.as_str()) {
            Some(rest) => format!("  data:{rest}"),
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- govc ----------------------------------------------------------------------------------

const GOVC_JSON_STRING: &str = r#""(?:[^"\\]|\\.)*""#;
const GOVC_JSON_NUMBER: &str = r"-?[0-9][0-9.eE+-]*";

fn govc_option_value() -> String {
    let scalar = format!("(?:{GOVC_JSON_STRING}|{GOVC_JSON_NUMBER})");
    let typed = format!(
        r#"\{{\s*(?:"_typeName"\s*:\s*"[^"]*"\s*,\s*)?"_value"\s*:\s*{scalar}(?:\s*,\s*"_typeName"\s*:\s*"[^"]*")?\s*\}}"#
    );
    format!("(?:{scalar}|{typed})")
}

static GOVC_OPTION_KEY_FIRST: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        &format!(
            r#"("key"\s*:\s*")((?:[^"\\]|\\.)*)("\s*,\s*"value"\s*:\s*)({})"#,
            govc_option_value()
        ),
        "i",
    )
});
static GOVC_OPTION_VALUE_FIRST: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        &format!(
            r#"("value"\s*:\s*)({})(\s*,\s*"key"\s*:\s*")((?:[^"\\]|\\.)*)(")"#,
            govc_option_value()
        ),
        "i",
    )
});
static GOVC_OPTION_DUMP: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r#"(\bKey:\s*")((?:[^"\\]|\\.)*)("\s*,\s*Value:\s*)("(?:[^"\\]|\\.)*"|[^,\n}]*)"#,
        "",
    )
});
static GOVC_GUESTINFO_LINE: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"^([ \t]*guestinfo\.[^\s:=]*[ \t]*[:=][ \t]*)(\S.*)$", "i"));
static GOVC_SECRET_JSON_PAIR: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r#"("(?:sessionId|ticket|cloneTicket|guestinfo\.[^"\\\n]*)"\s*:\s*")((?:[^"\\]|\\.)*)(")"#,
        "i",
    )
});

fn is_sensitive_govc_option_key(key: &str) -> bool {
    let folded = js::trim(key).to_lowercase();
    folded.starts_with("guestinfo.")
        || folded.contains("userdata")
        || folded.contains("vendordata")
        || folded.contains("ovfenv")
        || looks_like_credential_name(&folded)
}

fn is_masked_or_empty_govc_value(value: &str) -> bool {
    let body = js::trim(value);
    body.is_empty()
        || body == "\"\""
        || body == REDACTED_MARKER
        || body == format!("\"{REDACTED_MARKER}\"")
}

/// govc's guestinfo, user data, vendor data and OVF environments, session ids and tickets
/// (`maskGovcSecrets`).
fn mask_govc_secrets(text: &str) -> Hooked {
    let mut count = 0;
    let masked_json = format!("\"{REDACTED_MARKER}\"");
    let text = replace_all(&GOVC_OPTION_KEY_FIRST, text, |c| {
        let key = group(c, 2);
        if !is_sensitive_govc_option_key(key) || is_masked_or_empty_govc_value(group(c, 4)) {
            return None;
        }
        count += 1;
        Some(format!("{}{key}{}{masked_json}", group(c, 1), group(c, 3)))
    })?;
    let text = replace_all(&GOVC_OPTION_VALUE_FIRST, &text, |c| {
        let key = group(c, 4);
        if !is_sensitive_govc_option_key(key) || is_masked_or_empty_govc_value(group(c, 2)) {
            return None;
        }
        count += 1;
        Some(format!(
            "{}{masked_json}{}{key}{}",
            group(c, 1),
            group(c, 3),
            group(c, 5)
        ))
    })?;
    let text = replace_all(&GOVC_OPTION_DUMP, &text, |c| {
        let key = group(c, 2);
        if !is_sensitive_govc_option_key(key) || is_masked_or_empty_govc_value(group(c, 4)) {
            return None;
        }
        count += 1;
        Some(format!("{}{key}{}{masked_json}", group(c, 1), group(c, 3)))
    })?;
    let text = replace_lines(&GOVC_GUESTINFO_LINE, &text, |c| {
        if is_masked_or_empty_govc_value(group(c, 2)) {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}", group(c, 1)))
    })?;
    let text = replace_all(&GOVC_SECRET_JSON_PAIR, &text, |c| {
        if is_masked_or_empty_govc_value(group(c, 2)) {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}{}", group(c, 1), group(c, 3)))
    })?;
    Ok((text, count))
}

// ---- pvesh ---------------------------------------------------------------------------------

const PROXMOX_SECRET_KEYS: [&str; 4] = ["cipassword", "password", "keyring", "encryption-key"];

static PROXMOX_SECRET_JSON: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        &format!(
            r#"("(?:{})"\s*:\s*")((?:[^"\\]|\\.)*)(")"#,
            PROXMOX_SECRET_KEYS.join("|")
        ),
        "i",
    )
});
static PROXMOX_SECRET_ESCAPED_JSON: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        &format!(
            r#"(\\"(?:{})\\"\s*:\s*\\")((?:[^"\\]|\\[^"])*)(\\")"#,
            PROXMOX_SECRET_KEYS.join("|")
        ),
        "i",
    )
});
static PROXMOX_SECRET_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        &format!(
            r"^([ \t]*(?:-[ \t]+)?(?:{})(?:[ \t]*[:=][ \t]*|[ \t]+))(\S.*)$",
            PROXMOX_SECRET_KEYS.join("|")
        ),
        "i",
    )
});
static PROXMOX_FLAT_JSON_OBJECT: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"\{[^{}]*\}", ""));
static PROXMOX_PENDING_KEY: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r#""key"\s*:\s*"((?:[^"\\]|\\.)*)""#, ""));
static PROXMOX_PENDING_VALUE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r#"("(?:value|pending)"\s*:\s*)("(?:[^"\\]|\\.)*"|-?[0-9][0-9.eE+-]*)"#,
        "",
    )
});
static PROXMOX_TABLE_ROW: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"^([ \t]*)([│|])(.*)$", ""));
static PROXMOX_CELL_CONTENT: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"\S(?:.*\S)?", ""));

fn is_proxmox_secret_name(name: &str) -> bool {
    let folded = js::trim(name).to_lowercase();
    PROXMOX_SECRET_KEYS.contains(&folded.as_str()) || is_credential_key(&folded)
}

fn is_masked_or_empty_proxmox_value(value: &str) -> bool {
    let trimmed = js::trim(value);
    let without_comma = trimmed.strip_suffix(',').unwrap_or(trimmed);
    let body = unquote(js::trim(without_comma));
    body.is_empty() || body.starts_with(REDACTED_PREFIX)
}

/// pvesh's `cipassword`, storage `password`, RBD `keyring` and PBS `encryption-key`, in every
/// shape the agent prints the API's answer in (`maskProxmoxSecrets`).
fn mask_proxmox_secrets(text: &str) -> Hooked {
    let mut count = 0;
    let mut mask_pair = |c: &fancy_regex::Captures<'_, str>| {
        if is_masked_or_empty_proxmox_value(group(c, 2)) {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}{}", group(c, 1), group(c, 3)))
    };
    let text = replace_all(&PROXMOX_SECRET_JSON, text, &mut mask_pair)?;
    let text = replace_all(&PROXMOX_SECRET_ESCAPED_JSON, &text, &mut mask_pair)?;
    let mut pending_failure = None;
    let mut pending_count = 0;
    let text = replace_all(&PROXMOX_FLAT_JSON_OBJECT, &text, |c| {
        let entry = group(c, 0);
        let key = match PROXMOX_PENDING_KEY
            .as_ref()
            .map(|regex| regex.captures(entry))
        {
            Some(Ok(Some(key))) => group(&key, 1).to_string(),
            Some(Ok(None)) => return None,
            _ => {
                pending_failure = Some(Unreadable);
                return None;
            }
        };
        if !is_proxmox_secret_name(&key) {
            return None;
        }
        match replace_all(&PROXMOX_PENDING_VALUE, entry, |value| {
            if is_masked_or_empty_proxmox_value(group(value, 2)) {
                return None;
            }
            pending_count += 1;
            Some(format!("{}\"{REDACTED_MARKER}\"", group(value, 1)))
        }) {
            Ok(masked) => Some(masked),
            Err(failure) => {
                pending_failure = Some(failure);
                None
            }
        }
    })?;
    if let Some(failure) = pending_failure {
        return Err(failure);
    }
    let mut line_count = 0;
    let text = replace_lines(&PROXMOX_SECRET_LINE, &text, |c| {
        if is_masked_or_empty_proxmox_value(group(c, 2)) {
            return None;
        }
        line_count += 1;
        Some(format!("{}{REDACTED_MARKER}", group(c, 1)))
    })?;
    let mut table_count = 0;
    let mut table_failure = None;
    let text = replace_lines(&PROXMOX_TABLE_ROW, &text, |c| {
        let indent = group(c, 1);
        let separator = group(c, 2);
        let cells: Vec<&str> = group(c, 3).split(separator).collect();
        if cells.len() < 2 || !is_proxmox_secret_name(cells.first().copied().unwrap_or_default()) {
            return None;
        }
        let mut masked: Vec<String> = Vec::with_capacity(cells.len());
        for (index, cell) in cells.iter().enumerate() {
            if index == 0 || is_masked_or_empty_proxmox_value(cell) {
                masked.push((*cell).to_string());
                continue;
            }
            table_count += 1;
            match PROXMOX_CELL_CONTENT.as_ref().map(|regex| regex.find(cell)) {
                Some(Ok(Some(content))) => masked.push(format!(
                    "{}{REDACTED_MARKER}{}",
                    cell.get(..content.start()).unwrap_or_default(),
                    cell.get(content.end()..).unwrap_or_default()
                )),
                Some(Ok(None)) => masked.push((*cell).to_string()),
                _ => {
                    table_failure = Some(Unreadable);
                    masked.push((*cell).to_string());
                }
            }
        }
        Some(format!("{indent}{separator}{}", masked.join(separator)))
    })?;
    if let Some(failure) = table_failure {
        return Err(failure);
    }
    Ok((text, count + pending_count + line_count + table_count))
}

// ---- process listings ----------------------------------------------------------------------

const PROCESS_USER_PASSWORD_FLAGS: [&str; 4] = ["-u", "--user", "-U", "--proxy-user"];

/// `line.split(/(\s+)/)`: words at even indexes, the white space between them at odd ones.
fn split_words(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_space = false;
    for (at, c) in line.char_indices() {
        let space = js::is_space(c);
        if space != in_space {
            parts.push(line.get(start..at).unwrap_or_default());
            start = at;
            in_space = space;
        }
    }
    parts.push(line.get(start..).unwrap_or_default());
    if in_space {
        parts.push("");
    }
    parts
}

/// Whether `name` is the whole name of a flag or an assignment. What stands before the first
/// `=` of an address or of a connection string is not: their pairs are judged one by one by the
/// generic rules, which leave the rest of them readable.
fn is_whole_name(name: &str) -> bool {
    !name.contains(['?', '&', ';', '#', ':'])
}

/// One process line with its credential values masked (`maskProcessLine`).
fn mask_process_line(line: &str) -> (String, usize) {
    let mut parts: Vec<String> = split_words(line).into_iter().map(str::to_string).collect();
    let mut count = 0;
    let mut mask_next_word = false;
    let mut user_password_next = false;
    let mut index = 0;
    while index < parts.len() {
        let word = parts.get(index).cloned().unwrap_or_default();
        if word.is_empty() {
            index += 2;
            continue;
        }
        if mask_next_word {
            mask_next_word = false;
            if !word.starts_with('-') && !is_exempt_value(&word) {
                if let Some(part) = parts.get_mut(index) {
                    *part = REDACTED_MARKER.to_string();
                }
                count += 1;
                index += 2;
                continue;
            }
        }
        if user_password_next {
            user_password_next = false;
            let colon = word.find(':').filter(|colon| *colon > 0);
            let password = colon
                .and_then(|colon| word.get(colon + 1..))
                .unwrap_or_default();
            if let Some(colon) = colon {
                if !password.is_empty()
                    && !word.starts_with('-')
                    && !password.bytes().all(|b| b.is_ascii_digit())
                    && !is_exempt_value(password)
                {
                    let kept = word.get(..=colon).unwrap_or_default().to_string();
                    if let Some(part) = parts.get_mut(index) {
                        *part = format!("{kept}{REDACTED_MARKER}");
                    }
                    count += 1;
                    index += 2;
                    continue;
                }
            }
        }
        if let Some(equals) = word.find('=').filter(|equals| *equals > 0) {
            let name = word.get(..equals).unwrap_or_default();
            let value = word.get(equals + 1..).unwrap_or_default();
            if !value.is_empty()
                && !is_exempt_value(value)
                && is_whole_name(name)
                && is_credential_key(name)
            {
                let kept = word.get(..=equals).unwrap_or_default().to_string();
                if let Some(part) = parts.get_mut(index) {
                    *part = format!("{kept}{REDACTED_MARKER}");
                }
                count += 1;
            }
            index += 2;
            continue;
        }
        if !word.starts_with('-') || js::char_len(&word) < 2 {
            index += 2;
            continue;
        }
        if PROCESS_USER_PASSWORD_FLAGS.contains(&word.as_str()) {
            user_password_next = true;
            index += 2;
            continue;
        }
        if is_credential_key(&word) {
            mask_next_word = true;
        }
        index += 2;
    }
    (parts.concat(), count)
}

fn mask_process_credential_arguments(text: &str) -> Hooked {
    let mut count = 0;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let (masked, masked_count) = mask_process_line(line);
            count += masked_count;
            masked
        })
        .collect();
    Ok((lines.join("\n"), count))
}

/// journalctl's records: a JSON record has each of its string values masked as a process line
/// and is written back as `JSON.stringify` writes it; any other line is a process line itself
/// (`maskJournalCredentialArguments`).
fn mask_journal_credential_arguments(text: &str) -> Hooked {
    let mut count = 0;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let trimmed = js::trim(line);
            if trimmed.starts_with('{') && trimmed.ends_with('}') {
                if let Some(crate::json::JsonValue::Object(mut fields)) =
                    crate::json::parse(trimmed)
                {
                    let mut changed = false;
                    for (_, value) in fields.iter_mut() {
                        let crate::json::JsonValue::String(text) = value else {
                            continue;
                        };
                        let (masked, masked_count) = mask_process_line(text);
                        if masked_count > 0 {
                            *text = masked;
                            count += masked_count;
                            changed = true;
                        }
                    }
                    if !changed {
                        return line.to_string();
                    }
                    let start = line.find(trimmed).unwrap_or(0);
                    return format!(
                        "{}{}{}",
                        line.get(..start).unwrap_or_default(),
                        crate::json::stringify(&crate::json::JsonValue::Object(fields)),
                        line.get(start + trimmed.len()..).unwrap_or_default()
                    );
                }
            }
            let (masked, masked_count) = mask_process_line(line);
            count += masked_count;
            masked
        })
        .collect();
    Ok((lines.join("\n"), count))
}

// ---- openstack -----------------------------------------------------------------------------

const OPENSTACK_SECRET_FIELDS: [&str; 6] = [
    "user_data",
    "userdata",
    "adminPass",
    "admin_pass",
    "direct_url",
    "provider_auth",
];
const OPENSTACK_FERNET_PREFIX: &str = "gAAAA";
const OPENSTACK_FERNET_MIN_LENGTH: usize = 60;

fn is_openstack_field_space(c: Option<char>) -> bool {
    matches!(c, Some(' ') | Some('\t'))
}

fn is_openstack_table_separator(c: Option<char>) -> bool {
    matches!(c, Some('|') | Some('│'))
}

fn is_openstack_harmless_bare_value(value: &str) -> bool {
    let word = js::trim(value);
    if matches!(word, "" | "null" | "None" | "true" | "false") {
        return true;
    }
    word.chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
}

fn is_already_masked(value: &str) -> bool {
    value.starts_with(REDACTED_PREFIX)
}

fn char_at(text: &str, index: usize) -> Option<char> {
    text.get(index..).and_then(|rest| rest.chars().next())
}

fn mask_openstack_field(text: &str, field: &str) -> (String, usize) {
    let mut pieces: Vec<&str> = Vec::new();
    let mut cursor = 0;
    let mut count = 0;
    let mut search_from = 0;
    while let Some(found) = text.get(search_from..).and_then(|rest| rest.find(field)) {
        let at = search_from + found;
        let mut index = at + field.len();
        search_from = index;
        if text
            .get(index..)
            .is_some_and(|rest| rest.starts_with("\\\""))
        {
            index += 2;
        } else if char_at(text, index) == Some('"') {
            index += 1;
        }
        while is_openstack_field_space(char_at(text, index)) {
            index += 1;
        }
        let separator = char_at(text, index);
        if !matches!(separator, Some(':') | Some('=')) && !is_openstack_table_separator(separator) {
            continue;
        }
        index += separator.map_or(1, char::len_utf8);
        while is_openstack_field_space(char_at(text, index)) {
            index += 1;
        }
        let (start, end) = if text
            .get(index..)
            .is_some_and(|rest| rest.starts_with("\\\""))
        {
            let start = index + 2;
            (start, read_json_string_end(text, start, true))
        } else if char_at(text, index) == Some('"') {
            let start = index + 1;
            (start, read_json_string_end(text, start, false))
        } else {
            let start = index;
            let mut end = index;
            while let Some(c) = char_at(text, end) {
                if c == '\n'
                    || c == '\r'
                    || (is_openstack_table_separator(separator)
                        && is_openstack_table_separator(Some(c)))
                    || (separator == Some('=') && is_openstack_field_space(Some(c)))
                {
                    break;
                }
                end += c.len_utf8();
            }
            let bare = text.get(start..end).unwrap_or_default();
            let first = match bare.find(',') {
                Some(comma) => bare.get(..comma).unwrap_or_default(),
                None => bare,
            };
            if is_openstack_harmless_bare_value(first) {
                search_from = index;
                continue;
            }
            (start, end)
        };
        let value = text.get(start..end).unwrap_or_default();
        search_from = end;
        if js::trim(value).is_empty() || is_already_masked(value) {
            continue;
        }
        pieces.push(text.get(cursor..start).unwrap_or_default());
        pieces.push(REDACTED_MARKER);
        cursor = end;
        count += 1;
    }
    if count == 0 {
        return (text.to_string(), 0);
    }
    pieces.push(text.get(cursor..).unwrap_or_default());
    (pieces.concat(), count)
}

fn is_openstack_fernet_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '=')
}

fn mask_openstack_fernet_tokens(text: &str) -> (String, usize) {
    let mut pieces: Vec<&str> = Vec::new();
    let mut cursor = 0;
    let mut count = 0;
    let mut search_from = 0;
    while let Some(found) = text
        .get(search_from..)
        .and_then(|rest| rest.find(OPENSTACK_FERNET_PREFIX))
    {
        let at = search_from + found;
        let mut end = at + OPENSTACK_FERNET_PREFIX.len();
        while char_at(text, end).is_some_and(is_openstack_fernet_char) {
            end += 1;
        }
        search_from = end;
        if end - at < OPENSTACK_FERNET_MIN_LENGTH {
            continue;
        }
        pieces.push(text.get(cursor..at).unwrap_or_default());
        pieces.push(REDACTED_MARKER);
        cursor = end;
        count += 1;
    }
    if count == 0 {
        return (text.to_string(), 0);
    }
    pieces.push(text.get(cursor..).unwrap_or_default());
    (pieces.concat(), count)
}

/// OpenStack's user data, admin passwords, backend URLs and Fernet tokens
/// (`maskOpenStackSecrets`).
fn mask_openstack_secrets(text: &str) -> Hooked {
    let mut text = text.to_string();
    let mut count = 0;
    for field in OPENSTACK_SECRET_FIELDS {
        let (masked, masked_count) = mask_openstack_field(&text, field);
        text = masked;
        count += masked_count;
    }
    let (text, tokens) = mask_openstack_fernet_tokens(&text);
    Ok((text, count + tokens))
}

// ---- xo-cli --------------------------------------------------------------------------------

const XO_SECRET_KEY_FRAGMENTS: [&str; 14] = [
    "user-data",
    "user_data",
    "userdata",
    "vendor-data",
    "vendor_data",
    "vendordata",
    "cloud-config",
    "cloud_config",
    "cloudconfig",
    "network-config",
    "network_config",
    "pre-shared",
    "pre_shared",
    "preshared",
];
const XO_TOKEN_LENGTH: usize = 43;

fn is_xo_psk_boundary(c: Option<char>) -> bool {
    c.is_none_or(|c| matches!(c, '-' | '_' | '.' | ':' | '/'))
}

/// `(?:^|[-_.:/])psk(?:$|[-_.:/])`
fn has_psk_segment(key: &str) -> bool {
    key.match_indices("psk").any(|(at, _)| {
        let before = key.get(..at).and_then(|head| head.chars().next_back());
        let after = key.get(at + 3..).and_then(|rest| rest.chars().next());
        is_xo_psk_boundary(before) && is_xo_psk_boundary(after)
    })
}

fn is_xen_orchestra_secret_key(key: &str) -> bool {
    let folded = key.to_lowercase();
    XO_SECRET_KEY_FRAGMENTS
        .iter()
        .any(|fragment| folded.contains(fragment))
        || has_psk_segment(&folded)
}

/// The closing quote of the JSON string that starts at `start`, or `None` when it is not
/// closed on the line.
fn read_xo_json_string_end(line: &str, start: usize) -> Option<usize> {
    let mut index = start;
    while let Some(c) = char_at(line, index) {
        if c == '\\' {
            index += 1;
            index += char_at(line, index).map_or(0, char::len_utf8);
            continue;
        }
        if c == '"' {
            return Some(index);
        }
        index += c.len_utf8();
    }
    None
}

fn mask_xen_orchestra_secret_line(line: &str) -> (String, usize) {
    let unchanged = (line.to_string(), 0);
    let mut index = line.len() - line.trim_start_matches([' ', '\t']).len();
    if char_at(line, index) != Some('"') {
        return unchanged;
    }
    let Some(key_end) = read_xo_json_string_end(line, index + 1) else {
        return unchanged;
    };
    let key = line.get(index + 1..key_end).unwrap_or_default();
    index = key_end + 1;
    while char_at(line, index) == Some(' ') {
        index += 1;
    }
    if char_at(line, index) != Some(':') || !is_xen_orchestra_secret_key(key) {
        return unchanged;
    }
    index += 1;
    while char_at(line, index) == Some(' ') {
        index += 1;
    }
    if char_at(line, index) != Some('"') {
        return unchanged;
    }
    let value_end = read_xo_json_string_end(line, index + 1);
    let value = match value_end {
        Some(end) => line.get(index + 1..end),
        None => line.get(index + 1..),
    }
    .unwrap_or_default();
    if value.is_empty() || is_already_masked(value) {
        return unchanged;
    }
    (
        format!(
            "{}{REDACTED_MARKER}{}",
            line.get(..=index).unwrap_or_default(),
            match value_end {
                Some(end) => line.get(end..).unwrap_or_default(),
                None => "\"",
            }
        ),
        1,
    )
}

fn mask_xen_orchestra_secret_blocks(lines: &mut [String]) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < lines.len() {
        let line = lines.get(index).cloned().unwrap_or_default();
        let trimmed = js::trim_end(&line);
        if !(trimmed.ends_with('{') || trimmed.ends_with('[')) {
            index += 1;
            continue;
        }
        let opening = js::trim_start(trimmed);
        if !opening.starts_with('"') {
            index += 1;
            continue;
        }
        let secret = read_xo_json_string_end(opening, 1).is_some_and(|key_end| {
            is_xen_orchestra_secret_key(opening.get(1..key_end).unwrap_or_default())
        });
        if !secret {
            index += 1;
            continue;
        }
        let indent = utf16_indent(&line);
        let mut inner = index + 1;
        while inner < lines.len() {
            let inner_line = lines.get(inner).cloned().unwrap_or_default();
            let inner_indent = utf16_indent(&inner_line);
            if js::trim(&inner_line).is_empty() || inner_indent <= indent {
                index = inner - 1;
                break;
            }
            if !inner_line.contains(REDACTED_MARKER) {
                if let Some(slot) = lines.get_mut(inner) {
                    *slot = format!("{}{REDACTED_MARKER}", " ".repeat(inner_indent));
                }
                count += 1;
            }
            index = inner;
            inner += 1;
        }
        index += 1;
    }
    count
}

fn is_xo_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn has_upper_lower_and_digit(text: &str) -> bool {
    text.bytes().any(|b| b.is_ascii_uppercase())
        && text.bytes().any(|b| b.is_ascii_lowercase())
        && text.bytes().any(|b| b.is_ascii_digit())
}

fn mask_xen_orchestra_tokens(text: &str) -> (String, usize) {
    let mut pieces: Vec<&str> = Vec::new();
    let mut cursor = 0;
    let mut count = 0;
    let mut index = 0;
    while let Some(c) = char_at(text, index) {
        if !is_xo_token_char(c) {
            index += c.len_utf8();
            continue;
        }
        let start = index;
        while char_at(text, index).is_some_and(is_xo_token_char) {
            index += 1;
        }
        let run = text.get(start..index).unwrap_or_default();
        if run.len() == XO_TOKEN_LENGTH && has_upper_lower_and_digit(run) {
            pieces.push(text.get(cursor..start).unwrap_or_default());
            pieces.push(REDACTED_MARKER);
            cursor = index;
            count += 1;
        }
    }
    if count == 0 {
        return (text.to_string(), 0);
    }
    pieces.push(text.get(cursor..).unwrap_or_default());
    (pieces.concat(), count)
}

fn mask_xen_orchestra_url_users(text: &str) -> (String, usize) {
    let mut pieces: Vec<&str> = Vec::new();
    let mut cursor = 0;
    let mut count = 0;
    let mut search_from = 0;
    while let Some(found) = text.get(search_from..).and_then(|rest| rest.find("://")) {
        let start = search_from + found + 3;
        let mut index = start;
        while let Some(c) = char_at(text, index) {
            if matches!(c, '@' | '/' | ':' | '"' | '\'' | ' ' | '\t' | '\n' | '\r') {
                break;
            }
            index += c.len_utf8();
        }
        search_from = index;
        if char_at(text, index) != Some('@') || index == start {
            continue;
        }
        let user = text.get(start..index).unwrap_or_default();
        if is_already_masked(user) {
            continue;
        }
        pieces.push(text.get(cursor..start).unwrap_or_default());
        pieces.push(REDACTED_MARKER);
        cursor = index;
        count += 1;
    }
    if count == 0 {
        return (text.to_string(), 0);
    }
    pieces.push(text.get(cursor..).unwrap_or_default());
    (pieces.concat(), count)
}

/// Xen Orchestra's cloud-init payloads, pre-shared keys, URL tokens and authentication tokens
/// (`maskXenOrchestraSecrets`).
fn mask_xen_orchestra_secrets(text: &str) -> Hooked {
    let mut count = 0;
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let (masked, masked_count) = mask_xen_orchestra_secret_line(line);
            count += masked_count;
            masked
        })
        .collect();
    count += mask_xen_orchestra_secret_blocks(&mut lines);
    let (users, user_count) = mask_xen_orchestra_url_users(&lines.join("\n"));
    let (tokens, token_count) = mask_xen_orchestra_tokens(&users);
    Ok((tokens, count + user_count + token_count))
}

// ---- the table -----------------------------------------------------------------------------

type Hook = fn(AiResourceType, &str, &str) -> Hooked;

fn database_hook(resource_type: AiResourceType, program: &str, text: &str) -> Hooked {
    let redacted = crate::database::redact_database_output(resource_type, program, text);
    Ok((redacted.text, redacted.redaction_count))
}

/// The per-program hooks, run on the raw output before the generic rules
/// (`RESOURCE_OUTPUT_REDACTION_HOOKS`); a program with no entry gets the generic rules only.
fn hooks(program: &str) -> Vec<Hook> {
    match program {
        "ps" | "top" | "systemctl" => vec![|_, _, text| mask_process_credential_arguments(text)],
        "journalctl" => vec![|_, _, text| mask_journal_credential_arguments(text)],
        "docker" => vec![|_, _, text| mask_docker_env_values(text), |_, _, text| {
            mask_docker_pretty_env_lines(text)
        }],
        "ceph" => vec![|_, _, text| mask_ceph_keys(text), |_, _, text| {
            mask_ceph_secret_values(text)
        }],
        "pvesh" => vec![|_, _, text| mask_proxmox_secrets(text)],
        "govc" => vec![|_, _, text| mask_govc_secrets(text)],
        "db" => vec![database_hook],
        "openstack" => vec![|_, _, text| mask_openstack_secrets(text)],
        "xo-cli" => vec![|_, _, text| mask_xen_orchestra_secrets(text)],
        _ => Vec::new(),
    }
}

/// Node's `redactResourceCommandOutputWithCount`: the program's hooks, then the generic rules. A
/// hook that fails is skipped (the generic rules still run over what it was given); text the
/// generic rules cannot read is withheld.
pub fn redact_resource_command_output_with_count(
    resource_type: AiResourceType,
    program: &str,
    text: &str,
) -> OutputRedaction {
    if text.is_empty() {
        return OutputRedaction::default();
    }
    let mut text = text.to_string();
    let mut count = 0;
    for hook in hooks(program) {
        if let Ok((hooked, hooked_count)) = hook(resource_type, program, &text) {
            text = hooked;
            count += hooked_count;
        }
    }
    let shielded = if program == "ceph" {
        shield_ceph_status_data_section(&text)
    } else {
        None
    };
    match crate::generic::redact(shielded.as_deref().unwrap_or(&text)) {
        Ok((generic, generic_count)) => OutputRedaction {
            text: if shielded.is_some() {
                restore_ceph_status_data_section(&generic)
            } else {
                generic
            },
            redaction_count: count + generic_count,
        },
        Err(Unreadable) => OutputRedaction {
            text: OUTPUT_WITHHELD.to_string(),
            redaction_count: count + 1,
        },
    }
}

/// Node's `redactResourceCommandOutput`: the text alone.
pub fn redact_resource_command_output(
    resource_type: AiResourceType,
    program: &str,
    text: &str,
) -> String {
    redact_resource_command_output_with_count(resource_type, program, text).text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_compiles() {
        for (name, regex) in [
            ("docker pretty section", &*DOCKER_PRETTY_SECTION),
            ("ceph key line", &*CEPH_KEY_LINE),
            ("ceph key json", &*CEPH_KEY_JSON),
            ("cephx secret", &*CEPHX_SECRET),
            ("ceph value json", &*CEPH_VALUE_JSON),
            ("ceph value escaped json", &*CEPH_VALUE_ESCAPED_JSON),
            ("govc key first", &*GOVC_OPTION_KEY_FIRST),
            ("govc value first", &*GOVC_OPTION_VALUE_FIRST),
            ("govc dump", &*GOVC_OPTION_DUMP),
            ("govc guestinfo line", &*GOVC_GUESTINFO_LINE),
            ("govc secret json", &*GOVC_SECRET_JSON_PAIR),
            ("proxmox json", &*PROXMOX_SECRET_JSON),
            ("proxmox escaped json", &*PROXMOX_SECRET_ESCAPED_JSON),
            ("proxmox line", &*PROXMOX_SECRET_LINE),
            ("proxmox flat object", &*PROXMOX_FLAT_JSON_OBJECT),
            ("proxmox pending key", &*PROXMOX_PENDING_KEY),
            ("proxmox pending value", &*PROXMOX_PENDING_VALUE),
            ("proxmox table row", &*PROXMOX_TABLE_ROW),
            ("proxmox cell", &*PROXMOX_CELL_CONTENT),
        ] {
            assert!(regex.is_some(), "{name}");
        }
    }

    #[test]
    fn a_process_line_splits_as_javascript_splits_it() {
        assert_eq!(
            split_words("  a b  "),
            vec!["", "  ", "a", " ", "b", "  ", ""]
        );
        assert_eq!(split_words(""), vec![""]);
        assert_eq!(
            mask_process_line("java -Dapp.db.password=hunter2 --token abc -u bob:pw1"),
            (
                "java -Dapp.db.password=[redacted] --token [redacted] -u bob:[redacted]"
                    .to_string(),
                3
            )
        );
    }
}
