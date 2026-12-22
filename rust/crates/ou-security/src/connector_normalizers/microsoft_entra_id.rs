//! Microsoft Entra ID's own records: sign-ins, directory changes and what Identity Protection
//! found (`EntraIdNormalizer.ts`), wherever they were read. Microsoft Graph returns them to a
//! connection, and Azure's diagnostic settings export the same objects to the project's logs, as
//! each record's `properties` under a category: so each is read into a
//! [`SecurityRecordReading`], and is the same event with the same id either way.

use super::first_said;
use crate::log_parsers::helpers::{flatten_payload, parse_event_time, read_string, read_value};
use crate::log_parsers::js::{js_prefix, js_string_to_number, js_trim};
use crate::log_parsers::json::{js_to_string, JsObject, JsValue};
use crate::log_parsers::log_line::{
    bound_attributes, prefixed, read_remote_ip_address, MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::record_reading::SecurityRecordReading;
use chrono::SecondsFormat;
use serde_json::Value;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Microsoft";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Microsoft Entra ID";
/// The attribute every event has: which of Entra ID's logs it is from.
pub const LOG_ATTRIBUTE: &str = "entra.log";

const ACCOUNT_CHANGE: i32 = 3001;
const AUTHENTICATION: i32 = 3002;
const ENTITY_MANAGEMENT: i32 = 3004;
const USER_ACCESS_MANAGEMENT: i32 = 3005;
const GROUP_MANAGEMENT: i32 = 3006;
const DETECTION_FINDING: i32 = 2004;

/// One of Entra ID's logs, as Azure names its categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntraLog {
    /// People signing in.
    SignInLogs,
    /// Apps signing in for a person, in the background.
    NonInteractiveUserSignInLogs,
    /// Apps signing in as themselves.
    ServicePrincipalSignInLogs,
    /// Changes of the directory.
    AuditLogs,
    /// Risks Identity Protection detected.
    UserRiskEvents,
    /// Users it marks as at risk.
    RiskyUsers,
}

impl EntraLog {
    /// Its name, which its events carry.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SignInLogs => "SignInLogs",
            Self::NonInteractiveUserSignInLogs => "NonInteractiveUserSignInLogs",
            Self::ServicePrincipalSignInLogs => "ServicePrincipalSignInLogs",
            Self::AuditLogs => "AuditLogs",
            Self::UserRiskEvents => "UserRiskEvents",
            Self::RiskyUsers => "RiskyUsers",
        }
    }
}

/// The error codes that are a step of a sign-in and no failure of it: a second factor asked for, a
/// password to change, a single sign-on that falls back to a password. Counted as failures, every
/// prompt would look like a guessed password
/// (<https://learn.microsoft.com/entra/identity-platform/reference-error-codes>).
const INTERRUPT_CODES: [i64; 13] = [
    50058, 50072, 50074, 50076, 50079, 50097, 50125, 50140, 50158, 50199, 81010, 81012, 81014,
];

/// The roles that administer the tenant itself: one given is more than a routine change.
const PRIVILEGED_ROLES: [&str; 17] = [
    "global administrator",
    "privileged role administrator",
    "privileged authentication administrator",
    "security administrator",
    "application administrator",
    "cloud application administrator",
    "conditional access administrator",
    "authentication administrator",
    "authentication policy administrator",
    "hybrid identity administrator",
    "user administrator",
    "exchange administrator",
    "sharepoint administrator",
    "intune administrator",
    "domain name administrator",
    "external identity provider administrator",
    "partner tier2 support",
];

/// Identity Protection's risk types, in the words of its own portal.
fn risk_title(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "anonymizedIPAddress" => "Anonymous IP address",
        "unlikelyTravel" => "Atypical travel",
        "maliciousIPAddress" => "Malicious IP address",
        "unfamiliarFeatures" => "Unfamiliar sign-in properties",
        "malwareInfectedIPAddress" => "Malware-linked IP address",
        "suspiciousIPAddress" => "Suspicious IP address",
        "leakedCredentials" => "Leaked credentials",
        "investigationsThreatIntelligence" => "Microsoft Entra threat intelligence",
        "generic" => "Additional risk detected",
        "adminConfirmedUserCompromised" => "Admin confirmed user compromised",
        "passwordSpray" => "Password spray",
        "mcasImpossibleTravel" | "impossibleTravel" => "Impossible travel",
        "newCountry" => "New country",
        "mcasSuspiciousInboxManipulationRules" => "Suspicious inbox manipulation rules",
        "suspiciousInboxForwarding" => "Suspicious inbox forwarding",
        "anomalousToken" => "Anomalous token",
        "tokenIssuerAnomaly" => "Token issuer anomaly",
        "suspiciousBrowser" => "Suspicious browser",
        "riskyIPAddress" => "Activity from a risky IP address",
        "attackerinTheMiddle" => "Attacker in the middle",
        "suspiciousAPITraffic" => "Suspicious API traffic",
        _ => return None,
    })
}

/// A value as text, trimmed; none of a list or an object.
pub(super) fn plain(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Null | JsValue::Array(_) | JsValue::Object(_)) => String::new(),
        Some(value) => js_trim(&js_to_string(value)).to_owned(),
    }
}

/// `text` with its first letter in upper case.
fn capitalized(text: &str) -> String {
    let first = js_prefix(text, 1);
    format!("{}{}", first.to_uppercase(), &text[first.len()..])
}

/// A record's fields, with the log it is from. The Conditional Access policies applied to a
/// sign-in run to dozens of objects, so the first fields of a long record are kept.
fn attributes_of(record: &JsObject, log: EntraLog) -> serde_json::Map<String, Value> {
    let mut attributes = bound_attributes(
        &flatten_payload(record, 10),
        MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
    );
    attributes.insert(
        LOG_ATTRIBUTE.to_owned(),
        Value::String(log.as_str().to_owned()),
    );
    attributes
}

/// The error code of a sign-in (0 when it worked, or said nothing) (`readSignInErrorCode`).
pub fn read_sign_in_error_code(sign_in: &JsObject) -> i64 {
    outcome_of(sign_in).1
}

/// How a sign-in ended, and its error code (0 when it worked, or said nothing).
fn outcome_of(sign_in: &JsObject) -> (&'static str, i64) {
    let code = match read_value(sign_in, "status.errorCode") {
        Some(JsValue::Number(code)) => *code,
        Some(JsValue::String(code)) => js_string_to_number(code),
        _ => 0.0,
    };
    let code = if code.is_finite() {
        code.trunc() as i64
    } else {
        0
    };
    let outcome = match code {
        0 => "Success",
        code if INTERRUPT_CODES.contains(&code) => "Interrupted",
        _ => "Failure",
    };
    (outcome, code)
}

/// A sign-in of the kind `log` says: a person's own, one an app made for them in the background,
/// or an app's (`readEntraSignIn`).
pub fn read_sign_in(sign_in: &JsObject, log: EntraLog) -> SecurityRecordReading {
    let said = |key: &str| plain(sign_in.get(key));
    let at = |path: &str| plain(read_value(sign_in, path));
    let (outcome, code) = outcome_of(sign_in);
    let user = if log == EntraLog::ServicePrincipalSignInLogs {
        first_said([said("servicePrincipalName"), said("appDisplayName")])
    } else {
        first_said([said("userPrincipalName"), said("userDisplayName")])
    };
    let app = first_said([said("appDisplayName"), said("resourceDisplayName")]);
    let ip = read_remote_ip_address(&said("ipAddress"));
    let place: Vec<String> = [at("location.city"), at("location.countryOrRegion")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    let levels = [said("riskLevelDuringSignIn"), said("riskLevelAggregated")]
        .map(|level| level.to_lowercase());
    let is_at = |level: &str| levels.iter().any(|said| said == level);
    let (severity, risk) = if is_at("high") {
        (OcsfSeverity::High, "High-risk")
    } else if is_at("medium") {
        (OcsfSeverity::Medium, "Medium-risk")
    } else if outcome == "Failure" {
        (OcsfSeverity::Low, "")
    } else {
        (OcsfSeverity::Informational, "")
    };

    let who = if user.is_empty() { "Someone" } else { &user };
    let place = format!(
        "{}{}{}",
        prefixed(" to ", &app),
        prefixed(" from ", &ip),
        prefixed(" in ", &place.join(", "))
    );
    let numbered = if code == 0 {
        String::new()
    } else {
        format!(" ({code})")
    };
    let because = match at("status.failureReason") {
        reason if reason.is_empty() => numbered,
        reason => format!(": {reason}{numbered}"),
    };
    let message = match (outcome, risk) {
        ("Interrupted", _) => format!("{who}'s sign-in{place} needs another step{because}"),
        ("Failure", "") => format!("Failed sign-in for {who}{place}{because}"),
        ("Failure", risk) => format!("{risk} failed sign-in for {who}{place}{because}"),
        (_, "") => format!("{who} signed in{place}"),
        (_, risk) => format!("{risk} sign-in: {who} signed in{place}"),
    };

    SecurityRecordReading {
        time: parse_event_time(sign_in.get("createdDateTime")),
        event_uid: prefixed("entra:signin:", &said("id")),
        class_uid: AUTHENTICATION,
        activity_name: "Logon".to_owned(),
        status_name: outcome.to_owned(),
        severity,
        message,
        principal_user: user,
        principal_ip: ip,
        principal_host: at("deviceDetail.displayName"),
        target_resource: app,
        attributes: attributes_of(sign_in, log),
        ..SecurityRecordReading::default()
    }
}

/// What a directory change was made to: a user, a role, and the first of anything else.
#[derive(Default)]
struct Targets {
    user: String,
    role: String,
    other: String,
}

impl Targets {
    fn of(audit: &JsObject) -> Self {
        let mut targets = Self::default();
        let Some(JsValue::Array(resources)) = audit.get("targetResources") else {
            return targets;
        };
        for target in resources.iter().take(20).filter_map(JsValue::as_object) {
            let name = first_said([
                plain(target.get("userPrincipalName")),
                plain(target.get("displayName")),
            ]);
            match plain(target.get("type")).to_lowercase().as_str() {
                "user" if targets.user.is_empty() => targets.user = name,
                "role" if targets.role.is_empty() => {
                    targets.role = plain(target.get("displayName"));
                }
                _ if targets.other.is_empty() => targets.other = name,
                _ => {}
            }
            // "Add member to role" names the role among what changed of the user.
            let Some(JsValue::Array(changes)) = target.get("modifiedProperties") else {
                continue;
            };
            for change in changes.iter().take(30).filter_map(JsValue::as_object) {
                if targets.role.is_empty() && plain(change.get("displayName")) == "Role.DisplayName"
                {
                    let role = plain(change.get("newValue")).replace('"', "");
                    targets.role = js_trim(&role).to_owned();
                }
            }
        }
        targets
    }
}

/// A change of the directory (`readEntraDirectoryAudit`).
pub fn read_directory_audit(audit: &JsObject) -> SecurityRecordReading {
    let said = |key: &str| plain(audit.get(key));
    let by = |path: &str| plain(read_value(audit, &format!("initiatedBy.{path}")));
    let activity = first_said([said("activityDisplayName"), "Directory change".to_owned()]);
    let result = said("result").to_lowercase();
    let actor = first_said([
        by("user.userPrincipalName"),
        by("user.displayName"),
        by("app.displayName"),
        by("app.servicePrincipalName"),
    ]);
    let targets = Targets::of(audit);
    let is_privileged = activity.to_lowercase().contains("member to role")
        && PRIVILEGED_ROLES.contains(&targets.role.to_lowercase().as_str());
    let failed = result == "failure" || result == "timeout";
    let of_what: Vec<String> = [
        targets.role.clone(),
        first_said([targets.user.clone(), targets.other.clone()]),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect();
    let of_what = match of_what.join(" → ") {
        none if none.is_empty() => none,
        what => format!(" ({what})"),
    };
    let reason = if failed {
        prefixed(" - ", &said("resultReason"))
    } else {
        String::new()
    };
    let who = if actor.is_empty() {
        PRODUCT_NAME
    } else {
        &actor
    };

    SecurityRecordReading {
        time: parse_event_time(audit.get("activityDateTime")),
        event_uid: prefixed("entra:audit:", &said("id")),
        class_uid: match said("category").to_lowercase().as_str() {
            "usermanagement" => ACCOUNT_CHANGE,
            "groupmanagement" => GROUP_MANAGEMENT,
            "rolemanagement" => USER_ACCESS_MANAGEMENT,
            _ => ENTITY_MANAGEMENT,
        },
        status_name: match result.as_str() {
            "success" => "Success".to_owned(),
            _ if failed => "Failure".to_owned(),
            other => capitalized(other),
        },
        severity: if is_privileged {
            OcsfSeverity::Medium
        } else if failed {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        },
        message: format!("{who}: {activity}{of_what}{reason}"),
        activity_name: activity,
        principal_user: actor,
        principal_ip: read_remote_ip_address(&by("user.ipAddress")),
        target_user: targets.user,
        target_resource: first_said([targets.role, targets.other]),
        attributes: attributes_of(audit, EntraLog::AuditLogs),
        ..SecurityRecordReading::default()
    }
}

/// A risk Identity Protection detected ([`EntraLog::UserRiskEvents`]), or a user it marks as at
/// risk ([`EntraLog::RiskyUsers`]); `None` for one dismissed, remediated or confirmed safe, which
/// is no risk any more (`readEntraRisk`).
pub fn read_risk(risk: &JsObject, log: EntraLog) -> Option<SecurityRecordReading> {
    let said = |key: &str| plain(risk.get(key));
    let state = said("riskState").to_lowercase();
    let is_confirmed = state == "confirmedcompromised";
    if !is_confirmed && !matches!(state.as_str(), "" | "atrisk") {
        return None;
    }
    let level = said("riskLevel").to_lowercase();
    let user = first_said([said("userPrincipalName"), said("userDisplayName")]);
    let kind = first_said([said("riskEventType"), said("riskType")]);
    let title = match log {
        EntraLog::RiskyUsers if is_confirmed => "User confirmed compromised".to_owned(),
        EntraLog::RiskyUsers => "Risky user".to_owned(),
        _ => first_said([
            risk_title(&kind).unwrap_or("").to_owned(),
            kind.clone(),
            "Risk detected".to_owned(),
        ]),
    };
    let given = |key: &str| {
        risk.get(key)
            .filter(|value| !matches!(value, JsValue::Null))
    };
    let occurred = given("detectedDateTime").or_else(|| given("activityDateTime"));
    let time = parse_event_time(occurred.or_else(|| given("riskLastUpdatedDateTime")));
    // A risky user has no other time, and Azure exports the record again under the user's id each
    // time their risk changes: each change is an event, so its id says when it was.
    let changed_at = time.filter(|_| occurred.is_none());
    let uid = prefixed("entra:risk:", &said("id"));
    let (event_uid, event_uid_aliases) = match changed_at {
        Some(at) if !uid.is_empty() => {
            let at = at.to_rfc3339_opts(SecondsFormat::Millis, true);
            // One stored before ids said when was stored under the user's alone.
            (format!("{uid}:{at}"), vec![uid])
        }
        _ => (uid, Vec::new()),
    };

    Some(SecurityRecordReading {
        time,
        event_uid,
        event_uid_aliases,
        class_uid: DETECTION_FINDING,
        activity_name: "Create".to_owned(),
        status_name: if is_confirmed {
            "Confirmed"
        } else {
            "Detected"
        }
        .to_owned(),
        severity: match level.as_str() {
            _ if is_confirmed => OcsfSeverity::Critical,
            "high" => OcsfSeverity::High,
            "low" => OcsfSeverity::Low,
            _ => OcsfSeverity::Medium,
        },
        message: format!(
            "Microsoft Entra ID Protection: {title}{}{}",
            prefixed(" for ", &user),
            if level.is_empty() {
                String::new()
            } else {
                format!(" ({level} risk)")
            }
        ),
        rule_name: title,
        rule_id: kind,
        principal_user: user,
        principal_ip: read_remote_ip_address(&said("ipAddress")),
        attributes: attributes_of(risk, log),
        ..SecurityRecordReading::default()
    })
}

/// A sign-in an app made for a person in the background, or an app's own: `None` for one that
/// worked, as most of a tenant's sign-ins are those (`readEntraBackgroundSignIn`).
pub fn read_background_sign_in(sign_in: &JsObject, log: EntraLog) -> Option<SecurityRecordReading> {
    (outcome_of(sign_in).1 != 0).then(|| read_sign_in(sign_in, log))
}

fn has(record: &JsObject, path: &str) -> bool {
    !read_string(record, path).is_empty()
}

/// Whether a record is a sign-in.
pub fn is_sign_in(record: &JsObject) -> bool {
    has(record, "createdDateTime")
        && read_value(record, "status").is_some()
        && ["userPrincipalName", "appId", "servicePrincipalName"]
            .iter()
            .any(|path| has(record, path))
}

/// Whether a record is a change of the directory.
pub fn is_directory_audit(record: &JsObject) -> bool {
    has(record, "activityDisplayName") && has(record, "activityDateTime")
}

/// Whether a record is a risk Identity Protection detected.
pub fn is_risk_detection(record: &JsObject) -> bool {
    has(record, "id")
        && (has(record, "riskEventType") || has(record, "riskType"))
        && (has(record, "detectedDateTime") || has(record, "activityDateTime"))
}
