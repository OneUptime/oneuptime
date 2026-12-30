//! Google Workspace's audit logs - the activities of the Admin SDK Reports API - as security
//! events (`GoogleWorkspaceNormalizer.ts`,
//! <https://developers.google.com/admin-sdk/reports/reference/rest/v1/activities>).
//!
//! An activity is what someone did, from where and when, and holds one or more events with
//! parameters. Each event worth reading is one of its own, its fields named as Google's reference
//! names them: sign-ins and what Google flagged about them, administrators' changes, apps given
//! access to data, accounts' own security settings, and files shared outside or downloaded.

use super::first_said;
use super::microsoft_entra_id::plain;
use crate::log_parsers::helpers::{flatten_payload, parse_event_time, read_value};
use crate::log_parsers::js::js_prefix;
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::log_line::{
    bound_attributes, prefixed, read_remote_ip_address_only, MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::record_reading::SecurityRecordReading;
use serde_json::{Map, Value};

/// Who makes the record.
pub const VENDOR_NAME: &str = "Google";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Google Workspace";

const DETECTION_FINDING: i32 = 2004;
const ACCOUNT_CHANGE: i32 = 3001;
const AUTHENTICATION: i32 = 3002;
const AUTHORIZE_SESSION: i32 = 3003;
const ENTITY_MANAGEMENT: i32 = 3004;
const USER_ACCESS_MANAGEMENT: i32 = 3005;
const GROUP_MANAGEMENT: i32 = 3006;
const FILE_HOSTING_ACTIVITY: i32 = 6006;

/// The Drive events read: sharing and downloads.
pub const DRIVE_EVENTS: [&str; 5] = [
    "change_user_access",
    "change_document_visibility",
    "change_document_access_scope",
    "change_acl_editors",
    "download",
];

/// What Google says of a sign-in it judged.
fn finding(name: &str) -> Option<(&'static str, OcsfSeverity)> {
    use OcsfSeverity::{High, Medium};
    Some(match name {
        "suspicious_login" => ("Suspicious sign-in", Medium),
        "suspicious_login_less_secure_app" => ("Suspicious sign-in from a less secure app", Medium),
        "suspicious_programmatic_login" => ("Suspicious programmatic sign-in", Medium),
        "gov_attack_warning" => ("Government-backed attack warning", High),
        "account_disabled_hijacked" => ("Account disabled: hijacked", High),
        "account_disabled_password_leak" => ("Account disabled: password leaked", High),
        "account_disabled_spamming" => ("Account disabled: spamming", Medium),
        "account_disabled_spamming_through_relay" => {
            ("Account disabled: spamming through a relay", Medium)
        }
        "account_disabled_generic" => ("Account disabled by Google", Medium),
        "risky_sensitive_action_blocked" => ("Risky sensitive action blocked", Medium),
        "risky_sensitive_action_allowed" => ("Risky sensitive action allowed", Medium),
        _ => return None,
    })
}

/// What an administrator's change is, by its name: its OCSF class, its activity and how much it
/// matters. `None` for a setting's.
fn admin_change(name: &str) -> Option<(i32, &'static str, OcsfSeverity)> {
    use OcsfSeverity::{Informational, Low, Medium};
    let account = |activity| (ACCOUNT_CHANGE, activity, Informational);
    let group = |activity| (GROUP_MANAGEMENT, activity, Informational);
    Some(match name {
        "GRANT_ADMIN_PRIVILEGE"
        | "ASSIGN_ROLE"
        | "GRANT_DELEGATED_ADMIN_PRIVILEGES"
        | "ADD_PRIVILEGE"
        | "AUTHORIZE_API_CLIENT_ACCESS" => (USER_ACCESS_MANAGEMENT, "Assign Privileges", Medium),
        "REVOKE_ADMIN_PRIVILEGE"
        | "UNASSIGN_ROLE"
        | "REVOKE_DELEGATED_ADMIN_PRIVILEGES"
        | "REMOVE_PRIVILEGE"
        | "REMOVE_API_CLIENT_ACCESS" => {
            (USER_ACCESS_MANAGEMENT, "Revoke Privileges", Informational)
        }
        "DELETE_USER" => (ACCOUNT_CHANGE, "Delete", Low),
        "TURN_OFF_2_STEP_VERIFICATION" => (ACCOUNT_CHANGE, "MFA Factor Disable", Low),
        "CREATE_USER" => account("Create"),
        "SUSPEND_USER" | "ARCHIVE_USER" => account("Disable"),
        "UNSUSPEND_USER" | "UNARCHIVE_USER" => account("Enable"),
        "RENAME_USER" => account("Rename"),
        "CHANGE_PASSWORD" => account("Password Reset"),
        "CHANGE_RECOVERY_EMAIL"
        | "CHANGE_RECOVERY_PHONE"
        | "CHANGE_TWO_STEP_VERIFICATION_ENFORCEMENT" => account("Update"),
        "ADD_GROUP_MEMBER" => group("Add User"),
        "REMOVE_GROUP_MEMBER" => group("Remove User"),
        "CREATE_GROUP" => group("Create"),
        "DELETE_GROUP" => group("Delete"),
        _ => return None,
    })
}

/// An event's parameters by name, each as text: its value, or a list of them joined by commas.
fn parameters_of(event: &JsObject) -> Vec<(String, String)> {
    let mut parameters: Vec<(String, String)> = Vec::new();
    let Some(JsValue::Array(list)) = event.get("parameters") else {
        return parameters;
    };
    for parameter in list.iter().take(100).filter_map(JsValue::as_object) {
        let name = plain(parameter.get("name"));
        if name.is_empty() {
            continue;
        }
        let one =
            first_said(["value", "intValue", "boolValue"].map(|key| plain(parameter.get(key))));
        let list = |key: &str| match parameter.get(key) {
            Some(JsValue::Array(values)) => values
                .iter()
                .take(50)
                .map(|value| plain(Some(value)))
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
                .join(","),
            _ => String::new(),
        };
        let value = first_said([one, list("multiValue"), list("multiIntValue")]);
        match parameters.iter_mut().find(|(known, _)| *known == name) {
            Some(known) => known.1 = value,
            None => parameters.push((name, value)),
        }
    }
    parameters
}

/// A name as words: `ASSIGN_ROLE` is `Assign role`.
fn in_words(name: &str) -> String {
    let words = name.to_lowercase().replace('_', " ");
    let words = words.trim();
    let first = js_prefix(words, 1);
    format!("{}{}", first.to_uppercase(), &words[first.len()..])
}

/// One event of an activity, with who did it from where.
struct Event<'a> {
    name: &'a str,
    actor: &'a str,
    ip: &'a str,
    parameters: &'a [(String, String)],
}

/// `value`, or what to call it when there is none.
fn or<'a>(value: &'a str, otherwise: &'a str) -> &'a str {
    if value.is_empty() {
        otherwise
    } else {
        value
    }
}

impl Event<'_> {
    fn parameter(&self, name: &str) -> &str {
        self.parameters
            .iter()
            .find(|(known, _)| known == name)
            .map_or("", |(_, value)| value)
    }

    /// Whose account it is about, which need not be who acted.
    fn account(&self) -> &str {
        or(self.parameter("affected_email_address"), self.actor)
    }

    fn from(&self) -> String {
        prefixed(" from ", self.ip)
    }

    /// What the event says, for the events of the application that are read.
    fn read(&self, application: &str) -> Option<SecurityRecordReading> {
        match application {
            "login" => self.sign_in(),
            "admin" => Some(self.admin()),
            "token" => Some(self.app_access()),
            "saml" => self.single_sign_on(),
            "user_accounts" => Some(self.account_security()),
            "drive" => self.drive(),
            _ => None,
        }
    }

    fn sign_in(&self) -> Option<SecurityRecordReading> {
        let who = self.account();
        let from = self.from();
        if let Some((title, severity)) = finding(self.name) {
            return Some(SecurityRecordReading {
                class_uid: DETECTION_FINDING,
                activity_name: "Create".to_owned(),
                status_name: "Detected".to_owned(),
                severity,
                message: format!("Google: {title}{}{from}", prefixed(" for ", who)),
                rule_name: title.to_owned(),
                principal_user: who.to_owned(),
                ..SecurityRecordReading::default()
            });
        }
        let (status, severity, message) = match self.name {
            "login_success" | "login_failure" => {
                let is_suspicious = self.parameter("is_suspicious") == "true";
                let (status, usual, message) = if self.name == "login_failure" {
                    let reason = self
                        .parameter("login_failure_type")
                        .replace("login_failure_", "");
                    let reason = prefixed(": ", &in_words(&reason).to_lowercase());
                    let who = or(who, "someone");
                    (
                        "Failure",
                        OcsfSeverity::Low,
                        format!("Failed Google sign-in for {who}{from}{reason}"),
                    )
                } else {
                    let who = or(who, "Someone");
                    (
                        "Success",
                        OcsfSeverity::Informational,
                        format!("{who} signed in to Google{from}"),
                    )
                };
                let severity = if is_suspicious {
                    OcsfSeverity::Medium
                } else {
                    usual
                };
                (status, severity, message)
            }
            "login_challenge" | "login_verification" => {
                let said = self.parameter("login_challenge_status");
                let status = if said.to_lowercase().contains("fail") {
                    "Failure"
                } else {
                    "Challenge"
                };
                let message = format!(
                    "Google asked {} to verify a sign-in{from}{}",
                    or(who, "someone"),
                    prefixed(": ", said)
                );
                (status, OcsfSeverity::Informational, message)
            }
            "logout" => return None,
            _ => return Some(self.account_security()),
        };
        Some(SecurityRecordReading {
            class_uid: AUTHENTICATION,
            activity_name: "Logon".to_owned(),
            status_name: status.to_owned(),
            severity,
            message,
            principal_user: who.to_owned(),
            ..SecurityRecordReading::default()
        })
    }

    /// An account's own security settings: 2-Step Verification, recovery, password.
    fn account_security(&self) -> SecurityRecordReading {
        let who = self.account();
        let words = in_words(self.name);
        let lower = self.name.to_lowercase();
        let weakens = lower.contains("disable") || lower.contains("unenroll");
        SecurityRecordReading {
            class_uid: ACCOUNT_CHANGE,
            status_name: "Success".to_owned(),
            severity: if weakens {
                OcsfSeverity::Low
            } else {
                OcsfSeverity::Informational
            },
            message: format!("{}: {}", or(who, "An account"), words.to_lowercase()),
            activity_name: words,
            principal_user: self.actor.to_owned(),
            target_user: who.to_owned(),
            ..SecurityRecordReading::default()
        }
    }

    fn admin(&self) -> SecurityRecordReading {
        let user = self.parameter("USER_EMAIL");
        let (role, group) = (self.parameter("ROLE_NAME"), self.parameter("GROUP_EMAIL"));
        let app = or(
            self.parameter("API_CLIENT_NAME"),
            self.parameter("APPLICATION_NAME"),
        );
        let setting = self.parameter("SETTING_NAME");
        let words = in_words(self.name);
        let of_what: Vec<&str> = [or(or(or(role, group), app), setting), user]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        let of_what = match of_what.join(" → ") {
            none if none.is_empty() => none,
            what => format!(" ({what})"),
        };
        let (class_uid, activity, severity) = admin_change(self.name).unwrap_or((
            ENTITY_MANAGEMENT,
            or(&words, "Update"),
            OcsfSeverity::Informational,
        ));
        let target = match class_uid {
            USER_ACCESS_MANAGEMENT => or(role, app),
            GROUP_MANAGEMENT => group,
            ACCOUNT_CHANGE => "",
            _ => or(or(or(setting, app), group), role),
        };
        SecurityRecordReading {
            class_uid,
            activity_name: activity.to_owned(),
            status_name: "Success".to_owned(),
            severity,
            message: format!("{}: {words}{of_what}", or(self.actor, "An administrator")),
            principal_user: self.actor.to_owned(),
            target_user: user.to_owned(),
            target_resource: target.to_owned(),
            ..SecurityRecordReading::default()
        }
    }

    fn app_access(&self) -> SecurityRecordReading {
        let app = or(self.parameter("app_name"), self.parameter("client_id"));
        let scopes = self.parameter("scope");
        let words = in_words(self.name);
        let did = match self.name {
            "authorize" => "gave an app access".to_owned(),
            "revoke" => "took an app's access away".to_owned(),
            _ => words.to_lowercase(),
        };
        let scopes = match scopes.split(',').count() {
            _ if scopes.is_empty() || self.name != "authorize" => String::new(),
            1 => " (1 scope)".to_owned(),
            count => format!(" ({count} scopes)"),
        };
        SecurityRecordReading {
            class_uid: AUTHORIZE_SESSION,
            activity_name: or(&words, "Authorize").to_owned(),
            status_name: "Success".to_owned(),
            severity: OcsfSeverity::Informational,
            message: format!(
                "{} {did}{}{scopes}",
                or(self.actor, "Someone"),
                prefixed(": ", app)
            ),
            principal_user: self.actor.to_owned(),
            target_resource: app.to_owned(),
            ..SecurityRecordReading::default()
        }
    }

    fn single_sign_on(&self) -> Option<SecurityRecordReading> {
        let (words, status, severity) = match self.name {
            "login_success" => ("Single sign-on", "Success", OcsfSeverity::Informational),
            "login_failure" => ("Failed single sign-on", "Failure", OcsfSeverity::Low),
            _ => return None,
        };
        let app = self.parameter("application_name");
        Some(SecurityRecordReading {
            class_uid: AUTHENTICATION,
            activity_name: "Logon".to_owned(),
            status_name: status.to_owned(),
            severity,
            message: format!(
                "{words}{}{}{}",
                prefixed(" for ", self.actor),
                prefixed(" to ", app),
                self.from()
            ),
            principal_user: self.actor.to_owned(),
            target_resource: app.to_owned(),
            ..SecurityRecordReading::default()
        })
    }

    fn drive(&self) -> Option<SecurityRecordReading> {
        if !DRIVE_EVENTS.contains(&self.name) {
            return None;
        }
        let title = or(self.parameter("doc_title"), self.parameter("doc_id"));
        let (who, what) = (or(self.actor, "Someone"), or(title, "a file"));
        let visibility = self.parameter("visibility").to_lowercase();
        let with = self.parameter("target_user");
        let domain = self.parameter("owner").split('@').nth(1).unwrap_or("");
        // Opened to a link, or shared with someone of another domain than its owner's.
        let is_outside = matches!(
            visibility.as_str(),
            "people_with_link" | "public_on_the_web" | "shared_externally" | "public_in_the_domain"
        ) || (!with.is_empty()
            && !domain.is_empty()
            && !with
                .to_lowercase()
                .ends_with(&format!("@{}", domain.to_lowercase())));
        let is_download = self.name == "download";
        let (activity, message) = if is_download {
            (
                "Download",
                format!("{who} downloaded {what} from Google Drive"),
            )
        } else {
            let opened = prefixed(": ", &visibility.replace('_', " "));
            (
                "Share",
                format!("{who} changed who can open {what} in Google Drive{opened}"),
            )
        };
        Some(SecurityRecordReading {
            class_uid: FILE_HOSTING_ACTIVITY,
            activity_name: activity.to_owned(),
            status_name: "Success".to_owned(),
            severity: if is_outside && !is_download {
                OcsfSeverity::Low
            } else {
                OcsfSeverity::Informational
            },
            message,
            principal_user: self.actor.to_owned(),
            target_user: if is_download { "" } else { with }.to_owned(),
            target_resource: title.to_owned(),
            ..SecurityRecordReading::default()
        })
    }
}

/// Whether a record is an activity.
pub fn is_activity(record: &JsObject) -> bool {
    !plain(read_value(record, "id.applicationName")).is_empty()
        && matches!(record.get("events"), Some(JsValue::Array(_)))
}

/// The events of an activity worth reading, in its order, each with an id of its own
/// (`readGoogleWorkspaceActivity`).
pub fn read_activity(activity: &JsObject) -> Vec<SecurityRecordReading> {
    let at = |path: &str| plain(read_value(activity, path));
    let application = at("id.applicationName");
    let (qualifier, time) = (at("id.uniqueQualifier"), at("id.time"));
    let actor = first_said([at("actor.email"), at("actor.key")]);
    let ip = read_remote_ip_address_only(&plain(activity.get("ipAddress")));
    let Some(JsValue::Array(events)) = activity.get("events") else {
        return Vec::new();
    };
    // The activity's own fields; each event adds its own.
    let mut own = JsObject::new();
    for (key, value) in activity.iter().filter(|(key, _)| key != "events") {
        own.insert(key, value.clone());
    }
    let own: Map<String, Value> = bound_attributes(
        &flatten_payload(&own, 10),
        MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
    );

    let mut readings = Vec::new();
    for (index, event) in events.iter().take(50).enumerate() {
        let Some(event) = event.as_object() else {
            continue;
        };
        let (name, kind) = (plain(event.get("name")), plain(event.get("type")));
        let parameters = parameters_of(event);
        let read = Event {
            name: &name,
            actor: &actor,
            ip: &ip,
            parameters: &parameters,
        }
        .read(&application);
        let Some(reading) = read else {
            continue;
        };
        let mut attributes = own.clone();
        attributes.insert("event.name".to_owned(), name.into());
        attributes.insert("event.type".to_owned(), kind.into());
        for (name, value) in parameters {
            attributes.insert(format!("parameters.{name}"), value.into());
        }
        let has_uid = !qualifier.is_empty() && !time.is_empty();
        readings.push(SecurityRecordReading {
            time: parse_event_time(Some(&JsValue::String(time.clone()))),
            event_uid: if has_uid {
                format!("google-workspace:{application}:{qualifier}:{time}:{index}")
            } else {
                String::new()
            },
            principal_ip: ip.clone(),
            attributes,
            ..reading
        });
    }
    readings
}
