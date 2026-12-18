//! The incident an alert incident rule declares from an alert (#7216), as the engine plans it
//! (`AlertIncidentRuleEngineService.planIncident`, `buildIncident`): the alert's title,
//! description, monitor and labels, private when the alert is, at the severity the rule gives
//! it. What it pages is worked out as any new incident's is.

use super::context::Severity;

/// The title of the incident declared from an alert (`buildIncident`): the alert's, trimmed;
/// for an alert with none, how it is referred to - and an alert not created yet has no number
/// (`IncidentFromAlerts.getAlertReference`).
pub fn declared_title(alert_title: &str) -> String {
    let title = alert_title.trim();
    if title.is_empty() {
        "Alert".to_string()
    } else {
        title.to_string()
    }
}

/// Its description: the alert's, as written, when it says anything.
pub fn declared_description(alert_description: &str) -> &str {
    if alert_description.trim().is_empty() {
        ""
    } else {
        alert_description
    }
}

/// The incident severity an alert severity corresponds to
/// (`IncidentFromAlerts.mapAlertSeverityToIncidentSeverity`): one with the same name, ignoring
/// case and surrounding spaces, wins; else the one at the alert severity's place among the alert
/// severities, or the least severe when there are fewer. Both lists are in their list's order
/// (`sortSeveritiesByOrder`), as the project's severities are read.
fn map_alert_severity(
    alert_severity_id: &str,
    alert_severities: &[Severity],
    incident_severities: &[&Severity],
) -> Option<String> {
    if alert_severity_id.is_empty() || incident_severities.is_empty() {
        return None;
    }
    let alert_severity = alert_severities
        .iter()
        .find(|severity| severity.id == alert_severity_id)?;
    let name = alert_severity.name.trim().to_lowercase();
    if !name.is_empty() {
        if let Some(same_name) = incident_severities
            .iter()
            .find(|severity| severity.name.trim().to_lowercase() == name)
        {
            return Some(same_name.id.clone());
        }
    }
    let rank = alert_severities
        .iter()
        .position(|severity| severity.id == alert_severity.id)?;
    incident_severities
        .get(rank.min(incident_severities.len() - 1))
        .map(|severity| severity.id.clone())
}

/// The declared incident's severity (`getIncidentSeverityId`): the rule's, when it names one
/// that is still the project's, archived or not; else the live incident severity the alert's
/// corresponds to; else the least severe live one. None only when the project has no live
/// incident severity: no incident is declared then. `incident_severities` and
/// `alert_severities` are every one of the project's, archived too, in their list's order.
pub fn declared_incident_severity(
    rule_severity_id: Option<&str>,
    alert_severity_id: &str,
    incident_severities: &[Severity],
    alert_severities: &[Severity],
) -> Option<String> {
    if let Some(rule_severity) = rule_severity_id.filter(|id| !id.is_empty()) {
        if incident_severities
            .iter()
            .any(|severity| severity.id == rule_severity)
        {
            return Some(rule_severity.to_string());
        }
    }
    let live: Vec<&Severity> = incident_severities
        .iter()
        .filter(|severity| !severity.is_archived && !severity.id.is_empty())
        .collect();
    let least_severe = live.last()?.id.clone();
    Some(map_alert_severity(alert_severity_id, alert_severities, &live).unwrap_or(least_severe))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn severity(id: &str, name: &str, is_archived: bool) -> Severity {
        Severity {
            id: id.to_string(),
            name: name.to_string(),
            is_archived,
        }
    }

    #[test]
    fn a_declared_incident_is_titled_and_described_by_its_alert() {
        assert_eq!(declared_title("  Checkout is down "), "Checkout is down");
        assert_eq!(declared_title("   "), "Alert");
        assert_eq!(declared_description(" p95 above 2s"), " p95 above 2s");
        assert_eq!(declared_description("  "), "");
    }

    #[test]
    fn a_declared_incident_takes_its_rule_s_severity_else_the_alert_s_counterpart() {
        let incident = [
            severity("i-critical", "Critical", false),
            severity("i-old", "Old", true),
            severity("i-major", " MAJOR ", false),
            severity("i-minor", "Minor", false),
        ];
        let alert = [
            severity("a-high", "High", false),
            severity("a-major", "Major", false),
            severity("a-low", "Low", false),
            severity("a-info", "Info", true),
        ];
        let declared = |rule: Option<&str>, alert_severity: &str| {
            declared_incident_severity(rule, alert_severity, &incident, &alert)
        };
        // The rule's, while it is the project's, archived or not.
        assert_eq!(declared(Some("i-old"), "a-high").as_deref(), Some("i-old"));
        // One gone: the alert's counterpart by name, then by place among the live ones.
        assert_eq!(
            declared(Some("gone"), "a-major").as_deref(),
            Some("i-major")
        );
        assert_eq!(declared(None, "a-high").as_deref(), Some("i-critical"));
        assert_eq!(declared(None, "a-low").as_deref(), Some("i-minor"));
        // Fewer incident severities than alert ones: the least severe.
        assert_eq!(declared(None, "a-info").as_deref(), Some("i-minor"));
        // An alert severity that is not the project's: the least severe.
        assert_eq!(declared(None, "elsewhere").as_deref(), Some("i-minor"));
        // No live incident severity: nothing is declared.
        let archived = [severity("i-old", "Old", true)];
        assert_eq!(
            declared_incident_severity(None, "a-high", &archived, &alert),
            None
        );
        assert_eq!(
            declared_incident_severity(Some("i-old"), "a-high", &archived, &alert).as_deref(),
            Some("i-old")
        );
    }
}
