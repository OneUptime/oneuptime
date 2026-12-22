//! sudo's log line (`SudoLogParser.ts`):
//!
//! ```text
//! alice : TTY=pts/0 ; PWD=/home/alice ; USER=root ; COMMAND=/usr/bin/cat /etc/shadow
//! alice : 3 incorrect password attempts ; TTY=pts/0 ; ... ; COMMAND=/bin/bash
//! bob : user NOT in sudoers ; TTY=pts/1 ; ... ; USER=root ; COMMAND=/bin/ls
//! ```
//!
//! A command run is OCSF Process Activity (the command the process that started, sudo its
//! parent); wrong passwords an Authentication failure; a person sudo refused an Authorize
//! Session failure, naming no process since none ran.

use serde_json::{Map, Value};

use super::format::SecurityLogFormat;
use super::helpers::ProcessReading;
use super::js::{js_len, js_lower, js_trim, js_trim_end};
use super::log_line::{
    build_log_security_event, cut_text, read_log_host, read_word, text_line, LogSecurityEventInput,
    SecurityLogLine,
};
use super::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// OCSF Process Activity.
pub const SUDO_PROCESS_ACTIVITY_CLASS_UID: i32 = 1007;
/// OCSF Authentication.
pub const SUDO_AUTHENTICATION_CLASS_UID: i32 = 3002;
/// OCSF Authorize Session.
pub const SUDO_AUTHORIZE_SESSION_CLASS_UID: i32 = 3003;

const COMMAND_MARKER: &str = " ; COMMAND=";
const USER_MARKER: &str = "USER=";
const FIELD_SEPARATOR: &str = " ; ";
const USER_SEPARATOR: &str = " : ";

const MAX_COMMAND_LENGTH: usize = 2000;
const MAX_USER_LENGTH: usize = 64;

/// How sudo answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SudoOutcome {
    /// It ran the command.
    Success,
    /// The password was wrong.
    WrongPassword,
    /// The person may not use sudo.
    NotAllowed,
}

/// One line of sudo's (`SudoCommand`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SudoCommand {
    /// How sudo answered.
    pub outcome: SudoOutcome,
    /// Who asked.
    pub user: String,
    /// Who the command ran as; empty when the line does not say.
    pub run_as: String,
    /// The command.
    pub command: String,
    /// What sudo said before the fields when it refused.
    pub reason: String,
}

fn is_user_name(value: &str) -> bool {
    !value.is_empty() && js_len(value) <= MAX_USER_LENGTH && !value.contains(' ')
}

/// `readSudoCommand`.
pub fn read_sudo_command(body: &str) -> Option<SudoCommand> {
    let text = text_line(body);
    let command_index = text.find(COMMAND_MARKER)?;
    let separator_index = text.find(USER_SEPARATOR)?;

    if separator_index > command_index {
        return None;
    }

    let before_separator = js_trim_end(&text[..separator_index]);
    let user = match before_separator.rfind(' ') {
        Some(space) => &before_separator[space + 1..],
        None => before_separator,
    };

    if !is_user_name(user) {
        return None;
    }

    let fields = text
        .get(separator_index + USER_SEPARATOR.len()..command_index)
        .unwrap_or("");
    let first_field = match fields.find(FIELD_SEPARATOR) {
        Some(separator) => &fields[..separator],
        None => fields,
    };
    let reason = if first_field.contains('=') || js_trim(first_field).is_empty() {
        ""
    } else {
        js_trim(first_field)
    };

    let run_as = match fields.rfind(USER_MARKER) {
        Some(user_index) => {
            let value_start = user_index + USER_MARKER.len();
            let value = match fields[value_start..].find(FIELD_SEPARATOR) {
                Some(end) => &fields[value_start..value_start + end],
                None => &fields[value_start..],
            };

            js_trim(value)
        }
        None => "",
    };

    let command = cut_text(
        js_trim(&text[command_index + COMMAND_MARKER.len()..]),
        MAX_COMMAND_LENGTH,
    );

    if command.is_empty() {
        return None;
    }

    let outcome = if js_lower(reason).contains("incorrect password") {
        SudoOutcome::WrongPassword
    } else if !reason.is_empty() {
        SudoOutcome::NotAllowed
    } else {
        SudoOutcome::Success
    };

    Some(SudoCommand {
        outcome,
        user: user.to_owned(),
        run_as: if is_user_name(run_as) {
            run_as.to_owned()
        } else {
            String::new()
        },
        command,
        reason: reason.to_owned(),
    })
}

/// `sudoCommandProcess`: sudo logs the command with its executable's full path first.
pub fn sudo_command_process(command: &str) -> ProcessReading {
    let executable = read_word(command, 0);

    ProcessReading {
        name: String::new(),
        path: if executable.starts_with('/') {
            executable.to_owned()
        } else {
            String::new()
        },
        command_line: command.to_owned(),
    }
}

/// `SudoLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let Some(sudo) = read_sudo_command(&line.body) else {
        return Vec::new();
    };

    let host = read_log_host(line);
    let run_as = if sudo.run_as.is_empty() {
        "root".to_owned()
    } else {
        sudo.run_as.clone()
    };
    let on = if host.is_empty() {
        String::new()
    } else {
        format!(" on {host}")
    };

    let mut attributes = Map::new();
    attributes.insert("sudo.run_as".to_owned(), Value::String(run_as.clone()));
    attributes.insert(
        "process.command_line".to_owned(),
        Value::String(sudo.command.clone()),
    );

    if !sudo.reason.is_empty() {
        attributes.insert("sudo.reason".to_owned(), Value::String(sudo.reason.clone()));
    }

    let (class_uid, activity, status, severity, message) = match sudo.outcome {
        SudoOutcome::WrongPassword => (
            SUDO_AUTHENTICATION_CLASS_UID,
            "Logon",
            "Failure",
            OcsfSeverity::Low,
            format!("Wrong sudo password for {}{on}", sudo.user),
        ),
        SudoOutcome::NotAllowed => (
            SUDO_AUTHORIZE_SESSION_CLASS_UID,
            "Assign Privileges",
            "Failure",
            OcsfSeverity::Medium,
            format!("sudo refused {}{on}: {}", sudo.user, sudo.reason),
        ),
        SudoOutcome::Success => (
            SUDO_PROCESS_ACTIVITY_CLASS_UID,
            "Launch",
            "Success",
            OcsfSeverity::Informational,
            format!("{} ran {} as {run_as}{on}", sudo.user, sudo.command),
        ),
    };

    let mut input = LogSecurityEventInput::new(line, SecurityLogFormat::Sudo, class_uid, severity);
    input.activity_name = activity.to_owned();
    input.status_name = status.to_owned();
    input.message = message;
    input.principal_user = sudo.user.clone();
    input.principal_host = host;
    input.principal_process = sudo.command.clone();
    input.target_user = run_as;
    input.attributes = attributes;

    if sudo.outcome == SudoOutcome::Success {
        input.process = Some(sudo_command_process(&sudo.command));
        input.parent_process = Some(ProcessReading {
            name: "sudo".to_owned(),
            ..ProcessReading::default()
        });
    }

    vec![build_log_security_event(input)]
}
