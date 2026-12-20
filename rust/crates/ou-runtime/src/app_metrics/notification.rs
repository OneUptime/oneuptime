//! The notifications OneUptime sends and the on-call work around them, as AppMetrics.ts and
//! `OnCallShiftReminderRunner` define them: the page's notifications and on-call table. What
//! each `notification.*` metric counts is `NotificationDeliveryMetrics`'s, recorded by
//! `ou-delivery-ledger`, which every sender tells what it sends.

use super::{
    counter, histogram, Metric, NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS,
    NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS, NOTIFICATION_SEND_LAG_BUCKETS_IN_MS,
    NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS, ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS,
    ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS,
};

/// The way a message went: `sms`, `call`, `push`, `custom_channel` and the rest.
pub const CHANNEL: &str = "notification.channel";
/// What it was handed to: `twilio`, `expo`, `smtp`, or `none` when it was not.
pub const PROVIDER: &str = "notification.provider";
/// Whose account it went out on: `global`, the server's own, or `project`.
pub const PROVIDER_CONFIG: &str = "notification.provider.config";
/// Whether it was a notification of an on-call page: `true` or `false`.
pub const ON_CALL_PAGE: &str = "notification.on_call_page";
/// How it went: `success`, `failure` or `not_sent`; for a final status, the status.
pub const OUTCOME: &str = "outcome";
/// Where a chat message went, or that a webhook went to a status page subscriber.
pub const DESTINATION: &str = "notification.destination";
/// The custom channel's id.
pub const CUSTOM_CHANNEL_ID: &str = "notification.custom_channel.id";
/// The custom channel's name.
pub const CUSTOM_CHANNEL_NAME: &str = "notification.custom_channel.name";
/// The kind of record that triggered notifications.
pub const TRIGGER_TYPE: &str = "notification.trigger.type";
/// Whether a monitor or a person created it.
pub const TRIGGER_SOURCE: &str = "notification.trigger.source";
/// The type of the monitor that created it.
pub const MONITOR_TYPE: &str = "monitor.type";
/// What an on-call page's time to send is measured from.
pub const PAGE_START: &str = "notification.page.start";
/// Which wait a notification sent later was due after.
pub const SCHEDULE: &str = "notification.schedule";

pub static TRIGGER_COUNT: Metric = counter(
    "notification.trigger.count",
    "1",
    &[TRIGGER_TYPE, TRIGGER_SOURCE, MONITOR_TYPE],
    "Number of records created that notify people - incidents, alerts and their episodes - partitioned by type, by whether a monitor or a person created them, and by the type of the monitor that triggered them.",
);
pub static SEND_COUNT: Metric = counter(
    "notification.send.count",
    "1",
    &[
        CHANNEL,
        PROVIDER,
        PROVIDER_CONFIG,
        ON_CALL_PAGE,
        OUTCOME,
        DESTINATION,
        CUSTOM_CHANNEL_ID,
        CUSTOM_CHANNEL_NAME,
    ],
    "Number of notifications handed to a provider (Twilio, an SMS and call gateway, a mail service, Expo, a custom channel and the like), partitioned by channel, provider and outcome: success, failure, or not_sent when the project deliberately did not send it.",
);
pub static SEND_DURATION: Metric = histogram(
    "notification.send.duration",
    "ms",
    &[
        CHANNEL,
        PROVIDER,
        PROVIDER_CONFIG,
        ON_CALL_PAGE,
        OUTCOME,
        DESTINATION,
        CUSTOM_CHANNEL_ID,
        CUSTOM_CHANNEL_NAME,
    ],
    NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS,
    "Duration of notification dispatch calls to their provider, partitioned by channel, provider and outcome.",
);
pub static TIME_TO_SEND: Metric = histogram(
    "notification.time_to_send",
    "ms",
    &[
        CHANNEL,
        PAGE_START,
        TRIGGER_TYPE,
        CUSTOM_CHANNEL_ID,
        CUSTOM_CHANNEL_NAME,
    ],
    NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS,
    "Time from an on-call page's trigger - the incident, alert or episode being created, or the page being started later - to its provider accepting the notification, for the notifications due as the page starts. Partitioned by channel and trigger type.",
);
pub static SEND_LAG: Metric = histogram(
    "notification.send.lag",
    "ms",
    &[
        CHANNEL,
        SCHEDULE,
        TRIGGER_TYPE,
        CUSTOM_CHANNEL_ID,
        CUSTOM_CHANNEL_NAME,
    ],
    NOTIFICATION_SEND_LAG_BUCKETS_IN_MS,
    "Time from when an on-call notification sent later was due - a person's on-call rule that waits, a push repeated until acknowledged, a later escalation level, the policy repeating - to its provider accepting it: how far behind the workers that send them are. Partitioned by channel, schedule and trigger type.",
);
pub static DELIVERY_COUNT: Metric = counter(
    "notification.delivery.count",
    "1",
    &[CHANNEL, PROVIDER, PROVIDER_CONFIG, ON_CALL_PAGE, OUTCOME],
    "Number of final delivery statuses providers reported for notifications they accepted - an SMS delivered, undelivered or failed, a call answered, not answered or failed, a push delivered, undelivered or failed, a WhatsApp message delivered or failed - partitioned by channel, provider and outcome. Each message is counted once.",
);
pub static DELIVERY_DURATION: Metric = histogram(
    "notification.delivery.duration",
    "ms",
    &[CHANNEL, PROVIDER, PROVIDER_CONFIG, ON_CALL_PAGE, OUTCOME],
    NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS,
    "Time from a provider accepting a notification to its final status - an SMS or WhatsApp message delivered or not, a call picked up (to the moment it was answered) or ended unanswered - partitioned by channel, provider and outcome. Push receipts do not say when they were delivered and are not timed.",
);
pub static ON_CALL_POLICY_START_FAILURE_COUNT: Metric = counter(
    "oneuptime.on_call.policy_start.failure.count",
    "1",
    &["on_call.page.role", TRIGGER_TYPE],
    "Number of on-call policies a new incident, alert or episode was to page whose run could not be started, so the policy paged nobody about it. Partitioned by the kind of record and by whether the policy pages as responders or observers.",
);
pub static CREATE_CHAIN_UNFINISHED_AT_SHUTDOWN_COUNT: Metric = counter(
    "oneuptime.create_chain.unfinished_at_shutdown.count",
    "1",
    &[TRIGGER_TYPE],
    "Number of incident, alert and episode create chains (rules, on-call pages, workspace channels) still running when a shutting-down server stopped waiting for them, partitioned by the kind of record.",
);
pub static SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT: Metric = counter(
    "oneuptime.scheduled_maintenance.state_change.failure.count",
    "1",
    &["scheduled_maintenance.state_change"],
    "Number of scheduled maintenance events the worker could not move into their ongoing or ended state when their time came, partitioned by the state it was moving them to. Each is tried again on the next run.",
);
pub static ON_CALL_SHIFT_REMINDERS: Metric = counter(
    "oncall_shift_reminders",
    "1",
    &["oneuptime.oncall_shift_reminder.outcome"],
    "On-call shift reminders and change notices by outcome (sent, skipped late, claim retry, ...).",
);
pub static ON_CALL_CALENDAR_RENDER_DURATION: Metric = histogram(
    "oncall_calendar_render_duration_ms",
    "ms",
    &["oneuptime.oncall_calendar.feed_kind"],
    ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS,
    "Time taken to render an on-call calendar feed body on a cache miss, partitioned by feed kind.",
);
pub static ON_CALL_CALENDAR_RENDER_EVENTS: Metric = histogram(
    "oncall_calendar_render_events",
    "1",
    &["oneuptime.oncall_calendar.feed_kind"],
    ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS,
    "Number of calendar events in a rendered on-call calendar feed, partitioned by feed kind.",
);

/// Every metric of the page's notifications and on-call table, in its order.
pub static ALL: [&Metric; 13] = [
    &TRIGGER_COUNT,
    &SEND_COUNT,
    &SEND_DURATION,
    &TIME_TO_SEND,
    &SEND_LAG,
    &DELIVERY_COUNT,
    &DELIVERY_DURATION,
    &ON_CALL_POLICY_START_FAILURE_COUNT,
    &CREATE_CHAIN_UNFINISHED_AT_SHUTDOWN_COUNT,
    &SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT,
    &ON_CALL_SHIFT_REMINDERS,
    &ON_CALL_CALENDAR_RENDER_DURATION,
    &ON_CALL_CALENDAR_RENDER_EVENTS,
];

/// Every metric of the notifications and on-call table that has a Rust counterpart is
/// recorded now.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// Those a Rust server has nothing to record of: before it answers a create, it has run the
/// record's rules, written its on-call policies' runs and queued the job that opens its
/// channels, which runs even if that server stops, so nothing a create sets off is lost when a
/// server stops.
pub static NO_COUNTERPART: [&Metric; 1] = [&CREATE_CHAIN_UNFINISHED_AT_SHUTDOWN_COUNT];

/// The kind of record that calls for notifications (`NotificationTriggerType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerType {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
}

impl TriggerType {
    /// As `notification.trigger.type` says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::IncidentEpisode => "incident_episode",
            Self::AlertEpisode => "alert_episode",
        }
    }
}

/// What an on-call page's `notification.time_to_send` runs from (`OnCallPageStart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageStartKind {
    /// When OneUptime received the monitor data that tripped the incident or alert.
    MonitorDataReceived,
    /// When the incident, alert or episode was created.
    RecordCreated,
    /// When a page started later (or when a held page / page again came due).
    PageStarted,
}

impl PageStartKind {
    /// As `notification.page.start` says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MonitorDataReceived => "monitor_data_received",
            Self::RecordCreated => "record_created",
            Self::PageStarted => "page_started",
        }
    }

    /// Reads a serialized `notification.page.start` value.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "monitor_data_received" => Some(Self::MonitorDataReceived),
            "record_created" => Some(Self::RecordCreated),
            "page_started" => Some(Self::PageStarted),
            _ => None,
        }
    }
}

/// Which wait a notification sent later was due after (`NotificationSchedule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendSchedule {
    /// A person's on-call notification rule that waits (`notifyAfterMinutes`).
    RuleWait,
    /// A push notification repeated until acknowledged (`repeatEveryMinutes`).
    Repeat,
    /// A later escalation level, once the prior level's wait ran out or someone passed on.
    Escalation,
    /// The policy repeating from its first escalation level.
    PolicyRepeat,
}

impl SendSchedule {
    /// As `notification.schedule` says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RuleWait => "rule_wait",
            Self::Repeat => "repeat",
            Self::Escalation => "escalation",
            Self::PolicyRepeat => "policy_repeat",
        }
    }

    /// Reads a serialized `notification.schedule` value.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "rule_wait" => Some(Self::RuleWait),
            "repeat" => Some(Self::Repeat),
            "escalation" => Some(Self::Escalation),
            "policy_repeat" => Some(Self::PolicyRepeat),
            _ => None,
        }
    }
}

/// How an on-call shift reminder or change notice went (`ShiftReminderOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftReminderOutcome {
    Sent,
    SkippedLate,
    SkippedAlreadySent,
    SkippedInFlight,
    SkippedNoPolicy,
    ClaimCollision,
    ClaimRetry,
    SendFailed,
    MissingSettings,
    CatchUpSent,
    ReassignedSent,
}

impl ShiftReminderOutcome {
    /// As `oneuptime.oncall_shift_reminder.outcome` says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::SkippedLate => "skipped_late",
            Self::SkippedAlreadySent => "skipped_already_sent",
            Self::SkippedInFlight => "skipped_in_flight",
            Self::SkippedNoPolicy => "skipped_no_policy",
            Self::ClaimCollision => "claim_collision",
            Self::ClaimRetry => "claim_retry",
            Self::SendFailed => "send_failed",
            Self::MissingSettings => "missing_settings",
            Self::CatchUpSent => "catch_up_sent",
            Self::ReassignedSent => "reassigned_sent",
        }
    }
}

/// Records an on-call calendar feed built on a cache miss: how long it took to work out the
/// shifts and write the body, and how many events it holds (`recordMetrics`). `feed_kind` is
/// `user`, `schedule` or `project` (`getKindSegment`).
pub fn record_calendar_render(feed_kind: &str, took: std::time::Duration, events: usize) {
    let attributes = [("oneuptime.oncall_calendar.feed_kind", feed_kind)];
    ON_CALL_CALENDAR_RENDER_DURATION.record(took.as_secs_f64() * 1000.0, &attributes);
    ON_CALL_CALENDAR_RENDER_EVENTS.record(events as f64, &attributes);
}

/// Counts one on-call shift reminder or change notice by how it went
/// (`OnCallShiftReminderRunner.recordMetric`).
pub fn count_shift_reminder(outcome: ShiftReminderOutcome) {
    ON_CALL_SHIFT_REMINDERS.add(
        1.0,
        &[("oneuptime.oncall_shift_reminder.outcome", outcome.as_str())],
    );
}

/// Counts one on-call policy a new record was to page whose run could not be started, so it
/// paged nobody about it (`OnCallPolicyStartFailures.report`): by whether the policy pages
/// as observers or responders, and the kind of record.
pub fn count_policy_start_failure(is_observer: bool, kind: Option<TriggerType>) {
    let mut attributes = vec![(
        "on_call.page.role",
        if is_observer { "observer" } else { "responder" },
    )];
    if let Some(kind) = kind {
        attributes.push((TRIGGER_TYPE, kind.as_str()));
    }
    ON_CALL_POLICY_START_FAILURE_COUNT.add(1.0, &attributes);
}

/// Counts one scheduled maintenance event the worker could not move into its ongoing or
/// ended state when its time came; it is tried again on the next run
/// (`ScheduledMaintenanceStateChangeFailures`). `to_ongoing` says which move it was.
pub fn count_maintenance_state_change_failure(to_ongoing: bool) {
    SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT.add(
        1.0,
        &[(
            "scheduled_maintenance.state_change",
            if to_ongoing { "ongoing" } else { "ended" },
        )],
    );
}

/// Counts one record created that notifies people (`recordTrigger`): by its kind, whether
/// a monitor or a grouping rule created it (`automatic`) or a person (`manual`), and the
/// type of the monitor that did, when one did. A monitor's type is one of a fixed set.
pub fn count_trigger(kind: TriggerType, is_automatic: bool, monitor_type: Option<&str>) {
    let mut attributes = vec![
        (TRIGGER_TYPE, kind.as_str()),
        (
            TRIGGER_SOURCE,
            if is_automatic { "automatic" } else { "manual" },
        ),
    ];
    if let Some(monitor_type) = monitor_type.map(str::trim).filter(|t| !t.is_empty()) {
        attributes.push((MONITOR_TYPE, monitor_type));
    }
    TRIGGER_COUNT.add(1.0, &attributes);
}

/// Records how long after its trigger an on-call page's notification reached its provider
/// (`NotificationDeliveryMetrics.recordTimeToSend`). Negative times (clock skew across
/// servers) are clamped to zero; non-finite values are ignored.
pub fn record_time_to_send(
    channel: &str,
    page_start: PageStartKind,
    trigger_type: Option<TriggerType>,
    custom_channel: Option<(&str, Option<&str>)>,
    time_to_send_ms: f64,
) {
    if !time_to_send_ms.is_finite() {
        return;
    }
    let mut attributes = vec![(CHANNEL, channel), (PAGE_START, page_start.as_str())];
    if let Some(kind) = trigger_type {
        attributes.push((TRIGGER_TYPE, kind.as_str()));
    }
    if let Some((id, name)) = custom_channel {
        attributes.push((CUSTOM_CHANNEL_ID, id));
        if let Some(name) = name {
            attributes.push((CUSTOM_CHANNEL_NAME, name));
        }
    }
    TIME_TO_SEND.record(time_to_send_ms.max(0.0), &attributes);
}

/// Records how long after it was due a delayed on-call notification reached its provider
/// (`NotificationDeliveryMetrics.recordSendLag`). Negative lags (clock skew across servers)
/// are clamped to zero; non-finite values are ignored.
pub fn record_send_lag(
    channel: &str,
    schedule: SendSchedule,
    trigger_type: Option<TriggerType>,
    custom_channel: Option<(&str, Option<&str>)>,
    lag_ms: f64,
) {
    if !lag_ms.is_finite() {
        return;
    }
    let mut attributes = vec![(CHANNEL, channel), (SCHEDULE, schedule.as_str())];
    if let Some(kind) = trigger_type {
        attributes.push((TRIGGER_TYPE, kind.as_str()));
    }
    if let Some((id, name)) = custom_channel {
        attributes.push((CUSTOM_CHANNEL_ID, id));
        if let Some(name) = name {
            attributes.push((CUSTOM_CHANNEL_NAME, name));
        }
    }
    SEND_LAG.record(lag_ms.max(0.0), &attributes);
}
