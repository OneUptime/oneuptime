//! The server setup checklist's open steps, as OneUptime Health says them
//! (#14998, the Node release's `setupFindings`): the check `server-setup`.
//!
//! A required step that is open is something to fix, a recommended one worth
//! a look; an optional one is a choice, not a fault, unless it is set up and
//! failing. A channel that pages people - SMS and calls, push - set up and
//! now failing is something to fix (#12942), and so are backups that were set
//! up and failed or stopped (#12788). Each is said in the checklist's words,
//! with what the provider said where the step says it (#12942), and opens the
//! page or the guide that finishes it; `npm run finish-setup` reads them
//! (`setup-<step>`). Two steps are said in words of their own: the master
//! admins a password alone signs in, by email (`master-admin-without-2fa`,
//! #12782), or how many have yet to set it up while it is required of every
//! one of them (#13125); and outage notifications that reach nobody
//! (`outage-notifications-reach-nobody`, #12787). HTTPS that browsers refuse
//! is said by the TLS certificate check, and the Slack and Microsoft Teams
//! apps by their own (`workspace-apps`).
//!
//! The checklist's answer is read by a [`ServerSetupSource`] - the server's
//! own reader (`ou_domain_core::setup_checklist`), as
//! `GET /global-config/setup-checklist` answers it - and what each provider
//! said is scrubbed of anything that looks like a secret first
//! (`withScrubbedReasons`). A fact the checklist could not read leaves the
//! check said as not all made.

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use ou_log_redaction::scrub_secrets_from_message;
use serde_json::Value;

use crate::health_catalogue::{catalogue, finding, format_time, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check: the server setup checklist.
pub const SERVER_SETUP_CHECK: &str = "server-setup";
/// Master admins a password alone signs in (`MasterAdminWithoutTwoFactor`).
pub const MASTER_ADMIN_WITHOUT_2FA: &str = "master-admin-without-2fa";
/// Outage notifications that reach nobody (`OutageNotificationsReachNobody`).
pub const OUTAGE_NOTIFICATIONS_REACH_NOBODY: &str = "outage-notifications-reach-nobody";
/// The findings of the steps said in the checklist's own words:
/// `setup-<step>` (`setup-email`).
pub const SETUP_FINDING_PREFIX: &str = "setup-";

/// The longest reason a finding carries: what one line of a terminal shows
/// (`MAX_INSTALLATION_HEALTH_SETUP_REASON_LENGTH`).
const MAX_SETUP_REASON_LENGTH: usize = 300;
/// Who refused the credentials, when the step does not say whom it sent
/// through (`UNNAMED_PROVIDER`).
const UNNAMED_PROVIDER: &str = "The provider";

/// The steps whose credentials the server checks (#12949).
const CREDENTIALS_STEPS: [&str; 2] = ["email", "sms-and-calls"];
/// The steps of channels that page people: failing, they are something to fix.
const PAGING_CHANNEL_STEPS: [&str; 2] = ["sms-and-calls", "browser-push"];

/// Where the server's setup checklist is read.
#[async_trait]
pub trait ServerSetupSource: Debug + Send + Sync {
    /// The checklist's answer for nobody in particular
    /// (`ServerSetupChecklist.getAnswer`): `{ checks, openRequired,
    /// isHiddenForReader, unreadable? }`.
    async fn checklist(&self) -> Result<Value, String>;
}

/// The facts the checklist could not read, as the check that was not all
/// made says it (`couldNotRead`): "the last backup, single sign-on could
/// not be read"; none when each was read.
pub fn unreadable_of(answer: &Value) -> Option<String> {
    let unreadable: Vec<&str> = answer["unreadable"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    (!unreadable.is_empty()).then(|| format!("{} could not be read", unreadable.join(", ")))
}

/// The answer with what each provider said scrubbed of anything that looks
/// like a secret (`withScrubbedReasons`): the steps' reasons and their
/// channels' last failures.
pub fn with_scrubbed_reasons(mut answer: Value) -> Value {
    for step in answer["checks"].as_array_mut().into_iter().flatten() {
        if let Some(reason) = step["reason"].as_str().map(scrub_secrets_from_message) {
            step["reason"] = Value::String(reason);
        }
        for channel in step["channels"].as_array_mut().into_iter().flatten() {
            if let Some(failure) = channel["lastFailure"]
                .as_str()
                .map(scrub_secrets_from_message)
            {
                channel["lastFailure"] = Value::String(failure);
            }
        }
    }
    answer
}

/// A step's text, trimmed, when it says something.
fn text<'a>(step: &'a Value, key: &str) -> Option<&'a str> {
    step[key]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Whether a step says `key` is true.
fn flag(step: &Value, key: &str) -> bool {
    step[key] == Value::Bool(true)
}

/// A reason as a finding carries it (`readReason`): on one line, trimmed,
/// cut to what a line shows.
fn read_reason(reason: Option<&str>) -> Option<String> {
    let text = reason?.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= MAX_SETUP_REASON_LENGTH {
        return Some(text);
    }
    let cut: String = text.chars().take(MAX_SETUP_REASON_LENGTH - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

/// A failing step's words with why (`InstallationHealthSetupReason.getWords`),
/// or none when it says no why - or, for email, SMS and calls, not whom it
/// was sent through - and the checklist's words are said alone.
fn reason_words(step: &Value, id: &str, status: &str) -> Option<&'static str> {
    if status != "failing" || read_reason(text(step, "reason")).is_none() {
        return None;
    }
    let catalogue = catalogue();
    let has_sent_through = text(step, "sentThrough").is_some();
    // The credentials refused when they were checked (#12949).
    if flag(step, "isCredentialsRefused") && CREDENTIALS_STEPS.contains(&id) {
        return Some(catalogue.word("setupReason.credentialsRefused"));
    }
    let key = match id {
        "email" if has_sent_through => "setupReason.email",
        "sms-and-calls" if has_sent_through && flag(step, "isUndelivered") => {
            "setupReason.smsAndCallsUndelivered"
        }
        "sms-and-calls" if has_sent_through => "setupReason.smsAndCalls",
        "browser-push" if flag(step, "isUndelivered") => "setupReason.pushUndelivered",
        "browser-push" => "setupReason.push",
        _ => return None,
    };
    Some(catalogue.word(key))
}

/// The status line of a step that is not finished
/// (`ServerSetupChecklistUtil.getStatusWords`), in English with its
/// placeholders: the checklist's words for its status, or the ones that say
/// more - backups `npm run backup` did not copy off the server (#12899) or
/// refused for lack of room (#12897), scheduled backups that stopped
/// (#12900), backups no restore check proved (#12907), sends not delivered
/// (#12936) or credentials refused (#12949).
fn status_words(step: &Value, id: &str, status: &str) -> &'static str {
    let catalogue = catalogue();
    let made_by = step["backupMadeBy"].as_str();
    let offsite = step["backupOffsite"].as_str();
    let key: Option<String> = match (id, status) {
        ("email" | "sms-and-calls", "failing") if flag(step, "isCredentialsRefused") => {
            Some("setupCredentials.refused".to_string())
        }
        ("sms-and-calls", "failing") if flag(step, "isUndelivered") => {
            Some("setupUndelivered.smsAndCalls".to_string())
        }
        ("browser-push", "failing") if flag(step, "isUndelivered") => {
            Some("setupUndelivered.push".to_string())
        }
        ("backups", "failing") if made_by == Some("script") && offsite == Some("failed") => {
            Some("setupBackupScript.failedCopy".to_string())
        }
        ("backups", "failing")
            if made_by == Some("script") && step["backupRefused"] == "no-room" =>
        {
            Some("setupBackupScript.failedForRoom".to_string())
        }
        ("backups", "stale") if text(step, "backupScheduleStop").is_some() => {
            text(step, "backupScheduleStop").map(|stop| format!("setupBackupScheduleStop.{stop}"))
        }
        ("backups", "stale") if flag(step, "isRestoreUnproven") => {
            Some("setupRestoreChecks.unproven".to_string())
        }
        _ => None,
    };
    let said = key
        .as_deref()
        .map(|key| catalogue.word(key))
        .unwrap_or_default();
    if !said.is_empty() {
        return said;
    }
    catalogue.word(&format!("setupStatus.{id}.{status}"))
}

/// What a step's words are filled with (`setupValues`): when, what the
/// provider said, and whom it was sent through (#12942).
fn setup_values(step: &Value, id: &str, status: &str) -> Vec<(&'static str, String)> {
    let mut values = Vec::new();
    if let Some(time) = text(step, "time")
        .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
        .map(|time| time.with_timezone(&Utc))
    {
        values.push(("time", format_time(time)));
    }
    let reason = read_reason(text(step, "reason"));
    if let (true, Some(reason)) = (status == "failing", reason) {
        values.push(("reason", reason));
    }
    match text(step, "sentThrough") {
        Some(sent_through) => values.push(("sentThrough", sent_through.to_string())),
        None if status == "failing"
            && flag(step, "isCredentialsRefused")
            && CREDENTIALS_STEPS.contains(&id) =>
        {
            values.push(("sentThrough", UNNAMED_PROVIDER.to_string()));
        }
        None => {}
    }
    values
}

/// The server setup checklist's open steps, in its words (`setupFindings`):
/// a required one is something to fix, a recommended one worth a look, an
/// optional one only while it is set up and failing.
pub fn setup_findings(answer: &Value, install_kind: InstallKind) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut findings = Vec::new();
    for step in answer["checks"].as_array().into_iter().flatten() {
        let (Some(id), Some(status)) = (step["id"].as_str(), step["status"].as_str()) else {
            continue;
        };
        // Two-factor authentication required of every master admin (#13125):
        // said so, naming nobody, and only worth knowing, while some master
        // admin has yet to set it up - OneUptime asks them at their next
        // sign-in, and nobody has anything to do.
        if id == "master-admin-two-factor" && flag(step, "isRequiredOfMasterAdmins") {
            let yet_to_set_up = step["masterAdminsYetToSetUpCount"].as_u64().unwrap_or(0);
            if yet_to_set_up > 0 {
                findings.push(
                    finding(
                        MASTER_ADMIN_WITHOUT_2FA,
                        InstallationHealthLevel::Info,
                        install_kind,
                    )
                    .words(catalogue.word("masterAdminTwoFactorRequired.health"))
                    .fix(catalogue.word("masterAdminTwoFactorRequired.healthFix"))
                    .plural("admins", catalogue.plural("masterAdmins", yet_to_set_up))
                    .admin_path(catalogue.admin_path("serverSetup.authentication"))
                    .build(),
                );
            }
            continue;
        }
        if flag(step, "isFinished") {
            continue;
        }
        // Master admins without two-factor authentication: said with their names (#12782).
        let without: Vec<&str> = step["masterAdminsWithoutTwoFactor"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if id == "master-admin-two-factor" && status == "not-set-up" && !without.is_empty() {
            findings.push(
                finding(
                    MASTER_ADMIN_WITHOUT_2FA,
                    InstallationHealthLevel::Warn,
                    install_kind,
                )
                .value("emails", without.join(", "))
                .plural(
                    "admins",
                    catalogue.plural("masterAdmins", without.len() as u64),
                )
                .admin_path(catalogue.admin_path("serverSetup.users"))
                .build(),
            );
            continue;
        }
        // HTTPS on, with a certificate browsers refuse: the TLS finding of
        // the certificate people get says so, and why (#12970).
        if id == "https" && status == "failing" {
            continue;
        }
        // Said problem by problem, in its own words (`workspace-apps`).
        if id == "slack-and-microsoft-teams" {
            continue;
        }
        // Outage notifications that reach nobody, in OneUptime Health's own
        // words (#12787). Not checked says nothing: the checklist's unread
        // facts are said of the check itself.
        if id == "outage-notifications" {
            if status == "not-set-up" {
                findings.push(
                    finding(
                        OUTAGE_NOTIFICATIONS_REACH_NOBODY,
                        InstallationHealthLevel::Warn,
                        install_kind,
                    )
                    .admin_path(catalogue.admin_path("serverSetup.outageNotifications"))
                    .build(),
                );
            }
            continue;
        }
        let mut level = match step["tier"].as_str() {
            Some("required") => Some(InstallationHealthLevel::Fix),
            Some("recommended") => Some(InstallationHealthLevel::Warn),
            _ if status == "failing" => Some(InstallationHealthLevel::Warn),
            _ => None,
        };
        // A channel that pages people, set up and now failing (#12942).
        if status == "failing" && PAGING_CHANNEL_STEPS.contains(&id) {
            level = Some(InstallationHealthLevel::Fix);
        }
        // Backups that were set up, and failed or stopped (#12788): a restore
        // is needed on the day nobody expects. Never set up stays worth a look,
        // and so do backups made on time that no restore check proved in 30
        // days (#12907): they neither failed nor stopped.
        if id == "backups"
            && matches!(status, "failing" | "stale")
            && !flag(step, "isRestoreUnproven")
        {
            level = Some(InstallationHealthLevel::Fix);
        }
        let Some(level) = level else {
            continue;
        };
        // With what the provider said, when the step says it (#12942).
        let words = reason_words(step, id, status)
            .filter(|words| !words.is_empty())
            .unwrap_or_else(|| status_words(step, id, status));
        if words.is_empty() {
            continue;
        }
        // Backups that need the command 18.8.0 brought say which it is (#18753).
        let fix = if flag(step, "isBackupCommandChanged") {
            catalogue.word("setupKubernetesBackups.commandChanged")
        } else {
            catalogue.sentence("setupFix")
        };
        let mut built = finding(&format!("{SETUP_FINDING_PREFIX}{id}"), level, install_kind)
            .title(catalogue.word(&format!("setupTitle.{id}")))
            .words(words)
            .fix(fix)
            .admin_path(catalogue.admin_path(&format!("setup.{id}")))
            .guide_path(catalogue.guide(&format!("setup.{id}")));
        for (key, value) in setup_values(step, id, status) {
            built = built.value(key, value);
        }
        findings.push(built.build());
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A step of the checklist as its answer carries it.
    fn step(id: &str, tier: &str, status: &str) -> Value {
        json!({
            "id": id, "tier": tier, "status": status,
            "isFinished": matches!(status, "done" | "skipped" | "confirmed"),
            "time": null, "sentThrough": null, "reason": null, "channels": [],
            "choice": null, "canChoose": null, "tests": [],
        })
    }

    fn with(mut step: Value, fields: Value) -> Value {
        for (key, value) in fields.as_object().into_iter().flatten() {
            step[key] = value.clone();
        }
        step
    }

    fn findings_of(steps: Vec<Value>) -> Vec<HealthFinding> {
        setup_findings(
            &json!({ "checks": steps, "openRequired": [], "isHiddenForReader": false }),
            InstallKind::DockerCompose,
        )
    }

    #[test]
    fn a_required_step_open_is_to_fix_a_recommended_one_worth_a_look_and_an_optional_one_nothing() {
        let found = findings_of(vec![
            step("email", "required", "not-set-up"),
            step("probes", "recommended", "not-set-up"),
            step("ai-provider", "optional", "not-set-up"),
            step("signups", "required", "done"),
            step("update-checks", "recommended", "skipped"),
        ]);
        let ids: Vec<&str> = found.iter().map(|finding| finding.id.as_str()).collect();
        assert_eq!(ids, ["setup-email", "setup-probes"]);
        let email = &found[0];
        assert_eq!(email.level, InstallationHealthLevel::Fix);
        assert_eq!(email.title, "Email");
        assert!(
            email
                .sentence
                .starts_with("Not set up yet: OneUptime cannot send"),
            "{}",
            email.sentence
        );
        assert_eq!(
            email.fix_sentence.as_deref(),
            Some("Finish it on the Server Setup page.")
        );
        assert_eq!(email.admin_path.as_deref(), Some("/admin/settings/smtp"));
        assert_eq!(email.guide_path, None);
        let probes = &found[1];
        assert_eq!(probes.level, InstallationHealthLevel::Warn);
        assert_eq!(probes.admin_path.as_deref(), Some("/admin/settings/probes"));
    }

    #[test]
    fn a_failing_step_says_when_and_what_the_provider_said() {
        let found = findings_of(vec![
            with(
                step("sms-and-calls", "recommended", "failing"),
                json!({
                    "time": "2026-12-17T09:30:00.000Z", "sentThrough": "Twilio",
                    "reason": "Authenticate\n  (20003)",
                }),
            ),
            with(
                step("browser-push", "optional", "failing"),
                json!({ "time": "2026-12-17T09:30:00.000Z", "isUndelivered": true, "reason": "Expo said DeviceNotRegistered." }),
            ),
            with(
                step("update-checks", "recommended", "failing"),
                json!({ "time": "2026-12-17T08:00:00.000Z", "reason": "GitHub answered 503." }),
            ),
        ]);
        assert_eq!(found.len(), 3);
        // A channel that pages people, set up and failing: to fix.
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "Failing: SMS or calls have not gone out since 2026-12-17 09:30 UTC. Twilio said: Authenticate (20003)"
        );
        assert_eq!(found[1].id, "setup-browser-push");
        assert_eq!(found[1].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[1].sentence,
            "Failing: push notifications sent since 2026-12-17 09:30 UTC were not delivered. Expo said DeviceNotRegistered."
        );
        assert_eq!(
            found[1].guide_path.as_deref(),
            Some("/docs/self-hosted/push-notifications#self-hosted-setup")
        );
        // A step whose words name no provider: its status line alone.
        assert_eq!(found[2].level, InstallationHealthLevel::Warn);
        assert_eq!(
            found[2].sentence,
            "On, but the last check could not reach GitHub."
        );
        assert_eq!(
            found[2].values.get("reason").map(String::as_str),
            Some("GitHub answered 503.")
        );
    }

    #[test]
    fn credentials_refused_say_so_and_name_the_provider_even_unnamed() {
        let found = findings_of(vec![with(
            step("email", "required", "failing"),
            json!({ "time": "2026-12-17T09:30:00.000Z", "isCredentialsRefused": true, "reason": "535 Authentication failed" }),
        )]);
        assert_eq!(
            found[0].sentence,
            "Failing: The provider refused this server's credentials when they were checked on 2026-12-17 09:30 UTC. The provider said: 535 Authentication failed"
        );
    }

    #[test]
    fn an_open_step_says_which_of_its_troubles_it_has() {
        for (id, status, fields, sentence) in [
            (
                "email",
                "failing",
                json!({ "isCredentialsRefused": true, "sentThrough": "SendGrid" }),
                "Failing: SendGrid refused this server's credentials when they were checked on 2026-12-17 09:30 UTC.",
            ),
            (
                "sms-and-calls",
                "failing",
                json!({ "isCredentialsRefused": true, "isUndelivered": true }),
                "Failing: The provider refused this server's credentials when they were checked on 2026-12-17 09:30 UTC.",
            ),
            (
                "sms-and-calls",
                "failing",
                json!({ "isUndelivered": true }),
                "Failing: SMS or calls sent since 2026-12-17 09:30 UTC were not delivered.",
            ),
            (
                "sms-and-calls",
                "failing",
                json!({}),
                "Failing: SMS or calls have not gone out since 2026-12-17 09:30 UTC.",
            ),
            (
                "browser-push",
                "failing",
                json!({ "isUndelivered": true }),
                "Failing: push notifications sent since 2026-12-17 09:30 UTC were not delivered.",
            ),
            (
                "backups",
                "failing",
                json!({ "backupMadeBy": "script", "backupOffsite": "failed" }),
                "Failing: the last backup, on 2026-12-17 09:30 UTC, was not copied off the server.",
            ),
            (
                "backups",
                "failing",
                json!({ "backupMadeBy": "schedule" }),
                "Failing: the last backup failed on 2026-12-17 09:30 UTC.",
            ),
            (
                "backups",
                "stale",
                json!({ "backupMadeBy": "schedule", "backupScheduleStop": "late" }),
                "Out of date: the last backup finished on 2026-12-17 09:30 UTC, longer ago than the schedule allows.",
            ),
            (
                "backups",
                "stale",
                json!({ "backupMadeBy": "schedule", "backupScheduleStop": "unlicensed" }),
                "Backups stopped: the license does not include them.",
            ),
            (
                "backups",
                "stale",
                json!({ "backupMadeBy": "schedule", "backupScheduleStop": "a stop of a later release" }),
                "Out of date: the last backup finished on 2026-12-17 09:30 UTC, more than a week ago.",
            ),
        ] {
            let at = json!({ "time": "2026-12-17T09:30:00.000Z" });
            let open = with(with(step(id, "recommended", status), at), fields);
            let found = findings_of(vec![open]);
            let sentences: Vec<&str> = found.iter().map(|it| it.sentence.as_str()).collect();
            assert_eq!(sentences, [sentence], "{id}");
        }
    }

    #[test]
    fn backups_that_failed_or_stopped_are_to_fix_and_unproven_ones_worth_a_look() {
        let found = findings_of(vec![with(
            step("backups", "recommended", "failing"),
            json!({ "time": "2026-12-17T03:00:00.000Z", "backupMadeBy": "script", "backupRefused": "no-room" }),
        )]);
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "Failing: the last backup failed on 2026-12-17 03:00 UTC for lack of disk space."
        );
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some("/docs/installation/docker-compose#back-up-and-restore")
        );
        let unproven = findings_of(vec![with(
            step("backups", "recommended", "stale"),
            json!({ "backupMadeBy": "schedule", "isRestoreUnproven": true }),
        )]);
        assert_eq!(unproven[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            unproven[0].sentence,
            "Not proven restorable: no restore check has passed in 30 days."
        );
        let stopped = findings_of(vec![with(
            step("backups", "recommended", "stale"),
            json!({ "time": "2026-12-01T03:00:00.000Z", "backupMadeBy": "schedule", "backupScheduleStop": "turned-off" }),
        )]);
        assert_eq!(stopped[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            stopped[0].sentence,
            "Scheduled backups are off; the last one finished on 2026-12-01 03:00 UTC."
        );
    }

    /// What to do is the command, not the page: nothing there makes the backups report (#18753).
    #[test]
    fn backups_that_need_the_new_command_are_told_which_it_is() {
        let stale = |fields: Value| {
            let time = json!({ "time": "2026-12-01T03:00:00.000Z", "backupMadeBy": "kubernetes" });
            let step = with(step("backups", "recommended", "stale"), time);
            findings_of(vec![with(step, fields)]).remove(0)
        };
        let found = stale(json!({ "isBackupCommandChanged": true }));
        assert_eq!(found.level, InstallationHealthLevel::Fix);
        assert_eq!(
            found.sentence,
            "Out of date: the last backup finished on 2026-12-01 03:00 UTC, more than a week ago."
        );
        assert_eq!(found.fix.as_deref(), Some("From OneUptime 18.8 on, your backups report with another command: in your backup jobs and in Velero's hook, change node scripts/backup-check-in.js to oneuptime backup-check-in."));
        assert_eq!(
            stale(json!({})).fix.as_deref(),
            Some("Finish it on the Server Setup page.")
        );
    }

    #[test]
    fn steps_said_elsewhere_or_in_words_of_their_own() {
        let found = findings_of(vec![
            step("https", "required", "failing"),
            step("slack-and-microsoft-teams", "optional", "failing"),
            step("outage-notifications", "recommended", "untested"),
            step("outage-notifications", "recommended", "not-set-up"),
            with(
                step("master-admin-two-factor", "recommended", "not-set-up"),
                json!({ "masterAdminsWithoutTwoFactor": ["ada@example.com", "bo@example.com"] }),
            ),
        ]);
        let ids: Vec<&str> = found.iter().map(|finding| finding.id.as_str()).collect();
        assert_eq!(
            ids,
            [OUTAGE_NOTIFICATIONS_REACH_NOBODY, MASTER_ADMIN_WITHOUT_2FA]
        );
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/health/outage-notifications")
        );
        let named = &found[1];
        assert_eq!(named.level, InstallationHealthLevel::Warn);
        assert_eq!(
            named.values.get("emails").map(String::as_str),
            Some("ada@example.com, bo@example.com")
        );
        assert!(
            named.sentence.starts_with(
                "A password alone signs in 2 master admins: ada@example.com, bo@example.com."
            ),
            "{}",
            named.sentence
        );
        assert_eq!(named.admin_path.as_deref(), Some("/admin/users"));
        assert_eq!(
            named.guide_path.as_deref(),
            Some("/docs/self-hosted/oneuptime-health#two-factor-authentication-for-master-admins")
        );
    }

    #[test]
    fn two_factor_required_of_every_master_admin_is_only_worth_knowing() {
        let required = with(
            step("master-admin-two-factor", "recommended", "done"),
            json!({ "isRequiredOfMasterAdmins": true, "masterAdminsYetToSetUpCount": 1 }),
        );
        let found = findings_of(vec![required.clone()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, MASTER_ADMIN_WITHOUT_2FA);
        assert_eq!(found[0].level, InstallationHealthLevel::Info);
        assert!(
            found[0]
                .sentence
                .contains("OneUptime asks 1 master admin without it"),
            "{}",
            found[0].sentence
        );
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/settings/authentication")
        );
        let nobody = with(required, json!({ "masterAdminsYetToSetUpCount": 0 }));
        assert!(findings_of(vec![nobody]).is_empty());
    }

    #[test]
    fn what_could_not_be_read_and_what_a_provider_said_is_scrubbed() {
        assert_eq!(
            unreadable_of(&json!({ "unreadable": ["the last backup", "single sign-on"] }))
                .as_deref(),
            Some("the last backup, single sign-on could not be read")
        );
        assert_eq!(unreadable_of(&json!({ "checks": [] })), None);
        let scrubbed = with_scrubbed_reasons(json!({ "checks": [with(
            step("email", "required", "failing"),
            json!({
                "reason": "smtp://ops:hunter2@mail.example.com refused password=hunter2",
                "channels": [{ "channel": "email", "lastFailure": "token: abc123" }],
            }),
        )]}));
        let reason = scrubbed["checks"][0]["reason"].as_str().unwrap_or_default();
        assert!(!reason.contains("hunter2"), "{reason}");
        let failure = scrubbed["checks"][0]["channels"][0]["lastFailure"]
            .as_str()
            .unwrap_or_default();
        assert!(!failure.contains("abc123"), "{failure}");
    }

    #[test]
    fn a_long_reason_is_cut_to_a_line() {
        let long = "x".repeat(400);
        let read = read_reason(Some(&long)).unwrap_or_default();
        assert_eq!(read.chars().count(), MAX_SETUP_REASON_LENGTH);
        assert!(read.ends_with('…'));
        assert_eq!(read_reason(Some("  \n ")), None);
    }
}
