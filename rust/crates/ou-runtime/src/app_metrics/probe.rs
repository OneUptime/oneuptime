//! The probes' metrics, and those the `app` servers record of the work they hand the
//! probes, as AppMetrics.ts defines them.

use super::{
    counter, gauge, histogram, Metric, HTTP_DURATION_BUCKETS_IN_MS,
    PROBE_CHECK_DURATION_BUCKETS_IN_MS, PROBE_INGEST_BATCH_SIZE_BUCKETS,
    PROBE_LATENESS_BUCKETS_IN_MS, PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS,
};

const CHECK: &[&str] = &["monitor.type", "outcome"];
const POLL: &[&str] = &["poll_mode", "outcome"];
const OUTCOME: &[&str] = &["outcome"];
const REASON: &[&str] = &["reason"];
const LANE: &[&str] = &["lane"];
const NONE: &[&str] = &[];

/// `probe.monitor.check.count`.
pub static MONITOR_CHECK_COUNT: Metric = counter(
    "probe.monitor.check.count",
    "1",
    CHECK,
    "Number of monitor checks executed by the probe, partitioned by monitor type and outcome.",
);
/// `probe.monitor.check.duration`.
pub static MONITOR_CHECK_DURATION: Metric = histogram(
    "probe.monitor.check.duration",
    "ms",
    CHECK,
    PROBE_CHECK_DURATION_BUCKETS_IN_MS,
    "Duration of probe monitor checks.",
);
/// `probe.monitor.check.overlap.count`.
pub static MONITOR_CHECK_OVERLAP_COUNT: Metric = counter("probe.monitor.check.overlap.count", "1", CHECK, "Number of monitors handed out to the probe while a check of them was still running, partitioned by monitor type and outcome (deferred, superseded).");
/// `probe.network_device.poll.count`.
pub static NETWORK_DEVICE_POLL_COUNT: Metric = counter("probe.network_device.poll.count", "1", POLL, "Number of network device polls executed by the probe, partitioned by poll mode (ping or snmp) and outcome.");
/// `probe.network_device.poll.duration`.
pub static NETWORK_DEVICE_POLL_DURATION: Metric = histogram(
    "probe.network_device.poll.duration",
    "ms",
    POLL,
    PROBE_CHECK_DURATION_BUCKETS_IN_MS,
    "Duration of network device polls executed by the probe.",
);
/// `probe.network_device.poll.slots.in_use`.
pub static NETWORK_DEVICE_POLL_SLOTS_IN_USE: Metric = gauge(
    "probe.network_device.poll.slots.in_use",
    "1",
    NONE,
    "Number of network device poll concurrency slots currently in use on this probe.",
);
/// `probe.network_device.poll.slots.capacity`.
pub static NETWORK_DEVICE_POLL_SLOTS_CAPACITY: Metric = gauge(
    "probe.network_device.poll.slots.capacity",
    "1",
    NONE,
    "Configured PROBE_NETWORK_DEVICE_POLL_CONCURRENCY capacity on this probe.",
);
/// `probe.network_device.poll.slots.waiting`.
pub static NETWORK_DEVICE_POLL_SLOTS_WAITING: Metric = gauge("probe.network_device.poll.slots.waiting", "1", NONE, "Number of network device poll fetchers or polls waiting for a free concurrency slot on this probe.");
/// `probe.certificate_revocation.cache.lookup.count`.
pub static CERTIFICATE_REVOCATION_CACHE_LOOKUP_COUNT: Metric = counter(
    "probe.certificate_revocation.cache.lookup.count",
    "1",
    &["cache", "result"],
    "Lookups of the probe's certificate revocation caches, partitioned by cache (ocsp, crl) and result (hit, miss, not_modified, joined).",
);
/// `probe.certificate_revocation.crl_cache.size`.
pub static CERTIFICATE_REVOCATION_CRL_CACHE_SIZE: Metric = gauge(
    "probe.certificate_revocation.crl_cache.size",
    "1",
    NONE,
    "Number of certificate revocation lists the probe keeps now, current or past their time.",
);
/// `probe.certificate_revocation.crl_cache.bytes`.
pub static CERTIFICATE_REVOCATION_CRL_CACHE_BYTES: Metric = gauge(
    "probe.certificate_revocation.crl_cache.bytes",
    "By",
    NONE,
    "Memory the certificate revocation lists the probe keeps now take, counted against PROBE_CRL_CACHE_MAX_MB.",
);
/// `probe.ingest.batch.count`.
pub static INGEST_BATCH_COUNT: Metric = counter(
    "probe.ingest.batch.count",
    "1",
    OUTCOME,
    "Number of probe response batches flushed to OneUptime, partitioned by outcome.",
);
/// `probe.ingest.batch.duration`.
pub static INGEST_BATCH_DURATION: Metric = histogram(
    "probe.ingest.batch.duration",
    "ms",
    OUTCOME,
    HTTP_DURATION_BUCKETS_IN_MS,
    "Duration of probe response batch flush requests to OneUptime.",
);
/// `probe.ingest.batch.size`.
pub static INGEST_BATCH_SIZE: Metric = histogram(
    "probe.ingest.batch.size",
    "1",
    OUTCOME,
    PROBE_INGEST_BATCH_SIZE_BUCKETS,
    "Number of monitor check results per flushed probe batch.",
);
/// `probe.ingest.batch.bytes`.
pub static INGEST_BATCH_BYTES: Metric = counter(
    "probe.ingest.batch.bytes",
    "By",
    OUTCOME,
    "Estimated payload bytes flushed by ProbeResponseBatcher to OneUptime.",
);
/// `probe.ingest.dropped.count`.
pub static INGEST_DROPPED_COUNT: Metric = counter("probe.ingest.dropped.count", "1", REASON, "Number of probe check results rejected or undeliverable in ProbeResponseBatcher, partitioned by reason.");
/// `probe.ingest.queue.size`.
pub static INGEST_QUEUE_SIZE: Metric = gauge(
    "probe.ingest.queue.size",
    "1",
    NONE,
    "Number of probe check results currently buffered in ProbeResponseBatcher.",
);
/// `probe.ingest.queue.bytes`.
pub static INGEST_QUEUE_BYTES: Metric = gauge(
    "probe.ingest.queue.bytes",
    "By",
    NONE,
    "Estimated bytes currently buffered in ProbeResponseBatcher.",
);
/// `probe.network_device.ingest.batch.count`.
pub static NETWORK_DEVICE_INGEST_BATCH_COUNT: Metric = counter(
    "probe.network_device.ingest.batch.count",
    "1",
    OUTCOME,
    "Number of network device poll batches flushed to OneUptime, partitioned by outcome.",
);
/// `probe.network_device.ingest.batch.duration`.
pub static NETWORK_DEVICE_INGEST_BATCH_DURATION: Metric = histogram(
    "probe.network_device.ingest.batch.duration",
    "ms",
    OUTCOME,
    HTTP_DURATION_BUCKETS_IN_MS,
    "Duration of network device poll batch flush requests to OneUptime.",
);
/// `probe.network_device.ingest.batch.size`.
pub static NETWORK_DEVICE_INGEST_BATCH_SIZE: Metric = histogram(
    "probe.network_device.ingest.batch.size",
    "1",
    OUTCOME,
    PROBE_INGEST_BATCH_SIZE_BUCKETS,
    "Number of network device poll results per flushed probe batch.",
);
/// `probe.network_device.ingest.batch.bytes`.
pub static NETWORK_DEVICE_INGEST_BATCH_BYTES: Metric = counter(
    "probe.network_device.ingest.batch.bytes",
    "By",
    OUTCOME,
    "Estimated payload bytes flushed by NetworkDeviceResponseBatcher to OneUptime.",
);
/// `probe.network_device.ingest.dropped.count`.
pub static NETWORK_DEVICE_INGEST_DROPPED_COUNT: Metric = counter("probe.network_device.ingest.dropped.count", "1", REASON, "Number of network device poll results rejected or undeliverable in NetworkDeviceResponseBatcher, partitioned by reason.");
/// `probe.network_device.ingest.queue.size`.
pub static NETWORK_DEVICE_INGEST_QUEUE_SIZE: Metric = gauge(
    "probe.network_device.ingest.queue.size",
    "1",
    NONE,
    "Number of network device poll results currently buffered in NetworkDeviceResponseBatcher.",
);
/// `probe.network_device.ingest.queue.bytes`.
pub static NETWORK_DEVICE_INGEST_QUEUE_BYTES: Metric = gauge(
    "probe.network_device.ingest.queue.bytes",
    "By",
    NONE,
    "Estimated bytes currently buffered in NetworkDeviceResponseBatcher.",
);
/// `probe.synthetic.slots.running`.
pub static SYNTHETIC_SLOTS_RUNNING: Metric = gauge(
    "probe.synthetic.slots.running",
    "1",
    NONE,
    "Number of synthetic monitor checks currently executing.",
);
/// `probe.synthetic.slots.waiting`.
pub static SYNTHETIC_SLOTS_WAITING: Metric = gauge(
    "probe.synthetic.slots.waiting",
    "1",
    NONE,
    "Number of synthetic monitor checks queued waiting for a synthetic slot.",
);
/// `probe.synthetic.rejected.count`.
pub static SYNTHETIC_REJECTED_COUNT: Metric = counter("probe.synthetic.rejected.count", "1", REASON, "Number of synthetic monitor checks or claim iterations rejected due to synthetic queue backpressure.");
/// `probe.traceroute.skipped.count`.
pub static TRACEROUTE_SKIPPED_COUNT: Metric = counter("probe.traceroute.skipped.count", "1", NONE, "Number of post-failure network path traceroutes skipped because concurrent traceroute capacity was saturated.");
/// `probe.scheduling.waiting`.
pub static SCHEDULING_WAITING: Metric = gauge("probe.scheduling.waiting", "1", LANE, "Probe requests for work waiting now for a slot of this App server's probe scheduling limit - its queue depth - partitioned by lane.");
/// `probe.scheduling.running`.
pub static SCHEDULING_RUNNING: Metric = gauge("probe.scheduling.running", "1", LANE, "Probe requests for work running now under this App server's probe scheduling limit, partitioned by lane.");
/// `probe.scheduling.slot_wait`.
pub static SCHEDULING_SLOT_WAIT: Metric = histogram("probe.scheduling.slot_wait", "ms", LANE, PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS, "How long a probe's request for work waited for a slot of this App server's probe scheduling limit before it ran, partitioned by lane: work (monitors, network devices and the rest) or monitor-tests.");
/// `probe.scheduling.refused.count`.
pub static SCHEDULING_REFUSED_COUNT: Metric = counter("probe.scheduling.refused.count", "1", &["lane", "reason"], "Probe requests for work answered busy by this App server's probe scheduling limit, partitioned by lane and by reason: queue-full (the queue was full when it arrived) or waited-too-long. Nothing is lost: what it would have been handed stays due.");
/// `probe.scheduling.reconnect.count`.
pub static SCHEDULING_RECONNECT_COUNT: Metric = counter("probe.scheduling.reconnect.count", "1", LANE, "Answers to probe requests that asked the probe's connection to reconnect (Connection: close), because requests were waiting for one of this App server's probe scheduling slots, partitioned by lane. At most one an answer of a lane every 100 ms: the probes' next requests open new connections, which may go to an App server with room.");
/// `probe.dispatch.lag`.
pub static DISPATCH_LAG: Metric = histogram("probe.dispatch.lag", "ms", NONE, PROBE_LATENESS_BUCKETS_IN_MS, "How late each monitor was handed to its probe, past the moment its interval made it due. A value of a whole interval or more is a check that was skipped.");
/// `probe.monitor_test.wait`.
pub static MONITOR_TEST_WAIT: Metric = histogram("probe.monitor_test.wait", "ms", NONE, PROBE_LATENESS_BUCKETS_IN_MS, "How long each Test Monitor run waited, from the moment someone asked for it to the moment a probe was handed it.");

/// Every probe metric the Monitor OneUptime page lists, in its order.
pub static ALL: [&Metric; 36] = [
    &MONITOR_CHECK_COUNT,
    &MONITOR_CHECK_DURATION,
    &MONITOR_CHECK_OVERLAP_COUNT,
    &NETWORK_DEVICE_POLL_COUNT,
    &NETWORK_DEVICE_POLL_DURATION,
    &NETWORK_DEVICE_POLL_SLOTS_IN_USE,
    &NETWORK_DEVICE_POLL_SLOTS_CAPACITY,
    &NETWORK_DEVICE_POLL_SLOTS_WAITING,
    &CERTIFICATE_REVOCATION_CACHE_LOOKUP_COUNT,
    &CERTIFICATE_REVOCATION_CRL_CACHE_SIZE,
    &CERTIFICATE_REVOCATION_CRL_CACHE_BYTES,
    &INGEST_BATCH_COUNT,
    &INGEST_BATCH_DURATION,
    &INGEST_BATCH_SIZE,
    &INGEST_BATCH_BYTES,
    &INGEST_DROPPED_COUNT,
    &INGEST_QUEUE_SIZE,
    &INGEST_QUEUE_BYTES,
    &NETWORK_DEVICE_INGEST_BATCH_COUNT,
    &NETWORK_DEVICE_INGEST_BATCH_DURATION,
    &NETWORK_DEVICE_INGEST_BATCH_SIZE,
    &NETWORK_DEVICE_INGEST_BATCH_BYTES,
    &NETWORK_DEVICE_INGEST_DROPPED_COUNT,
    &NETWORK_DEVICE_INGEST_QUEUE_SIZE,
    &NETWORK_DEVICE_INGEST_QUEUE_BYTES,
    &SYNTHETIC_SLOTS_RUNNING,
    &SYNTHETIC_SLOTS_WAITING,
    &SYNTHETIC_REJECTED_COUNT,
    &TRACEROUTE_SKIPPED_COUNT,
    &SCHEDULING_WAITING,
    &SCHEDULING_RUNNING,
    &SCHEDULING_SLOT_WAIT,
    &SCHEDULING_REFUSED_COUNT,
    &SCHEDULING_RECONNECT_COUNT,
    &DISPATCH_LAG,
    &MONITOR_TEST_WAIT,
];

/// Those this release does not record: none. Each probe metric the page lists is recorded.
pub static NOT_RECORDED: [&Metric; 0] = [];
