//! config.env as the install scripts read and write it: one `KEY=value` a
//! line (ReplacePlaceholderSecrets.js's `readSettings`, `assignedKeyOf`,
//! EditConfig.js's `setSetting`, the installer's `set_config_value`), each
//! line's ending kept as it was.

use std::collections::HashMap;
use std::fmt;

/// The value config.example.env ships where a secret goes (ReplacePlaceholderSecrets.js).
pub const SHIPPED_FALLBACK: &str = ou_http_kit::cluster_key::SHIPPED_SECRET_FALLBACK;

/// What every placeholder config.example.env ships holds.
pub const PLACEHOLDER_MARK: &str = ou_http_kit::cluster_key::SHIPPED_SECRET_PLACEHOLDER_MARK;

/// Settings OneUptime reads from a file instead, when `<NAME>_FILE` is set.
const READ_FROM_FILE_INSTEAD: [&str; 2] = ["ENCRYPTION_SECRET", "LETS_ENCRYPT_ACCOUNT_KEY"];

/// Whether `line` is a comment: `#` or `//` first.
pub fn is_comment_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('#') || trimmed.starts_with("//")
}

/// The key a line sets, or `None` for a comment, a line without `=`, or an
/// empty key. `export KEY=` is KEY's.
pub fn assigned_key_of(line: &str) -> Option<String> {
    if is_comment_line(line) || !line.contains('=') {
        return None;
    }
    let before = line.split('=').next().unwrap_or_default().trim();
    let key = strip_export(before);
    (!key.is_empty()).then(|| key.to_string())
}

fn strip_export(key: &str) -> &str {
    match key.strip_prefix("export") {
        Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start_matches([' ', '\t']),
        _ => key,
    }
}

/// The value a line sets: trimmed, and out of one pair of matching quotes.
pub fn unquoted_value_of(line: &str) -> String {
    let value = line.split_once('=').map_or("", |(_, value)| value).trim();
    unquoted(value)
}

/// `value` out of one pair of matching quotes, trimmed inside them.
pub fn unquoted(value: &str) -> String {
    let bytes = value.as_bytes();
    let quoted = bytes.len() >= 2
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0];
    if quoted {
        value[1..value.len() - 1].trim().to_string()
    } else {
        value.to_string()
    }
}

/// Whether `value` is a placeholder config.example.env ships, which everybody knows.
pub fn is_placeholder_value(value: &str) -> bool {
    value == SHIPPED_FALLBACK || value.contains(PLACEHOLDER_MARK)
}

/// A line and its ending: `("KEY=value", "\r")` for a Windows line.
pub fn split_line_ending(line: &str) -> (&str, &str) {
    match line.strip_suffix('\r') {
        Some(body) => (body, "\r"),
        None => (line, ""),
    }
}

/// `line` with `value` in place of its own, its ending kept: everything
/// up to the first `=` stays.
pub fn with_new_value(line: &str, value: &str) -> String {
    let (body, ending) = split_line_ending(line);
    let key_part = body.split_once('=').map_or(body, |(key, _)| key);
    format!("{key_part}={value}{ending}")
}

/// config.env's settings, the last line of each key winning, in the order
/// each key first appears.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Settings {
    values: HashMap<String, String>,
    order: Vec<String>,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("keys", &self.order)
            .finish()
    }
}

impl Settings {
    /// The settings `contents` holds.
    pub fn parse(contents: &str) -> Self {
        let mut settings = Self::default();
        for raw in contents.split('\n') {
            let (line, _) = split_line_ending(raw);
            if let Some(key) = assigned_key_of(line) {
                settings.set(&key, &unquoted_value_of(line));
            }
        }
        settings
    }

    /// Sets `key` to `value`, where it is or last.
    pub fn set(&mut self, key: &str, value: &str) {
        if self
            .values
            .insert(key.to_string(), value.to_string())
            .is_none()
        {
            self.order.push(key.to_string());
        }
    }

    /// The value of `key`, if set.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// The value of `key`, trimmed, or "".
    pub fn trimmed(&self, key: &str) -> String {
        self.get(key).unwrap_or_default().trim().to_string()
    }

    /// Whether `key` is set, even to nothing.
    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// Whether no setting is set.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The keys, in the order they first appear.
    pub fn keys(&self) -> &[String] {
        &self.order
    }

    /// Every setting, in order.
    pub fn pairs(&self) -> Vec<(String, String)> {
        self.order
            .iter()
            .map(|key| {
                (
                    key.clone(),
                    self.values.get(key).cloned().unwrap_or_default(),
                )
            })
            .collect()
    }

    /// Whether OneUptime reads `name` from a file instead (`<name>_FILE` set).
    pub fn is_value_unused(&self, name: &str) -> bool {
        READ_FROM_FILE_INSTEAD.contains(&name) && !self.trimmed(&format!("{name}_FILE")).is_empty()
    }

    /// Whether `name` holds a placeholder OneUptime reads (trimmed).
    pub fn is_placeholder(&self, name: &str) -> bool {
        self.get(name)
            .is_some_and(|value| is_placeholder_value(value.trim()))
            && !self.is_value_unused(name)
    }
}

/// Settings as a script sees them after `WithConfig.sh` exported config.env:
/// config.env's over the environment's.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Environment {
    config: Settings,
    process: HashMap<String, String>,
}

impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Environment")
            .field("config_keys", &self.config.order)
            .field("process_key_count", &self.process.len())
            .finish()
    }
}

impl Environment {
    /// config.env's `settings` over `process`'s.
    pub fn new(config: Settings, process: HashMap<String, String>) -> Self {
        Self { config, process }
    }

    /// The value a script reads for `name`; `None` when neither sets it.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.config
            .get(name)
            .or_else(|| self.process.get(name).map(String::as_str))
    }

    /// `${name:-default}`: the value, or `default` when unset or empty.
    pub fn or(&self, name: &str, default: &str) -> String {
        match self.get(name) {
            Some(value) if !value.is_empty() => value.to_string(),
            _ => default.to_string(),
        }
    }

    /// config.env's settings.
    pub fn config(&self) -> &Settings {
        &self.config
    }

    /// Everything a command run with this environment gets added: config.env's settings.
    pub fn exported(&self) -> Vec<(String, String)> {
        self.config.pairs()
    }
}

/// The last line that sets `key`, as EditConfig.js's `lastAssignmentOf`.
pub(crate) fn last_assignment_of(lines: &[&str], key: &str) -> Option<usize> {
    lines
        .iter()
        .rposition(|line| assigned_key_of(split_line_ending(line).0).as_deref() == Some(key))
}

/// EditConfig.js's `withValue`: the value replaced, its leading space and
/// quotes kept.
pub(crate) fn with_value_kept_quoted(line: &str, value: &str) -> String {
    let (text, ending) = split_line_ending(line);
    let value_start = text.find('=').map_or(text.len(), |at| at + 1);
    let raw = &text[value_start..];
    let leading = raw.len() - raw.trim_start().len();
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let quote = if bytes.len() >= 2
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        &trimmed[..1]
    } else {
        ""
    };
    format!(
        "{}{quote}{value}{quote}{ending}",
        &text[..value_start + leading]
    )
}

/// EditConfig.js's `setSetting`: `key` set to `value` on its last line, or a
/// line added at the end, with the file's own line ending.
pub fn set_setting(contents: &str, key: &str, value: &str) -> String {
    let lines: Vec<&str> = contents.split('\n').collect();
    match last_assignment_of(&lines, key) {
        Some(index) => {
            let mut changed: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
            changed[index] = with_value_kept_quoted(lines[index], value);
            changed.join("\n")
        }
        None => {
            let ending = if contents.contains("\r\n") || contents.ends_with('\r') {
                "\r\n"
            } else {
                "\n"
            };
            let separator = if contents.ends_with('\r') {
                "\n"
            } else if !contents.is_empty() && !contents.ends_with('\n') {
                ending
            } else {
                ""
            };
            format!("{contents}{separator}{key}={value}{ending}")
        }
    }
}

/// The installer's `set_config_value` (packages/Home/Scripts/Install.sh):
/// `sed "s#^KEY=.*#KEY=VALUE#"` on every line that starts with `KEY=`, or
/// `\nKEY=VALUE\n` added when none does.
pub fn set_config_value(contents: &str, key: &str, value: &str) -> String {
    let start = format!("{key}=");
    let lines: Vec<&str> = contents.split('\n').collect();
    if lines.iter().any(|line| line.starts_with(&start)) {
        lines
            .iter()
            .map(|line| {
                if line.starts_with(&start) {
                    format!("{start}{value}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        format!("{contents}\n{key}={value}\n")
    }
}

/// The installer's `set_config_literal` / `config_env_with_literal`
/// (packages/Home/Scripts/Install.sh): writes `KEY=VALUE` verbatim with no
/// shell or `sed` interpretation on every line starting with `KEY=`, or appends
/// `KEY=VALUE\n` when none does.
pub fn set_config_literal(contents: &str, key: &str, value: &str) -> String {
    let start = format!("{key}=");
    let mut found = false;
    let mut out = String::with_capacity(contents.len() + key.len() + value.len() + 2);
    for line in contents.split('\n') {
        if line.is_empty() && contents.ends_with('\n') && out.len() == contents.len() {
            continue;
        }
        if line.starts_with(&start) {
            out.push_str(&start);
            out.push_str(value);
            out.push('\n');
            found = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !found {
        out.push_str(&start);
        out.push_str(value);
        out.push('\n');
    }
    out
}

/// How `value` is written after `KEY=` so that WithConfig.sh, which npm
/// start reads config.env with, and Docker Compose, which reads it as its
/// `.env`, both read `value`: as it is where neither changes it, else in
/// single quotes, inside which Compose expands nothing. Compose expands `$`,
/// ends an unquoted value at ` #`, and reads a quoted one up to its closing
/// quote. `None` when no writing reads alike: WithConfig.sh drops the spaces
/// at a value's ends, and a value that needs quotes cannot hold a `'`.
pub fn written_alike(value: &str) -> Option<String> {
    if value != value.trim() || value.contains(['\n', '\r']) {
        return None;
    }
    if !value.contains('$') && !value.contains(" #") && !value.starts_with(['\'', '"']) {
        return Some(value.to_string());
    }
    (!value.contains('\'') && !value.ends_with('\\')).then(|| format!("'{value}'"))
}

/// The installer's `current_value`: the last line setting `key` (spaces
/// allowed around it), its value without quotes or white space.
pub fn installer_current_value(contents: &str, key: &str) -> String {
    contents
        .split('\n')
        .rfind(|line| {
            let trimmed = line.trim_start();
            trimmed
                .strip_prefix(key)
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        })
        .and_then(|line| line.split_once('='))
        .map(|(_, value)| {
            value
                .chars()
                .filter(|c| !matches!(c, '"' | '\'') && !c.is_whitespace())
                .collect()
        })
        .unwrap_or_default()
}
