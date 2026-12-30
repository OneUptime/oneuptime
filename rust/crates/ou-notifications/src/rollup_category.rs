//! Which burst and which section of the rollup email each email is counted
//! in: `NotificationEmailRollupCategory` (`ROLLUP_CATEGORY_BY_EVENT_TYPE`,
//! `ROLLUP_CATEGORY_LABEL`, `ROLLUP_CATEGORY_ORDER` in
//! `packages/Common/Types/NotificationSetting/NotificationEmailRollupCategory.ts`),
//! and which emails are in none, as they cannot wait:
//! `NEVER_ROLLED_UP_EVENT_TYPES`.
//!
//! Every event type is filed by the table, not by words in its name: an
//! incoming call policy's owner notices are on-call emails, so they never hold
//! back a missed customer call, and a cloud budget's alert is a services and
//! infrastructure email. A test reads Node's files and holds this one to them.

/// The category an email of an event type not in the table is filed in.
pub const OTHER: &str = "other";

/// Each `NotificationSettingEventType` and the `RollupCategory` it rolls up
/// in (the category's stored value), in Node's order.
pub const ROLLUP_CATEGORY_BY_EVENT_TYPE: &[(&str, &str)] = &[
    (
        "Send incident created notification when I am the owner of the incident",
        "incidents",
    ),
    (
        "Send incident note posted notification when I am the owner of the incident",
        "incidents",
    ),
    (
        "Send notification when someone mentions me in a postmortem",
        "incidents",
    ),
    (
        "Send incident state changed notification when I am the owner of the incident",
        "incidents",
    ),
    (
        "Send notification when I am added as a owner to the incident",
        "incidents",
    ),
    (
        "Send notification when I am assigned to an incident as a member",
        "incidents",
    ),
    (
        "Send reminder notification when an incident I own is still open",
        "incidents",
    ),
    (
        "Send notification when an incident I own misses an SLA deadline",
        "incidents",
    ),
    (
        "Send alert created notification when I am the owner of the alert",
        "alerts",
    ),
    (
        "Send alert note posted notification when I am the owner of the alert",
        "alerts",
    ),
    (
        "Send alert state changed notification when I am the owner of the alert",
        "alerts",
    ),
    (
        "Send notification when I am added as a owner to the alert",
        "alerts",
    ),
    (
        "Send reminder notification when an alert I own is still open",
        "alerts",
    ),
    (
        "Send alert episode created notification when I am the owner of the alert episode",
        "alert-episodes",
    ),
    (
        "Send alert episode note posted notification when I am the owner of the alert episode",
        "alert-episodes",
    ),
    (
        "Send alert episode state changed notification when I am the owner of the alert episode",
        "alert-episodes",
    ),
    (
        "Send notification when I am added as a owner to the alert episode",
        "alert-episodes",
    ),
    (
        "Send notification when a new alert is added to an alert episode I own",
        "alert-episodes",
    ),
    (
        "Send incident episode created notification when I am the owner of the incident episode",
        "incident-episodes",
    ),
    (
        "Send incident episode note posted notification when I am the owner of the incident episode",
        "incident-episodes",
    ),
    (
        "Send incident episode state changed notification when I am the owner of the incident episode",
        "incident-episodes",
    ),
    (
        "Send notification when I am added as a owner to the incident episode",
        "incident-episodes",
    ),
    (
        "Send notification when a new incident is added to an incident episode I own",
        "incident-episodes",
    ),
    (
        "Send notification when I am added as a owner to the monitor",
        "monitors",
    ),
    (
        "Send monitor created notification when I am the owner of the monitor",
        "monitors",
    ),
    (
        "Send monitor status changed notification when I am the owner of the monitor",
        "monitors",
    ),
    (
        "Send monitor notification when probe status changes",
        "monitors",
    ),
    (
        "Send monitor notification when no probes are monitoring the monitor",
        "monitors",
    ),
    (
        "Send notification when I am added as an owner of a monitor group",
        "monitors",
    ),
    (
        "Send event created notification when I am the owner of the event",
        "scheduled-maintenance",
    ),
    (
        "Send event note posted notification when I am the owner of the event",
        "scheduled-maintenance",
    ),
    (
        "Send notification when I am added as a owner to the event",
        "scheduled-maintenance",
    ),
    (
        "Send event state changed notification when I am the owner of the event",
        "scheduled-maintenance",
    ),
    (
        "Send reminder notification when a scheduled maintenance event I own is still not complete",
        "scheduled-maintenance",
    ),
    (
        "Send status page announcement created notification when I am the owner of the status page",
        "status-pages",
    ),
    (
        "Send status page created notification when I am the owner of the status page",
        "status-pages",
    ),
    (
        "Send notification when I am added as a owner to the status page",
        "status-pages",
    ),
    (
        "Send probe status changed notification when I am the owner of the probe",
        "probes",
    ),
    (
        "Send notification when I am added as a owner to the probe",
        "probes",
    ),
    (
        "Send notification when a custom probe I own falls a major release behind OneUptime",
        "probes",
    ),
    (
        "Send notification when a cloud budget that names me or my team passes a threshold",
        "services-and-infrastructure",
    ),
    (
        "Send notification when the API token of an XCP-ng connection reading my pools is about to expire",
        "services-and-infrastructure",
    ),
    (
        "Send AI agent status changed notification when I am the owner of the AI agent",
        "ai-agents",
    ),
    (
        "Send notification when I am added as a owner to the AI agent",
        "ai-agents",
    ),
    (
        "Send SLO status change notification when I am the owner of the SLO",
        "slos",
    ),
    (
        "Send notification when I am added as a owner to the SLO",
        "slos",
    ),
    (
        "Send notification when an exception is assigned to me or to a team I am on",
        "exceptions",
    ),
    (
        "Send notification when I am added as an owner of a table",
        "data-observability",
    ),
    (
        "Send notification when I am added as an owner of a pipeline",
        "data-observability",
    ),
    (
        "Send notification when I am added as an owner of a data store",
        "data-security",
    ),
    (
        "Send notification when I am added as an owner of a service or infrastructure",
        "services-and-infrastructure",
    ),
    (
        "Send the cloud cost reports sent to me or to a team I am on",
        "services-and-infrastructure",
    ),
    (
        "Send notification when I am added as an owner of a dashboard",
        "dashboards-and-automation",
    ),
    (
        "Send notification when I am added as an owner of a workflow",
        "dashboards-and-automation",
    ),
    (
        "Send notification when I am added as an owner of a runbook",
        "dashboards-and-automation",
    ),
    (
        "Send notification when I am added as an owner of a runner",
        "dashboards-and-automation",
    ),
    (
        "Send runner status changed notification when I am the owner of the runner",
        "dashboards-and-automation",
    ),
    (
        "Send notification when a workflow I own starts failing or works again",
        "dashboards-and-automation",
    ),
    (
        "Send missed call notification when I am the owner of the incoming call policy",
        "incoming-calls",
    ),
    (
        "Send notification when I am added as an owner of an on-call policy",
        "on-call",
    ),
    (
        "Send notification when I am added as an owner of an on-call schedule",
        "on-call",
    ),
    (
        "Send notification when I am added as an owner of an incoming call policy",
        "on-call",
    ),
    (
        "Send notification when a security case opens or rises to my chosen priority",
        "security-cases",
    ),
    (
        "Send notification when a security case is assigned to me or to a team I am on",
        "security-cases",
    ),
    (
        "Send notification when a playbook step on a security case is waiting for my approval",
        "security-cases",
    ),
    (
        "Send notification when a security case is about to miss, or misses, a response target",
        "security-cases",
    ),
    (
        "Send notification when a task on a security case is assigned to me",
        "security-cases",
    ),
    (
        "Send notification when a step of a security case I am on stops holding",
        "security-cases",
    ),
    (
        "Send notification when OneUptime AI hands a security case to people",
        "security-cases",
    ),
    (
        "Send notification when a scheduled hunt that names me or my team finds security events",
        "security-hunts",
    ),
    (
        "Send notification when a public note is waiting for my approval",
        "status-pages",
    ),
    (
        "Send notification when a public note I sent for approval is approved or rejected",
        "status-pages",
    ),
    (
        "When user is on-call roster",
        "on-call",
    ),
    (
        "When user is next on-call roster",
        "on-call",
    ),
    (
        "When user is added to on-call policy",
        "on-call",
    ),
    (
        "When user is removed from on-call policy",
        "on-call",
    ),
    (
        "When user is no longer active on on-call roster",
        "on-call",
    ),
    (
        "Before user's on-call shift starts",
        "on-call",
    ),
    (
        "User's upcoming on-call shift is reassigned",
        "on-call",
    ),
];

/// Each category's stored value and its heading (`ROLLUP_CATEGORY_LABEL`).
pub const ROLLUP_CATEGORY_LABEL: &[(&str, &str)] = &[
    ("incidents", "Incidents"),
    ("alerts", "Alerts"),
    ("incident-episodes", "Incident Episodes"),
    ("alert-episodes", "Alert Episodes"),
    ("monitors", "Monitors"),
    ("scheduled-maintenance", "Scheduled Maintenance"),
    ("status-pages", "Status Pages"),
    ("probes", "Probes"),
    ("ai-agents", "AI Agents"),
    ("slos", "SLOs"),
    ("exceptions", "Exceptions"),
    ("data-observability", "Data Observability"),
    ("data-security", "Data Security"),
    ("services-and-infrastructure", "Services and Infrastructure"),
    ("dashboards-and-automation", "Dashboards & Automation"),
    ("incoming-calls", "Incoming Calls"),
    ("security-cases", "Security Cases"),
    ("security-hunts", "Security Hunts"),
    ("on-call", "On-Call"),
    ("other", "Other"),
];

/// The order the sections of a rollup email are drawn in
/// (`ROLLUP_CATEGORY_ORDER`).
pub const ROLLUP_CATEGORY_ORDER: &[&str] = &[
    "incidents",
    "incident-episodes",
    "alerts",
    "alert-episodes",
    "incoming-calls",
    "security-cases",
    "security-hunts",
    "slos",
    "exceptions",
    "monitors",
    "scheduled-maintenance",
    "probes",
    "ai-agents",
    "data-observability",
    "data-security",
    "services-and-infrastructure",
    "dashboards-and-automation",
    "status-pages",
    "on-call",
    "other",
];

/// Whose emails cannot wait (`NEVER_ROLLED_UP_EVENT_TYPES`): somebody is on call now, a deadline
/// passes, an attacker is let through again, or somebody waits for the person who is emailed. The
/// cloud cost reports are here as each carries a file, which a line of a rollup has no room for.
pub const NEVER_ROLLED_UP_EVENT_TYPES: &[&str] = &[
    "When user is on-call roster",
    "When user is next on-call roster",
    "When user is no longer active on on-call roster",
    "Before user's on-call shift starts",
    "User's upcoming on-call shift is reassigned",
    "Send notification when an incident I own misses an SLA deadline",
    "Send notification when a security case is about to miss, or misses, a response target",
    "Send notification when a step of a security case I am on stops holding",
    "Send notification when OneUptime AI hands a security case to people",
    "Send notification when a public note is waiting for my approval",
    "Send the cloud cost reports sent to me or to a team I am on",
];

/// Whether an email of `event_type` may be held back for a rollup and counts towards one
/// (`isRollupEligible`). One that the table does not know may not: it may be urgent.
pub fn may_roll_up(event_type: &str) -> bool {
    let is_known = ROLLUP_CATEGORY_BY_EVENT_TYPE
        .iter()
        .any(|(event, _)| *event == event_type);
    is_known && !NEVER_ROLLED_UP_EVENT_TYPES.contains(&event_type)
}

/// The category an email of `event_type` rolls up in (`getRollupCategory`):
/// the table's, else [`OTHER`].
pub fn rollup_category_for_event(event_type: &str) -> &'static str {
    ROLLUP_CATEGORY_BY_EVENT_TYPE
        .iter()
        .find(|(event, _)| *event == event_type)
        .map_or(OTHER, |(_, category)| category)
}

/// A category's heading (`ROLLUP_CATEGORY_LABEL`), read from its stored
/// value: a value no category has is headed as [`OTHER`] is.
pub fn rollup_category_label(category: &str) -> &'static str {
    let label_of = |wanted: &str| {
        ROLLUP_CATEGORY_LABEL
            .iter()
            .find(|(category, _)| *category == wanted)
            .map(|(_, label)| *label)
    };
    label_of(category)
        .or_else(|| label_of(OTHER))
        .unwrap_or("Other")
}

/// Where a category's section comes in a rollup email: its place in
/// [`ROLLUP_CATEGORY_ORDER`], or after every one of them.
pub fn rollup_category_rank(category: &str) -> usize {
    ROLLUP_CATEGORY_ORDER
        .iter()
        .position(|listed| *listed == category)
        .unwrap_or(ROLLUP_CATEGORY_ORDER.len())
}
