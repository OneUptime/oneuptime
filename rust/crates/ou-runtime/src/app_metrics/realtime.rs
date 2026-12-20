//! The metrics of the page's live updates table, as AppMetrics.ts defines them: the pages
//! connected, what they follow, and the changes told to them.

use super::{
    counter, gauge, histogram, Metric, REALTIME_BEFORE_WRITE_DECISION_BUCKETS_IN_MS,
    REALTIME_CLUSTER_RPC_BUCKETS_IN_MS,
};
use std::sync::Arc;

const TABLE: &str = "oneuptime.realtime.table";
const EVENT_TYPE: &str = "oneuptime.realtime.event_type";
const OUTCOME: &str = "oneuptime.realtime.outcome";
const TRANSPORT: &str = "oneuptime.realtime.transport";

pub static CONNECTIONS_ACTIVE: Metric = gauge(
    "oneuptime.realtime.connections.active",
    "1",
    &[],
    "Number of active Socket.IO client connections on this pod.",
);
pub static ROOMS_ACTIVE: Metric = gauge(
    "oneuptime.realtime.rooms.active",
    "1",
    &[],
    "Number of active Realtime model-event room scopes held on this pod.",
);
pub static PENDING_EVENTS: Metric = gauge(
    "oneuptime.realtime.pending_events",
    "1",
    &[],
    "Number of model events currently queued waiting for Realtime delivery on this pod.",
);
pub static JOIN_COUNT: Metric = counter(
    "oneuptime.realtime.join.count",
    "1",
    &[OUTCOME],
    "Number of Realtime room subscription requests handled, partitioned by outcome.",
);
pub static CONNECTION_COUNT: Metric = counter(
    "oneuptime.realtime.connection.count",
    "1",
    &[TRANSPORT],
    "Number of live updates connections accepted, partitioned by the transport they opened on (websocket or polling), and of long-polling connections that upgraded to WebSocket.",
);
pub static EVENT_COUNT: Metric = counter(
    "oneuptime.realtime.event.count",
    "1",
    &[TABLE, EVENT_TYPE, OUTCOME],
    "Number of Realtime model events enqueued, delivered, or dropped, partitioned by table, event type, and outcome.",
);
pub static CLUSTER_RPC_DURATION: Metric = histogram(
    "oneuptime.realtime.cluster.rpc.duration",
    "ms",
    &[OUTCOME],
    REALTIME_CLUSTER_RPC_BUCKETS_IN_MS,
    "Duration of cross-pod Socket.IO listener-discovery cluster RPCs, partitioned by outcome.",
);
pub static CLUSTER_RPC_TIMEOUT_COUNT: Metric = counter(
    "oneuptime.realtime.cluster.rpc.timeout.count",
    "1",
    &[],
    "Number of cross-pod Socket.IO listener-discovery cluster RPCs that timed out waiting for peer answers.",
);
pub static BEFORE_WRITE_DECISION_DURATION: Metric = histogram(
    "oneuptime.realtime.before_write.decision.duration",
    "ms",
    &[TABLE, EVENT_TYPE, OUTCOME],
    REALTIME_BEFORE_WRITE_DECISION_BUCKETS_IN_MS,
    "Time a write waited, before it was made, to learn who could read the records it changes or deletes, partitioned by table, kind of write and outcome.",
);
pub static BEFORE_WRITE_DECISION_SKIPPED_COUNT: Metric = counter(
    "oneuptime.realtime.before_write.decision.skipped.count",
    "1",
    &[TABLE, EVENT_TYPE],
    "Decisions of who could read a record before a write that were not made, because no read is narrowed by the columns the write names, partitioned by table and kind of write.",
);

/// Every metric of the page's live updates table, in its order.
pub static ALL: [&Metric; 10] = [
    &CONNECTIONS_ACTIVE,
    &ROOMS_ACTIVE,
    &PENDING_EVENTS,
    &JOIN_COUNT,
    &CONNECTION_COUNT,
    &EVENT_COUNT,
    &CLUSTER_RPC_DURATION,
    &CLUSTER_RPC_TIMEOUT_COUNT,
    &BEFORE_WRITE_DECISION_DURATION,
    &BEFORE_WRITE_DECISION_SKIPPED_COUNT,
];

/// Those this release does not record yet: none.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// Those a Rust server has nothing to record of: it does not look for the pages listening on
/// the other servers. It sends each change to them all, and each tells its own pages; before
/// a write that may take a record away from someone, it asks them all who among their own
/// pages could read it (`BEFORE_WRITE_DECISION_DURATION`).
pub static NO_COUNTERPART: [&Metric; 2] = [&CLUSTER_RPC_DURATION, &CLUSTER_RPC_TIMEOUT_COUNT];

/// A gauge of what live updates hold, and its value of it.
type LiveUpdatesGauge = (&'static Metric, fn(LiveUpdatesNow) -> usize);

/// What live updates hold on this server now: the pages connected, the scopes (a project's
/// table) they follow, and the changes waiting to be told.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveUpdatesNow {
    /// Connections (`clientsCount`).
    pub connections: usize,
    /// Scopes followed (`activeRoomScopeCounts.size`).
    pub rooms: usize,
    /// Changes waiting (`pendingEvents`).
    pub pending_events: usize,
}

/// Reads what live updates hold with `read` each time the metrics are sent
/// (`registerRealtimeGauges`); `None` once there is nothing to read. A later reader takes
/// the place of an earlier one.
pub fn observe_live_updates(read: impl Fn() -> Option<LiveUpdatesNow> + Send + Sync + 'static) {
    let read = Arc::new(read);
    let gauges: [LiveUpdatesGauge; 3] = [
        (&CONNECTIONS_ACTIVE, |now| now.connections),
        (&ROOMS_ACTIVE, |now| now.rooms),
        (&PENDING_EVENTS, |now| now.pending_events),
    ];
    for (metric, value_of) in gauges {
        let read = Arc::clone(&read);
        metric.observe(move || {
            read()
                .map(|now| vec![(value_of(now) as f64, Vec::new())])
                .unwrap_or_default()
        });
    }
}

/// Counts a request to follow records, answered with `outcome` (`recordJoin`), in Node's
/// words (`ListenToModelEventOutcome`).
pub fn count_join(outcome: &str) {
    JOIN_COUNT.add(1.0, &[(OUTCOME, outcome)]);
}

/// Counts a connection taken on `transport` (`websocket` or `polling`), or a long-polling
/// one's upgrade (`upgraded`) (`RealtimeTransports.record`).
pub fn count_connection(transport: &str) {
    CONNECTION_COUNT.add(1.0, &[(TRANSPORT, transport)]);
}

/// What became of a change to tell the pages (`oneuptime.realtime.outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventOutcome {
    /// Queued to be told.
    Enqueued,
    /// Told to at least one page.
    Delivered,
    /// Not queued: too many of its kind were waiting.
    Dropped,
}

impl EventOutcome {
    /// The outcome as Node counts it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enqueued => "enqueued",
            Self::Delivered => "delivered",
            Self::Dropped => "dropped",
        }
    }
}

/// Counts `count` changes of `table` of `event_type` (`Create`, `Update` or `Delete`) that
/// came to `outcome` (`recordEvent`).
pub fn count_events(table: &str, event_type: &str, outcome: EventOutcome, count: u64) {
    if count == 0 {
        return;
    }
    EVENT_COUNT.add(
        count as f64,
        &[
            (TABLE, table),
            (EVENT_TYPE, event_type),
            (OUTCOME, outcome.as_str()),
        ],
    );
}

/// How a decision of who could read a write's records before it ended
/// (`oneuptime.realtime.outcome`, Node's `BeforeWriteDecisionOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeforeWriteOutcome {
    /// Nobody listening could read the records.
    NobodyCouldRead,
    /// Someone listening could: they hear of the write too.
    SomeoneCouldRead,
    /// Not decided in time: the write went ahead without it.
    TimedOut,
    /// Could not be decided.
    Failed,
}

impl BeforeWriteOutcome {
    /// The outcome as Node records it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NobodyCouldRead => "nobody_could_read",
            Self::SomeoneCouldRead => "someone_could_read",
            Self::TimedOut => "timed_out",
            Self::Failed => "failed",
        }
    }
}

/// Records how long a write of `table` (`Update` or `Delete`) waited, before it was made, to
/// learn who could read its records, and how that ended (`recordBeforeWriteDecision`).
pub fn record_before_write_decision(
    table: &str,
    event_type: &str,
    outcome: BeforeWriteOutcome,
    waited: std::time::Duration,
) {
    BEFORE_WRITE_DECISION_DURATION.record(
        waited.as_secs_f64() * 1000.0,
        &[
            (TABLE, table),
            (EVENT_TYPE, event_type),
            (OUTCOME, outcome.as_str()),
        ],
    );
}

/// Counts `decisions` of who could read a write's records before it that were not made: the
/// write names no column any read of `table` is narrowed by
/// (`recordBeforeWriteDecisionsSkipped`).
pub fn count_before_write_decisions_skipped(table: &str, event_type: &str, decisions: u64) {
    if decisions == 0 {
        return;
    }
    BEFORE_WRITE_DECISION_SKIPPED_COUNT.add(
        decisions as f64,
        &[(TABLE, table), (EVENT_TYPE, event_type)],
    );
}
