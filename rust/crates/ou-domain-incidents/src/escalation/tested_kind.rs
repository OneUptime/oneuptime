//! What a test page stands in for: the page of an incident or an alert, or of an episode of
//! either.

use crate::live_notifications::PAGE_RULE_TYPES;
use serde::{Deserialize, Serialize};

/// The page that a test stands in for (`OnCallTestPageRecordKind`). A test goes by the rules of
/// each person that a real page of its kind goes by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TestedKind {
    /// The page of an incident.
    Incident,
    /// The page of an episode of incidents.
    IncidentEpisode,
    /// The page of an alert.
    Alert,
    /// The page of an episode of alerts.
    AlertEpisode,
}

impl TestedKind {
    /// Each of them, in the order that How to Reach Me has their rules in.
    pub const ALL: [Self; 4] = [
        Self::Incident,
        Self::IncidentEpisode,
        Self::Alert,
        Self::AlertEpisode,
    ];

    /// As a request, a run and an answer write it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::Alert => "Alert",
            Self::AlertEpisode => "AlertEpisode",
        }
    }

    /// The one that `text` names, in any case.
    pub fn read(text: &str) -> Option<Self> {
        let is_named = |kind: &Self| kind.as_str().eq_ignore_ascii_case(text.trim());
        Self::ALL.into_iter().find(is_named)
    }

    /// The one that a test's run keeps: an incident where it does not say.
    pub(crate) fn of_run(kept: Option<&str>) -> Self {
        kept.and_then(Self::read).unwrap_or(Self::Incident)
    }

    /// The one for the episode that opens with an incident or an alert.
    pub(crate) const fn of_its_episode(self) -> Self {
        match self {
            Self::Incident | Self::IncidentEpisode => Self::IncidentEpisode,
            Self::Alert | Self::AlertEpisode => Self::AlertEpisode,
        }
    }

    /// Whether it is about alerts, and has one of their severities, rather than about incidents.
    pub const fn is_about_alerts(self) -> bool {
        matches!(self, Self::Alert | Self::AlertEpisode)
    }

    /// `Incident` or `Alert`: whose severities it has, and what an episode is of.
    pub const fn records(self) -> &'static str {
        if self.is_about_alerts() {
            "Alert"
        } else {
            "Incident"
        }
    }

    /// The type of the rules that a page of it goes by (`getOnCallTestPageRuleType`).
    pub const fn rule_type(self) -> &'static str {
        let [incident, incident_episode, alert, alert_episode] = PAGE_RULE_TYPES;
        match self {
            Self::Incident => incident,
            Self::IncidentEpisode => incident_episode,
            Self::Alert => alert,
            Self::AlertEpisode => alert_episode,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_goes_by_the_rules_of_a_real_page_of_it() {
        for (kind, name, rule_type, records) in [
            (
                TestedKind::Incident,
                "Incident",
                "When incident on-call policy is executed",
                "Incident",
            ),
            (
                TestedKind::IncidentEpisode,
                "IncidentEpisode",
                "When incident episode on-call policy is executed",
                "Incident",
            ),
            (
                TestedKind::Alert,
                "Alert",
                "When alert on-call policy is executed",
                "Alert",
            ),
            (
                TestedKind::AlertEpisode,
                "AlertEpisode",
                "When alert episode on-call policy is executed",
                "Alert",
            ),
        ] {
            assert_eq!(kind.as_str(), name);
            assert_eq!(kind.rule_type(), rule_type);
            assert_eq!(kind.records(), records);
            assert_eq!(kind.is_about_alerts(), records == "Alert");
            assert_eq!(
                TestedKind::read(&format!(" {} ", name.to_lowercase())),
                Some(kind)
            );
            assert_eq!(TestedKind::of_run(Some(name)), kind);
            assert_eq!(kind.of_its_episode().as_str(), format!("{records}Episode"));
        }
    }

    #[test]
    fn a_run_that_does_not_say_what_it_stands_in_for_is_of_an_incident() {
        for kept in [None, Some(""), Some("Incident Episode"), Some("Monitor")] {
            assert_eq!(TestedKind::of_run(kept), TestedKind::Incident);
        }
        assert_eq!(TestedKind::read("Monitor"), None);
    }
}
