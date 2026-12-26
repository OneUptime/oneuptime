//! An alert a connected product raised, as a case takes it
//! (`Server/Utils/SecurityCase/SecurityConnectionCases.ts`): which severity opens cases, what the
//! alert is about, the detection it becomes and what it adds to the risk of who it names.

use super::entities::{
    entities_from_observables, merge_security_entities, SecurityEntity, ENTITY_CONTAINER,
    ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use super::matched_events::{build_matched_event, MatchedEvents};
use super::name_to_keep;
use crate::security_case_ingest::{SecurityDetectionSignal, SOURCE_CONNECTED_PRODUCT};
use crate::security_entity_risk::recorder::RiskFinding;
use crate::security_entity_risk::score::{entity_risk_key, risk_points_for_severity, Observation};
use ou_markdown::FeedMarkdown;
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The OCSF classes of what a product calls an alert: Detection Finding and Incident Finding
/// (`IMPORTED_ALERT_CLASS_UIDS`).
pub const IMPORTED_ALERT_CLASS_UIDS: [i32; 2] = [2004, 2005];
/// The most alerts one read adds risk from (`IMPORTED_ALERT_RISK_LIMIT`).
const IMPORTED_ALERT_RISK_LIMIT: usize = 200;
/// The attribute a container alert names its workload by (`NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE`).
const CONTAINER_WORKLOAD_ATTRIBUTE: &str = "neuvector.workload.entity";

/// The severity Open Cases From names; `None` when it is empty or names none, and no case is
/// opened (`readCaseMinimumSeverity`).
pub fn case_minimum_severity(value: Option<&str>) -> Option<OcsfSeverity> {
    OcsfSeverity::from_text(value?)
}

/// How severe `severity` is, from 0 to 6. `Other` does not say, and ranks lowest.
pub fn severity_rank(severity: &str) -> i32 {
    OcsfSeverity::from_text(severity).map_or(0, OcsfSeverity::id)
}

/// Whether a severity is at or above `minimum` (`isAtLeastSeverity`).
pub fn is_at_least_severity(severity: &str, minimum: OcsfSeverity) -> bool {
    severity_rank(severity) >= minimum.id()
}

fn container_workload(event: &NormalizedEvent) -> &str {
    event
        .attributes
        .get(CONTAINER_WORKLOAD_ATTRIBUTE)
        .and_then(Value::as_str)
        .map_or("", str::trim)
}

/// What an alert is about: its container workload, who and what acted, what they acted on, then
/// the rest of its observables (`importedAlertEntities`).
pub fn imported_alert_entities(event: &NormalizedEvent) -> Vec<SecurityEntity> {
    let typed: Vec<SecurityEntity> = [
        (ENTITY_CONTAINER, container_workload(event)),
        (ENTITY_USER, event.principal_user.as_str()),
        (ENTITY_HOST, &event.principal_host),
        (ENTITY_IP_ADDRESS, &event.principal_ip),
        (ENTITY_USER, &event.target_user),
        (ENTITY_HOST, &event.target_host),
        (ENTITY_IP_ADDRESS, &event.target_ip),
    ]
    .into_iter()
    .filter(|(_, value)| !value.trim().is_empty())
    .map(|(kind, value)| SecurityEntity::new(kind, value.trim()))
    .collect();
    merge_security_entities(&[&typed, &entities_from_observables(&event.observables)])
}

/// The value cases about the same thing gather on (`importedAlertGroupValue`).
pub fn imported_alert_group_value(event: &NormalizedEvent) -> Option<String> {
    [
        container_workload(event),
        &event.principal_host,
        &event.target_host,
        &event.principal_user,
        &event.target_user,
        &event.principal_ip,
        &event.target_ip,
    ]
    .into_iter()
    .find(|value| !value.is_empty())
    .map(str::to_string)
}

/// Who an alert adds risk to (`importedAlertRiskEntities`): the user and the host that acted, or
/// else those acted on, or else the address - not every value it mentions.
pub fn imported_alert_risk_entities(event: &NormalizedEvent) -> Vec<SecurityEntity> {
    let pick = |candidates: [(&str, &str); 2]| {
        let mut picked: Vec<SecurityEntity> = Vec::new();
        for (kind, value) in candidates {
            let is_new = picked
                .iter()
                .all(|entity| entity_risk_key(&entity.value) != entity_risk_key(value));
            if !value.trim().is_empty() && is_new {
                picked.push(SecurityEntity::new(kind, value.trim()));
            }
        }
        picked
    };
    let actors = pick([
        (ENTITY_USER, &event.principal_user),
        (ENTITY_HOST, &event.principal_host),
    ]);
    if !actors.is_empty() {
        return actors;
    }
    let targets = pick([
        (ENTITY_USER, &event.target_user),
        (ENTITY_HOST, &event.target_host),
    ]);
    if !targets.is_empty() {
        return targets;
    }
    let mut addresses = pick([
        (ENTITY_IP_ADDRESS, &event.principal_ip),
        (ENTITY_IP_ADDRESS, &event.target_ip),
    ]);
    addresses.truncate(1);
    addresses
}

/// The connection an alert came through.
#[derive(Debug, Clone, Copy)]
pub struct AlertSource<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// Its name.
    pub connection_name: &'a str,
    /// The product.
    pub product_name: &'a str,
}

/// What a case says of the alert (`importedAlertMarkdown`): OneUptime's words around the
/// product's, which can hold no markdown of their own.
fn alert_markdown(source: AlertSource<'_>, event: &NormalizedEvent) -> String {
    let mut parts = vec![FeedMarkdown::builder()
        .lit("An alert imported from **")
        .text(source.product_name)
        .lit("** through the connection **")
        .text(source.connection_name)
        .lit("**.")
        .build()
        .into_string()];
    if !event.rule_name.is_empty() {
        parts.push(format!(
            "Rule: {}",
            FeedMarkdown::code(&event.rule_name).into_string()
        ));
    }
    if !event.message.is_empty() {
        parts.push(FeedMarkdown::code(&event.message).into_string());
    }
    parts.join("\n\n")
}

/// What an alert is known by: the same however often it is read.
fn alert_key(source: AlertSource<'_>, event: &NormalizedEvent) -> String {
    let alert = format!("connection:{}:{}", source.connection_id, event.event_uid);
    name_to_keep(alert)
}

/// The detection an alert becomes, `row` being the event as it was stored: one however often the
/// alert is read again.
pub fn imported_alert_signal(
    source: AlertSource<'_>,
    event: &NormalizedEvent,
    row: Option<&Map<String, Value>>,
) -> SecurityDetectionSignal {
    let title = [&event.rule_name, &event.message]
        .into_iter()
        .find(|said| !said.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("{} alert", source.product_name));
    let group_value = imported_alert_group_value(event);
    let fingerprint = alert_key(source, event);
    SecurityDetectionSignal {
        project_id: source.project_id,
        source: SOURCE_CONNECTED_PRODUCT.to_string(),
        firing_key: Some(fingerprint.clone()),
        fingerprint,
        title: match &group_value {
            Some(group) if !title.contains(group.as_str()) => format!("{title} — {group}"),
            _ => title,
        },
        description: Some(alert_markdown(source, event)),
        severity: event.severity_name.clone(),
        event_count: 1,
        group_value,
        entities: imported_alert_entities(event),
        mitre_tactics: event.mitre_tactics.clone(),
        mitre_techniques: event.mitre_techniques.clone(),
        rule_name: Some(if event.rule_name.is_empty() {
            source.product_name.to_string()
        } else {
            event.rule_name.clone()
        }),
        security_event_connection_id: Some(source.connection_id),
        sample_message: (!event.message.is_empty()).then(|| event.message.clone()),
        event_uid: Some(event.event_uid.clone()),
        // The alert itself, as it was stored: what the detection matched.
        matched_events: row.and_then(build_matched_event).map(|kept| MatchedEvents {
            events: vec![kept],
            outcomes: BTreeMap::new(),
        }),
        seen_at: event.time,
        ..SecurityDetectionSignal::default()
    }
}

/// What the alerts of one read add to the risk of who they name, each as `risk_of` says: the most
/// severe first, at most [`IMPORTED_ALERT_RISK_LIMIT`].
pub fn risk_of_alerts(
    project_id: Uuid,
    mut alerts: Vec<&NormalizedEvent>,
    risk_of: impl Fn(&NormalizedEvent) -> Option<Observation>,
) -> Vec<RiskFinding> {
    alerts.sort_by_key(|alert| Reverse(severity_rank(&alert.severity_name)));
    alerts
        .into_iter()
        .take(IMPORTED_ALERT_RISK_LIMIT)
        .filter_map(|alert| {
            Some(RiskFinding {
                project_id,
                entities: imported_alert_risk_entities(alert)
                    .into_iter()
                    .map(|entity| (entity.entity_type, entity.value))
                    .collect(),
                observation: risk_of(alert)?,
            })
        })
        .collect()
}

/// What an alert a connection brought in adds to the risk of who it names
/// (`riskFindingsForImportedAlerts`), once however often it is read; `None` for one that adds
/// nothing.
pub fn imported_alert_risk(
    source: AlertSource<'_>,
    event: &NormalizedEvent,
) -> Option<Observation> {
    let connection = source.connection_id.to_string();
    Some(Observation {
        security_event_connection_id: Some(connection.clone()),
        firing_key: Some(alert_key(source, event)),
        ..product_alert_risk(
            &format!("connection:{connection}"),
            source.product_name,
            event,
        )?
    })
}

/// What an alert of `product` adds to the risk of who it names, at any severity - the product
/// judged it; `None` for one that adds nothing. Each of the product's rules is a source of its
/// own, by where its alerts `come_from`, so one that fires all day counts once.
pub fn product_alert_risk(
    come_from: &str,
    product: &str,
    event: &NormalizedEvent,
) -> Option<Observation> {
    let points = risk_points_for_severity(&event.severity_name);
    if points <= 0 {
        return None;
    }
    let rule = event.rule_name.trim();
    let named = if rule.is_empty() { product } else { rule };
    Some(Observation {
        source_key: format!("{come_from}:{}", named.to_lowercase()),
        source: SOURCE_CONNECTED_PRODUCT.to_string(),
        source_name: if rule.is_empty() {
            product.to_string()
        } else {
            format!("{rule} ({product})")
        },
        severity: event.severity_name.clone(),
        points,
        seen_at: event.time,
        mitre_tactics: event.mitre_tactics.clone(),
        mitre_techniques: event.mitre_techniques.clone(),
        ..Observation::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_cases_from_names_a_severity_or_turns_cases_off() {
        for (value, minimum) in [
            (Some("High"), Some(OcsfSeverity::High)),
            (Some(" critical "), Some(OcsfSeverity::Critical)),
            (Some(""), None),
            (Some("None of them"), None),
            (None, None),
        ] {
            assert_eq!(case_minimum_severity(value), minimum, "{value:?}");
        }
        for (severity, is_at_least) in [
            ("High", true),
            ("Fatal", true),
            ("Medium", false),
            ("Other", false),
            ("", false),
        ] {
            assert_eq!(
                is_at_least_severity(severity, OcsfSeverity::High),
                is_at_least
            );
        }
    }

    #[test]
    fn the_most_severe_alerts_of_a_read_add_risk_first() {
        let alert = |severity: &str| NormalizedEvent {
            principal_host: "web-01".to_string(),
            severity_name: severity.to_string(),
            ..NormalizedEvent::default()
        };
        // `Other` says nothing of how severe an alert is, and ranks lowest.
        let mut alerts = vec![alert("Other")];
        alerts.extend((0..IMPORTED_ALERT_RISK_LIMIT).map(|_| alert("Medium")));
        alerts.push(alert("Critical"));
        let findings = risk_of_alerts(Uuid::nil(), alerts.iter().collect(), |alert| {
            product_alert_risk("logs:snort", "Snort", alert)
        });
        let severities: Vec<&str> = findings
            .iter()
            .map(|finding| finding.observation.severity.as_str())
            .collect();
        assert_eq!(severities.len(), IMPORTED_ALERT_RISK_LIMIT);
        assert_eq!(severities[..2], ["Critical", "Medium"]);
        assert!(!severities.contains(&"Other"));
    }

    #[test]
    fn an_alert_is_about_its_container_then_who_and_what_acted() {
        let mut event = NormalizedEvent {
            event_uid: "a-1".to_string(),
            principal_user: "alice@example.com".to_string(),
            principal_host: "web-01".to_string(),
            target_ip: "203.0.113.9".to_string(),
            observables: vec!["web-01".to_string(), "198.51.100.7".to_string()],
            message: "Something happened".to_string(),
            severity_name: "High".to_string(),
            ..NormalizedEvent::default()
        };
        let source = AlertSource {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            connection_name: "Prod *falcon*",
            product_name: "Falcon",
        };
        let signal = imported_alert_signal(source, &event, None);
        assert_eq!(
            signal.fingerprint,
            format!("connection:{}:a-1", Uuid::nil())
        );
        assert_eq!(signal.title, "Something happened — web-01");
        assert_eq!(signal.rule_name.as_deref(), Some("Falcon"));
        assert_eq!(
            signal
                .entities
                .iter()
                .map(|e| (e.entity_type.as_str(), e.value.as_str()))
                .collect::<Vec<_>>(),
            [
                (ENTITY_USER, "alice@example.com"),
                (ENTITY_HOST, "web-01"),
                (ENTITY_IP_ADDRESS, "203.0.113.9"),
                (ENTITY_IP_ADDRESS, "198.51.100.7"),
            ]
        );
        // What the product and the project wrote is text, never markdown.
        let said = signal.description.unwrap_or_default();
        assert!(said.starts_with("An alert imported from **Falcon** through the connection **Prod"));
        assert!(!said.contains("*falcon*"), "{said}");

        event.attributes.insert(
            CONTAINER_WORKLOAD_ATTRIBUTE.to_string(),
            Value::String(" default/checkout ".to_string()),
        );
        assert_eq!(
            imported_alert_group_value(&event).as_deref(),
            Some("default/checkout")
        );
        // Risk is of who acted alone: not of every address the host talked to.
        assert_eq!(
            imported_alert_risk_entities(&event),
            [
                SecurityEntity::new(ENTITY_USER, "alice@example.com"),
                SecurityEntity::new(ENTITY_HOST, "web-01"),
            ]
        );
        assert_eq!(
            imported_alert_risk(source, &event).map(|risk| (risk.points, risk.source_name)),
            Some((50, "Falcon".to_string()))
        );
        event.severity_name = "Informational".to_string();
        assert!(imported_alert_risk(source, &event).is_none());
        assert_eq!(
            imported_alert_entities(&event)[0],
            SecurityEntity::new(ENTITY_CONTAINER, "default/checkout")
        );
    }
}
