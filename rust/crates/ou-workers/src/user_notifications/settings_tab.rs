//! Which tab of User Settings > Notification Settings holds the switch of an event: Node's
//! `NOTIFICATION_SETTINGS_TAB_BY_EVENT_TYPE`
//! (`packages/Common/Types/NotificationSetting/NotificationSettingsTab.ts`), by which the
//! Dashboard opens the tab that `?tab=` names. A test holds this table to Node's.

/// Each tab, as an address names it, with its events. The first tab, for incidents, is not here:
/// the page's bare address opens it.
const EVENTS_OF_TABS: &[(&str, &[&str])] = &[
    (
        "alerts",
        &[
            "Send alert created notification when I am the owner of the alert",
            "Send alert state changed notification when I am the owner of the alert",
            "Send reminder notification when an alert I own is still open",
            "Send alert note posted notification when I am the owner of the alert",
            "Send notification when I am added as a owner to the alert",
            "Send alert episode created notification when I am the owner of the alert episode",
            "Send alert episode state changed notification when I am the owner of the alert episode",
            "Send alert episode note posted notification when I am the owner of the alert episode",
            "Send notification when I am added as a owner to the alert episode",
            "Send notification when a new alert is added to an alert episode I own",
        ],
    ),
    (
        "monitoring",
        &[
            "Send monitor created notification when I am the owner of the monitor",
            "Send monitor status changed notification when I am the owner of the monitor",
            "Send notification when I am added as a owner to the monitor",
            "Send notification when I am added as an owner of a monitor group",
            "Send monitor notification when probe status changes",
            "Send monitor notification when no probes are monitoring the monitor",
            "Send SLO status change notification when I am the owner of the SLO",
            "Send notification when I am added as a owner to the SLO",
            "Send notification when an exception is assigned to me or to a team I am on",
            "Send probe status changed notification when I am the owner of the probe",
            "Send notification when a custom probe I own falls a major release behind OneUptime",
            "Send notification when I am added as a owner to the probe",
            "Send AI agent status changed notification when I am the owner of the AI agent",
            "Send notification when I am added as a owner to the AI agent",
            "Send notification when I am added as an owner of a table",
            "Send notification when I am added as an owner of a pipeline",
            "Send notification when I am added as an owner of a service or infrastructure",
            "Send notification when the API token of an XCP-ng connection reading my pools is about to expire",
            "Send notification when a cloud budget that names me or my team passes a threshold",
            "Send the cloud cost reports sent to me or to a team I am on",
            "Send notification when I am added as an owner of a dashboard",
            "Send notification when I am added as an owner of a workflow",
            "Send notification when I am added as an owner of a runbook",
            "Send notification when I am added as an owner of a runner",
            "Send runner status changed notification when I am the owner of the runner",
            "Send notification when a workflow I own starts failing or works again",
        ],
    ),
    (
        "status-pages",
        &[
            "Send status page created notification when I am the owner of the status page",
            "Send status page announcement created notification when I am the owner of the status page",
            "Send notification when I am added as a owner to the status page",
            "Send notification when a public note is waiting for my approval",
            "Send notification when a public note I sent for approval is approved or rejected",
        ],
    ),
    (
        "scheduled-maintenance",
        &[
            "Send event created notification when I am the owner of the event",
            "Send event state changed notification when I am the owner of the event",
            "Send reminder notification when a scheduled maintenance event I own is still not complete",
            "Send event note posted notification when I am the owner of the event",
            "Send notification when I am added as a owner to the event",
        ],
    ),
    (
        "on-call",
        &[
            "When user is on-call roster",
            "When user is next on-call roster",
            "When user is no longer active on on-call roster",
            "When user is added to on-call policy",
            "When user is removed from on-call policy",
            "Before user's on-call shift starts",
            "User's upcoming on-call shift is reassigned",
            "Send notification when I am added as an owner of an on-call policy",
            "Send notification when I am added as an owner of an on-call schedule",
            "Send missed call notification when I am the owner of the incoming call policy",
            "Send notification when I am added as an owner of an incoming call policy",
        ],
    ),
    (
        "security",
        &[
            "Send notification when a security case opens or rises to my chosen priority",
            "Send notification when a security case is assigned to me or to a team I am on",
            "Send notification when a playbook step on a security case is waiting for my approval",
            "Send notification when a security case is about to miss, or misses, a response target",
            "Send notification when a task on a security case is assigned to me",
            "Send notification when a step of a security case I am on stops holding",
            "Send notification when OneUptime AI hands a security case to people",
            "Send notification when a scheduled hunt that names me or my team finds security events",
            "Send notification when I am added as an owner of a data store",
        ],
    ),
];

/// The query that opens the tab with the switch of `event_type`; empty for an incident's, and for
/// an event that no tab has.
pub(super) fn tab_query(event_type: &str) -> String {
    EVENTS_OF_TABS
        .iter()
        .find(|(_, events)| events.contains(&event_type))
        .map(|(tab, _)| format!("?tab={tab}"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn node_file(name: &str) -> TestResult<String> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/Common/Types/NotificationSetting")
            .join(name);
        Ok(std::fs::read_to_string(path)?)
    }

    /// Each `Name = "value",` of an enum.
    fn enum_values(text: &str) -> HashMap<&str, &str> {
        text.lines()
            .filter_map(|line| line.trim().strip_suffix("\",")?.split_once(" = \""))
            .collect()
    }

    #[test]
    fn every_event_opens_the_tab_that_holds_its_switch() -> TestResult {
        let (events, tabs) = (
            node_file("NotificationSettingEventType.ts")?,
            node_file("NotificationSettingsTab.ts")?,
        );
        let (words, slugs) = (enum_values(&events), enum_values(&tabs));
        let tab_of: HashMap<&str, &str> = tabs
            .split("[NotificationSettingEventType.")
            .skip(1)
            .filter_map(|entry| {
                let (event, rest) = entry.split_once("]:")?;
                let (tab, _) = rest
                    .split_once("NotificationSettingsTab.")?
                    .1
                    .split_once(',')?;
                Some((event, slugs.get(tab).copied()?))
            })
            .collect();
        assert!(words.len() > 70, "{} events", words.len());
        assert_eq!(tab_of.len(), words.len());
        for (event, words) in words {
            let query = match tab_of[event] {
                "incidents" => String::new(),
                tab => format!("?tab={tab}"),
            };
            assert_eq!(tab_query(words), query, "{event}");
        }
        assert_eq!(tab_query("Not an event"), "");
        Ok(())
    }
}
