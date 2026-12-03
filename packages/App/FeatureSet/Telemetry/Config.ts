import os from "os";
import { DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY } from "Common/Types/Rum/SessionReplay";
import logger from "Common/Server/Utils/Logger";

let concurrency: string | number = process.env["TELEMETRY_CONCURRENCY"] || 100;

if (typeof concurrency === "string") {
  const parsed: number = parseInt(concurrency, 10);
  concurrency = !isNaN(parsed) && parsed > 0 ? parsed : 100;
}

export const TELEMETRY_CONCURRENCY: number = concurrency as number;

type ParseBatchSizeFunction = (envKey: string, defaultValue: number) => number;

const parseBatchSize: ParseBatchSizeFunction = (
  envKey: string,
  defaultValue: number,
): number => {
  const value: string | undefined = process.env[envKey];

  if (!value) {
    return defaultValue;
  }

  const parsed: number = parseInt(value, 10);

  if (isNaN(parsed) || parsed <= 0) {
    return defaultValue;
  }

  return parsed;
};

/*
 * Dedicated concurrency pool for active monitoring ingest on
 * QueueName.MonitorIngest (probe responses/batches, server monitors, incoming
 * requests, incoming emails, SNMP traps, network device polls). Isolated from
 * bulk OTLP telemetry so telemetry bursts never starve monitors (#11744).
 */
export const MONITOR_INGEST_CONCURRENCY: number = parseBatchSize(
  "MONITOR_INGEST_CONCURRENCY",
  100,
);

/*
 * Dedicated concurrency pool for scheduled telemetry monitor evaluations on
 * QueueName.TelemetryMonitorEvaluation. Isolated from OTLP and probe ingest so
 * slow ClickHouse queries can never exhaust ingest worker slots (#9237, #11744).
 */
export const TELEMETRY_MONITOR_EVALUATION_CONCURRENCY: number = parseBatchSize(
  "TELEMETRY_MONITOR_EVALUATION_CONCURRENCY",
  25,
);

export const TELEMETRY_LOG_FLUSH_BATCH_SIZE: number = parseBatchSize(
  "TELEMETRY_LOG_FLUSH_BATCH_SIZE",
  1000,
);

export const TELEMETRY_METRIC_FLUSH_BATCH_SIZE: number = parseBatchSize(
  "TELEMETRY_METRIC_FLUSH_BATCH_SIZE",
  750,
);

export const TELEMETRY_TRACE_FLUSH_BATCH_SIZE: number = parseBatchSize(
  "TELEMETRY_TRACE_FLUSH_BATCH_SIZE",
  750,
);

export const TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE: number = parseBatchSize(
  "TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE",
  500,
);

export const TELEMETRY_PROFILE_FLUSH_BATCH_SIZE: number = parseBatchSize(
  "TELEMETRY_PROFILE_FLUSH_BATCH_SIZE",
  500,
);

export const TELEMETRY_PROFILE_SAMPLE_FLUSH_BATCH_SIZE: number = parseBatchSize(
  "TELEMETRY_PROFILE_SAMPLE_FLUSH_BATCH_SIZE",
  500,
);

/*
 * Detect exceptions inside ingested logs (explicit OTel exception.* attributes,
 * and error/fatal log bodies that contain a stack trace) and roll them up into
 * the same Issues view that trace span-event exceptions feed. On by default;
 * set TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED=false to hot-disable the whole
 * extraction block on the log ingest hot path without a code change.
 */
export const TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED: boolean =
  process.env["TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED"] !== "false";

/*
 * Coalesce same-monitor Incoming Request ingest jobs at enqueue time so an
 * external sender hammering one monitor's incoming-request URL cannot fan out
 * into many concurrent monitorResource() calls that contend on the per-monitor
 * Redis lock (the "Acquire mutex ... timeout" storm). Every request is kept in
 * its monitor's list (IncomingRequestPendingStore), and the monitor has at
 * most one job running and one waiting, which works through the list in the
 * order the requests arrived: every request of a monitor whose criteria group
 * by a payload field, the newest of any other (ProcessIncomingRequestIngest,
 * #10582). On by default; set INCOMING_REQUEST_INGEST_COALESCE_ENABLED=false
 * to disable it on the ingest hot path without a code change, so that every
 * request is a job of its own - evaluated whenever a worker takes it, in no
 * particular order.
 */
export const INCOMING_REQUEST_INGEST_COALESCE_ENABLED: boolean =
  process.env["INCOMING_REQUEST_INGEST_COALESCE_ENABLED"] !== "false";

/*
 * Whether the queue zstd-codes an OTel body that came uncompressed - every
 * OTLP/gRPC export, and the OTLP JSON its other producers build - before
 * it stores it in Valkey (codeBodyForStore, #12285). On by default; set
 * TELEMETRY_BODY_STORE_COMPRESS=false to store such bodies as they came,
 * without a code change.
 */
export const TELEMETRY_BODY_STORE_COMPRESS: boolean =
  process.env["TELEMETRY_BODY_STORE_COMPRESS"] !== "false";

/*
 * A WHOLE NUMBER AN OPERATOR MAY SET, WITHIN BOUNDS (#10652).
 *
 * Its default suits OneUptime Cloud and a typical self-hosted install, and
 * its bounds keep it where it still does its job. A value that is not a
 * whole number within them is refused: the default is used, and the log
 * says so once, naming the variable and what it takes, so an operator who
 * mistyped one finds out from the server's first lines rather than from a
 * monitor that skipped requests. Empty, or not set, is the default.
 */
export interface BoundedIntegerSetting {
  envKey: string;
  defaultValue: number;
  min: number;
  max: number;
}

export interface BoundedIntegerReading {
  value: number;
  // Why the value set was not used. Only for one that was set and refused.
  refusal?: string | undefined;
}

const WHOLE_NUMBER: RegExp = /^\d+$/;

export const readBoundedInteger: (
  setting: BoundedIntegerSetting,
  rawValue: string | undefined,
) => BoundedIntegerReading = (
  setting: BoundedIntegerSetting,
  rawValue: string | undefined,
): BoundedIntegerReading => {
  const text: string = (rawValue || "").trim();

  if (!text) {
    return { value: setting.defaultValue };
  }

  const value: number = WHOLE_NUMBER.test(text) ? Number(text) : Number.NaN;

  if (
    !Number.isSafeInteger(value) ||
    value < setting.min ||
    value > setting.max
  ) {
    return {
      value: setting.defaultValue,
      refusal: `${setting.envKey} is "${rawValue}", which is not a whole number from ${setting.min} to ${setting.max}, so the default, ${setting.defaultValue}, is used.`,
    };
  }

  return { value: value };
};

const readBoundedIntegerFromEnvironment: (
  setting: BoundedIntegerSetting,
) => number = (setting: BoundedIntegerSetting): number => {
  const reading: BoundedIntegerReading = readBoundedInteger(
    setting,
    process.env[setting.envKey],
  );

  if (reading.refusal) {
    logger.warn(reading.refusal);
  }

  return reading.value;
};

/*
 * HOW MANY REQUESTS A GROUPED INCOMING REQUEST MONITOR KEEPS WAITING, AND
 * HOW MANY ONE JOB EVALUATES (#10582, #10652).
 *
 * A monitor whose criteria group by a payload field evaluates every request
 * it receives, in order: each is kept in its monitor's list in Redis
 * (IncomingRequestPendingStore) until its turn comes, and the monitor's one
 * job works through the list (ProcessIncomingRequestIngest). Past either
 * limit of the list, the oldest waiting are skipped, and the monitor's next
 * evaluation says how many, and which limit skipped them.
 *
 * The defaults suit OneUptime Cloud and a typical self-hosted install. A
 * self-hosted install whose senders burst harder - a large estate where one
 * core switch down fires thousands of alerts - raises the first two; one
 * whose Redis is small lowers the second. The bounds:
 *
 *   - requests: at least 10, so a trigger and its reset never push each
 *     other out; at most 100,000, which a job drains within the list's day
 *     in Redis (IncomingRequestPendingStore.TTL_SECONDS) even at half a
 *     second an evaluation;
 *   - megabytes: at least 1, a few hundred typical webhooks; at most 512,
 *     32 times the default, for one monitor's share of Redis;
 *   - requests per job: at least 1; at most 1,000, so one sender's flood
 *     holds a worker slot for minutes, not hours, before the jobs queued
 *     behind it take their turn - within the job's lock
 *     (TELEMETRY_LOCK_DURATION_MS) even at half a second an evaluation.
 *
 * The endpoint applies the first two as it keeps each request, and the
 * queue's workers the third: an install that runs them apart gives both
 * the same values (the Helm chart's incomingRequestIngest does).
 */
export const INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR_SETTING: BoundedIntegerSetting =
  {
    envKey: "INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR",
    defaultValue: 1000,
    min: 10,
    max: 100000,
  };

export const INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR_SETTING: BoundedIntegerSetting =
  {
    envKey: "INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR",
    defaultValue: 16,
    min: 1,
    max: 512,
  };

export const INCOMING_REQUEST_MAX_REQUESTS_PER_JOB_SETTING: BoundedIntegerSetting =
  {
    envKey: "INCOMING_REQUEST_MAX_REQUESTS_PER_JOB",
    defaultValue: 100,
    min: 1,
    max: 1000,
  };

export const INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR: number =
  readBoundedIntegerFromEnvironment(
    INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR_SETTING,
  );

export const INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR: number =
  readBoundedIntegerFromEnvironment(
    INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR_SETTING,
  );

export const INCOMING_REQUEST_MAX_REQUESTS_PER_JOB: number =
  readBoundedIntegerFromEnvironment(
    INCOMING_REQUEST_MAX_REQUESTS_PER_JOB_SETTING,
  );

/*
 * Some telemetry batches can be large and take >30s (BullMQ default lock) to process.
 * Allow configuring a longer lock duration (in ms) to avoid premature stall detection.
 */

// 10 minutes.
export const TELEMETRY_LOCK_DURATION_MS: number = 10 * 60 * 1000;

/*
 * Instance-level kill switch for session replay ingest. On by default,
 * following the `!== "false"` idiom used by the other hot-path switches
 * above, so ops can stop accepting recordings without a deploy and without
 * touching per-project settings. This is distinct from
 * SESSION_REPLAY_ENABLED_BY_DEFAULT, which controls whether a *recorder* is
 * told to record at all.
 */
export const SESSION_REPLAY_INGEST_ENABLED: boolean =
  process.env["SESSION_REPLAY_INGEST_ENABLED"] !== "false";

/*
 * Whether a newly-configured deployment offers session replay at all.
 *
 * Defaults to TRUE. Session replay is on out of the box, and this switch is
 * how an operator turns it OFF for the whole instance:
 * SESSION_REPLAY_ENABLED_BY_DEFAULT=false makes the config endpoint answer
 * `enabled:false, directive:"stop"` for every application, so recorders
 * already live on customer pages stop recording rather than merely stopping
 * uploads.
 *
 * The comment here used to say the opposite - "defaults to FALSE, and stays
 * false on self-hosted installs" - and so did the self-hosted docs, which
 * told operators to set it to `true` to ENABLE the feature. Both described
 * the reverse of the one-line expression below, so an operator following the
 * docs performed a no-op believing they had enabled it, and the value that
 * actually does something (`false`) was documented nowhere.
 *
 * The concern behind the old comment is real and unchanged: plan gating is a
 * no-op when BILLING_ENABLED=false, so nothing stops a self-hosted install
 * from running 100% sampling at long retention on a single ClickHouse node -
 * and because replay is the fattest table, the capacity pruner could start
 * dropping partitions, destroying that customer's logs and traces to make
 * room for recordings. SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY is the
 * bound for that, and the self-hosted docs now say so.
 */
export const SESSION_REPLAY_ENABLED_BY_DEFAULT: boolean =
  process.env["SESSION_REPLAY_ENABLED_BY_DEFAULT"] !== "false";

/*
 * Ask every browser recorder this deployment serves to print its decisions
 * to the console. OFF by default, and it must stay that way: the recorder
 * runs on a customer's site in their end users' browsers, and logging there
 * unasked is noise on somebody else's property.
 *
 * The recorder already has two per-browser switches (a localStorage key and
 * a ?oneuptime_debug query parameter), and they are the right ones whenever
 * somebody can reach the failing browser. This one exists for the case they
 * cannot cover: an operator of a self-hosted install who needs to know why
 * replay produces nothing on a page they do not own and cannot edit. Turn it
 * on, ask the customer to reload once and send the console, turn it off.
 *
 * It changes no policy - not sampling, not masking, not consent - and it
 * only ever adds output, so a deployment that leaves it on records exactly
 * the same data it would have otherwise.
 */
export const SESSION_REPLAY_DEBUG: boolean =
  process.env["SESSION_REPLAY_DEBUG"] === "true";

/*
 * Per-project chunk rate ceiling, enforced with a Redis counter so it holds
 * across every app pod rather than per process. 20k chunks/min is roughly
 * 1,400 concurrently-recording tabs at the 15s flush cadence - far above
 * any legitimate single project, and low enough to blunt a scraped-key
 * flood. Exceeding it answers 429 with Retry-After.
 */
export const SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE: number =
  parseBatchSize("SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE", 20000);

/*
 * Per-project daily byte budget. This is the control that protects a
 * self-hosted cluster's disk regardless of billing, so it is enforced in
 * the gate rather than reported after the fact. Exceeding it answers 204
 * with directive "stop", which makes live recorders stand down instead of
 * retrying.
 */
export const SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: number =
  parseBatchSize(
    "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
    DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
  );

/*
 * Chunks at or under this size ride inline in the BullMQ job as base64
 * instead of being staged in Redis. A typical chunk is ~7KB, so this keeps
 * ~99% of chunks out of the staging store entirely and bounds its
 * worst-case footprint to tens of MB. 64KiB is chosen so that even at the
 * 33% base64 inflation a job stays small relative to BullMQ's own
 * JSON-serialized job state.
 */
export const SESSION_REPLAY_INLINE_STAGING_MAX_BYTES: number = parseBatchSize(
  "SESSION_REPLAY_INLINE_STAGING_MAX_BYTES",
  64 * 1024,
);

/*
 * How many replay chunks one pod may decode and scrub concurrently.
 *
 * Enforced natively as the BullMQ concurrency of the dedicated
 * QueueName.SessionReplay worker (#11744), bounding peak replay CPU and memory
 * per pod without occupying or starving QueueName.Telemetry or
 * QueueName.MonitorIngest slots.
 */
export const SESSION_REPLAY_WORKER_CONCURRENCY: number = parseBatchSize(
  "SESSION_REPLAY_WORKER_CONCURRENCY",
  20,
);

/*
 * Name of the ONE request header whose country code the replay ingest path
 * is allowed to believe, lowercased (e.g. "cf-ipcountry" behind Cloudflare,
 * "x-vercel-ip-country" behind Vercel).
 *
 * Empty by default, which means no country is recorded at all. A request
 * header is client-controlled unless the ingress overwrites it, and nothing
 * in the Nginx config strips these, so honouring one on a deployment that is
 * not actually behind that CDN lets any client stamp arbitrary countries onto
 * session rows. Set it only when the named header is guaranteed to be
 * rewritten by your edge.
 */
export const SESSION_REPLAY_TRUSTED_GEO_HEADER: string = (
  process.env["SESSION_REPLAY_TRUSTED_GEO_HEADER"] || ""
)
  .trim()
  .toLowerCase();

/*
 * SESSION_REPLAY_RECORDER_VERSION used to live here, described as "the
 * staged-rollout and instant-rollback mechanism for the browser recorder".
 * It was not: the config endpoint reads the published version out of the
 * BUILD MANIFEST (BrowserRecorder/Manifest.ts), because the env var and the
 * artifact esbuild actually names after package.json were two independent
 * answers to one question and were never equal - a loader told to fetch
 * v1.0.0 requested an artifact that was never published.
 *
 * The constant had no importers. It is removed rather than left in place so
 * nobody ships a rollback by setting a value that does nothing.
 */

/*
 * Cap concurrent HTTP/2 streams per OTLP/gRPC connection so a single
 * misbehaving collector or burst cannot exhaust memory or CPU on a pod.
 */
export const GRPC_MAX_CONCURRENT_STREAMS: number = parseBatchSize(
  "GRPC_MAX_CONCURRENT_STREAMS",
  256,
);

/*
 * HOW MANY THREADS TRANSLATE THE COMPATIBLE ENDPOINTS' REQUESTS (#12278).
 *
 * Prometheus remote write, Loki, Datadog, Splunk HEC, Sentry and Pyroscope
 * requests are decoded and translated into OTLP in threads of their own
 * (CompatibleTranslationPool; Pyroscope's since #12286), so the pod's other
 * requests - the dashboard's API among them - never wait behind one. At most this many,
 * each translating one request at a time; they start as requests come and
 * stop after a minute with nothing to do. The default is the CPUs this
 * process may use (its container's CPU limit counts), less one for the
 * request thread, from 1 to 4: a remote write of Prometheus's default
 * 2,000 samples takes a thread about 16 ms on a core of its own, so four
 * keep up with some 200 a second. 0 translates on the request thread, as
 * before.
 */
export const TELEMETRY_COMPATIBLE_INGEST_THREADS_SETTING: BoundedIntegerSetting =
  {
    envKey: "TELEMETRY_COMPATIBLE_INGEST_THREADS",
    defaultValue: Math.min(4, Math.max(1, os.availableParallelism() - 1)),
    min: 0,
    max: 64,
  };

export const TELEMETRY_COMPATIBLE_INGEST_THREADS: number =
  readBoundedIntegerFromEnvironment(
    TELEMETRY_COMPATIBLE_INGEST_THREADS_SETTING,
  );

/*
 * MQTT ingestion for IoT devices. On by default (like the gRPC OTLP
 * listener); set MQTT_INGEST_ENABLED=false to skip starting both the
 * TCP listener and the WebSocket endpoint without a code change.
 */
export const MQTT_INGEST_ENABLED: boolean =
  process.env["MQTT_INGEST_ENABLED"] !== "false";

// Raw MQTT TCP listener port inside the app container.
export const MQTT_INGEST_PORT: number = parseBatchSize(
  "MQTT_INGEST_PORT",
  1883,
);

/*
 * Cap concurrent MQTT client connections per pod (TCP and WebSocket listeners)
 * so a connection storm cannot exhaust file descriptors or memory (#12030).
 */
export const MQTT_MAX_CONNECTIONS: number = parseBatchSize(
  "MQTT_MAX_CONNECTIONS",
  5000,
);

/*
 * MQTT-over-WebSocket path on the main HTTP server. Rides the
 * existing Nginx ingress on 80/443 (see the /mqtt location block),
 * the same way the socket.io /realtime path does.
 */
export const MQTT_WEBSOCKET_PATH: string = "/mqtt";

/*
 * HOW LONG AN MQTT PUBLISH WAITS FOR OTHERS TO SHARE ITS JOB (#12280).
 *
 * The broker queues a project's publishes a batch at a time
 * (MqttMetricsBatcher), not one metrics job each. A batch is queued once
 * no publish has joined it for 2 ms, once it holds 500 publishes or 4 MiB,
 * or once its first publish has waited this long. A publish is acknowledged
 * only once the job that holds it is queued, so a device that waits for
 * each PUBACK before it publishes again waits at most this much longer
 * than it did. 0 queues each batch at the next turn of the event loop.
 */
export const MQTT_BATCH_MAX_WAIT_MS_SETTING: BoundedIntegerSetting = {
  envKey: "MQTT_BATCH_MAX_WAIT_MS",
  defaultValue: 20,
  min: 0,
  max: 1000,
};

export const MQTT_BATCH_MAX_WAIT_MS: number = readBoundedIntegerFromEnvironment(
  MQTT_BATCH_MAX_WAIT_MS_SETTING,
);

/*
 * HOW MUCH OF ITS DEVICES' PUBLISHES ONE SERVER HOLDS WHILE THEY ARE QUEUED
 * (#12280), in MiB, over every project. A publish that comes while this
 * much waits - the queue is slower than the devices - is refused: the
 * broker closes its connection without acknowledging it, and the device
 * connects again and sends it again, as it does when the queue cannot take
 * a publish. What waits never grows past this.
 */
export const MQTT_BATCH_MAX_PENDING_MIB_SETTING: BoundedIntegerSetting = {
  envKey: "MQTT_BATCH_MAX_PENDING_MIB",
  defaultValue: 64,
  min: 1,
  max: 4096,
};

export const MQTT_BATCH_MAX_PENDING_MIB: number =
  readBoundedIntegerFromEnvironment(MQTT_BATCH_MAX_PENDING_MIB_SETTING);

/*
 * HOW MUCH OF GOOGLE CLOUD PUB/SUB'S LOG PUSHES ONE SERVER HOLDS WHILE THEY
 * ARE QUEUED (#12516), in MiB, over every project. A push that comes while
 * this much waits - the queue is slower than the pushes - is refused with
 * the answer a push the queue cannot take gets (503), and Pub/Sub backs
 * off and pushes it again. What waits never grows past this.
 */
export const PUBSUB_BATCH_MAX_PENDING_MIB_SETTING: BoundedIntegerSetting = {
  envKey: "PUBSUB_BATCH_MAX_PENDING_MIB",
  defaultValue: 64,
  min: 1,
  max: 4096,
};

export const PUBSUB_BATCH_MAX_PENDING_MIB: number =
  readBoundedIntegerFromEnvironment(PUBSUB_BATCH_MAX_PENDING_MIB_SETTING);
