//! OpenSSH's sign-in lines, wherever they were collected (`SshLogParser.ts`):
//!
//! ```text
//! Failed password for root from 203.0.113.7 port 52314 ssh2
//! Failed password for invalid user admin from 203.0.113.7 port 52314 ssh2
//! Invalid user admin from 203.0.113.7 port 52314
//! Accepted publickey for ubuntu from 198.51.100.4 port 51234 ssh2: ED25519 ...
//! ```
//!
//! Each becomes an OCSF Authentication event: a failure for "Failed" and "Invalid user", a
//! success for "Accepted", the account the principal user and its address the principal IP.
//! The account name is whatever the client sent, so the address is read after the last
//! " from ". Where a scrub rule hid the address, the sign-in is still one, with no address
//! and the marker that says a rule hid it.

use serde_json::{Map, Value};

use super::format::SecurityLogFormat;
use super::js::{js_len, js_trim};
use super::log_line::{
    build_log_security_event, read_ip_address_only, read_log_host, read_port, read_word, text_line,
    LogSecurityEventInput, SecurityLogLine,
};
use super::ocsf::OcsfSeverity;
use super::scrubbed::{
    mark_address_scrubbed, read_scrubbed_address, ScrubbedAddress, ScrubbedAddressPlace,
    ScrubbedAddressRole,
};
use crate::normalized_event::NormalizedEvent;

/// OCSF Authentication.
pub const SSH_AUTHENTICATION_CLASS_UID: i32 = 3002;

const FAILED_MARKER: &str = "Failed ";
const ACCEPTED_MARKER: &str = "Accepted ";
const INVALID_USER_MARKER: &str = "Invalid user ";
const FOR: &str = " for ";
const FROM: &str = " from ";
const PORT: &str = " port ";
const INVALID_USER_PREFIX: &str = "invalid user ";

const MAX_METHOD_LENGTH: usize = 40;
const MAX_USER_LENGTH: usize = 255;

/// The authentication methods sshd names, as prefixes (`keyboard-interactive/pam`). The
/// prefilter's words are made of them, so it holds every line this parser reads.
pub const SSH_AUTHENTICATION_METHODS: [&str; 6] = [
    "password",
    "publickey",
    "keyboard-interactive",
    "none",
    "hostbased",
    "gssapi",
];

/// How a sign-in ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshOutcome {
    /// "Failed" or "Invalid user".
    Failure,
    /// "Accepted".
    Success,
}

impl SshOutcome {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            SshOutcome::Failure => "Failure",
            SshOutcome::Success => "Success",
        }
    }
}

/// One sign-in sshd wrote (`SshSignIn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshSignIn {
    /// Failure or Success.
    pub outcome: SshOutcome,
    /// password, publickey, keyboard-interactive/pam ... (empty for Invalid user).
    pub method: String,
    /// The account.
    pub user: String,
    /// Whether sshd said the account does not exist.
    pub is_invalid_user: bool,
    /// The address the sign-in came from; empty when a scrub rule hid it.
    pub ip: String,
    /// What a scrub rule left where the address was.
    pub scrubbed: Option<ScrubbedAddress>,
    /// The address as the line writes it: the address, or what the rule left.
    pub source: String,
    /// The port, `0` when the line names none.
    pub port: i32,
}

struct SshSource {
    from_index: usize,
    ip: String,
    scrubbed: Option<ScrubbedAddress>,
    source: String,
    port: i32,
}

fn is_method_name(method: &str) -> bool {
    if method.is_empty() || js_len(method) > MAX_METHOD_LENGTH {
        return false;
    }

    if !method.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'/'
    }) {
        return false;
    }

    SSH_AUTHENTICATION_METHODS
        .iter()
        .any(|known| method.starts_with(known))
}

// The address and port after the last " from " that follows `from`.
fn read_source(text: &str, from: usize) -> Option<SshSource> {
    let from_index = text.rfind(FROM)?;

    if from_index < from {
        return None;
    }

    let ip_start = from_index + FROM.len();
    let word = read_word(text, ip_start);
    let ip = read_ip_address_only(word);
    let scrubbed = if ip.is_empty() {
        read_scrubbed_address(word)
    } else {
        None
    };

    if ip.is_empty() && scrubbed.is_none() {
        return None;
    }

    let port = match text[ip_start..].find(PORT) {
        Some(offset) => read_port(read_word(text, ip_start + offset + PORT.len())),
        None => 0,
    };
    let source = if ip.is_empty() {
        word.to_owned()
    } else {
        ip.clone()
    };

    Some(SshSource {
        from_index,
        ip,
        scrubbed,
        source,
        port,
    })
}

// "Failed <method> for [invalid user ]<user> from <ip> port <port>", and Accepted.
fn read_attempt(text: &str, marker: &str, outcome: SshOutcome) -> Option<SshSignIn> {
    let marker_index = text.find(marker)?;
    let method_start = marker_index + marker.len();
    let for_index = method_start + text[method_start..].find(FOR)?;

    if for_index - method_start > MAX_METHOD_LENGTH * 4 {
        return None;
    }

    let method = &text[method_start..for_index];

    if js_len(method) > MAX_METHOD_LENGTH || !is_method_name(method) {
        return None;
    }

    let mut user_start = for_index + FOR.len();
    let mut is_invalid_user = false;

    if text[user_start..].starts_with(INVALID_USER_PREFIX) {
        is_invalid_user = true;
        user_start += INVALID_USER_PREFIX.len();
    }

    let source = read_source(text, user_start)?;
    let user = js_trim(text.get(user_start..source.from_index)?);

    if user.is_empty() || js_len(user) > MAX_USER_LENGTH {
        return None;
    }

    Some(SshSignIn {
        outcome,
        method: method.to_owned(),
        user: user.to_owned(),
        is_invalid_user,
        ip: source.ip,
        scrubbed: source.scrubbed,
        source: source.source,
        port: source.port,
    })
}

// "Invalid user <user> from <ip> port <port>".
fn read_invalid_user(text: &str) -> Option<SshSignIn> {
    let marker_index = text.find(INVALID_USER_MARKER)?;
    let user_start = marker_index + INVALID_USER_MARKER.len();
    let source = read_source(text, user_start)?;
    let user = js_trim(text.get(user_start..source.from_index)?);

    if user.is_empty() || js_len(user) > MAX_USER_LENGTH {
        return None;
    }

    Some(SshSignIn {
        outcome: SshOutcome::Failure,
        method: String::new(),
        user: user.to_owned(),
        is_invalid_user: true,
        ip: source.ip,
        scrubbed: source.scrubbed,
        source: source.source,
        port: source.port,
    })
}

/// `readSshSignIn`: the sign-in a line holds, if it holds one.
pub fn read_ssh_sign_in(body: &str) -> Option<SshSignIn> {
    let text = text_line(body);

    read_attempt(text, FAILED_MARKER, SshOutcome::Failure)
        .or_else(|| read_attempt(text, ACCEPTED_MARKER, SshOutcome::Success))
        .or_else(|| read_invalid_user(text))
}

/// `SshLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let Some(sign_in) = read_ssh_sign_in(&line.body) else {
        return Vec::new();
    };

    let host = read_log_host(line);
    let is_failure = sign_in.outcome == SshOutcome::Failure;
    let on = if host.is_empty() {
        String::new()
    } else {
        format!(" on {host}")
    };
    let message = if is_failure {
        format!(
            "Failed SSH sign-in{} {} from {}{on}",
            if sign_in.is_invalid_user {
                " for unknown user"
            } else {
                " for"
            },
            sign_in.user,
            sign_in.source
        )
    } else {
        format!(
            "SSH sign-in for {} from {}{on}",
            sign_in.user, sign_in.source
        )
    };

    let mut attributes = Map::new();
    attributes.insert(
        "ssh.method".to_owned(),
        Value::String(sign_in.method.clone()),
    );
    attributes.insert(
        "ssh.invalid_user".to_owned(),
        Value::String(
            if sign_in.is_invalid_user {
                "true"
            } else {
                "false"
            }
            .to_owned(),
        ),
    );

    if sign_in.port != 0 {
        attributes.insert(
            "source.port".to_owned(),
            Value::String(sign_in.port.to_string()),
        );
    }

    if let Some(scrubbed) = &sign_in.scrubbed {
        mark_address_scrubbed(
            &mut attributes,
            ScrubbedAddressRole::Principal,
            scrubbed,
            ScrubbedAddressPlace::LogBody,
        );
    }

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::SshSignIn,
        SSH_AUTHENTICATION_CLASS_UID,
        if is_failure {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        },
    );
    input.activity_name = "Logon".to_owned();
    input.status_name = sign_in.outcome.as_str().to_owned();
    input.message = message;
    input.principal_user = sign_in.user;
    input.principal_ip = sign_in.ip;
    input.target_host = host;
    input.attributes = attributes;

    vec![build_log_security_event(input)]
}
