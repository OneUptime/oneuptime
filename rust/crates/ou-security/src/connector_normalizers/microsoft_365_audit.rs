//! The Microsoft 365 audit log's records (`Microsoft365AuditNormalizer.ts`,
//! <https://learn.microsoft.com/office/office-365-management-api/office-365-management-activity-api-schema>),
//! for the Microsoft Entra ID connection that reads it.
//!
//! The log has nearly everything everyone does in Exchange, SharePoint, OneDrive and Teams. Only
//! what a security team acts on is read: Exchange's cmdlets (an inbox rule, a mailbox's
//! forwarding, a permission) and mail sent as someone else; what is shared, and who administers a
//! site; Defender for Office 365's verdicts and the alerts Microsoft 365 raises; and an app, a bot
//! or a connector added to a team. Entra ID's own records come from Microsoft Graph.

use super::first_said;
use super::microsoft_entra_id::plain;
use crate::log_parsers::helpers::{flatten_payload, parse_event_time, read_string};
use crate::log_parsers::js::{js_prefix, js_string_to_number, js_trim};
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::log_line::{
    bound_attributes, prefixed, read_remote_ip_address_only, MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::record_reading::SecurityRecordReading;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// The attribute every one of its events has: the content type it came in.
pub const CONTENT_TYPE_ATTRIBUTE: &str = "microsoft365.contentType";
/// Set on a rule or a setting that sends mail somewhere else, whichever way Exchange set it: what
/// a library rule reads.
pub const FORWARDS_MAIL_ATTRIBUTE: &str = "microsoft365.forwardsMail";
/// Set on a share with someone outside the organization.
pub const SHARED_OUTSIDE_ATTRIBUTE: &str = "microsoft365.sharedOutside";

/// The schema's `AuditLogRecordType`s that are read.
mod record_type {
    pub(super) const EXCHANGE_ADMIN: f64 = 1.0;
    pub(super) const EXCHANGE_ITEM: f64 = 2.0;
    pub(super) const EXCHANGE_ITEM_GROUP: f64 = 3.0;
    pub(super) const SHARE_POINT: f64 = 4.0;
    pub(super) const SHARE_POINT_SHARING: f64 = 14.0;
    pub(super) const TEAMS: f64 = 25.0;
    pub(super) const THREAT_INTELLIGENCE: f64 = 28.0;
    pub(super) const ALERTS: f64 = 40.0;
}

/// Exchange's own system account, as the schema's `UserType` has it.
const SYSTEM_USER_TYPE: f64 = 4.0;

const EXCHANGE_ITEM_OPERATIONS: [&str; 3] = ["UpdateInboxRules", "SendAs", "SendOnBehalf"];
/// The cmdlets that give someone access to another's mail.
const PERMISSION_CMDLETS: [&str; 4] = [
    "Add-MailboxPermission",
    "Add-RecipientPermission",
    "Add-MailboxFolderPermission",
    "Set-MailboxFolderPermission",
];
const SHARING_OPERATIONS: [&str; 7] = [
    "AnonymousLinkCreated",
    "AnonymousLinkUpdated",
    "SharingInvitationCreated",
    "SharingSet",
    "CompanyLinkCreated",
    "SecureLinkCreated",
    "AddedToSecureLink",
];
const TEAMS_OPERATIONS: [&str; 3] = ["AppInstalled", "BotAddedToTeam", "ConnectorAdded"];

/// The cmdlet parameters that send mail elsewhere, in the order a message names where to.
const FORWARDING_PARAMETERS: [&str; 7] = [
    "ForwardingSmtpAddress",
    "ForwardingAddress",
    "ForwardTo",
    "RedirectTo",
    "ForwardAsAttachmentTo",
    "RedirectMessageTo",
    "BlindCopyTo",
];
/// The actions of an Outlook rule that do.
const FORWARDING_RULE_ACTIONS: [&str; 3] = [
    "forwardtorecipientsaction",
    "forwardasattachmenttorecipientsaction",
    "redirecttorecipientsaction",
];

const DETECTION_FINDING: i32 = 2004;
const USER_ACCESS_MANAGEMENT: i32 = 3005;
const APPLICATION_LIFECYCLE: i32 = 6002;
const API_ACTIVITY: i32 = 6003;
const FILE_HOSTING_ACTIVITY: i32 = 6006;

/// A record's list of names and values: a cmdlet's `Parameters`, Outlook's `OperationProperties`.
struct NamedValues(Vec<(String, String)>);

impl NamedValues {
    fn of(list: Option<&JsValue>) -> Self {
        let mut named: Vec<(String, String)> = Vec::new();
        if let Some(JsValue::Array(items)) = list {
            for item in items.iter().take(100).filter_map(JsValue::as_object) {
                let (name, value) = (plain(item.get("Name")), plain(item.get("Value")));
                if name.is_empty() {
                    continue;
                }
                match named.iter_mut().find(|(known, _)| *known == name) {
                    Some(known) => known.1 = value,
                    None => named.push((name, value)),
                }
            }
        }
        Self(named)
    }

    fn get(&self, name: &str) -> &str {
        self.0
            .iter()
            .find(|(known, _)| known == name)
            .map_or("", |(_, value)| value)
    }
}

/// The address a record names its client by: `203.0.113.7`, `203.0.113.7:51234`,
/// `[2001:db8::7]:443`, `2001:db8::7` or `::ffff:203.0.113.7` (`readClientIp`).
pub fn read_client_ip(value: &str) -> String {
    let address = js_trim(value);
    let address = if let Some(bracketed) = address.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or(bracketed)
    } else if address.contains('.') && address.matches(':').count() == 1 {
        address.split(':').next().unwrap_or(address)
    } else {
        address
    };
    read_remote_ip_address_only(address)
}

/// The schema's `CreationTime`: UTC, written without its zone (`readCreationTime`).
pub fn read_creation_time(value: &str) -> Option<DateTime<Utc>> {
    if value.is_empty() {
        return None;
    }
    let has_zone = value.ends_with('Z')
        || value.find('+').is_some_and(|at| at > 10)
        || value.rfind('-').is_some_and(|at| at > 10);
    let text = if has_zone {
        value.to_owned()
    } else {
        format!("{value}Z")
    };
    parse_event_time(Some(&JsValue::String(text)))
}

/// A record being read, with what every reading of it shares.
struct Record<'a> {
    raw: &'a JsObject,
    operation: String,
    user: String,
    object: String,
    failed: bool,
    parameters: NamedValues,
    attributes: Map<String, Value>,
}

/// One record of a `content_type` as a reading; `None` for one that is none of the kinds read
/// (`readMicrosoft365Record`).
pub fn read_record(raw: &JsObject, content_type: &str) -> Option<SecurityRecordReading> {
    let said = |key: &str| plain(raw.get(key));
    let kind = number(raw.get("RecordType"));
    let operation = said("Operation");
    if operation.is_empty() || !kind.is_finite() {
        return None;
    }
    let mut attributes =
        bound_attributes(&flatten_payload(raw, 10), MAX_RECORD_ATTRIBUTE_VALUE_LENGTH);
    let mut note = |key: String, value: &str| {
        attributes.insert(key, Value::String(value.to_owned()));
    };
    note(CONTENT_TYPE_ATTRIBUTE.to_owned(), content_type);
    let parameters = NamedValues::of(raw.get("Parameters"));
    // By name, so a rule reads `Parameters.ForwardTo`.
    for (name, value) in parameters.0.iter().take(50) {
        note(format!("Parameters.{name}"), js_prefix(value, 1000));
    }
    let record = Record {
        raw,
        user: said("UserId"),
        object: said("ObjectId"),
        failed: matches!(
            said("ResultStatus").to_lowercase().as_str(),
            "false" | "failed" | "failure"
        ),
        parameters,
        attributes,
        operation,
    };

    let does = |operations: &[&str]| operations.contains(&record.operation.as_str());
    if kind == record_type::EXCHANGE_ADMIN
        || ((kind == record_type::EXCHANGE_ITEM || kind == record_type::EXCHANGE_ITEM_GROUP)
            && does(&EXCHANGE_ITEM_OPERATIONS))
    {
        record.exchange()
    } else if kind == record_type::SHARE_POINT_SHARING && does(&SHARING_OPERATIONS) {
        Some(record.share())
    } else if kind == record_type::SHARE_POINT {
        record.site_administration()
    } else if kind == record_type::THREAT_INTELLIGENCE {
        record.mail_verdict()
    } else if kind == record_type::ALERTS && does(&["AlertTriggered"]) {
        // Recorded when it is raised, again for each entity it names and on every update: the
        // first is the finding.
        Some(record.alert())
    } else if kind == record_type::TEAMS && does(&TEAMS_OPERATIONS) {
        Some(record.team_app())
    } else {
        None
    }
}

fn number(value: Option<&JsValue>) -> f64 {
    match value {
        Some(JsValue::Number(number)) => *number,
        Some(JsValue::Null) => 0.0,
        Some(JsValue::String(text)) => js_string_to_number(text),
        _ => f64::NAN,
    }
}

impl Record<'_> {
    fn said(&self, key: &str) -> String {
        plain(self.raw.get(key))
    }

    fn who(&self) -> &str {
        if self.user.is_empty() {
            "Someone"
        } else {
            &self.user
        }
    }

    fn reading(self, class_uid: i32, severity: OcsfSeverity) -> SecurityRecordReading {
        SecurityRecordReading {
            time: read_creation_time(&self.said("CreationTime")),
            event_uid: prefixed("m365:", &self.said("Id")),
            class_uid,
            activity_name: self.operation.clone(),
            status_name: if self.failed { "Failure" } else { "Success" }.to_owned(),
            severity,
            principal_ip: read_client_ip(&first_said([
                self.said("ClientIP"),
                self.said("ClientIPAddress"),
            ])),
            principal_user: self.user,
            attributes: self.attributes,
            ..SecurityRecordReading::default()
        }
    }

    /// Whether it sends mail elsewhere. Clearing a forwarding address sends it empty, or `$null`.
    fn forwards_mail(&self) -> bool {
        let is_set = |name: &&str| {
            let value = self.parameters.get(name).to_lowercase();
            !value.is_empty() && value != "$null"
        };
        if FORWARDING_PARAMETERS.iter().any(is_set) {
            return true;
        }
        self.operation == "UpdateInboxRules" && {
            let properties = NamedValues::of(self.raw.get("OperationProperties"));
            let actions = properties.get("RuleActions").to_lowercase();
            FORWARDING_RULE_ACTIONS
                .iter()
                .any(|action| actions.contains(action))
        }
    }

    fn exchange(mut self) -> Option<SecurityRecordReading> {
        let forwards = self.forwards_mail();
        // Exchange's own housekeeping runs many times an hour.
        if number(self.raw.get("UserType")) == SYSTEM_USER_TYPE && !forwards {
            return None;
        }
        if forwards {
            self.attributes.insert(
                FORWARDS_MAIL_ATTRIBUTE.to_owned(),
                Value::String("true".to_owned()),
            );
        }
        let who = self.who().to_owned();
        if matches!(self.operation.as_str(), "SendAs" | "SendOnBehalf") {
            let owner = first_said([
                self.said("SendAsUserSmtp"),
                self.said("SendOnBehalfOfUserSmtp"),
                self.said("MailboxOwnerUPN"),
                self.object.clone(),
            ]);
            let how = if self.operation == "SendAs" {
                "as"
            } else {
                "on behalf of"
            };
            let item = self.raw.get("Item").and_then(JsValue::as_object);
            return Some(SecurityRecordReading {
                message: format!(
                    "{who} sent mail {how} {}",
                    if owner.is_empty() {
                        "another mailbox"
                    } else {
                        &owner
                    }
                ),
                target_user: owner,
                target_resource: plain(item.and_then(|item| item.get("Subject"))),
                ..self.reading(API_ACTIVITY, OcsfSeverity::Low)
            });
        }

        let to = FORWARDING_PARAMETERS
            .iter()
            .map(|name| self.parameters.get(name))
            .find(|value| !value.is_empty())
            .unwrap_or("");
        let grants = PERMISSION_CMDLETS.contains(&self.operation.as_str());
        let grantee = first_said([
            self.parameters.get("User").to_owned(),
            self.parameters.get("Trustee").to_owned(),
        ]);
        let sending = if forwards {
            format!(", sending mail on{}", prefixed(" to ", to))
        } else {
            String::new()
        };
        let message = format!(
            "{who} ran {}{} in Exchange{sending}{}{}",
            self.operation,
            prefixed(" on ", &self.object),
            if grants {
                prefixed(", for ", &grantee)
            } else {
                String::new()
            },
            if self.failed { " (failed)" } else { "" }
        );
        let severity = if forwards {
            OcsfSeverity::Medium
        } else if grants || self.failed {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        };
        let target_resource = self.object.clone();
        let mut reading = self.reading(API_ACTIVITY, severity);
        if grants {
            reading.class_uid = USER_ACCESS_MANAGEMENT;
            reading.activity_name = "Assign Privileges".to_owned();
        }
        Some(SecurityRecordReading {
            message,
            target_user: grantee,
            target_resource,
            ..reading
        })
    }

    fn share(mut self) -> SecurityRecordReading {
        let file = first_said([
            self.said("SourceFileName"),
            self.object.clone(),
            self.said("SiteUrl"),
        ]);
        let with = self.said("TargetUserOrGroupName");
        let is_open = self.operation.starts_with("AnonymousLink");
        let is_outside = is_open
            || matches!(
                self.said("TargetUserOrGroupType").to_lowercase().as_str(),
                "guest" | "partner"
            );
        if is_outside {
            self.attributes.insert(
                SHARED_OUTSIDE_ATTRIBUTE.to_owned(),
                Value::String("true".to_owned()),
            );
        }
        let who = self.who();
        let place = first_said([self.said("Workload"), "SharePoint".to_owned()]);
        let what = if file.is_empty() { "a file" } else { &file };
        let message = if is_open {
            format!("{who} made a link anyone can open to {what} in {place}")
        } else {
            let guest = if is_outside { " with guest " } else { " with " };
            format!("{who} shared {what} in {place}{}", prefixed(guest, &with))
        };
        let severity = if is_outside {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        };
        SecurityRecordReading {
            activity_name: "Share".to_owned(),
            message,
            target_user: if is_open { String::new() } else { with },
            target_resource: file,
            ..self.reading(FILE_HOSTING_ACTIVITY, severity)
        }
    }

    fn site_administration(self) -> Option<SecurityRecordReading> {
        let site = first_said([self.said("SiteUrl"), self.object.clone()]);
        let data = self.raw.get("EventData").and_then(JsValue::as_object);
        let admin = first_said([
            self.said("TargetUserOrGroupName"),
            plain(data.and_then(|data| data.get("SiteCollectionAdmin"))),
        ]);
        let who = self.who();
        let of_site = prefixed(" of ", &site);
        let whom = if admin.is_empty() { "someone" } else { &admin };
        let (activity, message, severity) = match self.operation.as_str() {
            "SiteCollectionAdminAdded" => (
                "Assign Privileges",
                format!("{who} made {whom} a site collection administrator{of_site}"),
                OcsfSeverity::Low,
            ),
            "SiteCollectionAdminRemoved" => (
                "Revoke Privileges",
                format!("{who} removed {whom} as a site collection administrator{of_site}"),
                OcsfSeverity::Informational,
            ),
            "SharingPolicyChanged" => (
                "SharingPolicyChanged",
                format!("{who} changed the sharing policy{of_site}"),
                OcsfSeverity::Low,
            ),
            _ => return None,
        };
        Some(SecurityRecordReading {
            activity_name: activity.to_owned(),
            message,
            target_user: admin,
            target_resource: site,
            ..self.reading(USER_ACCESS_MANAGEMENT, severity)
        })
    }

    fn mail_verdict(self) -> Option<SecurityRecordReading> {
        let verdict = self.said("Verdict");
        let lower = verdict.to_lowercase();
        let is_malware = lower.contains("malware");
        if !is_malware && !lower.contains("phish") {
            return None;
        }
        let sender = first_said([self.said("P1Sender"), self.said("P2Sender")]);
        let recipients: Vec<String> = match self.raw.get("Recipients") {
            Some(JsValue::Array(recipients)) => recipients
                .iter()
                .take(100)
                .map(|recipient| plain(Some(recipient)))
                .filter(|recipient| !recipient.is_empty())
                .collect(),
            _ => Vec::new(),
        };
        let first = recipients.first().cloned().unwrap_or_default();
        let others = match recipients.len() {
            0 | 1 => String::new(),
            count => format!(" and {} more", count - 1),
        };
        let (kind, severity) = if is_malware {
            ("malware", OcsfSeverity::High)
        } else {
            ("phishing", OcsfSeverity::Medium)
        };
        let message = format!(
            "Microsoft Defender for Office 365: {kind} mail{}{}{others}",
            prefixed(" from ", &sender),
            prefixed(" to ", &first)
        );
        let sender_ip = read_remote_ip_address_only(&self.said("SenderIp"));
        let subject = self.said("Subject");
        Some(SecurityRecordReading {
            activity_name: "Create".to_owned(),
            status_name: "Detected".to_owned(),
            message,
            rule_name: format!("{verdict} mail"),
            principal_user: sender,
            principal_ip: sender_ip,
            target_user: first,
            target_resource: subject,
            ..self.reading(DETECTION_FINDING, severity)
        })
    }

    fn alert(self) -> SecurityRecordReading {
        let name = first_said([self.said("Name"), "Microsoft 365 alert".to_owned()]);
        let severity = match self.said("Severity").to_lowercase().as_str() {
            "high" => OcsfSeverity::High,
            "low" => OcsfSeverity::Low,
            "informational" => OcsfSeverity::Informational,
            _ => OcsfSeverity::Medium,
        };
        let (policy, category) = (self.said("PolicyId"), self.said("Category"));
        SecurityRecordReading {
            activity_name: "Create".to_owned(),
            status_name: "Detected".to_owned(),
            message: format!("Microsoft 365 alert: {name}"),
            rule_name: name,
            rule_id: policy,
            target_resource: category,
            ..self.reading(DETECTION_FINDING, severity)
        }
    }

    fn team_app(self) -> SecurityRecordReading {
        let added = first_said([
            self.said("AddOnName"),
            self.said("ConnectorName"),
            self.said("AzureADAppId"),
        ]);
        let team = match read_string(self.raw, "TeamName") {
            none if js_trim(&none).is_empty() => "Microsoft Teams".to_owned(),
            team => format!("the {} team", js_trim(&team)),
        };
        let what = if added.is_empty() { "an app" } else { &added };
        let message = format!("{} added {what} to {team}", self.who());
        SecurityRecordReading {
            activity_name: "Install".to_owned(),
            message,
            target_resource: added,
            ..self.reading(APPLICATION_LIFECYCLE, OcsfSeverity::Low)
        }
    }
}
