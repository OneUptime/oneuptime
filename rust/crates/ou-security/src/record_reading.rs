//! What one source record says, before it is an event (`SecurityRecordReading.ts`): who did what
//! to what, when, how it ended and how much it matters.
//!
//! A record can reach OneUptime two ways: a connection reads the source's API, or the project's
//! own logs hold the same record (an Entra ID sign-in from Microsoft Graph, or exported by Azure
//! and collected as a log). Its normalizer reads it once; a connection makes the reading an event
//! here, and a log parser one that also names its log. The same record is then the same event,
//! with the same id, either way.

use crate::log_parsers::helpers::{
    build_observables, content_hash_event_uid, get_resource_id_observables, source_time_or_now,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::json::JsObject;
use crate::log_parsers::log_line::cut_text;
use crate::log_parsers::ocsf::{ocsf_category_for_class_uid, ocsf_class_name, OcsfSeverity};
use crate::log_parsers::scrubbed::read_event_address;
use crate::normalized_event::NormalizedEvent;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

const MAX_MESSAGE_LENGTH: usize = 1000;
const MAX_ENTITY_LENGTH: usize = 255;

/// What a record says. Empty text is "not said".
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SecurityRecordReading {
    /// When it happened.
    pub time: Option<DateTime<Utc>>,
    /// The source's own id for the record.
    pub event_uid: String,
    /// Ids the same record may be stored under already: looked up, never stored.
    pub event_uid_aliases: Vec<String>,
    /// The OCSF class.
    pub class_uid: i32,
    /// What the source calls a record no OCSF class fits (class 0).
    pub class_name: String,
    /// The activity.
    pub activity_name: String,
    /// The outcome.
    pub status_name: String,
    /// How much it matters.
    pub severity: OcsfSeverity,
    /// The one-line summary.
    pub message: String,
    /// The rule that found it.
    pub rule_id: String,
    /// That rule's name.
    pub rule_name: String,
    /// Who acted.
    pub principal_user: String,
    /// The host that acted.
    pub principal_host: String,
    /// The address it came from, as the record's field held it.
    pub principal_ip: String,
    /// Who was acted on.
    pub target_user: String,
    /// The host acted on.
    pub target_host: String,
    /// The address it went to, as the record's field held it.
    pub target_ip: String,
    /// The port it went to.
    pub target_port: i32,
    /// The resource acted on.
    pub target_resource: String,
    /// The cloud resources it is about, by the id their Cloud Resource keeps.
    pub resource_ids: Vec<String>,
    /// MITRE ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// MITRE ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// The record's fields, flat.
    pub attributes: Map<String, Value>,
}

impl SecurityRecordReading {
    /// The event a connection to `product_name` stores of it, `raw` being the record
    /// (`toNormalizedSecurityEvent`).
    pub fn into_event(
        self,
        vendor_name: &str,
        product_name: &str,
        raw: &JsObject,
    ) -> NormalizedEvent {
        let (category_uid, category_name) = ocsf_category_for_class_uid(self.class_uid);
        let entity = |value: &str| cut_text(js_trim(value), MAX_ENTITY_LENGTH);
        // A log's scrub rule leaves its mark where an address was. No rule of the project ran over
        // the source's own API, so here anything of that shape is no address.
        let address = |value: &str| entity(&read_event_address(value).address);
        let (time, stored_time_range) = source_time_or_now(self.time, false);
        let own_class_name = if self.class_uid == 0 {
            entity(&self.class_name)
        } else {
            String::new()
        };
        let (principal_user, target_user) =
            (entity(&self.principal_user), entity(&self.target_user));
        let (principal_host, target_host) =
            (entity(&self.principal_host), entity(&self.target_host));
        let (principal_ip, target_ip) = (address(&self.principal_ip), address(&self.target_ip));
        let mut named = vec![
            principal_user.clone(),
            target_user.clone(),
            principal_host.clone(),
            target_host.clone(),
            principal_ip.clone(),
            target_ip.clone(),
        ];
        named.extend(get_resource_id_observables(&self.resource_ids));
        let has_uid = !self.event_uid.is_empty();

        NormalizedEvent {
            time,
            stored_time_range,
            event_uid: if has_uid {
                self.event_uid
            } else {
                content_hash_event_uid(raw)
            },
            event_uid_aliases: if has_uid {
                self.event_uid_aliases
            } else {
                Vec::new()
            },
            category_uid,
            category_name: category_name.to_owned(),
            class_uid: self.class_uid,
            class_name: if own_class_name.is_empty() {
                ocsf_class_name(self.class_uid)
                    .unwrap_or("Base Event")
                    .to_owned()
            } else {
                own_class_name
            },
            activity_name: entity(&self.activity_name),
            severity_id: self.severity.id(),
            severity_name: self.severity.as_str().to_owned(),
            status_name: entity(&self.status_name),
            message: cut_text(js_trim(&self.message), MAX_MESSAGE_LENGTH),
            vendor_name: vendor_name.to_owned(),
            product_name: product_name.to_owned(),
            rule_id: entity(&self.rule_id),
            rule_name: entity(&self.rule_name),
            mitre_tactics: self.mitre_tactics,
            mitre_techniques: self.mitre_techniques,
            principal_user,
            principal_host,
            principal_ip,
            target_user,
            target_host,
            target_ip,
            target_port: self.target_port,
            // An Azure resource id or a Google resource name runs long.
            target_resource: cut_text(js_trim(&self.target_resource), MAX_MESSAGE_LENGTH),
            observables: build_observables(&named),
            attributes: self.attributes,
            ..NormalizedEvent::default()
        }
    }
}
