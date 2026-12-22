//! A Microsoft Graph security alert (`GET /security/alerts_v2`) as an OCSF Detection Finding
//! (`MicrosoftDefenderXdrNormalizer.ts`).
//!
//! The alert's row says what was found; who and what it is about is in its `evidence`, each item
//! typed by `@odata.type` (<https://learn.microsoft.com/graph/api/resources/security-alertevidence>).
//! Reading the evidence is what joins an alert to the host and user it fired on.

use super::{event_of, first_said, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, join_path, parse_event_time,
    payload_attributes, read_string, read_string_array, read_value, source_time_or_now,
    ProcessFields, ProcessReading,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::mitre::find_mitre_tactic_id_by_name;
use crate::normalized_event::NormalizedEvent;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Microsoft";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Microsoft Defender XDR";

// Bounded so one alert cannot bloat a row.
const MAX_EVIDENCE_ITEMS: usize = 100;
const MAX_OBSERVABLES: usize = 200;

/// The `evidenceRole`s of who acted, and of what was acted on. Any other (contextual, loaded...)
/// only makes an observable.
const ACTOR_ROLES: [&str; 3] = ["source", "attacker", "compromised"];
const TARGET_ROLES: [&str; 6] = [
    "destination",
    "attacked",
    "created",
    "added",
    "edited",
    "scanned",
];

#[derive(Debug, Default)]
struct Entity {
    value: String,
    roles: Vec<String>,
    /// Of a process, its image, command line and parent image.
    process: ProcessFields,
}

impl Entity {
    fn plays(&self, roles: &[&str]) -> bool {
        self.roles.iter().any(|role| roles.contains(&role.as_str()))
    }
}

#[derive(Debug, Default)]
struct Evidence {
    hosts: Vec<Entity>,
    users: Vec<Entity>,
    ips: Vec<Entity>,
    processes: Vec<Entity>,
    resources: Vec<String>,
    observables: Vec<String>,
}

/// `@odata.type` as it is written: its dot is part of the key, not of a path.
fn odata_type(item: &JsObject) -> &str {
    item.get("@odata.type")
        .and_then(JsValue::as_str)
        .unwrap_or("")
}

/// A user as an analyst would search for one: by the UPN when Entra ID knows it, else by
/// `DOMAIN\account`, else by the name the sensor had.
fn account_name(account: Option<&JsObject>) -> String {
    let Some(account) = account else {
        return String::new();
    };
    let text = |key: &str| read_string(account, key);
    let (name, domain) = (text("accountName"), text("domainName"));
    let qualified = if name.is_empty() || domain.is_empty() {
        String::new()
    } else {
        format!("{domain}\\{name}")
    };
    first_said([
        text("userPrincipalName"),
        qualified,
        name,
        text("displayName"),
    ])
}

fn file_observables(file: Option<&JsObject>) -> [String; 3] {
    ["sha256", "sha1", "fileName"]
        .map(|key| file.map(|file| read_string(file, key)).unwrap_or_default())
}

/// The image of a process: Graph gives the folder it is in, and its name.
fn image_of(file: Option<&JsObject>) -> ProcessReading {
    let text = |key: &str| file.map(|file| read_string(file, key)).unwrap_or_default();
    let name = text("fileName");
    ProcessReading {
        path: join_path(&text("filePath"), &name),
        name,
        command_line: String::new(),
    }
}

impl Evidence {
    fn of(alert: &JsObject) -> Self {
        let mut evidence = Self::default();
        if let Some(JsValue::Array(items)) = read_value(alert, "evidence") {
            for item in items.iter().take(MAX_EVIDENCE_ITEMS) {
                if let JsValue::Object(item) = item {
                    evidence.add(item);
                }
            }
        }
        evidence
    }

    fn add_user(&mut self, value: &str, roles: &[String]) {
        if !value.is_empty() {
            self.observables.push(value.to_owned());
            self.users.push(Entity {
                value: value.to_owned(),
                roles: roles.to_vec(),
                ..Entity::default()
            });
        }
    }

    fn add_resource(&mut self, value: String) {
        if !value.is_empty() {
            self.observables.push(value.clone());
            self.resources.push(value);
        }
    }

    fn add(&mut self, item: &JsObject) {
        let text = |key: &str| read_string(item, key);
        let object = |key: &str| read_value(item, key).and_then(JsValue::as_object);
        let roles: Vec<String> = read_string_array(item, "roles")
            .iter()
            .map(|role| role.to_lowercase())
            .collect();
        let entity = |value: String| Entity {
            value,
            roles: roles.clone(),
            ..Entity::default()
        };
        let kind = odata_type(item).rsplit('.').next().unwrap_or("");

        match kind.to_lowercase().as_str() {
            "deviceevidence" => {
                let host = first_said([text("deviceDnsName"), text("hostName")]);
                self.observables.push(host.clone());
                self.observables.push(text("hostName"));
                self.observables
                    .extend(read_string_array(item, "ipInterfaces"));
                if !host.is_empty() {
                    self.hosts.push(entity(host));
                }
                if let Some(JsValue::Array(users)) = read_value(item, "loggedOnUsers") {
                    for user in users {
                        self.add_user(&account_name(user.as_object()), &[]);
                    }
                }
            }
            "userevidence" => {
                let account = object("userAccount");
                let value = account_name(account);
                if !value.is_empty() {
                    self.add_user(&value, &roles);
                    for key in ["userPrincipalName", "accountName"] {
                        let name = account.map(|account| read_string(account, key));
                        self.observables.push(name.unwrap_or_default());
                    }
                }
            }
            "ipevidence" => {
                let ip = text("ipAddress");
                if !ip.is_empty() {
                    self.observables.push(ip.clone());
                    self.ips.push(entity(ip));
                }
            }
            "processevidence" => {
                let (image, parent) = (object("imageFile"), object("parentProcessImageFile"));
                let command_line = text("processCommandLine");
                let process = ProcessReading {
                    command_line: command_line.clone(),
                    ..image_of(image)
                };
                let value = first_said([command_line, process.name.clone()]);
                self.observables.push(process.name.clone());
                self.observables.extend(file_observables(image));
                self.observables.extend(file_observables(parent));
                if !value.is_empty() {
                    self.processes.push(Entity {
                        // Graph has no command line of a parent.
                        process: build_process_fields(Some(&process), Some(&image_of(parent))),
                        ..entity(value)
                    });
                }
                self.add_user(&account_name(object("userAccount")), &[]);
            }
            "fileevidence" => self
                .observables
                .extend(file_observables(object("fileDetails"))),
            "urlevidence" => self.add_resource(text("url")),
            "mailboxevidence" => {
                let user = first_said([account_name(object("userAccount")), text("upn")]);
                self.add_resource(text("primaryAddress"));
                self.observables.push(text("upn"));
                self.add_user(&user, &roles);
            }
            "azureresourceevidence" => {
                self.add_resource(text("resourceId"));
                self.observables.push(text("resourceName"));
            }
            "amazonresourceevidence" => {
                self.add_resource(text("amazonResourceId"));
                self.observables.push(text("resourceName"));
            }
            "googlecloudresourceevidence" => self.add_resource(text("resourceName")),
            "dnsevidence" => self.observables.push(text("domainName")),
            "cloudapplicationevidence" => self.observables.push(text("displayName")),
            "oauthapplicationevidence" | "serviceprincipalevidence" => {
                self.observables
                    .extend(["appId", "displayName", "servicePrincipalName"].map(text));
            }
            // Any other still gives the identifiers most of them carry.
            _ => {
                self.observables.extend(
                    [
                        "ipAddress",
                        "url",
                        "deviceDnsName",
                        "hostName",
                        "domainName",
                    ]
                    .map(text),
                );
                self.observables.push(account_name(object("userAccount")));
            }
        }
    }
}

/// Who acted: the first Defender says did, else the first there is.
fn actor(entities: &[Entity]) -> Option<&Entity> {
    entities
        .iter()
        .find(|entity| entity.plays(&ACTOR_ROLES))
        .or_else(|| entities.first())
}

/// Who acted, by name, and the first that is somebody else and was acted on.
fn sides(entities: &[Entity]) -> (String, String) {
    let acted = actor(entities)
        .map(|entity| entity.value.clone())
        .unwrap_or_default();
    let target = entities
        .iter()
        .find(|entity| entity.value != acted && entity.plays(&TARGET_ROLES))
        .map(|entity| entity.value.clone())
        .unwrap_or_default();
    (acted, target)
}

/// Defender's categories are tactics' names without spaces, and some that are none (Malware,
/// SuspiciousActivity), which stay among the attributes.
fn tactics(alert: &JsObject) -> Vec<String> {
    let mut tactics: Vec<String> = Vec::new();
    for name in read_string_array(alert, "categories")
        .into_iter()
        .chain([read_string(alert, "category")])
    {
        if let Some(id) = find_mitre_tactic_id_by_name(&name) {
            if !tactics.iter().any(|known| known == id) {
                tactics.push(id.to_owned());
            }
        }
    }
    tactics
}

fn techniques(alert: &JsObject) -> Vec<String> {
    let mut techniques: Vec<String> = Vec::new();
    for technique in read_string_array(alert, "mitreTechniques") {
        let technique = js_trim(&technique).to_uppercase();
        if !technique.is_empty() && !techniques.contains(&technique) {
            techniques.push(technique);
        }
    }
    techniques
}

/// Graph's `alertStatus` as OCSF names a finding's.
fn status_name(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "unknown" => "Unknown",
        "new" => "New",
        "inprogress" => "In Progress",
        "resolved" => "Resolved",
        _ => "",
    }
}

/// Whether a record is an alert: it says so, or has what only an alert has - `@odata.type` is not
/// on every copy.
pub fn is_recognized(raw: &JsObject) -> bool {
    let has = |path: &str| !read_string(raw, path).is_empty();

    has("id")
        && (odata_type(raw)
            .to_lowercase()
            .ends_with("microsoft.graph.security.alert")
            || (has("createdDateTime")
                && ["title", "severity", "serviceSource", "alertWebUrl"]
                    .iter()
                    .any(|path| has(path))))
}

/// An alert as a security event.
pub fn normalize(raw: &JsObject) -> NormalizedEvent {
    let text = |path: &str| read_string(raw, path);
    let time_at = |path: &str| parse_event_time(read_value(raw, path));
    let severity = OcsfSeverity::from_text(&text("severity")).unwrap_or(OcsfSeverity::Unknown);
    let (time, stored_time_range) = source_time_or_now(
        time_at("firstActivityDateTime").or_else(|| time_at("createdDateTime")),
        false,
    );
    let mut evidence = Evidence::of(raw);
    let (principal_user, target_user) = sides(&evidence.users);
    let (principal_host, target_host) = sides(&evidence.hosts);
    let (principal_ip, target_ip) = sides(&evidence.ips);
    let (principal_process, process) = actor(&evidence.processes)
        .map(|entity| (entity.value.clone(), entity.process.clone()))
        .unwrap_or_default();
    let title = text("title");
    let mut observables = build_observables(&std::mem::take(&mut evidence.observables));
    observables.truncate(MAX_OBSERVABLES);

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match text("id") {
            id if id.is_empty() => content_hash_event_uid(raw),
            id => id,
        },
        activity_name: "Create".to_owned(),
        status_name: status_name(&text("status")).to_owned(),
        message: first_said([
            title.clone(),
            text("description"),
            "Microsoft Defender XDR alert".to_owned(),
        ]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_id: first_said([text("detectorId"), text("alertPolicyId")]),
        rule_name: title,
        mitre_tactics: tactics(raw),
        mitre_techniques: techniques(raw),
        principal_user,
        principal_host,
        principal_ip,
        principal_process,
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        target_user,
        target_host,
        target_ip,
        target_resource: evidence.resources.into_iter().next().unwrap_or_default(),
        observables,
        attributes: payload_attributes(raw),
        ..event_of(DETECTION_FINDING, severity)
    }
}
