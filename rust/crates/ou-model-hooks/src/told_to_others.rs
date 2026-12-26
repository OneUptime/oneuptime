//! What is said of an incident, an alert or an episode where people read who may not be allowed
//! to read it: the status of its monitors, a summary in chat, a saved runbook, the reason a change
//! is held back, a metric.
//!
//! A private one is named there by its number, and none of its fields is written: not its title,
//! its description, its root cause, its owners, its labels or its custom fields. Whatever writes
//! about one record on another asks [`ToldRecord`] what it may say, and reads `isPrivate` beside
//! the fields it would write.

use crate::entry_words::with_number;
use std::collections::BTreeMap;

/// The attributes a metric of a private incident or alert has: whose it is, and what counts and
/// times are read by. Its owners, labels, custom fields, monitors and objectives are none of them.
pub const METRIC_ATTRIBUTES_TOLD: [&str; 15] = [
    "projectId",
    "incidentId",
    "alertId",
    "incidentSeverityId",
    "incidentSeverityName",
    "newIncidentSeverityId",
    "newIncidentSeverityName",
    "alertSeverityId",
    "alertSeverityName",
    "incidentStateId",
    "incidentStateName",
    "isCreatedState",
    "isAcknowledgedState",
    "isResolvedState",
    "aiInvestigated",
];

/// What the attributes start with that name the measurement of a project's own.
pub const MEASUREMENT_ATTRIBUTES: &str = "oneuptime.measurement.";

/// Whether a metric of a private incident or alert has the attribute `name`.
pub fn is_told_in_metrics(name: &str) -> bool {
    METRIC_ATTRIBUTES_TOLD.contains(&name) || name.starts_with(MEASUREMENT_ATTRIBUTES)
}

/// Leaves of the `attributes` of a private record's metric those that others may read.
pub fn leave_what_metrics_tell(attributes: &mut BTreeMap<String, String>) {
    attributes.retain(|name, _| is_told_in_metrics(name));
}

/// An incident, an alert or an episode as others are told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToldRecord {
    label: &'static str,
    number: String,
    is_private: bool,
}

impl ToldRecord {
    /// The record of the kind `label` ("Incident", "Alert", "Episode") whose number reads `number`
    /// ("INC-7", "#7", or empty for one without).
    pub fn new(label: &'static str, number: impl Into<String>, is_private: bool) -> Self {
        Self {
            label,
            number: number.into(),
            is_private,
        }
    }

    /// As [`Self::new`], for a record read with its number in two columns: with its prefix, and
    /// plain.
    pub fn numbered(
        label: &'static str,
        with_prefix: Option<&str>,
        number: Option<i64>,
        is_private: bool,
    ) -> Self {
        let number = match with_prefix.map(str::trim).filter(|text| !text.is_empty()) {
            Some(text) => text.to_string(),
            None => number
                .map(|number| format!("#{number}"))
                .unwrap_or_default(),
        };
        Self::new(label, number, is_private)
    }

    /// Whether only its owners, Project Owners and Project Admins read it.
    pub const fn is_private(&self) -> bool {
        self.is_private
    }

    /// Its number as it reads, `INC-7`, or empty for one without.
    pub fn number(&self) -> &str {
        &self.number
    }

    /// Its kind and number, which are said of any record: `Incident INC-7`.
    pub fn name(&self) -> String {
        with_number(self.label, &self.number)
    }

    /// One of its fields, such as its title or its root cause. A private record's is never told.
    pub fn field<T>(&self, field: Option<T>) -> Option<T> {
        field.filter(|_| !self.is_private)
    }

    /// What stands where the title of a record that is not private would: `private incident INC-7`.
    /// None for one that is not private.
    pub fn instead_of_title(&self) -> Option<String> {
        self.is_private.then(|| {
            let kind = format!("private {}", self.label.to_lowercase());
            with_number(&kind, &self.number)
        })
    }

    /// What a list says of a private record beside its link: its number, else its kind, and
    /// [`private_note`]. None for one that is not private.
    pub fn listed(&self) -> Option<(String, String)> {
        self.is_private.then(|| {
            let named = if self.number.is_empty() {
                self.label.to_string()
            } else {
                self.number.clone()
            };
            (named, private_note(self.label))
        })
    }
}

/// What stands beside the number of a private record of the kind `label`: `(private incident)`.
pub fn private_note(label: &str) -> String {
    format!("(private {})", label.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_record_is_told_of_by_its_number_alone() {
        for (label, noun) in [
            ("Incident", "incident"),
            ("Alert", "alert"),
            ("Episode", "episode"),
        ] {
            let record = ToldRecord::numbered(label, Some(" X-7 "), Some(7), true);
            assert!(record.is_private());
            assert_eq!(record.name(), format!("{label} X-7"));
            assert_eq!(record.field(Some("Checkout is down")), None);
            assert_eq!(
                record.instead_of_title(),
                Some(format!("private {noun} X-7"))
            );
            assert_eq!(
                record.listed(),
                Some(("X-7".to_string(), format!("(private {noun})")))
            );
        }
        let unnumbered = ToldRecord::numbered("Alert", Some(""), None, true);
        assert_eq!(unnumbered.name(), "Alert");
        assert_eq!(
            unnumbered.instead_of_title(),
            Some("private alert".to_string())
        );
        assert_eq!(
            unnumbered.listed(),
            Some(("Alert".to_string(), "(private alert)".to_string()))
        );
    }

    #[test]
    fn a_record_that_is_not_private_keeps_its_fields() {
        let record = ToldRecord::numbered("Incident", None, Some(7), false);
        assert!(!record.is_private());
        assert_eq!(record.name(), "Incident #7");
        assert_eq!(
            record.field(Some("Checkout is down")),
            Some("Checkout is down")
        );
        assert_eq!(record.field(None::<&str>), None);
        assert_eq!(record.instead_of_title(), None);
        assert_eq!(record.listed(), None);
    }

    #[test]
    fn a_metric_of_a_private_record_says_its_severity_and_state_but_none_of_its_fields() {
        let told = [
            "alertSeverityName",
            "incidentId",
            "incidentStateName",
            "isResolvedState",
            "oneuptime.measurement.key",
            "projectId",
        ];
        let left_out = [
            "monitorId",
            "monitorNames",
            "oneuptime.customField.cost_center",
            "oneuptime.label.product",
            "ownerTeamNames",
            "ownerUserIds",
            "serviceLevelObjectiveNames",
        ];
        let mut attributes: BTreeMap<String, String> = told
            .iter()
            .chain(&left_out)
            .map(|name| (name.to_string(), "it".to_string()))
            .collect();
        leave_what_metrics_tell(&mut attributes);
        assert_eq!(attributes.keys().collect::<Vec<_>>(), told);
    }
}
