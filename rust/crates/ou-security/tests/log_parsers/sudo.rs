//! `SudoLogParser.test.ts`: a command run as another user is Process Activity, wrong
//! passwords an Authentication failure, a person sudo refused an Authorize Session failure.

use ou_security::log_parsers::helpers::ProcessReading;
use ou_security::log_parsers::sudo::{
    parse, read_sudo_command, sudo_command_process, SudoCommand, SudoOutcome,
};
use ou_security::log_parsers::SECURITY_LOG_FORMAT_ATTRIBUTE;
use serde_json::{json, Value};

use super::common::{log_line, log_line_attrs, sudo_lines, NOT_SUDO_LINES};

#[test]
fn a_command_run_as_root_behind_a_syslog_prefix() {
    assert_eq!(
        read_sudo_command(sudo_lines::COMMAND_RUN),
        Some(SudoCommand {
            outcome: SudoOutcome::Success,
            user: "alice".to_owned(),
            run_as: "root".to_owned(),
            command: "/usr/bin/cat /etc/shadow".to_owned(),
            reason: String::new(),
        })
    );
}

#[test]
fn wrong_passwords() {
    let sudo = read_sudo_command(sudo_lines::WRONG_PASSWORD);

    assert_eq!(
        sudo.as_ref().map(|s| s.outcome),
        Some(SudoOutcome::WrongPassword)
    );
    assert_eq!(
        sudo.as_ref().map(|s| s.reason.as_str()),
        Some("3 incorrect password attempts")
    );
    assert_eq!(sudo.as_ref().map(|s| s.command.as_str()), Some("/bin/bash"));
}

#[test]
fn a_person_not_allowed_to_use_sudo() {
    let sudo = read_sudo_command(sudo_lines::NOT_IN_SUDOERS);

    assert_eq!(
        sudo.as_ref().map(|s| s.outcome),
        Some(SudoOutcome::NotAllowed)
    );
    assert_eq!(sudo.as_ref().map(|s| s.user.as_str()), Some("bob"));
    assert_eq!(
        sudo.as_ref().map(|s| s.reason.as_str()),
        Some("user NOT in sudoers")
    );
}

#[test]
fn a_line_with_no_tty_as_sudo_writes_for_a_script() {
    let sudo = read_sudo_command(sudo_lines::WITHOUT_TTY);

    assert_eq!(sudo.as_ref().map(|s| s.outcome), Some(SudoOutcome::Success));
    assert_eq!(sudo.as_ref().map(|s| s.user.as_str()), Some("carol"));
    assert_eq!(sudo.as_ref().map(|s| s.run_as.as_str()), Some("postgres"));
    assert_eq!(
        sudo.as_ref().map(|s| s.command.as_str()),
        Some("/usr/bin/psql -l")
    );
}

#[test]
fn lines_that_are_not_sudos() {
    for line in NOT_SUDO_LINES {
        assert_eq!(read_sudo_command(line), None, "{line:?}");
    }
}

#[test]
fn a_very_long_command_is_cut_not_dropped() {
    let sudo = read_sudo_command(&format!(
        "alice : TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=/bin/echo {}",
        "a".repeat(5000)
    ));
    let command = sudo.map(|s| s.command).unwrap_or_default();

    assert!(command.chars().count() <= 2000);
    assert!(command.starts_with("/bin/echo a"));
}

#[test]
fn a_command_run_is_process_activity_with_the_command_as_the_principal_process() {
    let events = parse(&log_line_attrs(
        sudo_lines::COMMAND_RUN,
        json!({ "host.name": "web-03" }),
    ));
    let event = &events[0];

    assert_eq!(event.class_uid, 1007);
    assert_eq!(event.class_name, "Process Activity");
    assert_eq!(event.category_name, "System Activity");
    assert_eq!(event.activity_name, "Launch");
    assert_eq!(event.status_name, "Success");
    assert_eq!(event.severity_name, "Informational");
    assert_eq!(event.principal_user, "alice");
    assert_eq!(event.target_user, "root");
    assert_eq!(event.principal_host, "web-03");
    assert_eq!(event.principal_process, "/usr/bin/cat /etc/shadow");
    // The command is the process that started, and sudo its parent.
    assert_eq!(event.process_command_line, "/usr/bin/cat /etc/shadow");
    assert_eq!(event.process_path, "/usr/bin/cat");
    assert_eq!(event.process_name, "cat");
    assert_eq!(event.parent_process_name, "sudo");
    assert_eq!(event.parent_process_path, "");
    assert_eq!(
        event.message,
        "alice ran /usr/bin/cat /etc/shadow as root on web-03"
    );
    assert_eq!(event.vendor_name, "Linux");
    assert_eq!(event.product_name, "sudo");
    assert_eq!(
        event
            .attributes
            .get(SECURITY_LOG_FORMAT_ATTRIBUTE)
            .and_then(Value::as_str),
        Some("sudo")
    );
}

#[test]
fn wrong_passwords_are_an_authentication_failure_for_the_person() {
    let events = parse(&log_line(sudo_lines::WRONG_PASSWORD));
    let event = &events[0];

    assert_eq!(event.class_name, "Authentication");
    assert_eq!(event.status_name, "Failure");
    assert_eq!(event.severity_name, "Low");
    assert_eq!(event.principal_user, "alice");
    assert_eq!(event.message, "Wrong sudo password for alice");
}

#[test]
fn a_person_sudo_refused_is_a_medium_authorize_session_failure() {
    let events = parse(&log_line(sudo_lines::NOT_IN_SUDOERS));
    let event = &events[0];

    assert_eq!(event.class_name, "Authorize Session");
    assert_eq!(event.status_name, "Failure");
    assert_eq!(event.severity_name, "Medium");
    assert_eq!(
        event.attributes.get("sudo.reason").and_then(Value::as_str),
        Some("user NOT in sudoers")
    );
}

#[test]
fn lines_that_are_not_sudos_are_no_event() {
    for line in NOT_SUDO_LINES {
        assert!(parse(&log_line(line)).is_empty(), "{line:?}");
    }
}

#[test]
fn sudo_logs_the_command_with_its_executables_full_path_first() {
    assert_eq!(
        sudo_command_process("/usr/bin/psql -l"),
        ProcessReading {
            name: String::new(),
            path: "/usr/bin/psql".to_owned(),
            command_line: "/usr/bin/psql -l".to_owned(),
        }
    );
    assert_eq!(
        sudo_command_process("/bin/bash"),
        ProcessReading {
            name: String::new(),
            path: "/bin/bash".to_owned(),
            command_line: "/bin/bash".to_owned(),
        }
    );
}

#[test]
fn a_command_that_does_not_start_with_a_path_names_no_path() {
    assert_eq!(
        sudo_command_process("list"),
        ProcessReading {
            name: String::new(),
            path: String::new(),
            command_line: "list".to_owned(),
        }
    );
}

#[test]
fn a_refusal_ran_nothing_so_the_event_names_no_process() {
    for line in [sudo_lines::WRONG_PASSWORD, sudo_lines::NOT_IN_SUDOERS] {
        let events = parse(&log_line(line));
        let event = &events[0];

        assert_eq!(event.process_command_line, "");
        assert_eq!(event.process_path, "");
        assert_eq!(event.parent_process_name, "");
        // The command it asked for stays the principal process, as it was.
        assert!(!event.principal_process.is_empty());
    }
}
