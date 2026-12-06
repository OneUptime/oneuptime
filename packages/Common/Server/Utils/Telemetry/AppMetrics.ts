import Telemetry, {
  TelemetryCounter,
  TelemetryHistogram,
  TelemetryUpDownCounter,
} from "../Telemetry";
import type { Attributes, ObservableResult } from "@opentelemetry/api";

type TelemetryObservableResult = ObservableResult<Attributes>;

/**
 * Central catalog of metric instruments emitted by OneUptime services about
 * themselves (server-side observability of the OneUptime platform). All
 * instruments are lazy-created on first access and cached, so importing this
 * module from multiple call sites is safe.
 *
 * Naming follows OpenTelemetry semantic conventions where applicable, with a
 * `oneuptime.` prefix for application-specific signals.
 *
 * Cardinality rule: never attach high-cardinality identifiers (userId,
 * projectId, monitorId, requestId, raw URLs) to metric attributes — those
 * belong on traces and logs. Stick to bounded enums (method, status_code,
 * monitor type, queue name, channel, outcome).
 */
export default class AppMetrics {
  // -- HTTP server -------------------------------------------------------

  private static httpRequestCounter: TelemetryCounter | null = null;
  private static httpRequestDuration: TelemetryHistogram | null = null;
  private static httpRequestsInFlight: TelemetryUpDownCounter | null = null;
  private static httpRequestBodySize: TelemetryHistogram | null = null;
  private static httpResponseBodySize: TelemetryHistogram | null = null;

  public static readonly HTTP_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> = [
    5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000, 60000, 120000,
  ];

  public static readonly HTTP_BODY_SIZE_BUCKETS_IN_BYTES: ReadonlyArray<number> =
    [
      128, 512, 1024, 4096, 16384, 65536, 262144, 1048576, 4194304, 16777216,
      67108864,
    ];

  public static getHttpRequestCounter(): TelemetryCounter {
    if (!this.httpRequestCounter) {
      this.httpRequestCounter = Telemetry.getCounter({
        name: "http.server.request.count",
        description:
          "Number of HTTP requests handled by the server, partitioned by method, route and status class.",
        unit: "1",
      });
    }

    return this.httpRequestCounter;
  }

  public static getHttpRequestDuration(): TelemetryHistogram {
    if (!this.httpRequestDuration) {
      this.httpRequestDuration = Telemetry.getHistogram({
        name: "http.server.request.duration",
        description: "Duration of HTTP server requests.",
        unit: "ms",
        explicitBucketBoundaries: [...this.HTTP_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.httpRequestDuration;
  }

  public static getHttpRequestsInFlight(): TelemetryUpDownCounter {
    if (!this.httpRequestsInFlight) {
      this.httpRequestsInFlight = Telemetry.getGauge({
        name: "http.server.active_requests",
        description: "Number of HTTP requests currently being processed.",
        unit: "1",
      });
    }

    return this.httpRequestsInFlight;
  }

  public static getHttpRequestBodySize(): TelemetryHistogram {
    if (!this.httpRequestBodySize) {
      this.httpRequestBodySize = Telemetry.getHistogram({
        name: "http.server.request.body.size",
        description: "Size of HTTP server request bodies.",
        unit: "By",
        explicitBucketBoundaries: [...this.HTTP_BODY_SIZE_BUCKETS_IN_BYTES],
      });
    }

    return this.httpRequestBodySize;
  }

  public static getHttpResponseBodySize(): TelemetryHistogram {
    if (!this.httpResponseBodySize) {
      this.httpResponseBodySize = Telemetry.getHistogram({
        name: "http.server.response.body.size",
        description: "Size of HTTP server response bodies.",
        unit: "By",
        explicitBucketBoundaries: [...this.HTTP_BODY_SIZE_BUCKETS_IN_BYTES],
      });
    }

    return this.httpResponseBodySize;
  }

  // -- Worker / background jobs -----------------------------------------

  private static workerJobCounter: TelemetryCounter | null = null;
  private static workerJobDuration: TelemetryHistogram | null = null;
  private static workerJobsInFlight: TelemetryUpDownCounter | null = null;

  public static readonly WORKER_JOB_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [
      10, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000, 60000, 120000,
      300000, 600000,
    ];

  public static getWorkerJobCounter(): TelemetryCounter {
    if (!this.workerJobCounter) {
      this.workerJobCounter = Telemetry.getCounter({
        name: "worker.job.count",
        description:
          "Number of background worker jobs processed, partitioned by queue, job name and outcome.",
        unit: "1",
      });
    }

    return this.workerJobCounter;
  }

  public static getWorkerJobDuration(): TelemetryHistogram {
    if (!this.workerJobDuration) {
      this.workerJobDuration = Telemetry.getHistogram({
        name: "worker.job.duration",
        description: "Duration of background worker job execution.",
        unit: "ms",
        explicitBucketBoundaries: [...this.WORKER_JOB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.workerJobDuration;
  }

  public static getWorkerJobsInFlight(): TelemetryUpDownCounter {
    if (!this.workerJobsInFlight) {
      this.workerJobsInFlight = Telemetry.getGauge({
        name: "worker.job.active",
        description: "Number of worker jobs currently executing.",
        unit: "1",
      });
    }

    return this.workerJobsInFlight;
  }

  // -- Probe monitor checks ---------------------------------------------

  private static probeCheckCounter: TelemetryCounter | null = null;
  private static probeCheckOverlapCounter: TelemetryCounter | null = null;
  private static probeCheckDuration: TelemetryHistogram | null = null;
  private static probeNetworkDevicePollCounter: TelemetryCounter | null = null;
  private static probeNetworkDevicePollDuration: TelemetryHistogram | null =
    null;
  private static probeNetworkDevicePollSlotsGaugeRegistered: boolean = false;

  public static readonly PROBE_CHECK_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000, 60000, 120000];

  public static getProbeCheckCounter(): TelemetryCounter {
    if (!this.probeCheckCounter) {
      this.probeCheckCounter = Telemetry.getCounter({
        name: "probe.monitor.check.count",
        description:
          "Number of monitor checks executed by the probe, partitioned by monitor type and outcome.",
        unit: "1",
      });
    }

    return this.probeCheckCounter;
  }

  /*
   * Monitors handed out to the probe while a check of them was still
   * running (#12298), by monitor type and outcome: "deferred" - it waited
   * for that check to end - and "superseded" - a newer hand-out of it came
   * while it waited, and ran in its place.
   */
  public static getProbeCheckOverlapCounter(): TelemetryCounter {
    if (!this.probeCheckOverlapCounter) {
      this.probeCheckOverlapCounter = Telemetry.getCounter({
        name: "probe.monitor.check.overlap.count",
        description:
          "Number of monitors handed out to the probe while a check of them was still running, partitioned by monitor type and outcome (deferred, superseded).",
        unit: "1",
      });
    }

    return this.probeCheckOverlapCounter;
  }

  public static getProbeCheckDuration(): TelemetryHistogram {
    if (!this.probeCheckDuration) {
      this.probeCheckDuration = Telemetry.getHistogram({
        name: "probe.monitor.check.duration",
        description: "Duration of probe monitor checks.",
        unit: "ms",
        explicitBucketBoundaries: [...this.PROBE_CHECK_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.probeCheckDuration;
  }

  public static getProbeNetworkDevicePollCounter(): TelemetryCounter {
    if (!this.probeNetworkDevicePollCounter) {
      this.probeNetworkDevicePollCounter = Telemetry.getCounter({
        name: "probe.network_device.poll.count",
        description:
          "Number of network device polls executed by the probe, partitioned by poll mode (ping or snmp) and outcome.",
        unit: "1",
      });
    }

    return this.probeNetworkDevicePollCounter;
  }

  public static getProbeNetworkDevicePollDuration(): TelemetryHistogram {
    if (!this.probeNetworkDevicePollDuration) {
      this.probeNetworkDevicePollDuration = Telemetry.getHistogram({
        name: "probe.network_device.poll.duration",
        description: "Duration of network device polls executed by the probe.",
        unit: "ms",
        explicitBucketBoundaries: [...this.PROBE_CHECK_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.probeNetworkDevicePollDuration;
  }

  public static registerProbeNetworkDevicePollSlotsGauge(
    read: () => { inUse: number; capacity: number; waiting: number },
  ): void {
    if (
      this.probeNetworkDevicePollSlotsGaugeRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.probeNetworkDevicePollSlotsGaugeRegistered = true;

    Telemetry.getObservableGauge({
      name: "probe.network_device.poll.slots.in_use",
      description:
        "Number of network device poll concurrency slots currently in use on this probe.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().inUse);
      },
    });

    Telemetry.getObservableGauge({
      name: "probe.network_device.poll.slots.capacity",
      description:
        "Configured PROBE_NETWORK_DEVICE_POLL_CONCURRENCY capacity on this probe.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().capacity);
      },
    });

    Telemetry.getObservableGauge({
      name: "probe.network_device.poll.slots.waiting",
      description:
        "Number of network device poll fetchers or polls waiting for a free concurrency slot on this probe.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().waiting);
      },
    });
  }

  // -- Probe certificate revocation caches (#12306) ----------------------

  private static probeCertificateRevocationCacheCounter: TelemetryCounter | null =
    null;
  private static probeCrlCacheGaugesRegistered: boolean = false;

  /*
   * How each lookup of the probe's certificate revocation caches went, by
   * `cache` (ocsp, crl) and `result`: hit (answered from the cache), miss
   * (asked the issuer), not_modified (a CRL past its time that its server
   * said had not changed, kept without downloading it again) and joined
   * (waited for a lookup already under way). CRL misses that keep pace
   * with checks rather than with the CRLs the monitors use mean the CRLs do
   * not fit in PROBE_CRL_CACHE_MAX_MB.
   */
  public static getProbeCertificateRevocationCacheCounter(): TelemetryCounter {
    if (!this.probeCertificateRevocationCacheCounter) {
      this.probeCertificateRevocationCacheCounter = Telemetry.getCounter({
        name: "probe.certificate_revocation.cache.lookup.count",
        description:
          "Lookups of the probe's certificate revocation caches, partitioned by cache (ocsp, crl) and result (hit, miss, not_modified, joined).",
        unit: "1",
      });
    }

    return this.probeCertificateRevocationCacheCounter;
  }

  // The CRLs the probe keeps now, and the memory they take of PROBE_CRL_CACHE_MAX_MB.
  public static registerProbeCrlCacheGauges(
    read: () => { entries: number; bytes: number },
  ): void {
    if (
      this.probeCrlCacheGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.probeCrlCacheGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "probe.certificate_revocation.crl_cache.size",
      description:
        "Number of certificate revocation lists the probe keeps now, current or past their time.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().entries);
      },
    });

    Telemetry.getObservableGauge({
      name: "probe.certificate_revocation.crl_cache.bytes",
      description:
        "Memory the certificate revocation lists the probe keeps now take, counted against PROBE_CRL_CACHE_MAX_MB.",
      unit: "By",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().bytes);
      },
    });
  }

  // -- Notification delivery --------------------------------------------

  /*
   * What the platform's operator defines delivery SLOs on: how many records
   * trigger notifications, how each message handed to a provider went, how
   * long after its trigger an on-call page reached its provider, and how
   * late the notifications sent later went out. Every sender records
   * through NotificationDeliveryMetrics, which owns the attribute names and
   * their bounded values; read it before adding one.
   */

  private static notificationCounter: TelemetryCounter | null = null;
  private static notificationDuration: TelemetryHistogram | null = null;
  private static notificationTriggerCounter: TelemetryCounter | null = null;
  private static notificationTimeToSend: TelemetryHistogram | null = null;

  /*
   * A provider call can take a while: an SMTP server slow to answer, a
   * custom channel's service tried again. Up to two minutes, so the slow
   * end has buckets of its own.
   */
  public static readonly NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [
      5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000, 60000,
      120000,
    ];

  /*
   * From a quarter of a second to an hour: an SLO says "within 30 seconds"
   * or "within 5 minutes", and a page an hour late still needs a bucket
   * that says so.
   */
  public static readonly NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS: ReadonlyArray<number> =
    [
      250, 500, 1000, 2000, 5000, 10000, 15000, 30000, 60000, 120000, 300000,
      600000, 1800000, 3600000,
    ];

  public static getNotificationCounter(): TelemetryCounter {
    if (!this.notificationCounter) {
      this.notificationCounter = Telemetry.getCounter({
        name: "notification.send.count",
        description:
          "Number of notifications handed to a provider (Twilio, an SMS and call gateway, a mail service, Expo, a custom channel and the like), partitioned by channel, provider and outcome: success, failure, or not_sent when the project deliberately did not send it.",
        unit: "1",
      });
    }

    return this.notificationCounter;
  }

  public static getNotificationDuration(): TelemetryHistogram {
    if (!this.notificationDuration) {
      this.notificationDuration = Telemetry.getHistogram({
        name: "notification.send.duration",
        description:
          "Duration of notification dispatch calls to their provider, partitioned by channel, provider and outcome.",
        unit: "ms",
        explicitBucketBoundaries: [
          ...this.NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS,
        ],
      });
    }

    return this.notificationDuration;
  }

  public static getNotificationTriggerCounter(): TelemetryCounter {
    if (!this.notificationTriggerCounter) {
      this.notificationTriggerCounter = Telemetry.getCounter({
        name: "notification.trigger.count",
        description:
          "Number of records created that notify people - incidents, alerts and their episodes - partitioned by type, by whether a monitor or a person created them, and by the type of the monitor that triggered them.",
        unit: "1",
      });
    }

    return this.notificationTriggerCounter;
  }

  public static getNotificationTimeToSend(): TelemetryHistogram {
    if (!this.notificationTimeToSend) {
      this.notificationTimeToSend = Telemetry.getHistogram({
        name: "notification.time_to_send",
        description:
          "Time from an on-call page's trigger - the incident, alert or episode being created, or the page being started later - to its provider accepting the notification, for the notifications due as the page starts. Partitioned by channel and trigger type.",
        unit: "ms",
        explicitBucketBoundaries: [
          ...this.NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS,
        ],
      });
    }

    return this.notificationTimeToSend;
  }

  // -- Notifications sent later -------------------------------------------

  /*
   * How late the on-call notifications the on-call configuration sends
   * later went out: a person's rule that waits ("call me after 10
   * minutes"), a push repeated until acknowledged, a later escalation
   * level, the policy repeating. Workers that run once a minute send them,
   * and one that falls behind sends every one of them late - nothing else
   * shows that (issue #6646). Recorded through
   * NotificationDeliveryMetrics.recordSendLag, once per notification.
   */

  private static notificationSendLag: TelemetryHistogram | null = null;

  /*
   * From a second to an hour: a worker that keeps up sends within a minute
   * or so of the moment - its tick, and the provider taking the message -
   * so the edges around a minute are close together, for an SLO of
   * "within 90 seconds"; one that fell behind shows by how many minutes.
   */
  public static readonly NOTIFICATION_SEND_LAG_BUCKETS_IN_MS: ReadonlyArray<number> =
    [
      1000, 5000, 10000, 15000, 30000, 45000, 60000, 75000, 90000, 120000,
      180000, 300000, 600000, 1800000, 3600000,
    ];

  public static getNotificationSendLag(): TelemetryHistogram {
    if (!this.notificationSendLag) {
      this.notificationSendLag = Telemetry.getHistogram({
        name: "notification.send.lag",
        description:
          "Time from when an on-call notification sent later was due - a person's on-call rule that waits, a push repeated until acknowledged, a later escalation level, the policy repeating - to its provider accepting it: how far behind the workers that send them are. Partitioned by channel, schedule and trigger type.",
        unit: "ms",
        explicitBucketBoundaries: [...this.NOTIFICATION_SEND_LAG_BUCKETS_IN_MS],
      });
    }

    return this.notificationSendLag;
  }

  // -- Notification final statuses --------------------------------------

  /*
   * How a message the provider accepted ended, as the provider tells it
   * later - Twilio's status callbacks for SMS and calls, Expo's push
   * receipts, Meta's WhatsApp status webhooks - and how long after the
   * provider accepted it. Recorded through
   * NotificationDeliveryMetrics.recordDelivery, once per message.
   */

  private static notificationDeliveryCounter: TelemetryCounter | null = null;
  private static notificationDeliveryDuration: TelemetryHistogram | null = null;

  /*
   * From half a second to a day: most SMS reach a phone within seconds, a
   * call is answered or rings out within a minute, but a carrier holding an
   * SMS for a phone that is off reports it delivered or not hours later -
   * the slow end an operator chases has buckets of its own.
   */
  public static readonly NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [
      500, 1000, 2000, 5000, 10000, 15000, 30000, 60000, 120000, 300000, 600000,
      1800000, 3600000, 14400000, 86400000,
    ];

  public static getNotificationDeliveryCounter(): TelemetryCounter {
    if (!this.notificationDeliveryCounter) {
      this.notificationDeliveryCounter = Telemetry.getCounter({
        name: "notification.delivery.count",
        description:
          "Number of final delivery statuses providers reported for notifications they accepted - an SMS delivered, undelivered or failed, a call answered, not answered or failed, a push delivered, undelivered or failed, a WhatsApp message delivered or failed - partitioned by channel, provider and outcome. Each message is counted once.",
        unit: "1",
      });
    }

    return this.notificationDeliveryCounter;
  }

  public static getNotificationDeliveryDuration(): TelemetryHistogram {
    if (!this.notificationDeliveryDuration) {
      this.notificationDeliveryDuration = Telemetry.getHistogram({
        name: "notification.delivery.duration",
        description:
          "Time from a provider accepting a notification to its final status - an SMS or WhatsApp message delivered or not, a call picked up (to the moment it was answered) or ended unanswered - partitioned by channel, provider and outcome. Push receipts do not say when they were delivered and are not timed.",
        unit: "ms",
        explicitBucketBoundaries: [
          ...this.NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS,
        ],
      });
    }

    return this.notificationDeliveryDuration;
  }

  // -- On-call pages that never started -----------------------------------

  /*
   * A new incident, alert or episode pages each of its on-call policies by
   * starting a run of it (OnCallDutyPolicyService.executePolicy), and the
   * run's execution log is the one lasting record that it paged. A start
   * that fails - the database timing out, the policy deleted a moment
   * before - writes no log, so nothing else shows that nobody was paged by
   * that policy. Recorded through OnCallPolicyStartFailures, once per
   * policy, with bounded attributes only: the kind of record and whether
   * the policy paged as responders or observers. The record's and the
   * policy's ids are in the log line beside it.
   */

  private static onCallPolicyStartFailureCounter: TelemetryCounter | null =
    null;

  public static getOnCallPolicyStartFailureCounter(): TelemetryCounter {
    if (!this.onCallPolicyStartFailureCounter) {
      this.onCallPolicyStartFailureCounter = Telemetry.getCounter({
        name: "oneuptime.on_call.policy_start.failure.count",
        description:
          "Number of on-call policies a new incident, alert or episode was to page whose run could not be started, so the policy paged nobody about it. Partitioned by the kind of record and by whether the policy pages as responders or observers.",
        unit: "1",
      });
    }

    return this.onCallPolicyStartFailureCounter;
  }

  // -- Create chains a shutdown stopped -----------------------------------

  /*
   * What an incident's, alert's or episode's create sets off - its rules,
   * its pages, its channels - runs after the create has returned
   * (CreateChainsInFlight). A server shutting down waits for those still
   * running, for a bounded time; the ones still running when it gives up
   * are counted here, once each, and logged with their ids: their pages may
   * never have been sent.
   */

  private static createChainsUnfinishedAtShutdownCounter: TelemetryCounter | null =
    null;

  public static getCreateChainsUnfinishedAtShutdownCounter(): TelemetryCounter {
    if (!this.createChainsUnfinishedAtShutdownCounter) {
      this.createChainsUnfinishedAtShutdownCounter = Telemetry.getCounter({
        name: "oneuptime.create_chain.unfinished_at_shutdown.count",
        description:
          "Number of incident, alert and episode create chains (rules, on-call pages, workspace channels) still running when a shutting-down server stopped waiting for them, partitioned by the kind of record.",
        unit: "1",
      });
    }

    return this.createChainsUnfinishedAtShutdownCounter;
  }

  // -- Uncaught exceptions and unhandled rejections (#12922) --------------

  /*
   * ProcessFaults counts each one. After an uncaught exception the process
   * exits, so that count is mostly sent by the graceful shutdown's last
   * telemetry flush; the outcome says whether it exited ("exit"), kept
   * running ("kept_running": a lost connection's error, or
   * EXIT_ON_UNCAUGHT_EXCEPTION=false) or was already shutting down.
   */

  private static uncaughtExceptionCounter: TelemetryCounter | null = null;
  private static unhandledRejectionCounter: TelemetryCounter | null = null;

  public static getUncaughtExceptionCounter(): TelemetryCounter {
    if (!this.uncaughtExceptionCounter) {
      this.uncaughtExceptionCounter = Telemetry.getCounter({
        name: "oneuptime.process.uncaught_exception.count",
        description:
          "Number of uncaught exceptions in a OneUptime server process, partitioned by outcome (exit, kept_running, shutting_down).",
        unit: "1",
      });
    }

    return this.uncaughtExceptionCounter;
  }

  public static getUnhandledRejectionCounter(): TelemetryCounter {
    if (!this.unhandledRejectionCounter) {
      this.unhandledRejectionCounter = Telemetry.getCounter({
        name: "oneuptime.process.unhandled_rejection.count",
        description:
          "Number of promise rejections nothing handled in a OneUptime server process. The process keeps running unless EXIT_ON_UNHANDLED_REJECTION=true.",
        unit: "1",
      });
    }

    return this.unhandledRejectionCounter;
  }

  // -- Scheduled maintenance events the worker could not move -------------

  /*
   * Every minute the worker starts the scheduled maintenance events whose
   * start time has passed and ends those whose end time has. One event the
   * move fails for is logged with its id and project, counted here, and
   * tried again on the next run: the events after it are still moved.
   */

  private static scheduledMaintenanceStateChangeFailureCounter: TelemetryCounter | null =
    null;

  public static getScheduledMaintenanceStateChangeFailureCounter(): TelemetryCounter {
    if (!this.scheduledMaintenanceStateChangeFailureCounter) {
      this.scheduledMaintenanceStateChangeFailureCounter = Telemetry.getCounter(
        {
          name: "oneuptime.scheduled_maintenance.state_change.failure.count",
          description:
            "Number of scheduled maintenance events the worker could not move into their ongoing or ended state when their time came, partitioned by the state it was moving them to. Each is tried again on the next run.",
          unit: "1",
        },
      );
    }

    return this.scheduledMaintenanceStateChangeFailureCounter;
  }

  // -- Probe scheduling (issue #10819) ------------------------------------

  /*
   * How the App servers hand work to the probes: how long a probe's request
   * waited for a slot of the probe scheduling limit, how many were answered
   * busy, how late each monitor was handed out past its due time, and how
   * long each Test Monitor run waited for a probe. Recorded through
   * Probe/ProbeSchedulingMetrics, which owns the attributes: `lane` (work,
   * monitor-tests) and `reason` (queue-full, waited-too-long).
   */

  private static probeSchedulingSlotWait: TelemetryHistogram | null = null;
  private static probeSchedulingRefusedCounter: TelemetryCounter | null = null;
  private static probeSchedulingReconnectCounter: TelemetryCounter | null =
    null;
  private static probeDispatchLag: TelemetryHistogram | null = null;
  private static probeMonitorTestWait: TelemetryHistogram | null = null;
  private static probeSchedulingGaugesRegistered: boolean = false;

  // Up to the lane's wait limit (5 s), and past it for a slower one.
  public static readonly PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS: ReadonlyArray<number> =
    [1, 5, 10, 25, 50, 100, 250, 500, 1000, 2000, 5000, 10000, 30000];

  /*
   * From half a second to an hour: a probe that keeps up is handed a
   * monitor within seconds of it being due; one a whole interval late has
   * skipped a check.
   */
  public static readonly PROBE_LATENESS_BUCKETS_IN_MS: ReadonlyArray<number> = [
    500, 1000, 2000, 5000, 10000, 15000, 20000, 30000, 45000, 60000, 90000,
    120000, 300000, 600000, 1800000, 3600000,
  ];

  public static getProbeSchedulingSlotWait(): TelemetryHistogram {
    if (!this.probeSchedulingSlotWait) {
      this.probeSchedulingSlotWait = Telemetry.getHistogram({
        name: "probe.scheduling.slot_wait",
        description:
          "How long a probe's request for work waited for a slot of this App server's probe scheduling limit before it ran, partitioned by lane: work (monitors, network devices and the rest) or monitor-tests.",
        unit: "ms",
        explicitBucketBoundaries: [
          ...this.PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS,
        ],
      });
    }

    return this.probeSchedulingSlotWait;
  }

  public static getProbeSchedulingRefusedCounter(): TelemetryCounter {
    if (!this.probeSchedulingRefusedCounter) {
      this.probeSchedulingRefusedCounter = Telemetry.getCounter({
        name: "probe.scheduling.refused.count",
        description:
          "Probe requests for work answered busy by this App server's probe scheduling limit, partitioned by lane and by reason: queue-full (the queue was full when it arrived) or waited-too-long. Nothing is lost: what it would have been handed stays due.",
        unit: "1",
      });
    }

    return this.probeSchedulingRefusedCounter;
  }

  public static getProbeSchedulingReconnectCounter(): TelemetryCounter {
    if (!this.probeSchedulingReconnectCounter) {
      this.probeSchedulingReconnectCounter = Telemetry.getCounter({
        name: "probe.scheduling.reconnect.count",
        description:
          "Answers to probe requests that asked the probe's connection to reconnect (Connection: close), because requests were waiting for one of this App server's probe scheduling slots, partitioned by lane. At most one an answer of a lane every 100 ms: the probes' next requests open new connections, which may go to an App server with room.",
        unit: "1",
      });
    }

    return this.probeSchedulingReconnectCounter;
  }

  public static getProbeDispatchLag(): TelemetryHistogram {
    if (!this.probeDispatchLag) {
      this.probeDispatchLag = Telemetry.getHistogram({
        name: "probe.dispatch.lag",
        description:
          "How late each monitor was handed to its probe, past the moment its interval made it due. A value of a whole interval or more is a check that was skipped.",
        unit: "ms",
        explicitBucketBoundaries: [...this.PROBE_LATENESS_BUCKETS_IN_MS],
      });
    }

    return this.probeDispatchLag;
  }

  public static getProbeMonitorTestWait(): TelemetryHistogram {
    if (!this.probeMonitorTestWait) {
      this.probeMonitorTestWait = Telemetry.getHistogram({
        name: "probe.monitor_test.wait",
        description:
          "How long each Test Monitor run waited, from the moment someone asked for it to the moment a probe was handed it.",
        unit: "ms",
        explicitBucketBoundaries: [...this.PROBE_LATENESS_BUCKETS_IN_MS],
      });
    }

    return this.probeMonitorTestWait;
  }

  /*
   * The probe scheduling limit's requests running and waiting now, per lane,
   * observed at export time. Registered once, and only when OneUptime sends
   * its own metrics.
   */
  public static registerProbeSchedulingGauges(
    read: () => Array<{ lane: string; running: number; waiting: number }>,
  ): void {
    if (
      this.probeSchedulingGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.probeSchedulingGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "probe.scheduling.waiting",
      description:
        "Probe requests for work waiting now for a slot of this App server's probe scheduling limit - its queue depth - partitioned by lane.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        for (const lane of read()) {
          result.observe(lane.waiting, { lane: lane.lane });
        }
      },
    });

    Telemetry.getObservableGauge({
      name: "probe.scheduling.running",
      description:
        "Probe requests for work running now under this App server's probe scheduling limit, partitioned by lane.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        for (const lane of read()) {
          result.observe(lane.running, { lane: lane.lane });
        }
      },
    });
  }

  // -- OTLP / telemetry ingestion ---------------------------------------

  private static ingestCounter: TelemetryCounter | null = null;
  private static ingestDuration: TelemetryHistogram | null = null;
  private static ingestPayloadBytes: TelemetryHistogram | null = null;
  private static ingestBytesCounter: TelemetryCounter | null = null;
  private static ingestDecodedBytesCounter: TelemetryCounter | null = null;
  private static ingestDecodedSizeHistogram: TelemetryHistogram | null = null;
  private static ingestRecordsCounter: TelemetryCounter | null = null;
  private static ingestPersistedBytesCounter: TelemetryCounter | null = null;
  private static ingestPersistedRowsCounter: TelemetryCounter | null = null;
  private static ingestRejectedCounter: TelemetryCounter | null = null;
  private static mqttConnectionsActive: TelemetryUpDownCounter | null = null;

  public static readonly INGEST_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [1, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000, 60000];

  /*
   * OTLP/compatible payloads range from tiny 256-byte pings up to 64 MiB
   * compressed/decompressed batches. Without explicit boundaries, OTel's
   * default buckets top out at 10,000 bytes (~10 KB), collapsing virtually
   * every production batch into the +Inf overflow bucket.
   */
  public static readonly INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES: ReadonlyArray<number> =
    [
      256, 1024, 4096, 16384, 65536, 262144, 1048576, 4194304, 16777216,
      67108864,
    ];

  public static readonly FANIN_BATCH_ROWS_BUCKETS: ReadonlyArray<number> = [
    1, 10, 50, 100, 500, 1000, 2500, 5000, 10000, 25000, 50000, 100000,
  ];

  public static getIngestCounter(): TelemetryCounter {
    if (!this.ingestCounter) {
      this.ingestCounter = Telemetry.getCounter({
        name: "telemetry.ingest.request.count",
        description:
          "Number of telemetry ingestion requests received, partitioned by signal, surface and outcome.",
        unit: "1",
      });
    }

    return this.ingestCounter;
  }

  public static getIngestDuration(): TelemetryHistogram {
    if (!this.ingestDuration) {
      this.ingestDuration = Telemetry.getHistogram({
        name: "telemetry.ingest.request.duration",
        description: "Duration of telemetry ingestion request handling.",
        unit: "ms",
        explicitBucketBoundaries: [...this.INGEST_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.ingestDuration;
  }

  public static getIngestPayloadBytes(): TelemetryHistogram {
    if (!this.ingestPayloadBytes) {
      this.ingestPayloadBytes = Telemetry.getHistogram({
        name: "telemetry.ingest.request.payload.size",
        description:
          "Size of telemetry ingestion request payloads as received, before decompression.",
        unit: "By",
        explicitBucketBoundaries: [
          ...this.INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
        ],
      });
    }

    return this.ingestPayloadBytes;
  }

  public static getIngestBytesCounter(): TelemetryCounter {
    if (!this.ingestBytesCounter) {
      this.ingestBytesCounter = Telemetry.getCounter({
        name: "telemetry.ingest.bytes",
        description:
          "Total bytes of telemetry payloads received at ingestion endpoints, before decompression, partitioned by signal and surface.",
        unit: "By",
      });
    }

    return this.ingestBytesCounter;
  }

  public static getIngestDecodedBytesCounter(): TelemetryCounter {
    if (!this.ingestDecodedBytesCounter) {
      this.ingestDecodedBytesCounter = Telemetry.getCounter({
        name: "telemetry.ingest.decoded.bytes",
        description:
          "Total decompressed/decoded telemetry payload bytes processed by ingestion workers, partitioned by signal.",
        unit: "By",
      });
    }

    return this.ingestDecodedBytesCounter;
  }

  public static getIngestDecodedSizeHistogram(): TelemetryHistogram {
    if (!this.ingestDecodedSizeHistogram) {
      this.ingestDecodedSizeHistogram = Telemetry.getHistogram({
        name: "telemetry.ingest.decoded.size",
        description:
          "Distribution of decompressed/decoded telemetry payload sizes processed by ingestion workers, partitioned by signal.",
        unit: "By",
        explicitBucketBoundaries: [
          ...this.INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
        ],
      });
    }

    return this.ingestDecodedSizeHistogram;
  }

  public static getIngestRecordsCounter(): TelemetryCounter {
    if (!this.ingestRecordsCounter) {
      this.ingestRecordsCounter = Telemetry.getCounter({
        name: "telemetry.ingest.records",
        description:
          "Total number of telemetry records (logs, spans, metrics, profiles, exceptions, events, replay chunks) processed during ingestion, partitioned by signal.",
        unit: "1",
      });
    }

    return this.ingestRecordsCounter;
  }

  public static getIngestPersistedBytesCounter(): TelemetryCounter {
    if (!this.ingestPersistedBytesCounter) {
      this.ingestPersistedBytesCounter = Telemetry.getCounter({
        name: "telemetry.ingest.persisted.bytes",
        description:
          "Total encoded bytes persisted to ClickHouse during telemetry ingestion, partitioned by table.",
        unit: "By",
      });
    }

    return this.ingestPersistedBytesCounter;
  }

  public static getIngestPersistedRowsCounter(): TelemetryCounter {
    if (!this.ingestPersistedRowsCounter) {
      this.ingestPersistedRowsCounter = Telemetry.getCounter({
        name: "telemetry.ingest.persisted.rows",
        description:
          "Total rows persisted to ClickHouse during telemetry ingestion, partitioned by table.",
        unit: "1",
      });
    }

    return this.ingestPersistedRowsCounter;
  }

  public static getIngestRejectedCounter(): TelemetryCounter {
    if (!this.ingestRejectedCounter) {
      this.ingestRejectedCounter = Telemetry.getCounter({
        name: "telemetry.ingest.rejected.count",
        description:
          "Number of telemetry ingestion requests or batches rejected, shed, or dropped before persistence, partitioned by signal, surface and reason.",
        unit: "1",
      });
    }

    return this.ingestRejectedCounter;
  }

  public static getMqttConnectionsActive(): TelemetryUpDownCounter {
    if (!this.mqttConnectionsActive) {
      this.mqttConnectionsActive = Telemetry.getGauge({
        name: "oneuptime.telemetry.mqtt.active_connections",
        description:
          "Number of active MQTT telemetry client connections on this pod.",
        unit: "1",
      });
    }

    return this.mqttConnectionsActive;
  }

  // -- Telemetry fan-in writer, writer tier, body store & decode budget ---

  private static fanInFlushCounter: TelemetryCounter | null = null;
  private static fanInFlushDuration: TelemetryHistogram | null = null;
  private static fanInBatchRows: TelemetryHistogram | null = null;
  private static fanInBatchBytes: TelemetryHistogram | null = null;
  private static fanInRetryCounter: TelemetryCounter | null = null;
  private static fanInTooManyPartitionsRowsCounter: TelemetryCounter | null =
    null;
  private static fanInGaugesRegistered: boolean = false;

  private static telemetryWriterShedCounter: TelemetryCounter | null = null;
  private static telemetryWriterRequestCounter: TelemetryCounter | null = null;
  private static telemetryWriterRequestDuration: TelemetryHistogram | null =
    null;
  private static telemetryWriterForwardBytesCounter: TelemetryCounter | null =
    null;
  private static telemetryWriterForwardSplitsCounter: TelemetryCounter | null =
    null;
  private static telemetryWriterGaugesRegistered: boolean = false;

  private static telemetryBodyStoreOperationCounter: TelemetryCounter | null =
    null;
  private static telemetryBodyStoreOperationDuration: TelemetryHistogram | null =
    null;
  private static telemetryBodyStoreBytesCounter: TelemetryCounter | null = null;

  private static decodeBudgetWaitDuration: TelemetryHistogram | null = null;
  private static decodeBudgetGaugesRegistered: boolean = false;

  public static getFanInFlushCounter(): TelemetryCounter {
    if (!this.fanInFlushCounter) {
      this.fanInFlushCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.fanin.flush.count",
        description:
          "Number of ClickHouse batch flushes executed by TelemetryFanInWriter, partitioned by table and outcome.",
        unit: "1",
      });
    }

    return this.fanInFlushCounter;
  }

  public static getFanInFlushDuration(): TelemetryHistogram {
    if (!this.fanInFlushDuration) {
      this.fanInFlushDuration = Telemetry.getHistogram({
        name: "oneuptime.telemetry.fanin.flush.duration",
        description:
          "Duration of TelemetryFanInWriter batch flushes to ClickHouse or telemetry-writer, partitioned by table and outcome.",
        unit: "ms",
        explicitBucketBoundaries: [...this.INGEST_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.fanInFlushDuration;
  }

  public static getFanInBatchRows(): TelemetryHistogram {
    if (!this.fanInBatchRows) {
      this.fanInBatchRows = Telemetry.getHistogram({
        name: "oneuptime.telemetry.fanin.batch.rows",
        description:
          "Number of rows per TelemetryFanInWriter batch flush, partitioned by table.",
        unit: "1",
        explicitBucketBoundaries: [...this.FANIN_BATCH_ROWS_BUCKETS],
      });
    }

    return this.fanInBatchRows;
  }

  public static getFanInBatchBytes(): TelemetryHistogram {
    if (!this.fanInBatchBytes) {
      this.fanInBatchBytes = Telemetry.getHistogram({
        name: "oneuptime.telemetry.fanin.batch.bytes",
        description:
          "Estimated JSON byte size per TelemetryFanInWriter batch flush, partitioned by table.",
        unit: "By",
        explicitBucketBoundaries: [
          ...this.INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
        ],
      });
    }

    return this.fanInBatchBytes;
  }

  public static getFanInRetryCounter(): TelemetryCounter {
    if (!this.fanInRetryCounter) {
      this.fanInRetryCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.fanin.retry.count",
        description:
          "Number of transient insert retries in TelemetryFanInWriter, partitioned by table.",
        unit: "1",
      });
    }

    return this.fanInRetryCounter;
  }

  /*
   * Rows of inserts ClickHouse refused for their flush's rows falling in too
   * many partitions - days of event time, as a back-fill's do - and that the
   * fan-in writer inserted again on their own, synchronously (#12221).
   */
  public static getFanInTooManyPartitionsRowsCounter(): TelemetryCounter {
    if (!this.fanInTooManyPartitionsRowsCounter) {
      this.fanInTooManyPartitionsRowsCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.fanin.too_many_partitions.rows",
        description:
          "Rows of inserts ClickHouse refused for falling in too many partitions, inserted again synchronously by TelemetryFanInWriter, partitioned by table.",
        unit: "1",
      });
    }

    return this.fanInTooManyPartitionsRowsCounter;
  }

  public static registerFanInGauges(
    read: () => {
      pendingRows: number;
      pendingBytes: number;
      activeInserts: number;
      capacityWaiters: number;
      perTable: Array<{ table: string; bufferedRows: number }>;
    },
  ): void {
    if (
      this.fanInGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.fanInGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.fanin.buffered_rows",
      description:
        "Rows currently buffered in TelemetryFanInWriter waiting for batch flush, partitioned by table.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        for (const item of read().perTable) {
          result.observe(item.bufferedRows, {
            "db.collection.name": item.table,
          });
        }
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.fanin.pending_bytes",
      description:
        "Total estimated bytes currently buffered or in flight in TelemetryFanInWriter.",
      unit: "By",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().pendingBytes);
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.fanin.active_inserts",
      description:
        "Number of ClickHouse batch inserts currently in flight in TelemetryFanInWriter.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().activeInserts);
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.fanin.capacity_waiters",
      description:
        "Number of TelemetryFanInWriter submissions currently blocked waiting for buffer capacity.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().capacityWaiters);
      },
    });
  }

  public static getTelemetryWriterShedCounter(): TelemetryCounter {
    if (!this.telemetryWriterShedCounter) {
      this.telemetryWriterShedCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.writer.shed.count",
        description:
          "Number of insert requests shed with 429 by the telemetry-writer admission gate.",
        unit: "1",
      });
    }

    return this.telemetryWriterShedCounter;
  }

  public static getTelemetryWriterRequestCounter(): TelemetryCounter {
    if (!this.telemetryWriterRequestCounter) {
      this.telemetryWriterRequestCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.writer.request.count",
        description:
          "Number of internal telemetry-writer insert requests handled, partitioned by table and outcome.",
        unit: "1",
      });
    }

    return this.telemetryWriterRequestCounter;
  }

  public static getTelemetryWriterRequestDuration(): TelemetryHistogram {
    if (!this.telemetryWriterRequestDuration) {
      this.telemetryWriterRequestDuration = Telemetry.getHistogram({
        name: "oneuptime.telemetry.writer.request.duration",
        description:
          "Duration of internal telemetry-writer insert request handling, partitioned by table and outcome.",
        unit: "ms",
        explicitBucketBoundaries: [...this.INGEST_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.telemetryWriterRequestDuration;
  }

  public static getTelemetryWriterForwardBytesCounter(): TelemetryCounter {
    if (!this.telemetryWriterForwardBytesCounter) {
      this.telemetryWriterForwardBytesCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.writer.forward.bytes",
        description:
          "Total bytes forwarded from worker pods to the telemetry-writer tier, partitioned by table and encoding (raw or gzip).",
        unit: "By",
      });
    }

    return this.telemetryWriterForwardBytesCounter;
  }

  public static getTelemetryWriterForwardSplitsCounter(): TelemetryCounter {
    if (!this.telemetryWriterForwardSplitsCounter) {
      this.telemetryWriterForwardSplitsCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.writer.forward.splits.count",
        description:
          "Number of oversized telemetry-writer batches split in half before forwarding, partitioned by table.",
        unit: "1",
      });
    }

    return this.telemetryWriterForwardSplitsCounter;
  }

  public static registerTelemetryWriterGauges(
    read: () => { inflight: number; inflightBytes: number },
  ): void {
    if (
      this.telemetryWriterGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.telemetryWriterGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.writer.inflight",
      description:
        "Number of insert requests currently in flight on this telemetry-writer pod.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().inflight);
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.writer.inflight_bytes",
      description:
        "Estimated bytes currently in flight on this telemetry-writer pod.",
      unit: "By",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().inflightBytes);
      },
    });
  }

  public static getTelemetryBodyStoreOperationCounter(): TelemetryCounter {
    if (!this.telemetryBodyStoreOperationCounter) {
      this.telemetryBodyStoreOperationCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.body_store.operation.count",
        description:
          "Number of TelemetryBodyStore operations (store, read, delete), partitioned by operation and outcome.",
        unit: "1",
      });
    }

    return this.telemetryBodyStoreOperationCounter;
  }

  public static getTelemetryBodyStoreOperationDuration(): TelemetryHistogram {
    if (!this.telemetryBodyStoreOperationDuration) {
      this.telemetryBodyStoreOperationDuration = Telemetry.getHistogram({
        name: "oneuptime.telemetry.body_store.operation.duration",
        description:
          "Duration of TelemetryBodyStore operations (store, read, delete).",
        unit: "ms",
        explicitBucketBoundaries: [...this.INGEST_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.telemetryBodyStoreOperationDuration;
  }

  public static getTelemetryBodyStoreBytesCounter(): TelemetryCounter {
    if (!this.telemetryBodyStoreBytesCounter) {
      this.telemetryBodyStoreBytesCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.body_store.bytes",
        description:
          "Total payload bytes stored in or read from TelemetryBodyStore, partitioned by operation (store, read). compress_in and compress_out are an uncompressed body's bytes before and after the queue zstd-codes it for the store.",
        unit: "By",
      });
    }

    return this.telemetryBodyStoreBytesCounter;
  }

  public static getDecodeBudgetWaitDuration(): TelemetryHistogram {
    if (!this.decodeBudgetWaitDuration) {
      this.decodeBudgetWaitDuration = Telemetry.getHistogram({
        name: "oneuptime.telemetry.decode_budget.wait.duration",
        description:
          "Time worker jobs waited for memory admission in TelemetryDecodeByteBudget.",
        unit: "ms",
        explicitBucketBoundaries: [...this.INGEST_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.decodeBudgetWaitDuration;
  }

  public static registerDecodeBudgetGauges(
    read: () => { inFlightBytes: number; waitingCount: number },
  ): void {
    if (
      this.decodeBudgetGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.decodeBudgetGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.decode_budget.inflight_bytes",
      description:
        "Bytes currently leased by active telemetry payload decodes on this worker.",
      unit: "By",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().inFlightBytes);
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.telemetry.decode_budget.waiting",
      description:
        "Number of telemetry decode jobs currently waiting for decode byte budget.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().waitingCount);
      },
    });
  }

  // -- Telemetry discarded by project drop filters -----------------------

  private static ingestDroppedCounter: TelemetryCounter | null = null;

  /*
   * Records telemetry a project's own drop filters discarded at ingest.
   *
   * Before this existed, a drop filter deleted records with no trace
   * anywhere — no log line, no metric, no counter — so "my logs are
   * missing" tickets could not be distinguished from a broken pipeline
   * without reading the customer's filter rows by hand.
   *
   * Attributes carry `oneuptime.project.id` and `oneuptime.drop_filter.id`
   * on purpose: without them the counter says only "something dropped
   * telemetry", which is exactly the unanswerable state this replaces.
   * Cardinality stays bounded — projects times a handful of filters each,
   * and only projects that configured a filter ever emit a point.
   */
  public static getIngestDroppedCounter(): TelemetryCounter {
    if (!this.ingestDroppedCounter) {
      this.ingestDroppedCounter = Telemetry.getCounter({
        name: "oneuptime.telemetry.ingest.dropped.count",
        description:
          "Number of telemetry records discarded by a project's drop filters, partitioned by signal, action, project and filter.",
        unit: "1",
      });
    }

    return this.ingestDroppedCounter;
  }

  // -- Security Events' address vault (#10395) ---------------------------

  /*
   * The bounded attributes the vault's write counter carries: the signal
   * whose ingest wrote (log or trace) and how the write ended - written,
   * failed (ClickHouse refused it), or skipped (too many writes were in
   * flight). Never a project, a token or an address.
   */
  public static readonly ADDRESS_VAULT_SIGNAL_ATTRIBUTE: string =
    "oneuptime.telemetry.signal";
  public static readonly ADDRESS_VAULT_OUTCOME_ATTRIBUTE: string =
    "oneuptime.security.address_vault.outcome";

  private static addressVaultWriteCounter: TelemetryCounter | null = null;

  /*
   * Addresses ingest handed Security Events' address vault, counted by how
   * the write ended. A failed or skipped write never fails or delays the
   * batch, whose records keep the token: the only loss is that Security
   * Events cannot name those addresses, so this is where it shows.
   */
  public static getAddressVaultWriteCounter(): TelemetryCounter {
    if (!this.addressVaultWriteCounter) {
      this.addressVaultWriteCounter = Telemetry.getCounter({
        name: "oneuptime.security.address_vault.write.count",
        description:
          "Addresses an IP Address Hash scrub rule hid that ingest wrote to Security Events' address vault, partitioned by signal and outcome (written, failed, skipped).",
        unit: "1",
      });
    }

    return this.addressVaultWriteCounter;
  }

  // -- Security Events' user vault (#10632) -----------------------------

  /*
   * The bounded attributes the user vault's write counter carries, as the
   * address vault's: the signal whose ingest wrote (log or trace) and how
   * the write ended. Never a project, a token or a user.
   */
  public static readonly USER_VAULT_OUTCOME_ATTRIBUTE: string =
    "oneuptime.security.user_vault.outcome";

  private static userVaultWriteCounter: TelemetryCounter | null = null;

  /*
   * Users ingest handed Security Events' user vault, counted by how the
   * write ended. A failed or skipped write never fails or delays the
   * batch, whose records keep the token: the only loss is that Security
   * Events cannot name those users, so this is where it shows. A refused
   * one is a person erased from the vault on request (#10908), whose token
   * the vault never keeps again.
   */
  public static getUserVaultWriteCounter(): TelemetryCounter {
    if (!this.userVaultWriteCounter) {
      this.userVaultWriteCounter = Telemetry.getCounter({
        name: "oneuptime.security.user_vault.write.count",
        description:
          "Users a Hash scrub rule hid that ingest wrote to Security Events' user vault, partitioned by signal and outcome (written, failed, skipped, refused).",
        unit: "1",
      });
    }

    return this.userVaultWriteCounter;
  }

  // -- Live updates: who could read a record before a write -------------

  /*
   * The bounded attributes these carry: the table (one of the few that
   * announce their changes, such as Incident or Monitor), the kind of write
   * (Update or Delete) and, for a decision that was made, how it ended
   * (RealtimeMetrics). Never a record, a project or a person: those belong
   * on traces and logs.
   */
  public static readonly REALTIME_TABLE_ATTRIBUTE: string =
    "oneuptime.realtime.table";
  public static readonly REALTIME_EVENT_TYPE_ATTRIBUTE: string =
    "oneuptime.realtime.event_type";
  public static readonly REALTIME_OUTCOME_ATTRIBUTE: string =
    "oneuptime.realtime.outcome";
  // How a live updates connection came: websocket, polling, or upgraded (#12976).
  public static readonly REALTIME_TRANSPORT_ATTRIBUTE: string =
    "oneuptime.realtime.transport";

  private static realtimeBeforeWriteDecisionDuration: TelemetryHistogram | null =
    null;
  private static realtimeBeforeWriteDecisionsSkipped: TelemetryCounter | null =
    null;

  /*
   * How long a write waited, before it was made, to learn who could read the
   * records it changes or deletes (Realtime.snapshotReadAccess): who listens,
   * on this server and - asked over the cluster - on every other App server,
   * and which of those records each of them may read. At most
   * Realtime.BEFORE_WRITE_DECISION_TIMEOUT_IN_MS, past which the write goes
   * ahead without it.
   */
  public static getRealtimeBeforeWriteDecisionDuration(): TelemetryHistogram {
    if (!this.realtimeBeforeWriteDecisionDuration) {
      this.realtimeBeforeWriteDecisionDuration = Telemetry.getHistogram({
        name: "oneuptime.realtime.before_write.decision.duration",
        description:
          "Time a write waited, before it was made, to learn who could read the records it changes or deletes, partitioned by table, kind of write and outcome.",
        unit: "ms",
        explicitBucketBoundaries: [
          1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2000, 5000,
        ],
      });
    }

    return this.realtimeBeforeWriteDecisionDuration;
  }

  /*
   * The decisions a write did not wait for: an update that names no column
   * any read is narrowed by - a monitor's status, an incident's state -
   * cannot take a record away from anyone, so nobody is asked who listens
   * (#8964). One per project of the records written, as each would have
   * been one decision.
   */
  public static getRealtimeBeforeWriteDecisionsSkipped(): TelemetryCounter {
    if (!this.realtimeBeforeWriteDecisionsSkipped) {
      this.realtimeBeforeWriteDecisionsSkipped = Telemetry.getCounter({
        name: "oneuptime.realtime.before_write.decision.skipped.count",
        description:
          "Decisions of who could read a record before a write that were not made, because no read is narrowed by the columns the write names, partitioned by table and kind of write.",
        unit: "1",
      });
    }

    return this.realtimeBeforeWriteDecisionsSkipped;
  }

  // -- On-call calendar feeds -------------------------------------------

  /*
   * The one bounded attribute these carry: which kind of feed was rendered.
   * "user" (personal), "schedule" (one schedule, shared link) or "project"
   * (every schedule in a project). Never the token, the user or the project
   * id -- those are unbounded and belong on traces and logs.
   */
  public static readonly ON_CALL_CALENDAR_FEED_KIND_ATTRIBUTE: string =
    "oneuptime.oncall_calendar.feed_kind";

  private static onCallCalendarRenderDuration: TelemetryHistogram | null = null;
  private static onCallCalendarRenderEvents: TelemetryHistogram | null = null;

  public static readonly ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000, 60000];

  public static readonly ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS: ReadonlyArray<number> =
    [1, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000];

  /*
   * Wall-clock time to materialise the shifts and serialise a feed body, on a
   * cache miss. Rendering expands every layer of every candidate schedule
   * across a window of up to 180 days, so this is the number that says whether
   * the render cap and the schedule-level cache are doing their job.
   */
  public static getOnCallCalendarRenderDuration(): TelemetryHistogram {
    if (!this.onCallCalendarRenderDuration) {
      this.onCallCalendarRenderDuration = Telemetry.getHistogram({
        name: "oncall_calendar_render_duration_ms",
        description:
          "Time taken to render an on-call calendar feed body on a cache miss, partitioned by feed kind.",
        unit: "ms",
        explicitBucketBoundaries: [
          ...this.ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS,
        ],
      });
    }

    return this.onCallCalendarRenderDuration;
  }

  /*
   * How many VEVENTs a rendered feed carried. Distribution matters more than
   * the total: a fat tail near MAX_EVENTS means windows are being shrunk to
   * fit and subscribers are losing the far end of their calendar.
   */
  public static getOnCallCalendarRenderEvents(): TelemetryHistogram {
    if (!this.onCallCalendarRenderEvents) {
      this.onCallCalendarRenderEvents = Telemetry.getHistogram({
        name: "oncall_calendar_render_events",
        description:
          "Number of calendar events in a rendered on-call calendar feed, partitioned by feed kind.",
        unit: "1",
        explicitBucketBoundaries: [
          ...this.ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS,
        ],
      });
    }

    return this.onCallCalendarRenderEvents;
  }

  // -- Datastore clients (Postgres, ClickHouse, Redis) ------------------

  private static dbOperationCounter: TelemetryCounter | null = null;
  private static dbOperationDuration: TelemetryHistogram | null = null;
  private static dbErrorCounter: TelemetryCounter | null = null;
  private static dbSlowQueryCounter: TelemetryCounter | null = null;
  private static dbLockContentionCounter: TelemetryCounter | null = null;
  private static dbTimeoutCounter: TelemetryCounter | null = null;
  private static dbReadReplicaRoutingCounter: TelemetryCounter | null = null;
  private static postgresPoolGaugesRegistered: boolean = false;
  private static queueJobConnectionGaugesRegistered: boolean = false;

  public static readonly DB_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> = [
    0.5, 1, 2.5, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000,
    60000,
  ];

  public static getDbOperationCounter(): TelemetryCounter {
    if (!this.dbOperationCounter) {
      this.dbOperationCounter = Telemetry.getCounter({
        name: "db.client.operation.count",
        description:
          "Number of datastore operations executed against OneUptime's own Postgres, ClickHouse, and Redis instances, partitioned by system, operation, pool role, and outcome.",
        unit: "1",
      });
    }

    return this.dbOperationCounter;
  }

  public static getDbOperationDuration(): TelemetryHistogram {
    if (!this.dbOperationDuration) {
      this.dbOperationDuration = Telemetry.getHistogram({
        name: "db.client.operation.duration",
        description:
          "Duration of datastore operations executed against OneUptime's own Postgres, ClickHouse, and Redis instances.",
        unit: "ms",
        explicitBucketBoundaries: [...this.DB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.dbOperationDuration;
  }

  public static getDbErrorCounter(): TelemetryCounter {
    if (!this.dbErrorCounter) {
      this.dbErrorCounter = Telemetry.getCounter({
        name: "db.client.error.count",
        description:
          "Number of failed datastore operations or pool errors, partitioned by system, operation, pool role, and error type.",
        unit: "1",
      });
    }

    return this.dbErrorCounter;
  }

  public static getDbSlowQueryCounter(): TelemetryCounter {
    if (!this.dbSlowQueryCounter) {
      this.dbSlowQueryCounter = Telemetry.getCounter({
        name: "db.client.slow_query.count",
        description:
          "Number of slow database queries exceeding the configured threshold, partitioned by system and cause (database or event_loop).",
        unit: "1",
      });
    }

    return this.dbSlowQueryCounter;
  }

  public static getDbLockContentionCounter(): TelemetryCounter {
    if (!this.dbLockContentionCounter) {
      this.dbLockContentionCounter = Telemetry.getCounter({
        name: "db.client.lock_contention.count",
        description:
          "Number of Postgres lock_not_available (55P03) or deadlock_detected (40P01) errors encountered.",
        unit: "1",
      });
    }

    return this.dbLockContentionCounter;
  }

  public static getDbTimeoutCounter(): TelemetryCounter {
    if (!this.dbTimeoutCounter) {
      this.dbTimeoutCounter = Telemetry.getCounter({
        name: "db.client.timeout.count",
        description:
          "Number of datastore query or connection-acquire timeouts, partitioned by system and reason.",
        unit: "1",
      });
    }

    return this.dbTimeoutCounter;
  }

  /*
   * The API's reads the Postgres read replica could serve, by where each
   * went (ReadReplicaRouting, #12186): `outcome` is `replica`, or why the
   * primary served it - a write in the read-your-writes window
   * (`primary_recent_write`), a replica too far behind or cut off
   * (`primary_replica_behind`), or marks Valkey could not answer for
   * (`primary_marks_unavailable`). Only installs with a read replica count.
   */
  public static getDbReadReplicaRoutingCounter(): TelemetryCounter {
    if (!this.dbReadReplicaRoutingCounter) {
      this.dbReadReplicaRoutingCounter = Telemetry.getCounter({
        name: "oneuptime.db.read_replica.read.count",
        description:
          "Number of API reads the Postgres read replica could serve, partitioned by outcome: served by the replica, or kept on the primary by a recent write, a lagging replica or unavailable marks.",
        unit: "1",
      });
    }

    return this.dbReadReplicaRoutingCounter;
  }

  public static registerPostgresPoolGauges(
    read: () => Array<{
      role: "primary" | "replica";
      total: number;
      idle: number;
      waiting: number;
    }>,
  ): void {
    if (
      this.postgresPoolGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.postgresPoolGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "db.client.connection.count",
      description:
        "Number of Postgres pool connections by role (primary or replica) and state (used, idle, pending).",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        for (const pool of read()) {
          const used: number = Math.max(0, pool.total - pool.idle);
          result.observe(used, {
            "db.system.name": "postgresql",
            "db.pool.role": pool.role,
            state: "used",
          });
          result.observe(pool.idle, {
            "db.system.name": "postgresql",
            "db.pool.role": pool.role,
            state: "idle",
          });
          result.observe(pool.waiting, {
            "db.system.name": "postgresql",
            "db.pool.role": pool.role,
            state: "pending",
          });
        }
      },
    });
  }

  public static registerQueueJobConnectionGauges(
    read: () => { running: number; waiting: number },
  ): void {
    if (
      this.queueJobConnectionGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.queueJobConnectionGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "oneuptime.db.queue_job_connections.running",
      description:
        "Number of Postgres connections currently held by background queue jobs under the QueueJobConnections share limit.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().running);
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.db.queue_job_connections.waiting",
      description:
        "Number of background queue jobs currently waiting for a Postgres connection slot under QueueJobConnections.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().waiting);
      },
    });
  }

  // -- Redis lifecycle & caches -----------------------------------------

  private static redisReconnectCounter: TelemetryCounter | null = null;
  private static redisConnectionGaugeRegistered: boolean = false;
  private static cacheRequestCounter: TelemetryCounter | null = null;
  private static cacheEvictionCounter: TelemetryCounter | null = null;
  private static ruleSetCacheGenerationCounter: TelemetryCounter | null = null;

  public static getRedisReconnectCounter(): TelemetryCounter {
    if (!this.redisReconnectCounter) {
      this.redisReconnectCounter = Telemetry.getCounter({
        name: "oneuptime.redis.reconnect.count",
        description:
          "Number of Valkey/Redis reconnect attempts, partitioned by client role (primary, bullmq, bullmq-fail-fast or job-data).",
        unit: "1",
      });
    }

    return this.redisReconnectCounter;
  }

  public static registerRedisConnectionGauge(
    read: () => Array<{ client: string; connected: number }>,
  ): void {
    if (
      this.redisConnectionGaugeRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.redisConnectionGaugeRegistered = true;

    Telemetry.getObservableGauge({
      name: "oneuptime.redis.connected",
      description:
        "Whether the Valkey/Redis client is in the ready state (1 = connected, 0 = disconnected), partitioned by client role.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        for (const entry of read()) {
          result.observe(entry.connected, { "redis.client": entry.client });
        }
      },
    });
  }

  public static getCacheRequestCounter(): TelemetryCounter {
    if (!this.cacheRequestCounter) {
      this.cacheRequestCounter = Telemetry.getCounter({
        name: "oneuptime.cache.request.count",
        description:
          "Number of cache lookups, partitioned by tier (redis, memory_ttl, memory_lru) and outcome (hit, miss, error).",
        unit: "1",
      });
    }

    return this.cacheRequestCounter;
  }

  public static getCacheEvictionCounter(): TelemetryCounter {
    if (!this.cacheEvictionCounter) {
      this.cacheEvictionCounter = Telemetry.getCounter({
        name: "oneuptime.cache.eviction.count",
        description:
          "Number of in-memory cache evictions or rejections, partitioned by tier and reason (capacity, ttl, oversized).",
        unit: "1",
      });
    }

    return this.cacheEvictionCounter;
  }

  /*
   * New generations of the projects' rules kept between creates
   * (RuleSetCache, #12188): after each, the rules are read from Postgres
   * again. `scope` is `project` (some projects' rules) or `every_project`
   * (every process reads every project's rules again); `cause` is `rule` (a
   * rule written), `named_record_deleted` or `named_record_written` (a
   * record the rules name), or `unknown` (a hook that could not tell).
   */
  public static getRuleSetCacheGenerationCounter(): TelemetryCounter {
    if (!this.ruleSetCacheGenerationCounter) {
      this.ruleSetCacheGenerationCounter = Telemetry.getCounter({
        name: "oneuptime.cache.rule_set.generation.count",
        description:
          "Number of new generations of the projects' kept rules, partitioned by scope (project, every_project) and cause (rule, named_record_deleted, named_record_written, unknown). An every_project generation makes every process read every project's rules again.",
        unit: "1",
      });
    }

    return this.ruleSetCacheGenerationCounter;
  }

  // -- BullMQ queue enqueue & worker health -----------------------------

  private static queueEnqueueCounter: TelemetryCounter | null = null;
  private static workerJobWaitDuration: TelemetryHistogram | null = null;
  private static workerJobRetryCounter: TelemetryCounter | null = null;
  private static workerJobStalledCounter: TelemetryCounter | null = null;
  private static workerErrorCounter: TelemetryCounter | null = null;

  public static getQueueEnqueueCounter(): TelemetryCounter {
    if (!this.queueEnqueueCounter) {
      this.queueEnqueueCounter = Telemetry.getCounter({
        name: "queue.enqueue.count",
        description:
          "Number of jobs added to BullMQ queues, partitioned by destination queue and outcome.",
        unit: "1",
      });
    }

    return this.queueEnqueueCounter;
  }

  public static getWorkerJobWaitDuration(): TelemetryHistogram {
    if (!this.workerJobWaitDuration) {
      this.workerJobWaitDuration = Telemetry.getHistogram({
        name: "worker.job.wait.duration",
        description:
          "Queue wait time from a BullMQ job becoming eligible until a worker starts executing it.",
        unit: "ms",
        explicitBucketBoundaries: [...this.WORKER_JOB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.workerJobWaitDuration;
  }

  public static getWorkerJobRetryCounter(): TelemetryCounter {
    if (!this.workerJobRetryCounter) {
      this.workerJobRetryCounter = Telemetry.getCounter({
        name: "worker.job.retry.count",
        description:
          "Number of BullMQ job retries started (attemptsMade > 0), partitioned by queue and job name.",
        unit: "1",
      });
    }

    return this.workerJobRetryCounter;
  }

  public static getWorkerJobStalledCounter(): TelemetryCounter {
    if (!this.workerJobStalledCounter) {
      this.workerJobStalledCounter = Telemetry.getCounter({
        name: "worker.job.stalled.count",
        description:
          "Number of BullMQ jobs detected as stalled (lock expired before completion), partitioned by queue.",
        unit: "1",
      });
    }

    return this.workerJobStalledCounter;
  }

  public static getWorkerErrorCounter(): TelemetryCounter {
    if (!this.workerErrorCounter) {
      this.workerErrorCounter = Telemetry.getCounter({
        name: "worker.error.count",
        description:
          "Number of BullMQ worker-level errors (connection or fetch-loop failures), partitioned by queue.",
        unit: "1",
      });
    }

    return this.workerErrorCounter;
  }

  // -- Realtime / Socket.IO ---------------------------------------------

  private static realtimeGaugesRegistered: boolean = false;
  private static realtimeJoinCounter: TelemetryCounter | null = null;
  private static realtimeConnectionCounter: TelemetryCounter | null = null;
  private static realtimeEventCounter: TelemetryCounter | null = null;
  private static realtimeClusterRpcDuration: TelemetryHistogram | null = null;
  private static realtimeClusterRpcTimeoutCounter: TelemetryCounter | null =
    null;

  public static readonly REALTIME_CLUSTER_RPC_BUCKETS_IN_MS: ReadonlyArray<number> =
    [1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000];

  public static registerRealtimeGauges(
    read: () => { connections: number; rooms: number; pendingEvents: number },
  ): void {
    if (
      this.realtimeGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.realtimeGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "oneuptime.realtime.connections.active",
      description: "Number of active Socket.IO client connections on this pod.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().connections);
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.realtime.rooms.active",
      description:
        "Number of active Realtime model-event room scopes held on this pod.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().rooms);
      },
    });

    Telemetry.getObservableGauge({
      name: "oneuptime.realtime.pending_events",
      description:
        "Number of model events currently queued waiting for Realtime delivery on this pod.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().pendingEvents);
      },
    });
  }

  public static getRealtimeJoinCounter(): TelemetryCounter {
    if (!this.realtimeJoinCounter) {
      this.realtimeJoinCounter = Telemetry.getCounter({
        name: "oneuptime.realtime.join.count",
        description:
          "Number of Realtime room subscription requests handled, partitioned by outcome.",
        unit: "1",
      });
    }

    return this.realtimeJoinCounter;
  }

  /*
   * The live updates connections accepted, by the transport they opened on,
   * and those that upgraded to WebSocket after (RealtimeTransports, #12976):
   * none on WebSocket says a proxy in front blocks it.
   */
  public static getRealtimeConnectionCounter(): TelemetryCounter {
    if (!this.realtimeConnectionCounter) {
      this.realtimeConnectionCounter = Telemetry.getCounter({
        name: "oneuptime.realtime.connection.count",
        description:
          "Number of live updates connections accepted, partitioned by the transport they opened on (websocket or polling), and of long-polling connections that upgraded to WebSocket.",
        unit: "1",
      });
    }

    return this.realtimeConnectionCounter;
  }

  public static getRealtimeEventCounter(): TelemetryCounter {
    if (!this.realtimeEventCounter) {
      this.realtimeEventCounter = Telemetry.getCounter({
        name: "oneuptime.realtime.event.count",
        description:
          "Number of Realtime model events enqueued, delivered, or dropped, partitioned by table, event type, and outcome.",
        unit: "1",
      });
    }

    return this.realtimeEventCounter;
  }

  public static getRealtimeClusterRpcDuration(): TelemetryHistogram {
    if (!this.realtimeClusterRpcDuration) {
      this.realtimeClusterRpcDuration = Telemetry.getHistogram({
        name: "oneuptime.realtime.cluster.rpc.duration",
        description:
          "Duration of cross-pod Socket.IO listener-discovery cluster RPCs, partitioned by outcome.",
        unit: "ms",
        explicitBucketBoundaries: [...this.REALTIME_CLUSTER_RPC_BUCKETS_IN_MS],
      });
    }

    return this.realtimeClusterRpcDuration;
  }

  public static getRealtimeClusterRpcTimeoutCounter(): TelemetryCounter {
    if (!this.realtimeClusterRpcTimeoutCounter) {
      this.realtimeClusterRpcTimeoutCounter = Telemetry.getCounter({
        name: "oneuptime.realtime.cluster.rpc.timeout.count",
        description:
          "Number of cross-pod Socket.IO listener-discovery cluster RPCs that timed out waiting for peer answers.",
        unit: "1",
      });
    }

    return this.realtimeClusterRpcTimeoutCounter;
  }

  // -- Distributed semaphores & outbound HTTP client --------------------

  private static semaphoreAcquireCounter: TelemetryCounter | null = null;
  private static semaphoreAcquireDuration: TelemetryHistogram | null = null;
  private static semaphoreLockLostCounter: TelemetryCounter | null = null;
  private static httpClientRequestCounter: TelemetryCounter | null = null;
  private static httpClientRequestDuration: TelemetryHistogram | null = null;

  public static readonly SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [1, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000];

  public static getSemaphoreAcquireCounter(): TelemetryCounter {
    if (!this.semaphoreAcquireCounter) {
      this.semaphoreAcquireCounter = Telemetry.getCounter({
        name: "oneuptime.semaphore.acquire.count",
        description:
          "Number of distributed Redis lock/permit acquisition attempts, partitioned by kind, namespace, and outcome.",
        unit: "1",
      });
    }

    return this.semaphoreAcquireCounter;
  }

  public static getSemaphoreAcquireDuration(): TelemetryHistogram {
    if (!this.semaphoreAcquireDuration) {
      this.semaphoreAcquireDuration = Telemetry.getHistogram({
        name: "oneuptime.semaphore.acquire.duration",
        description:
          "Duration of distributed Redis lock/permit acquisitions, partitioned by kind, namespace, and outcome.",
        unit: "ms",
        explicitBucketBoundaries: [
          ...this.SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS,
        ],
      });
    }

    return this.semaphoreAcquireDuration;
  }

  public static getSemaphoreLockLostCounter(): TelemetryCounter {
    if (!this.semaphoreLockLostCounter) {
      this.semaphoreLockLostCounter = Telemetry.getCounter({
        name: "oneuptime.semaphore.lock_lost.count",
        description:
          "Number of held distributed locks or permits lost before release, partitioned by kind and namespace.",
        unit: "1",
      });
    }

    return this.semaphoreLockLostCounter;
  }

  public static getHttpClientRequestCounter(): TelemetryCounter {
    if (!this.httpClientRequestCounter) {
      this.httpClientRequestCounter = Telemetry.getCounter({
        name: "http.client.request.count",
        description:
          "Number of outbound HTTP requests made by OneUptime server processes, partitioned by method, status code/class, target (internal or external), and client library.",
        unit: "1",
      });
    }

    return this.httpClientRequestCounter;
  }

  public static getHttpClientRequestDuration(): TelemetryHistogram {
    if (!this.httpClientRequestDuration) {
      this.httpClientRequestDuration = Telemetry.getHistogram({
        name: "http.client.request.duration",
        description:
          "Duration of outbound HTTP requests made by OneUptime server processes.",
        unit: "ms",
        explicitBucketBoundaries: [...this.HTTP_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.httpClientRequestDuration;
  }

  // -- Cron jobs --------------------------------------------------------

  private static cronRunCounter: TelemetryCounter | null = null;
  private static cronRunDuration: TelemetryHistogram | null = null;
  private static cronSkippedCounter: TelemetryCounter | null = null;

  public static getCronRunCounter(): TelemetryCounter {
    if (!this.cronRunCounter) {
      this.cronRunCounter = Telemetry.getCounter({
        name: "oneuptime.cron.run.count",
        description:
          "Number of scheduled cron job runs, partitioned by job name, runner (bullmq or node_cron), and outcome.",
        unit: "1",
      });
    }

    return this.cronRunCounter;
  }

  public static getCronRunDuration(): TelemetryHistogram {
    if (!this.cronRunDuration) {
      this.cronRunDuration = Telemetry.getHistogram({
        name: "oneuptime.cron.run.duration",
        description: "Duration of scheduled cron job executions.",
        unit: "ms",
        explicitBucketBoundaries: [...this.WORKER_JOB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.cronRunDuration;
  }

  public static getCronSkippedCounter(): TelemetryCounter {
    if (!this.cronSkippedCounter) {
      this.cronSkippedCounter = Telemetry.getCounter({
        name: "oneuptime.cron.skipped.count",
        description:
          "Number of scheduled cron job ticks skipped (for example because a previous run still held the CronLock).",
        unit: "1",
      });
    }

    return this.cronSkippedCounter;
  }

  // -- Workflows --------------------------------------------------------

  private static workflowRunCounter: TelemetryCounter | null = null;
  private static workflowRunDuration: TelemetryHistogram | null = null;
  private static workflowComponentCounter: TelemetryCounter | null = null;
  private static workflowComponentDuration: TelemetryHistogram | null = null;

  public static getWorkflowRunCounter(): TelemetryCounter {
    if (!this.workflowRunCounter) {
      this.workflowRunCounter = Telemetry.getCounter({
        name: "oneuptime.workflow.run.count",
        description:
          "Number of workflow executions completed, partitioned by outcome and execution mode.",
        unit: "1",
      });
    }

    return this.workflowRunCounter;
  }

  public static getWorkflowRunDuration(): TelemetryHistogram {
    if (!this.workflowRunDuration) {
      this.workflowRunDuration = Telemetry.getHistogram({
        name: "oneuptime.workflow.run.duration",
        description: "Duration of workflow executions.",
        unit: "ms",
        explicitBucketBoundaries: [...this.WORKER_JOB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.workflowRunDuration;
  }

  public static getWorkflowComponentCounter(): TelemetryCounter {
    if (!this.workflowComponentCounter) {
      this.workflowComponentCounter = Telemetry.getCounter({
        name: "oneuptime.workflow.component.count",
        description:
          "Number of workflow components executed, partitioned by component id and outcome.",
        unit: "1",
      });
    }

    return this.workflowComponentCounter;
  }

  public static getWorkflowComponentDuration(): TelemetryHistogram {
    if (!this.workflowComponentDuration) {
      this.workflowComponentDuration = Telemetry.getHistogram({
        name: "oneuptime.workflow.component.duration",
        description: "Duration of individual workflow component executions.",
        unit: "ms",
        explicitBucketBoundaries: [...this.HTTP_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.workflowComponentDuration;
  }

  // -- MCP server -------------------------------------------------------

  private static mcpToolCallCounter: TelemetryCounter | null = null;
  private static mcpToolCallDuration: TelemetryHistogram | null = null;

  public static getMcpToolCallCounter(): TelemetryCounter {
    if (!this.mcpToolCallCounter) {
      this.mcpToolCallCounter = Telemetry.getCounter({
        name: "oneuptime.mcp.tool.call.count",
        description:
          "Number of MCP tool calls handled, partitioned by tool name and outcome.",
        unit: "1",
      });
    }

    return this.mcpToolCallCounter;
  }

  public static getMcpToolCallDuration(): TelemetryHistogram {
    if (!this.mcpToolCallDuration) {
      this.mcpToolCallDuration = Telemetry.getHistogram({
        name: "oneuptime.mcp.tool.call.duration",
        description: "Duration of MCP tool call executions.",
        unit: "ms",
        explicitBucketBoundaries: [...this.HTTP_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.mcpToolCallDuration;
  }

  // -- AI / GenAI -------------------------------------------------------

  private static genAiOperationCounter: TelemetryCounter | null = null;
  private static genAiOperationDuration: TelemetryHistogram | null = null;
  private static genAiTokenUsageCounter: TelemetryCounter | null = null;
  private static aiToolCallCounter: TelemetryCounter | null = null;
  private static aiToolCallDuration: TelemetryHistogram | null = null;

  public static readonly GEN_AI_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> =
    [
      50, 100, 250, 500, 1000, 2500, 5000, 10000, 20000, 30000, 60000, 120000,
      300000,
    ];

  public static getGenAiOperationCounter(): TelemetryCounter {
    if (!this.genAiOperationCounter) {
      this.genAiOperationCounter = Telemetry.getCounter({
        name: "gen_ai.client.operation.count",
        description:
          "Number of LLM / GenAI client calls made by OneUptime, partitioned by provider, model, operation, and outcome.",
        unit: "1",
      });
    }

    return this.genAiOperationCounter;
  }

  public static getGenAiOperationDuration(): TelemetryHistogram {
    if (!this.genAiOperationDuration) {
      this.genAiOperationDuration = Telemetry.getHistogram({
        name: "gen_ai.client.operation.duration",
        description: "Duration of LLM / GenAI client calls made by OneUptime.",
        unit: "ms",
        explicitBucketBoundaries: [...this.GEN_AI_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.genAiOperationDuration;
  }

  public static getGenAiTokenUsageCounter(): TelemetryCounter {
    if (!this.genAiTokenUsageCounter) {
      this.genAiTokenUsageCounter = Telemetry.getCounter({
        name: "gen_ai.client.token.usage",
        description:
          "Number of tokens consumed by OneUptime LLM calls, partitioned by provider, model, and token type (input, output, cache_read, cache_creation).",
        unit: "1",
      });
    }

    return this.genAiTokenUsageCounter;
  }

  public static getAiToolCallCounter(): TelemetryCounter {
    if (!this.aiToolCallCounter) {
      this.aiToolCallCounter = Telemetry.getCounter({
        name: "oneuptime.ai.tool.call.count",
        description:
          "Number of AI chat agent tool executions, partitioned by tool name and outcome.",
        unit: "1",
      });
    }

    return this.aiToolCallCounter;
  }

  public static getAiToolCallDuration(): TelemetryHistogram {
    if (!this.aiToolCallDuration) {
      this.aiToolCallDuration = Telemetry.getHistogram({
        name: "oneuptime.ai.tool.call.duration",
        description: "Duration of AI chat agent tool executions.",
        unit: "ms",
        explicitBucketBoundaries: [...this.HTTP_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.aiToolCallDuration;
  }

  // -- Runbooks ---------------------------------------------------------

  private static runbookExecutionCounter: TelemetryCounter | null = null;
  private static runbookExecutionDuration: TelemetryHistogram | null = null;
  private static runbookStepCounter: TelemetryCounter | null = null;
  private static runbookStepDuration: TelemetryHistogram | null = null;

  public static getRunbookExecutionCounter(): TelemetryCounter {
    if (!this.runbookExecutionCounter) {
      this.runbookExecutionCounter = Telemetry.getCounter({
        name: "oneuptime.runbook.execution.count",
        description:
          "Number of runbook executions processed, partitioned by outcome.",
        unit: "1",
      });
    }

    return this.runbookExecutionCounter;
  }

  public static getRunbookExecutionDuration(): TelemetryHistogram {
    if (!this.runbookExecutionDuration) {
      this.runbookExecutionDuration = Telemetry.getHistogram({
        name: "oneuptime.runbook.execution.duration",
        description: "Duration of runbook execution passes.",
        unit: "ms",
        explicitBucketBoundaries: [...this.WORKER_JOB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.runbookExecutionDuration;
  }

  public static getRunbookStepCounter(): TelemetryCounter {
    if (!this.runbookStepCounter) {
      this.runbookStepCounter = Telemetry.getCounter({
        name: "oneuptime.runbook.step.count",
        description:
          "Number of runbook steps executed, partitioned by step type and outcome.",
        unit: "1",
      });
    }

    return this.runbookStepCounter;
  }

  public static getRunbookStepDuration(): TelemetryHistogram {
    if (!this.runbookStepDuration) {
      this.runbookStepDuration = Telemetry.getHistogram({
        name: "oneuptime.runbook.step.duration",
        description: "Duration of individual runbook step executions.",
        unit: "ms",
        explicitBucketBoundaries: [...this.WORKER_JOB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.runbookStepDuration;
  }

  // -- Probe response batching & Runner jobs ----------------------------

  private static probeIngestBatchCounter: TelemetryCounter | null = null;
  private static probeIngestBatchDuration: TelemetryHistogram | null = null;
  private static probeIngestBatchSize: TelemetryHistogram | null = null;
  private static probeIngestBatchBytesCounter: TelemetryCounter | null = null;
  private static probeIngestDroppedCounter: TelemetryCounter | null = null;
  private static probeIngestQueueGaugeRegistered: boolean = false;

  private static probeNetworkDeviceIngestBatchCounter: TelemetryCounter | null =
    null;
  private static probeNetworkDeviceIngestBatchDuration: TelemetryHistogram | null =
    null;
  private static probeNetworkDeviceIngestBatchSize: TelemetryHistogram | null =
    null;
  private static probeNetworkDeviceIngestBatchBytesCounter: TelemetryCounter | null =
    null;
  private static probeNetworkDeviceIngestDroppedCounter: TelemetryCounter | null =
    null;
  private static probeNetworkDeviceIngestQueueGaugeRegistered: boolean = false;

  private static probeSyntheticRejectedCounter: TelemetryCounter | null = null;
  private static probeSyntheticSlotGaugesRegistered: boolean = false;
  private static probeTracerouteSkippedCounter: TelemetryCounter | null = null;

  private static runnerJobCounter: TelemetryCounter | null = null;
  private static runnerJobDuration: TelemetryHistogram | null = null;
  private static runnerJobsActive: TelemetryUpDownCounter | null = null;

  public static readonly PROBE_INGEST_BATCH_SIZE_BUCKETS: ReadonlyArray<number> =
    [1, 2, 5, 10, 25, 50, 100, 200];

  public static getProbeIngestBatchCounter(): TelemetryCounter {
    if (!this.probeIngestBatchCounter) {
      this.probeIngestBatchCounter = Telemetry.getCounter({
        name: "probe.ingest.batch.count",
        description:
          "Number of probe response batches flushed to OneUptime, partitioned by outcome.",
        unit: "1",
      });
    }

    return this.probeIngestBatchCounter;
  }

  public static getProbeIngestBatchDuration(): TelemetryHistogram {
    if (!this.probeIngestBatchDuration) {
      this.probeIngestBatchDuration = Telemetry.getHistogram({
        name: "probe.ingest.batch.duration",
        description:
          "Duration of probe response batch flush requests to OneUptime.",
        unit: "ms",
        explicitBucketBoundaries: [...this.HTTP_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.probeIngestBatchDuration;
  }

  public static getProbeIngestBatchSize(): TelemetryHistogram {
    if (!this.probeIngestBatchSize) {
      this.probeIngestBatchSize = Telemetry.getHistogram({
        name: "probe.ingest.batch.size",
        description: "Number of monitor check results per flushed probe batch.",
        unit: "1",
        explicitBucketBoundaries: [...this.PROBE_INGEST_BATCH_SIZE_BUCKETS],
      });
    }

    return this.probeIngestBatchSize;
  }

  public static getProbeIngestBatchBytesCounter(): TelemetryCounter {
    if (!this.probeIngestBatchBytesCounter) {
      this.probeIngestBatchBytesCounter = Telemetry.getCounter({
        name: "probe.ingest.batch.bytes",
        description:
          "Estimated payload bytes flushed by ProbeResponseBatcher to OneUptime.",
        unit: "By",
      });
    }

    return this.probeIngestBatchBytesCounter;
  }

  public static getProbeIngestDroppedCounter(): TelemetryCounter {
    if (!this.probeIngestDroppedCounter) {
      this.probeIngestDroppedCounter = Telemetry.getCounter({
        name: "probe.ingest.dropped.count",
        description:
          "Number of probe check results rejected or undeliverable in ProbeResponseBatcher, partitioned by reason.",
        unit: "1",
      });
    }

    return this.probeIngestDroppedCounter;
  }

  public static registerProbeIngestQueueGauge(
    read: () => { pending: number; queuedBytes: number },
  ): void {
    if (
      this.probeIngestQueueGaugeRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.probeIngestQueueGaugeRegistered = true;

    Telemetry.getObservableGauge({
      name: "probe.ingest.queue.size",
      description:
        "Number of probe check results currently buffered in ProbeResponseBatcher.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().pending);
      },
    });

    Telemetry.getObservableGauge({
      name: "probe.ingest.queue.bytes",
      description:
        "Estimated bytes currently buffered in ProbeResponseBatcher.",
      unit: "By",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().queuedBytes);
      },
    });
  }

  public static getProbeNetworkDeviceIngestBatchCounter(): TelemetryCounter {
    if (!this.probeNetworkDeviceIngestBatchCounter) {
      this.probeNetworkDeviceIngestBatchCounter = Telemetry.getCounter({
        name: "probe.network_device.ingest.batch.count",
        description:
          "Number of network device poll batches flushed to OneUptime, partitioned by outcome.",
        unit: "1",
      });
    }

    return this.probeNetworkDeviceIngestBatchCounter;
  }

  public static getProbeNetworkDeviceIngestBatchDuration(): TelemetryHistogram {
    if (!this.probeNetworkDeviceIngestBatchDuration) {
      this.probeNetworkDeviceIngestBatchDuration = Telemetry.getHistogram({
        name: "probe.network_device.ingest.batch.duration",
        description:
          "Duration of network device poll batch flush requests to OneUptime.",
        unit: "ms",
        explicitBucketBoundaries: [...this.HTTP_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.probeNetworkDeviceIngestBatchDuration;
  }

  public static getProbeNetworkDeviceIngestBatchSize(): TelemetryHistogram {
    if (!this.probeNetworkDeviceIngestBatchSize) {
      this.probeNetworkDeviceIngestBatchSize = Telemetry.getHistogram({
        name: "probe.network_device.ingest.batch.size",
        description:
          "Number of network device poll results per flushed probe batch.",
        unit: "1",
        explicitBucketBoundaries: [...this.PROBE_INGEST_BATCH_SIZE_BUCKETS],
      });
    }

    return this.probeNetworkDeviceIngestBatchSize;
  }

  public static getProbeNetworkDeviceIngestBatchBytesCounter(): TelemetryCounter {
    if (!this.probeNetworkDeviceIngestBatchBytesCounter) {
      this.probeNetworkDeviceIngestBatchBytesCounter = Telemetry.getCounter({
        name: "probe.network_device.ingest.batch.bytes",
        description:
          "Estimated payload bytes flushed by NetworkDeviceResponseBatcher to OneUptime.",
        unit: "By",
      });
    }

    return this.probeNetworkDeviceIngestBatchBytesCounter;
  }

  public static getProbeNetworkDeviceIngestDroppedCounter(): TelemetryCounter {
    if (!this.probeNetworkDeviceIngestDroppedCounter) {
      this.probeNetworkDeviceIngestDroppedCounter = Telemetry.getCounter({
        name: "probe.network_device.ingest.dropped.count",
        description:
          "Number of network device poll results rejected or undeliverable in NetworkDeviceResponseBatcher, partitioned by reason.",
        unit: "1",
      });
    }

    return this.probeNetworkDeviceIngestDroppedCounter;
  }

  public static registerProbeNetworkDeviceIngestQueueGauge(
    read: () => { pending: number; queuedBytes: number },
  ): void {
    if (
      this.probeNetworkDeviceIngestQueueGaugeRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.probeNetworkDeviceIngestQueueGaugeRegistered = true;

    Telemetry.getObservableGauge({
      name: "probe.network_device.ingest.queue.size",
      description:
        "Number of network device poll results currently buffered in NetworkDeviceResponseBatcher.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().pending);
      },
    });

    Telemetry.getObservableGauge({
      name: "probe.network_device.ingest.queue.bytes",
      description:
        "Estimated bytes currently buffered in NetworkDeviceResponseBatcher.",
      unit: "By",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().queuedBytes);
      },
    });
  }

  public static getProbeSyntheticRejectedCounter(): TelemetryCounter {
    if (!this.probeSyntheticRejectedCounter) {
      this.probeSyntheticRejectedCounter = Telemetry.getCounter({
        name: "probe.synthetic.rejected.count",
        description:
          "Number of synthetic monitor checks or claim iterations rejected due to synthetic queue backpressure.",
        unit: "1",
      });
    }

    return this.probeSyntheticRejectedCounter;
  }

  public static registerProbeSyntheticSlotGauges(
    read: () => { running: number; waiting: number },
  ): void {
    if (
      this.probeSyntheticSlotGaugesRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.probeSyntheticSlotGaugesRegistered = true;

    Telemetry.getObservableGauge({
      name: "probe.synthetic.slots.running",
      description: "Number of synthetic monitor checks currently executing.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().running);
      },
    });

    Telemetry.getObservableGauge({
      name: "probe.synthetic.slots.waiting",
      description:
        "Number of synthetic monitor checks queued waiting for a synthetic slot.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        result.observe(read().waiting);
      },
    });
  }

  public static getProbeTracerouteSkippedCounter(): TelemetryCounter {
    if (!this.probeTracerouteSkippedCounter) {
      this.probeTracerouteSkippedCounter = Telemetry.getCounter({
        name: "probe.traceroute.skipped.count",
        description:
          "Number of post-failure network path traceroutes skipped because concurrent traceroute capacity was saturated.",
        unit: "1",
      });
    }

    return this.probeTracerouteSkippedCounter;
  }

  public static getRunnerJobCounter(): TelemetryCounter {
    if (!this.runnerJobCounter) {
      this.runnerJobCounter = Telemetry.getCounter({
        name: "oneuptime.runner.job.count",
        description:
          "Number of jobs executed by the OneUptime Runner, partitioned by kind (runbook or code_fix), subtype, and outcome.",
        unit: "1",
      });
    }

    return this.runnerJobCounter;
  }

  public static getRunnerJobDuration(): TelemetryHistogram {
    if (!this.runnerJobDuration) {
      this.runnerJobDuration = Telemetry.getHistogram({
        name: "oneuptime.runner.job.duration",
        description: "Duration of jobs executed by the OneUptime Runner.",
        unit: "ms",
        explicitBucketBoundaries: [...this.WORKER_JOB_DURATION_BUCKETS_IN_MS],
      });
    }

    return this.runnerJobDuration;
  }

  public static getRunnerJobsActive(): TelemetryUpDownCounter {
    if (!this.runnerJobsActive) {
      this.runnerJobsActive = Telemetry.getGauge({
        name: "oneuptime.runner.job.active",
        description:
          "Number of jobs currently executing on this OneUptime Runner, partitioned by kind.",
        unit: "1",
      });
    }

    return this.runnerJobsActive;
  }

  // -- Rate limiting & authentication -----------------------------------

  private static rateLimitRejectedCounter: TelemetryCounter | null = null;
  private static rateLimitUnavailableCounter: TelemetryCounter | null = null;
  private static authAttemptCounter: TelemetryCounter | null = null;

  public static getRateLimitRejectedCounter(): TelemetryCounter {
    if (!this.rateLimitRejectedCounter) {
      this.rateLimitRejectedCounter = Telemetry.getCounter({
        name: "oneuptime.rate_limit.rejected.count",
        description:
          "Number of requests refused by Redis-backed rate limiters, partitioned by scope and granularity.",
        unit: "1",
      });
    }

    return this.rateLimitRejectedCounter;
  }

  public static getRateLimitUnavailableCounter(): TelemetryCounter {
    if (!this.rateLimitUnavailableCounter) {
      this.rateLimitUnavailableCounter = Telemetry.getCounter({
        name: "oneuptime.rate_limit.unavailable.count",
        description:
          "Number of rate-limit evaluations that failed due to Redis unavailability or unexpected pipeline responses.",
        unit: "1",
      });
    }

    return this.rateLimitUnavailableCounter;
  }

  public static getAuthAttemptCounter(): TelemetryCounter {
    if (!this.authAttemptCounter) {
      this.authAttemptCounter = Telemetry.getCounter({
        name: "oneuptime.auth.attempt.count",
        description:
          "Number of authentication attempts handled by Identity endpoints, partitioned by method and outcome.",
        unit: "1",
      });
    }

    return this.authAttemptCounter;
  }

  // -- Billing, Cloud Marketplace & Enterprise License ------------------

  private static billingWebhookCounter: TelemetryCounter | null = null;
  private static billingMeteredReportCounter: TelemetryCounter | null = null;
  private static marketplaceUsageReportCounter: TelemetryCounter | null = null;
  private static licenseSyncCounter: TelemetryCounter | null = null;

  public static getBillingWebhookCounter(): TelemetryCounter {
    if (!this.billingWebhookCounter) {
      this.billingWebhookCounter = Telemetry.getCounter({
        name: "oneuptime.billing.webhook.count",
        description:
          "Number of billing provider webhook events processed, partitioned by event type and outcome.",
        unit: "1",
      });
    }

    return this.billingWebhookCounter;
  }

  public static getBillingMeteredReportCounter(): TelemetryCounter {
    if (!this.billingMeteredReportCounter) {
      this.billingMeteredReportCounter = Telemetry.getCounter({
        name: "oneuptime.billing.metered_report.count",
        description:
          "Number of metered billing usage reports submitted per product, partitioned by product and outcome.",
        unit: "1",
      });
    }

    return this.billingMeteredReportCounter;
  }

  /*
   * The daily metered usage report is a pass over every project that its
   * hourly runs carry on until it is done (ee: MeteredReportPass). Whether
   * it finishes every day is what these show: passes started and finished,
   * how long each took, and how many projects the one under way has left.
   */
  private static billingMeteredReportPassCounter: TelemetryCounter | null =
    null;
  private static billingMeteredReportPassDuration: TelemetryHistogram | null =
    null;
  private static billingMeteredReportPassGaugeRegistered: boolean = false;

  // From ten minutes to four days: a pass may take longer than a day.
  public static readonly BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS: ReadonlyArray<number> =
    [600, 1800, 3600, 7200, 14400, 28800, 43200, 86400, 172800, 345600];

  public static getBillingMeteredReportPassCounter(): TelemetryCounter {
    if (!this.billingMeteredReportPassCounter) {
      this.billingMeteredReportPassCounter = Telemetry.getCounter({
        name: "oneuptime.billing.metered_report.pass.count",
        description:
          "Passes of the daily metered usage report over every project, partitioned by event (started, finished).",
        unit: "1",
      });
    }

    return this.billingMeteredReportPassCounter;
  }

  public static getBillingMeteredReportPassDuration(): TelemetryHistogram {
    if (!this.billingMeteredReportPassDuration) {
      this.billingMeteredReportPassDuration = Telemetry.getHistogram({
        name: "oneuptime.billing.metered_report.pass.duration",
        description:
          "How long a pass of the daily metered usage report took, from its start to its last project, over all of its runs.",
        unit: "s",
        explicitBucketBoundaries: [
          ...this.BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS,
        ],
      });
    }

    return this.billingMeteredReportPassDuration;
  }

  /*
   * `read` answers null when this server has no recent count - another
   * server ran the report last - so nothing stale is observed.
   */
  public static registerBillingMeteredReportPassGauge(
    read: () => number | null,
  ): void {
    if (
      this.billingMeteredReportPassGaugeRegistered ||
      !Telemetry.isMetricsRegistrationEnabled()
    ) {
      return;
    }

    this.billingMeteredReportPassGaugeRegistered = true;

    Telemetry.getObservableGauge({
      name: "oneuptime.billing.metered_report.pass.projects_left",
      description:
        "Projects the daily metered usage report's pass under way has still to report, as its last run on this server left it.",
      unit: "1",
      callback: (result: TelemetryObservableResult): void => {
        const projectsLeft: number | null = read();

        if (projectsLeft !== null) {
          result.observe(projectsLeft);
        }
      },
    });
  }

  public static getMarketplaceUsageReportCounter(): TelemetryCounter {
    if (!this.marketplaceUsageReportCounter) {
      this.marketplaceUsageReportCounter = Telemetry.getCounter({
        name: "oneuptime.marketplace.usage_report.count",
        description:
          "Number of cloud marketplace usage reports dispatched, partitioned by marketplace provider and outcome.",
        unit: "1",
      });
    }

    return this.marketplaceUsageReportCounter;
  }

  public static getLicenseSyncCounter(): TelemetryCounter {
    if (!this.licenseSyncCounter) {
      this.licenseSyncCounter = Telemetry.getCounter({
        name: "oneuptime.license.sync.count",
        description:
          "Number of enterprise license sync / user-count report runs, partitioned by outcome.",
        unit: "1",
      });
    }

    return this.licenseSyncCounter;
  }

  // -- Scheduled connection reads (cloud, AI, network controller, MDM) ---

  private static connectionReadsLeftDue: TelemetryHistogram | null = null;

  /*
   * How many connections due for a read each scheduler tick left for the
   * next minute (DueConnectionReads, #12343), by kind of connection and why
   * the tick stopped: 0 when it claimed every due one, more when it stopped
   * at the Worker queue's backlog or its deadline - those reads are late.
   */
  public static getConnectionReadsLeftDue(): TelemetryHistogram {
    if (!this.connectionReadsLeftDue) {
      this.connectionReadsLeftDue = Telemetry.getHistogram({
        name: "oneuptime.connection_read.due_unclaimed",
        description:
          "Number of connections due for a scheduled read that a scheduler tick left for the next minute, partitioned by connection kind and the reason the tick stopped.",
        unit: "1",
      });
    }

    return this.connectionReadsLeftDue;
  }
}
