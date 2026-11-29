import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "Common/Server/Infrastructure/Queue";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";
import { JSONObject } from "Common/Types/JSON";
import OneUptimeDate from "Common/Types/Date";
import logger from "Common/Server/Utils/Logger";
import Dictionary from "Common/Types/Dictionary";
import ObjectID from "Common/Types/ObjectID";
import WebhookVerificationProvider from "Common/Types/Monitor/IncomingMonitor/WebhookVerificationProvider";
import { CronJobPingEvent } from "Common/Types/Monitor/CronJobMonitor/CronJobRunState";
import { IncomingRequestSecretProblem } from "Common/Types/Monitor/IncomingMonitor/IncomingRequestSecret";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import OtelPayloadDecoder, {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  OtelPayloadEncoding,
  OtelPayloadFormat,
} from "../../Utils/OtelPayloadDecoder";
import { headerValueToString } from "Common/Server/Utils/Express";
import TelemetryBodyStore from "../../Utils/TelemetryBodyStore";
import {
  BINARY_JSON,
  binaryToBase64Replacer,
} from "../../Utils/BinaryToBase64Replacer";
import TelemetryJsonStaging, {
  StagedJsonBody,
  zstdCodeAtFastestLevel,
} from "../../Utils/TelemetryJsonStaging";
import SessionReplayChunkStore from "../../Utils/SessionReplayChunkStore";
import ProbeIngestScreenshots, {
  StagedProbeIngestJob,
  StagedScreenshotsOfJob,
} from "../../Utils/ProbeIngestScreenshots";
import IncomingRequestPendingStore, {
  PushedIncomingRequest,
} from "../../Utils/IncomingRequestPendingStore";
import NetworkDevicePollLatestStore from "../../Utils/NetworkDevicePollLatestStore";
import SnmpTrapPendingStore from "../../Utils/SnmpTrapPendingStore";
import {
  INCOMING_REQUEST_INGEST_COALESCE_ENABLED,
  TELEMETRY_BODY_STORE_COMPRESS,
} from "../../Config";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryIngestAttributionSettings from "Common/Server/Utils/Telemetry/TelemetryIngestAttributionSettings";
import TelemetryIngestionBudget, {
  TelemetryIngestionBudgetAdmission,
  TelemetryIngestionBudgetAdmissionMode,
  TelemetryIngestionBudgetCharge,
  TelemetryIngestionBudgetJobCharge,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import {
  measureParsedTelemetryIngestBody,
  measureRawTelemetryIngestBody,
  readGzipDeclaredSize,
  readZstdDeclaredSize,
  TelemetryIngestBodySize,
} from "Common/Server/Utils/Telemetry/TelemetryIngestBodySize";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetSignal,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestShedding, {
  TelemetryIngestShedError,
  TelemetryIngestSheddingSignal,
} from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import {
  ProductAnalyticsParsedEvent,
  ProductAnalyticsParsedMetric,
  ProductAnalyticsWireContext,
} from "Common/Types/Rum/ProductAnalyticsEvents";

export enum TelemetryType {
  Logs = "logs",
  Traces = "traces",
  Metrics = "metrics",
  Profiles = "profiles",
  Syslog = "syslog",
  FluentLogs = "fluentlogs",
  SecurityEvents = "security-events",
  ProbeIngest = "probe-ingest",
  ServerMonitorIngest = "server-monitor-ingest",
  IncomingRequestIngest = "incoming-request-ingest",
  /*
   * A monitor's waiting Incoming Requests (IncomingRequestPendingStore). A
   * type of its own, so a worker of an earlier release, which would read
   * one as a request to evaluate, hands it back to the queue instead.
   */
  IncomingRequestPending = "incoming-request-pending",
  TelemetryMonitorEvaluation = "telemetry-monitor-evaluation",
  KubernetesCostIngest = "kubernetes-cost-ingest",
  SessionReplay = "session-replay",
  ProductAnalyticsEvents = "product-analytics-events",
  /*
   * A syslog, Fluent, security events or Kubernetes cost batch whose body
   * is staged out of its job (#12279): in TelemetryBodyStore, the job
   * carrying its key (bodyKey), as an OTLP job does. Types of their own, so
   * a worker of an earlier release - which reads the batch off the job's
   * data, would find none there and complete the job with nothing stored -
   * hands them back to the queue for a worker of this one
   * (describeUnknownTelemetryJob). The types above are still read, for jobs
   * an earlier release queued.
   */
  SyslogStaged = "syslog-staged",
  FluentLogsStaged = "fluentlogs-staged",
  SecurityEventsStaged = "security-events-staged",
  KubernetesCostIngestStaged = "kubernetes-cost-ingest-staged",
}

export type ProbeIngestJobType =
  | "probe-response"
  | "probe-response-batch"
  | "monitor-test"
  | "incoming-email"
  | "snmp-trap"
  | "network-device-walk"
  // A device's newest poll, from NetworkDevicePollLatestStore.
  | "network-device-poll"
  // A sender's waiting traps, from SnmpTrapPendingStore.
  | "snmp-trap-batch"
  // A sweep-dispatched monitor evaluation fanned out onto QueueName.MonitorIngest (#11746).
  | "monitor-sweep-evaluation"
  /*
   * A probe-response, probe-response-batch or monitor-test job whose
   * checks' screenshots wait in the job-body store, under its bodyKey
   * (ProbeIngestScreenshots, #12681). A kind of its own, so a worker of a
   * release before it hands it back instead of reading the checks without
   * their screenshots.
   */
  | "screenshots-staged";

/*
 * Every kind of probe ingest this release processes. A kind a newer release
 * queues is then one this release cannot process, and is handed back to the
 * queue for a worker of that release (ProcessTelemetry), instead of being
 * read as a probe's monitor response. A Record, so a kind added to the type
 * above and not here does not compile.
 */
const PROBE_INGEST_JOB_TYPES: Record<ProbeIngestJobType, true> = {
  "probe-response": true,
  "probe-response-batch": true,
  "monitor-test": true,
  "incoming-email": true,
  "snmp-trap": true,
  "network-device-walk": true,
  "network-device-poll": true,
  "snmp-trap-batch": true,
  "monitor-sweep-evaluation": true,
  "screenshots-staged": true,
};

export function isKnownProbeIngestJobType(
  jobType: unknown,
): jobType is ProbeIngestJobType {
  return (
    typeof jobType === "string" &&
    Object.prototype.hasOwnProperty.call(PROBE_INGEST_JOB_TYPES, jobType)
  );
}

export function isKnownTelemetryType(type: unknown): type is TelemetryType {
  return Object.values(TelemetryType).includes(type as TelemetryType);
}

/*
 * DEDICATED QUEUE ISOLATION (#11744, #9237).
 *
 * Monitoring ingest, scheduled telemetry monitor evaluations, session replay,
 * and bulk OTLP telemetry each route to their own BullMQ queue with dedicated
 * worker concurrency pools:
 *   - QueueName.MonitorIngest: ProbeIngest (single + batch + tests + traps +
 *     device polls + incoming email), ServerMonitorIngest, IncomingRequest*
 *   - QueueName.TelemetryMonitorEvaluation: TelemetryMonitorEvaluation
 *   - QueueName.SessionReplay: SessionReplay (native BullMQ concurrency)
 *   - QueueName.Telemetry: pure bulk OTLP/logs/traces/metrics/profiles/syslog/
 *     fluent/security/k8s-cost/product-analytics — no priority ZSET overhead!
 *
 * Previously every type shared QueueName.Telemetry with priority: 10 on bulk
 * telemetry so monitoring went first (#11131), which still let slow ClickHouse
 * reads or parked SessionReplay handlers occupy shared TELEMETRY_CONCURRENCY
 * slots and forced every bulk OTLP job through a single Valkey ZSET.
 */
const IS_BULK_TELEMETRY: Record<TelemetryType, boolean> = {
  [TelemetryType.Logs]: true,
  [TelemetryType.Traces]: true,
  [TelemetryType.Metrics]: true,
  [TelemetryType.Profiles]: true,
  [TelemetryType.Syslog]: true,
  [TelemetryType.FluentLogs]: true,
  [TelemetryType.SecurityEvents]: true,
  [TelemetryType.KubernetesCostIngest]: true,
  [TelemetryType.SyslogStaged]: true,
  [TelemetryType.FluentLogsStaged]: true,
  [TelemetryType.SecurityEventsStaged]: true,
  [TelemetryType.KubernetesCostIngestStaged]: true,
  [TelemetryType.SessionReplay]: true,
  [TelemetryType.ProductAnalyticsEvents]: true,
  // A probe's monitor result or test, SNMP trap, device poll, incoming email.
  [TelemetryType.ProbeIngest]: false,
  [TelemetryType.ServerMonitorIngest]: false,
  // Incoming requests: heartbeats and webhooks a monitor waits for.
  [TelemetryType.IncomingRequestIngest]: false,
  [TelemetryType.IncomingRequestPending]: false,
  [TelemetryType.TelemetryMonitorEvaluation]: false,
};

export function isBulkTelemetryType(type: TelemetryType): boolean {
  return IS_BULK_TELEMETRY[type] === true;
}

/*
 * Exhaustive routing table so adding a new TelemetryType without assigning it
 * to a dedicated queue fails compilation.
 */
const QUEUE_KEY_BY_TELEMETRY_TYPE: Record<
  TelemetryType,
  "Telemetry" | "MonitorIngest" | "TelemetryMonitorEvaluation" | "SessionReplay"
> = {
  [TelemetryType.Logs]: "Telemetry",
  [TelemetryType.Traces]: "Telemetry",
  [TelemetryType.Metrics]: "Telemetry",
  [TelemetryType.Profiles]: "Telemetry",
  [TelemetryType.Syslog]: "Telemetry",
  [TelemetryType.FluentLogs]: "Telemetry",
  [TelemetryType.SecurityEvents]: "Telemetry",
  [TelemetryType.KubernetesCostIngest]: "Telemetry",
  [TelemetryType.SyslogStaged]: "Telemetry",
  [TelemetryType.FluentLogsStaged]: "Telemetry",
  [TelemetryType.SecurityEventsStaged]: "Telemetry",
  [TelemetryType.KubernetesCostIngestStaged]: "Telemetry",
  [TelemetryType.ProductAnalyticsEvents]: "Telemetry",
  [TelemetryType.SessionReplay]: "SessionReplay",
  [TelemetryType.ProbeIngest]: "MonitorIngest",
  [TelemetryType.ServerMonitorIngest]: "MonitorIngest",
  [TelemetryType.IncomingRequestIngest]: "MonitorIngest",
  [TelemetryType.IncomingRequestPending]: "MonitorIngest",
  [TelemetryType.TelemetryMonitorEvaluation]: "TelemetryMonitorEvaluation",
};

/*
 * Resolves the target BullMQ queue for a telemetry job type. Reads from the
 * live QueueName enum so Valkey integration tests that rename QueueName entries
 * route into their isolated test queues, with a literal fallback for partial
 * unit-test mocks.
 */
export function getQueueNameForTelemetryType(type: TelemetryType): QueueName {
  const key:
    | "Telemetry"
    | "MonitorIngest"
    | "TelemetryMonitorEvaluation"
    | "SessionReplay"
    | undefined = QUEUE_KEY_BY_TELEMETRY_TYPE[type];

  switch (key) {
    case "MonitorIngest":
      return QueueName.MonitorIngest ?? ("MonitorIngest" as QueueName);
    case "TelemetryMonitorEvaluation":
      return (
        QueueName.TelemetryMonitorEvaluation ??
        ("TelemetryMonitorEvaluation" as QueueName)
      );
    case "SessionReplay":
      return QueueName.SessionReplay ?? ("SessionReplay" as QueueName);
    case "Telemetry":
    default:
      return QueueName.Telemetry ?? ("Telemetry" as QueueName);
  }
}

/*
 * Pure bulk queues no longer share a queue with monitoring work, so jobs are
 * enqueued onto standard O(1) BullMQ wait lists without priority ZSET overhead.
 */
export function getTelemetryJobPriority(
  _type: TelemetryType,
): number | undefined {
  return undefined;
}

export interface IncomingEmailJobData {
  /*
   * Which monitor or workflow the mail is for, read from the recipient
   * address. Exactly one of the three is set: `secretKey` for a monitor's
   * generated `monitor-{secretKey}@` address, `customLocalPart` for a
   * monitor's custom one, `workflowSecretKey` for a workflow's Incoming Email
   * trigger, `workflow-{secretKey}@` (see IncomingEmailMonitorAddress). Jobs
   * queued before custom addresses existed carry `secretKey` only.
   */
  secretKey?: string | undefined;
  customLocalPart?: string | undefined;
  workflowSecretKey?: string | undefined;
  emailFrom: string;
  emailTo: string;
  /*
   * Every address in the To and Cc headers. A workflow is handed both lists;
   * a monitor evaluates `emailTo`, as it always has. Absent on jobs queued
   * before workflows received email.
   */
  emailToAddresses?: Array<string> | undefined;
  emailCcAddresses?: Array<string> | undefined;
  emailSubject: string;
  emailBody: string;
  emailBodyHtml: string | undefined;
  emailHeaders: Dictionary<string> | undefined;
  attachments:
    | Array<{
        filename: string;
        contentType: string;
        size: number;
      }>
    | undefined;
}

export interface ProbeIngestJobData {
  jobType: ProbeIngestJobType;
  ingestionTimestamp: Date;
  /*
   * For probe-response and monitor-test: { probeId, probeMonitorResponse },
   * where probeId is the probe that sent the result as it authenticated
   * (the route writes it from req.probe, never from the body) and
   * probeMonitorResponse the result as the probe put it on the wire. A job
   * queued before the route wrote it this way carries the whole request
   * body instead, whose top-level probeId is the one the probe
   * authenticated with - so it is read the same way.
   */
  probeMonitorResponse?: JSONObject | undefined;
  /*
   * For probe-response-batch: { probeId, probeMonitorResponses }, carrying a
   * bounded batch of check results sent together via POST
   * /probe/response/ingest-batch (#11744). `probeId` is the authenticated
   * sender stamped by the route.
   */
  probeMonitorResponses?:
    | {
        probeId: string;
        probeMonitorResponses: Array<JSONObject>;
      }
    | undefined;
  /*
   * For screenshots-staged: the kind of job it is once its checks'
   * screenshots are back, and where each of them is in the job's body
   * (TelemetryIngestJobData.bodyKey, ProbeIngestScreenshots, #12681).
   */
  stagedScreenshots?: StagedScreenshotsOfJob | undefined;
  testId?: string | undefined;
  // For incoming-email
  incomingEmail?: IncomingEmailJobData | undefined;
  /*
   * For snmp-trap: { probeId, snmpTrap }, probeId being the probe that
   * received the trap as it authenticated. Jobs queued earlier carry the
   * whole request body, whose top-level probeId is that same probe.
   */
  snmpTrap?: JSONObject | undefined;
  /*
   * For network-device-walk: the raw request body
   * ({ probeId, networkDeviceId, isOnline?, pollMode?, pingResponse?,
   *    snmpResponse?, monitoredAt }).
   *
   * Two probe generations write this. A ping-first probe sends `isOnline`
   * (device reachability: ping OR walk), `pollMode` ("ping" | "snmp"),
   * `pingResponse`, and `snmpResponse` only when a walk actually ran. An
   * older probe sends only `snmpResponse`. The processor derives what is
   * missing (pollMode "snmp", isOnline from the walk), so at least one of
   * `isOnline` / `snmpResponse` is always present here.
   */
  networkDeviceWalk?: JSONObject | undefined;
  /*
   * For network-device-poll: whose newest poll to process. The poll itself
   * is in NetworkDevicePollLatestStore; `pollId` is the one that queued the
   * job, which a newer poll of the device may have replaced.
   */
  networkDevicePoll?:
    | {
        probeId: string;
        networkDeviceId: string;
        pollId: string;
      }
    | undefined;
  /*
   * For snmp-trap-batch: whose waiting traps to process. The traps are in
   * SnmpTrapPendingStore.
   */
  snmpTrapBatch?:
    | {
        probeId: string;
        sourceIpAddress: string;
      }
    | undefined;
  /*
   * For monitor-sweep-evaluation: a heartbeat / server / probe-status sweep
   * check fanned out via QueueName.MonitorIngest (#11746).
   */
  monitorSweepEvaluation?: MonitorSweepEvaluationJobData | undefined;
}

export interface MonitorSweepEvaluationJobData {
  kind:
    | "incoming-request"
    | "incoming-email"
    | "server-monitor"
    | "probe-status";
  monitorId: string;
  projectId: string;
  payload?: JSONObject | undefined;
}

export interface ServerMonitorIngestJobData {
  secretKey: string;
  serverMonitorResponse: JSONObject;
  ingestionTimestamp: Date;
}

export interface IncomingRequestIngestJobData {
  secretKey: string;
  requestHeaders: Dictionary<string>;
  requestBody: string | JSONObject;
  requestMethod: string;
  ingestionTimestamp: Date;
  receivedViaProbeId?: string | undefined;
  /*
   * The SHA-256 of each incoming request secret the request presented, for
   * its project's secret requirement (IncomingRequestSecretGate). The secret
   * itself never reaches the queue: the endpoint takes X-OneUptime-Secret off
   * the request. Absent on a job queued before the requirement existed; the
   * worker then reads what the headers carry.
   */
  presentedSecretHashes?: Array<string> | undefined;
  /*
   * Why a signature the request presented was not accepted (issue #8500),
   * for a request the endpoint let through anyway: its project does not
   * require a secret yet. The monitor's record then says a wrong or expired
   * signature came, not that nothing did. A signature that was accepted is
   * in presentedSecretHashes instead, as the secret that made it.
   */
  signatureProblem?: IncomingRequestSecretProblem | undefined;
  /*
   * The service whose verification handshake the endpoint answered this
   * request as (IncomingMonitorRequest.answeredVerification). Absent for any
   * other request, and on a job queued before handshakes were answered.
   */
  answeredVerification?: WebhookVerificationProvider | undefined;
  /*
   * Set only on a job an earlier release queued with same-monitor
   * coalescing: its id in IncomingRequestLatestPayloadStore, the one slot
   * that release kept the monitor's newest request in. It tells the worker
   * to evaluate that slot's request, which may be newer than this copy. This
   * release keeps every request instead (IncomingRequestPendingStore) and
   * queues an IncomingRequestPending job, so only jobs queued during an
   * upgrade carry it.
   */
  coalescedPayloadId?: string | undefined;
  /*
   * For a Cron Job monitor: what the ping said (the start, success or fail
   * at the end of its URL) and the exit code it carried (?exitCode=). Absent
   * on a plain heartbeat URL, which a Cron Job reads as success.
   */
  cronJobEvent?: CronJobPingEvent | undefined;
  exitCode?: number | undefined;
}

/*
 * Which monitor's waiting requests to work through: the hash of its secret
 * key, which names its list in IncomingRequestPendingStore. The requests,
 * secret key included, are in the list, not on the job.
 */
export interface IncomingRequestPendingJobData {
  secretKeyHash: string;
}

/*
 * One telemetry monitor's check, as the scheduler queues it
 * (MonitorTelemetryMonitor). Its dates arrive as the ISO text the queue
 * keeps them in.
 */
export interface TelemetryMonitorEvaluationJobData {
  monitorId: string;
  projectId?: string | undefined;
  queuedAt: Date | string;
  /*
   * When the check was due: the end of the window it judges, however late
   * it runs - its workers were busy, a refused job was queued by the next
   * run, a failed one was tried again - so a monitor's windows follow on
   * from one another exactly (issue #11248). A job queued before this was
   * carried has none: its window ends when it was queued (queuedAt), which
   * the scheduler does at the moment the check is due.
   */
  dueAt?: Date | string | undefined;
}

export interface KubernetesCostIngestJobData {
  projectId: string;
  /*
   * KubernetesCostIngestPayload as posted by the agent's cost poller. Absent
   * on a staged job (KubernetesCostIngestStaged, #12279), whose payload is
   * its body (bodyKey): the worker reads it from there.
   */
  costPayload?: JSONObject | undefined;
  ingestionTimestamp: Date;
}

export interface SessionReplayIngestJobData {
  projectId: string;

  /*
   * The x-oneuptime-app-identifier header value the request was gated
   * against. Carried explicitly rather than re-read from the envelope so
   * the worker resolves the SAME application the gate authorized.
   */
  appIdentifier: string;

  /*
   * Base64 of the raw request body, present only for bodies at or under
   * SESSION_REPLAY_INLINE_STAGING_MAX_BYTES. Larger bodies travel via the
   * top-level `bodyKey` instead. A typical chunk is a few KB, so this keeps
   * almost every chunk out of Redis staging entirely.
   */
  inlineBodyBase64?: string;

  /* Wall-clock time the app tier accepted the chunk. Server-authoritative. */
  serverReceiveUnixMs: number;

  /* Sample percentage in force at the gate, stored to un-bias analytics. */
  samplePercentageAtCapture: number;

  /* Best-effort viewer geography source. Never stored; only the country is. */
  countryCode: string;
}

/*
 * One product analytics batch (issue #6444, part two), already parsed and
 * judged by the route: its events and metric points on the server's clock,
 * the application it was gated against, and the signed-in user's key - the
 * one-way HMAC, never the reference, which does not leave the request.
 */
export interface ProductAnalyticsEventsJobData {
  projectId: string;
  rumApplicationId: string;
  batchId: string;
  receivedAtUnixMs: number;
  countryCode: string;
  sessionId: string;
  visitorId: string;
  identifiedUserKey: string;
  userProperties: Record<string, string>;
  context: ProductAnalyticsWireContext;
  events: Array<ProductAnalyticsParsedEvent>;
  metrics: Array<ProductAnalyticsParsedMetric>;
}

export interface TelemetryIngestJobData {
  type: TelemetryType;
  projectId?: string;
  /*
   * Parsed JSON body, in the job's own data: only on a syslog, Fluent or
   * security events job an earlier release queued, which the worker still
   * reads. This release stages those bodies out of the job (the *Staged
   * types, #12279) and never sets it. OTel-type jobs (logs / traces /
   * metrics / profiles) must never use this field — their worker cases
   * resolve the payload exclusively through `bodyKey` below and throw if
   * it is missing.
   */
  requestBody?: JSONObject;
  /*
   * Redis key for the raw request body, written out-of-band by
   * TelemetryBodyStore before the job is enqueued. The worker
   * fetches the raw buffer via TelemetryBodyStore.readBody (and
   * deletes it via deleteBody only after the job succeeds) and
   * decodes (gzip / deflate / zstd inflate + protobuf or JSON) per
   * `bodyFormat` / `bodyEncoding`. Every OTel-type job carries
   * `bodyKey` + `bodyFormat` + `productType` — raw HTTP bodies are
   * stored as-is, while producers that hand us an already-parsed
   * object (gRPC, the cloud streams) are serialized to JSON
   * before storage so the worker has a single resolution path.
   * A probe ingest job of kind screenshots-staged carries the key of
   * its checks' screenshots (ProbeIngestScreenshots, #12681).
   */
  bodyKey?: string;
  bodyFormat?: OtelPayloadFormat;
  bodyEncoding?: OtelPayloadEncoding;
  /*
   * A staged syslog, Fluent, security events or Kubernetes cost body's size
   * once its coding is undone: the JSON its worker parses, known exactly
   * when it was staged (#12279). The worker's decode byte budget holds the
   * job to it before the body is read.
   */
  stagedBodyBytes?: number;
  /*
   * The size an OTel job's body says it decodes to, read off it here
   * without decompressing anything (readDecodeSizeHint, #12284): its own
   * length when it is not coded, gzip's ISIZE, or a zstd frame's content
   * size. Absent when the body declares none (deflate, a zstd frame
   * without one). The worker reserves its decode bytes from it, in place of
   * the 64 MiB ceiling, and inflates the body no further. Not a promise: a
   * gzip body of several members declares only its last, and a hostile one
   * whatever it likes, so the worker reads a body that inflates past it
   * again under the ceiling. Not the size a budget counts (ingestBytes).
   */
  decodeSizeHint?: number;
  productType?: ProductType;
  requestHeaders?: Record<string, string>;
  /*
   * The `pinnedServiceName` of the TelemetryIngestionKey that admitted this
   * request, when it has one. Carried ON THE JOB because the OTLP payload is
   * decoded in the WORKER, not here: the HTTP layer only ever sees the raw
   * (usually gzipped protobuf) bytes it stores via TelemetryBodyStore, so the
   * earliest point at which a `service.name` can be rewritten is after the
   * decode in ProcessTelemetry. See applyPinnedServiceName there.
   *
   * Absent on the overwhelming majority of jobs, and deliberately so: only a
   * key that actually has a pin configured (in practice a Browser key) sets
   * it, and an omitted field costs less in the per-job Redis payload than a
   * null on every single export.
   *
   * Safe to store here, unlike the ingestion token that is deliberately
   * projected OUT of `requestHeaders` below: this is not a credential.
   * It is a label the customer typed into the key's settings, and it is
   * stamped onto every resource that key writes — so it is already visible on
   * the ingested telemetry itself. Nothing can be authenticated with it, and
   * seeing it in a failed-job listing grants no access.
   */
  pinnedServiceName?: string;
  /*
   * Set only for a job a Mobile ingestion key admitted (issue #6457): the
   * worker keeps only a mobile app's own resource attributes and files the
   * batch as the pinned app's mobile RUM (PinRumClientResource), so a key
   * copied out of an app can write nothing else. Carried on the job for the
   * same reason as pinnedServiceName: the payload is decoded in the worker.
   */
  isMobileKey?: true;
  /*
   * The same for a job a Browser ingestion key admitted (issue #10539): the
   * worker keeps only a web page's own resource attributes and files the
   * batch as the page's browser RUM, so a key copied out of a page - its
   * Origin header is any a script likes - cannot file telemetry under a
   * host, a cluster, a cloud resource, a database or a backend service. A
   * flag of its own rather than a kind beside isMobileKey, so a worker of
   * the release before, during a rolling upgrade, still files a Mobile
   * key's batch as it always did.
   */
  isBrowserKey?: true;
  /*
   * Set only when the body was counted against an ingestion budget at an
   * estimate - a compressed OTLP/HTTP body, sized from its own header
   * (TelemetryIngestBodySize) - so the worker, once it has inflated the
   * body, adds the difference to the day it was counted on
   * (TelemetryIngestionBudget.reconcile). Absent on every other job.
   */
  ingestionBudgetCharge?: TelemetryIngestionBudgetJobCharge;
  /*
   * The size an ingestion budget counts the batch at, when it is not the
   * size of the body the worker reads back: an OTLP/gRPC export's protobuf
   * size (the worker holds the export as JSON), or the size a Fluent or
   * syslog request arrived at, before its handler reshaped it (#10102, set
   * only for a project whose batches are attributed). The worker shares it
   * out over the batch's resources (TelemetryIngestAttribution). Absent on
   * every other job, whose decoded body is that size.
   */
  ingestBytes?: number;
  ingestionTimestamp: Date;
  /*
   * Set when a worker handed the job back to the queue after it had begun
   * it - its rows held while ClickHouse refused them, when that worker shut
   * down (ProcessTelemetry). That run counted the batch against its budget
   * and its resources, so the next run must not count it again. A hand-back
   * uses none of the job's attempts, so attemptsMade cannot say so.
   */
  wasHandedBack?: boolean;
  /*
   * Set when an attempt failed before it counted the batch against its
   * resources' teams, labels and usage (TelemetryIngestAttribution): its
   * project's scrub rules could not be read (#12550). The attempt that
   * counts it - by its attemptsMade - is then this one, not the first, so a
   * retry that stores the batch counts it once.
   */
  attributionCountsOnAttempt?: number;
  // ProbeIngest-specific
  probeIngest?: ProbeIngestJobData;
  // ServerMonitorIngest-specific
  serverMonitorIngest?: ServerMonitorIngestJobData;
  // IncomingRequestIngest-specific
  incomingRequestIngest?: IncomingRequestIngestJobData;
  // IncomingRequestPending-specific
  incomingRequestPending?: IncomingRequestPendingJobData;
  // TelemetryMonitorEvaluation-specific
  telemetryMonitorEvaluation?: TelemetryMonitorEvaluationJobData;
  // KubernetesCostIngest-specific
  kubernetesCostIngest?: KubernetesCostIngestJobData;
  /*
   * SessionReplay-specific. Note the raw body reference is NOT in here: it
   * uses the top-level `bodyKey` above, because the post-success reclaim at
   * the bottom of ProcessTelemetry tests `jobData.bodyKey`. Nesting it would
   * leave every staged blob to expire on its own 6-hour TTL.
   */
  sessionReplayIngest?: SessionReplayIngestJobData;
  // ProductAnalyticsEvents-specific
  productAnalyticsEvents?: ProductAnalyticsEventsJobData;
}

// Legacy interfaces for backward compatibility
export interface LogsIngestJobData extends TelemetryIngestJobData {
  type: TelemetryType.Logs;
}

export interface TracesIngestJobData extends TelemetryIngestJobData {
  type: TelemetryType.Traces;
}

export interface MetricsIngestJobData extends TelemetryIngestJobData {
  type: TelemetryType.Metrics;
}

export interface ProfilesIngestJobData extends TelemetryIngestJobData {
  type: TelemetryType.Profiles;
}

export interface SyslogIngestJobData extends TelemetryIngestJobData {
  type: TelemetryType.Syslog;
}

/*
 * The OTel signal types whose worker cases resolve their payload via
 * `bodyKey` (see resolveOtelBody in ProcessTelemetry). Jobs of these
 * types MUST carry `bodyKey` + `bodyFormat` + `productType` or the
 * worker throws. Syslog / FluentLogs are exempt — their worker cases
 * read `requestBody` directly.
 */
const OTEL_TELEMETRY_TYPES: ReadonlyArray<TelemetryType> = [
  TelemetryType.Logs,
  TelemetryType.Traces,
  TelemetryType.Metrics,
  TelemetryType.Profiles,
];

/*
 * Fallback ProductType per OTel signal. The HTTP and gRPC entry points
 * stamp `req.productType` via middleware, but internal producers that
 * assemble a partial TelemetryRequest by hand (e.g. the Pyroscope
 * conversion path) may omit it — the worker needs it to pick the right
 * decoder, so derive it from the queue type when absent.
 */
const PRODUCT_TYPE_BY_TELEMETRY_TYPE: Partial<
  Record<TelemetryType, ProductType>
> = {
  [TelemetryType.Logs]: ProductType.Logs,
  [TelemetryType.Traces]: ProductType.Traces,
  [TelemetryType.Metrics]: ProductType.Metrics,
  [TelemetryType.Profiles]: ProductType.Profiles,
};

/*
 * The ingestion budget signal each queued telemetry type counts against.
 * Syslog and Fluent batches are logs; every type not listed (probe results,
 * monitor evaluations, Kubernetes cost, session replay, which has budgets of
 * its own) is not budgeted.
 */
const BUDGET_SIGNAL_BY_TELEMETRY_TYPE: Partial<
  Record<TelemetryType, TelemetryIngestionBudgetSignal>
> = {
  [TelemetryType.Logs]: ProductType.Logs,
  [TelemetryType.Syslog]: ProductType.Logs,
  [TelemetryType.FluentLogs]: ProductType.Logs,
  [TelemetryType.SyslogStaged]: ProductType.Logs,
  [TelemetryType.FluentLogsStaged]: ProductType.Logs,
  [TelemetryType.Traces]: ProductType.Traces,
  [TelemetryType.Metrics]: ProductType.Metrics,
  [TelemetryType.Profiles]: ProductType.Profiles,
  [TelemetryType.SecurityEvents]: ProductType.SecurityEvents,
  [TelemetryType.SecurityEventsStaged]: ProductType.SecurityEvents,
};

export const getTelemetryIngestionBudgetSignalForTelemetryType: (
  type: TelemetryType,
) => TelemetryIngestionBudgetSignal | null = (
  type: TelemetryType,
): TelemetryIngestionBudgetSignal | null => {
  return BUDGET_SIGNAL_BY_TELEMETRY_TYPE[type] ?? null;
};

/*
 * The ingest-shedding signal each bulk telemetry type maps to, including
 * SessionReplay, ProductAnalyticsEvents, and KubernetesCostIngest (#11744).
 * Monitoring types map to null and are never shed.
 */
const SHEDDING_SIGNAL_BY_TELEMETRY_TYPE: Partial<
  Record<TelemetryType, TelemetryIngestSheddingSignal>
> = {
  ...BUDGET_SIGNAL_BY_TELEMETRY_TYPE,
  [TelemetryType.SessionReplay]: ProductType.SessionReplay,
  [TelemetryType.ProductAnalyticsEvents]: "product-analytics-events",
  [TelemetryType.KubernetesCostIngest]: "kubernetes-cost",
  [TelemetryType.KubernetesCostIngestStaged]: "kubernetes-cost",
};

/*
 * The type a syslog, Fluent or security events batch is queued as by this
 * release: its body staged out of the job (#12279). Its job id still starts
 * with the type before it ("fluentlogs-<project>-..."), so every release's
 * TelemetryIngestShedding counts it under its signal while a rollout runs
 * two of them.
 */
const STAGED_TELEMETRY_TYPE: Partial<Record<TelemetryType, TelemetryType>> = {
  [TelemetryType.Syslog]: TelemetryType.SyslogStaged,
  [TelemetryType.FluentLogs]: TelemetryType.FluentLogsStaged,
  [TelemetryType.SecurityEvents]: TelemetryType.SecurityEventsStaged,
};

export const getStagedTelemetryType: (
  type: TelemetryType,
) => TelemetryType | null = (type: TelemetryType): TelemetryType | null => {
  return STAGED_TELEMETRY_TYPE[type] ?? null;
};

export const getTelemetryIngestSheddingSignalForTelemetryType: (
  type: TelemetryType,
) => TelemetryIngestSheddingSignal | null = (
  type: TelemetryType,
): TelemetryIngestSheddingSignal | null => {
  return SHEDDING_SIGNAL_BY_TELEMETRY_TYPE[type] ?? null;
};

export interface TelemetryIngestionBudgetEnqueueDecision {
  // false: the budget is used up and the batch is dropped, not queued.
  isAdmitted: boolean;
  // What the job carries for the worker to settle, when anything.
  jobCharge?: TelemetryIngestionBudgetJobCharge | undefined;
}

/*
 * Count a batch against its project's ingestion budget as it is queued -
 * once, whoever produced it:
 *
 *   - a request the ingest middleware or the gRPC server already admitted
 *     carries its charge (null when nothing was counted), and is not
 *     counted again;
 *   - one they checked without sizing (Pyroscope) is counted now, at the
 *     size it is stored with;
 *   - one that passed no gate - MQTT, the cloud streams, OneUptime's own
 *     collectors - is decided here. Its sender cannot be answered, so over a
 *     used-up budget it is dropped (and counted as dropped), and no
 *     per-second rate applies: a burst over one would only be lost.
 *
 * Exported for tests.
 */
export async function admitToTelemetryIngestionBudget(data: {
  req: Partial<TelemetryRequest>;
  signal: TelemetryIngestionBudgetSignal;
  measure: () => TelemetryIngestBodySize;
}): Promise<TelemetryIngestionBudgetEnqueueDecision> {
  const charge: TelemetryIngestionBudgetCharge | null | undefined =
    data.req.telemetryIngestionBudgetCharge;

  // A gate already decided it and counted nothing: no budget was in force.
  if (charge === null) {
    return { isAdmitted: true };
  }

  /*
   * The job carries what was counted when the worker has something to do
   * with it: settle a size counted at an estimate, or - for a project with
   * team or label budgets (#6386) - take back what one of them drops, so it
   * is not counted against the project's budget too. One lookup in an
   * in-process set, refreshed once a minute.
   */
  const toDecision: (
    counted: TelemetryIngestionBudgetCharge | null | undefined,
  ) => Promise<TelemetryIngestionBudgetEnqueueDecision> = async (
    counted: TelemetryIngestionBudgetCharge | null | undefined,
  ): Promise<TelemetryIngestionBudgetEnqueueDecision> => {
    if (!counted || counted.isPending) {
      return { isAdmitted: true };
    }

    const carries: boolean =
      !counted.isExact ||
      (
        await TelemetryIngestAttributionSettings.getTeamLabelBudgetProjects()
      ).has(counted.projectId);

    return {
      isAdmitted: true,
      jobCharge: carries
        ? TelemetryIngestionBudget.toJobCharge(counted)
        : undefined,
    };
  };

  if (charge && !charge.isPending) {
    return toDecision(charge);
  }

  if (charge && charge.isPending) {
    return toDecision(
      await TelemetryIngestionBudget.chargePending({
        charge: charge,
        size: data.measure(),
      }),
    );
  }

  if (!data.req.projectId) {
    return { isAdmitted: true };
  }

  const admission: TelemetryIngestionBudgetAdmission =
    await TelemetryIngestionBudget.admit({
      projectId: data.req.projectId,
      signal: data.signal,
      ingestionKeyPolicy: data.req.ingestionKeyPolicy ?? null,
      mode: TelemetryIngestionBudgetAdmissionMode.Drop,
      measure: data.measure,
    });

  if (admission.refusal) {
    return { isAdmitted: false };
  }

  return toDecision(admission.charge);
}

/*
 * The complete set of request headers that worker-side telemetry code
 * reads back off a queued job's `requestHeaders`. Everything stored on a
 * job is JSON-serialized into Redis PER JOB (and surfaces verbatim in
 * failed-job listings), so the enqueue path must project the incoming
 * headers down to exactly this set instead of copying the whole header
 * object — which would ship the raw ingestion token (x-oneuptime-token)
 * plus cookies / user-agent noise into Redis on every export.
 *
 * How this set was derived (re-verify when adding a consumer):
 *   - OtelIngestBaseService reads `x-oneuptime-service-name` as the
 *     service-name fallback (getServiceNameFromAttributes and
 *     getServiceNameFromHeaders) — the ONLY header any worker case
 *     reads from `jobData.requestHeaders` today.
 *   - SyslogIngestService / FluentLogsIngestService / the Common
 *     OpenTelemetryIngestService read no headers at all from the
 *     reconstructed request.
 *   - `content-type` / `content-encoding` are consumed at ENQUEUE time
 *     into `bodyFormat` / `bodyEncoding` (see addTelemetryIngestJob) and
 *     the worker decodes via those fields, never via headers — so they
 *     deliberately do not appear here.
 */
export const WORKER_CONSUMED_REQUEST_HEADERS: ReadonlyArray<string> = [
  "x-oneuptime-service-name",
];

/*
 * Project an incoming header map (Express `req.headers`, or the gRPC
 * metadata map flattened to strings) down to the worker-consumed
 * whitelist above. Keys are matched and emitted lowercased — Express and
 * grpc-js both lowercase header/metadata names already, but internal
 * producers (Pyroscope conversion, tests) build these objects by hand.
 * Values pass through UNCHANGED: `req.headers` can legally hold string
 * arrays and the worker's reader (getServiceNameFromHeaders) accepts
 * both shapes, exactly as it did when the whole header object was
 * carried verbatim.
 */
export function pickWorkerConsumedRequestHeaders(
  headers: Record<string, string | Array<string> | undefined>,
): Record<string, string> {
  const projectedHeaders: Record<string, string> = {};

  for (const headerName in headers) {
    const lowercasedHeaderName: string = headerName.toLowerCase();

    if (!WORKER_CONSUMED_REQUEST_HEADERS.includes(lowercasedHeaderName)) {
      continue;
    }

    const headerValue: string | Array<string> | undefined = headers[headerName];

    if (headerValue === undefined) {
      continue;
    }

    /*
     * The cast mirrors the previous `req.headers as Record<string,
     * string>` at the enqueue site: array values survive as arrays at
     * runtime and the worker-side reader handles them.
     */
    projectedHeaders[lowercasedHeaderName] = headerValue as string;
  }

  return projectedHeaders;
}

/*
 * The replacer the queue serializes decoded objects with (moved to its own
 * module for the compatible endpoints' translation threads), exported from
 * here as it always was.
 */
export { binaryToBase64Replacer };

/*
 * The size a raw OTel body declares it decodes to, read without
 * decompressing anything (#12284): its own length when it is not coded,
 * gzip's ISIZE (its last four bytes), or the content size a zstd frame's
 * header gives. null when it declares none - deflate never does, nor does
 * a zstd frame a streaming encoder wrote - or the bytes are not what their
 * coding says. The worker holds the job to it (decodeSizeHint).
 */
export function readDecodeSizeHint(
  body: Buffer,
  encoding: OtelPayloadEncoding,
): number | null {
  switch (encoding) {
    case "none":
      return body.length;
    case "gzip":
      return readGzipDeclaredSize(body);
    case "zstd":
      return readZstdDeclaredSize(body);
    default:
      return null;
  }
}

/*
 * AN UNCOMPRESSED OTEL BODY IS ZSTD-CODED BEFORE IT IS STORED (#12285).
 *
 * An OTLP/HTTP export is stored as it was sent, and the Collector's
 * otlphttp exporter gzips it. But grpc-js undoes an OTLP/gRPC export's
 * grpc-encoding before the handler sees its bytes, an SDK may send OTLP/HTTP
 * uncompressed, and the OTLP JSON that MQTT, the cloud streams and the
 * probe collections hand the queue is built here. Stored as they
 * came, those bodies sat in Valkey at five to ten times the size of the same
 * batch gzipped - for up to six hours while ClickHouse refuses inserts - and
 * Valkey's memory is what the ingest sheds load on (TelemetryIngestShedding).
 *
 * So a body of 64 KiB or more is coded with zstd's fastest level, in
 * libuv's thread pool rather than on the thread that takes the traffic
 * (zstdCodeAtFastestLevel), and the worker undoes it as it undoes a zstd
 * export: a 5 MiB OTLP/gRPC traces export is stored at about a ninth of
 * that. A smaller body saves too little to be worth the trip to the pool.
 * A body past the worker's ceiling is stored as it came, because the worker
 * inflates nothing past it, and so is one zstd cannot shrink. On a runtime
 * without zstd, or with TELEMETRY_BODY_STORE_COMPRESS=false, nothing is
 * coded.
 */
export const BODY_STORE_COMPRESS_MIN_BYTES: number = 64 * 1024;

let isBodyCodingFailureLogged: boolean = false;

/*
 * The body zstd-coded for the store, or null to store it as it came: under
 * 64 KiB, past the worker's ceiling, no smaller once coded, or coding off.
 * What it saved goes on the body store's bytes counter (compress_in and
 * compress_out), so the ratio can be read off a dashboard.
 */
export async function codeBodyForStore(body: Buffer): Promise<Buffer | null> {
  if (
    !TELEMETRY_BODY_STORE_COMPRESS ||
    body.length < BODY_STORE_COMPRESS_MIN_BYTES ||
    body.length > MAX_DECOMPRESSED_OTLP_BODY_BYTES
  ) {
    return null;
  }

  let coded: Buffer | null;

  try {
    coded = await zstdCodeAtFastestLevel(body);
  } catch (error) {
    // Stored as it came: no batch is refused for a coding the store can do without.
    if (!isBodyCodingFailureLogged) {
      isBodyCodingFailureLogged = true;
      logger.warn(
        `TelemetryQueueService: could not zstd-code a telemetry body for the store, so it is stored as it came: ${(error as Error)?.message || String(error)}`,
      );
    }

    return null;
  }

  if (!coded || coded.length >= body.length) {
    return null;
  }

  try {
    const counter: ReturnType<
      typeof AppMetrics.getTelemetryBodyStoreBytesCounter
    > = AppMetrics.getTelemetryBodyStoreBytesCounter();
    counter.add(body.length, { operation: "compress_in" });
    counter.add(coded.length, { operation: "compress_out" });
  } catch {
    // Ignore metric errors.
  }

  return coded;
}

// A decoded body as JSON, and whether a Buffer or a Uint8Array in it was written as base64.
interface DecodedBodyJson {
  json: string;
  isBinaryWritten: boolean;
}

/*
 * A decoded body as JSON with every Buffer and Uint8Array in it written as
 * base64 (binaryToBase64Replacer), as the worker reads them, noting whether
 * there was one.
 */
function stringifyWithBinaryAsBase64(body: unknown): DecodedBodyJson {
  let isBinaryWritten: boolean = false;

  const json: string = JSON.stringify(
    body,
    function (this: unknown, key: string, value: unknown): unknown {
      const written: unknown = binaryToBase64Replacer.call(this, key, value);

      // The replacer gives back the value it was given unless it wrote binary.
      if (!Object.is(written, value)) {
        isBinaryWritten = true;
      }

      return written;
    },
  );

  return { json: json, isBinaryWritten: isBinaryWritten };
}

export default class TelemetryQueueService {
  /*
   * Whether this process has logged a decoded body that held a Buffer or a
   * Uint8Array (#12283). Once is enough to find the producer.
   */
  private static isBinaryBodyLogged: boolean = false;

  /*
   * A decoded OTel body as the JSON the worker reads (#12283).
   *
   * A producer that built the body itself as OTLP JSON says so
   * (bodyIsPlainJson), and the body is written with a plain JSON.stringify.
   * binaryToBase64Replacer is called for every value and takes
   * JSON.stringify off V8's fast path: about four times the time on a 6 MiB
   * logs body, on the thread that also takes the traffic. The text is still
   * checked for what a Buffer or a non-empty Uint8Array becomes (BINARY_JSON).
   * If one got in after all, the body is written through the replacer, as it
   * always was.
   *
   * Any other decoded body (a legacy decoded-protobuf caller) goes through
   * the replacer. The first one that held binary is logged with its signal
   * and path, so the caller can be found and moved to raw bytes.
   */
  public static stringifyDecodedBody(
    req: TelemetryRequest,
    type: TelemetryType,
  ): string {
    if (req.bodyIsPlainJson === true) {
      const json: string = JSON.stringify(req.body);

      if (!BINARY_JSON.test(json)) {
        return json;
      }
    }

    const written: DecodedBodyJson = stringifyWithBinaryAsBase64(req.body);

    if (written.isBinaryWritten && !TelemetryQueueService.isBinaryBodyLogged) {
      TelemetryQueueService.isBinaryBodyLogged = true;

      logger.warn(
        `TelemetryQueueService: a decoded ${type} body${
          req.path ? ` for ${req.path}` : ""
        } held a Buffer or a Uint8Array, written as base64${
          req.bodyIsPlainJson === true
            ? ", though its producer set bodyIsPlainJson"
            : ""
        }. A producer that builds its body as OTLP JSON leaves binary out and sets bodyIsPlainJson; one that has the wire bytes queues them as they are.`,
      );
    }

    return written.json;
  }

  public static async addTelemetryIngestJob(
    req: TelemetryRequest,
    type: TelemetryType,
  ): Promise<void> {
    try {
      const jobData: TelemetryIngestJobData = {
        type,
        projectId: req.projectId.toString(),
        /*
         * Whitelist projection, NOT the raw header object: the job data
         * is JSON-serialized into Redis per job, and the raw headers
         * carry the ingestion token (x-oneuptime-token) — which would
         * otherwise sit in Redis and surface in failed-job listings —
         * plus cookies / user-agent noise the worker never reads. The
         * content-type / content-encoding reads further down use
         * `req.headers` directly, so they are unaffected by this.
         */
        requestHeaders: pickWorkerConsumedRequestHeaders(
          req.headers as Record<string, string | Array<string> | undefined>,
        ),
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
      };

      /*
       * The size a budget counts the batch at, where the worker could not
       * measure it from the body it reads back (an OTLP/gRPC export's
       * protobuf size): what the worker shares out over its resources.
       */
      const ingestBytes: unknown = (req as TelemetryRequest)
        .telemetryIngestBytes;

      if (
        typeof ingestBytes === "number" &&
        Number.isFinite(ingestBytes) &&
        ingestBytes >= 0
      ) {
        jobData.ingestBytes = Math.floor(ingestBytes);
      }

      const isRawBuffer: boolean =
        Buffer.isBuffer(req.body) || req.body instanceof Uint8Array;
      const isOtelType: boolean = OTEL_TELEMETRY_TYPES.includes(type);

      /*
       * Read through Partial<> rather than straight off `req`, because the
       * policy can genuinely be absent at runtime even though the type says
       * it is always there: the gRPC (GrpcServer.buildTelemetryRequest) and
       * MQTT (MqttServer) producers assemble a TelemetryRequest by hand after
       * authenticating the token themselves, so they never run the ingest
       * middleware that resolves and attaches a policy. The HTTP producers
       * (the four OTel routes, Syslog, Fluent, security events, and the
       * Pyroscope conversion path, which all forward the real Express
       * request) do carry one.
       */
      const ingestionKeyPolicy: TelemetryIngestionKeyPolicy | undefined = (
        req as Partial<TelemetryRequest>
      ).ingestionKeyPolicy;

      /*
       * Trimmed here as well as in PinServiceName: the worker trims before
       * stamping regardless, so normalizing at enqueue keeps the value in the
       * job payload byte-identical to the one that ends up on the telemetry,
       * and makes the "is there anything to pin" test below the same question
       * the worker will ask.
       */
      const pinnedServiceName: string = (
        ingestionKeyPolicy?.pinnedServiceName ?? ""
      ).trim();

      /*
       * Only the OTel signals carry the field. They are the only payloads
       * with a `service.name` to rewrite — PinServiceName walks resourceSpans
       * / resourceLogs / resourceMetrics — while Syslog and Fluent bodies are
       * not OTLP resource-shaped, and a Browser key cannot reach those
       * surfaces in the first place (BROWSER_ALLOWED_INGEST_SURFACES). Adding
       * it to those jobs would be dead weight in Redis AND would imply an
       * enforcement that does not happen in their worker cases.
       */
      if (isOtelType && pinnedServiceName) {
        jobData.pinnedServiceName = pinnedServiceName;
      }

      /*
       * A Mobile key writes only its app's mobile RUM (issue #6457), and a
       * Browser key only its page's browser RUM (issue #10539). Every OTel
       * job they make is marked, the ones the Sentry endpoint queues for a
       * Browser key's envelopes among them (CompatibleIngestService).
       */
      if (
        isOtelType &&
        ingestionKeyPolicy?.keyType === TelemetryIngestionKeyType.Mobile
      ) {
        jobData.isMobileKey = true;
      }

      if (
        isOtelType &&
        ingestionKeyPolicy?.keyType === TelemetryIngestionKeyType.Browser
      ) {
        jobData.isBrowserKey = true;
      }

      const budgetSignal: TelemetryIngestionBudgetSignal | null =
        getTelemetryIngestionBudgetSignalForTelemetryType(type);

      /*
       * A project far ahead of the workers, or a queue nearly full for
       * everyone (TelemetryIngestShedding, 2026-11-27): refused before
       * anything is stored for it, whichever producer made the batch. The
       * HTTP and gRPC ingest refuse it before it gets here; this is for the
       * rest - MQTT, the cloud streams, the compatible endpoints,
       * OneUptime's own collectors - which answer a TooManyRequests as they
       * answer a queue that cannot take the batch. Not asked again for a
       * request its producer asked about whole before queuing any of it
       * (telemetryIngestShedDecided: the compatible endpoints, Firehose),
       * so it is queued whole or refused whole (#12291).
       */
      if (budgetSignal && !req.telemetryIngestShedDecided) {
        const shed: TelemetryIngestionBudgetRefusal | null =
          TelemetryIngestShedding.getRefusal({
            projectId: req.projectId,
            signal: budgetSignal,
          });

        if (shed) {
          throw new TelemetryIngestShedError(shed);
        }
      }

      /*
       * Count the batch against its ingestion budget before anything is
       * stored for it, so a batch dropped over a used-up budget costs no
       * Redis body and no job. Measured lazily: a project without a budget
       * is never measured at all.
       */
      const admitToBudget: (
        measure: () => TelemetryIngestBodySize,
      ) => Promise<boolean> = async (
        measure: () => TelemetryIngestBodySize,
      ): Promise<boolean> => {
        if (!budgetSignal) {
          return true;
        }

        const decision: TelemetryIngestionBudgetEnqueueDecision =
          await admitToTelemetryIngestionBudget({
            req: req as Partial<TelemetryRequest>,
            signal: budgetSignal,
            measure: measure,
          });

        if (decision.jobCharge) {
          jobData.ingestionBudgetCharge = decision.jobCharge;
        }

        if (!decision.isAdmitted) {
          logger.debug(
            `Dropped a ${type} batch for project ${req.projectId?.toString()}: its ingestion budget is used up.`,
          );
        }

        return decision.isAdmitted;
      };

      if (isRawBuffer) {
        /*
         * Deferred-decode path: OTLP/HTTP middleware and OTLP/gRPC
         * pass-through both leave `req.body` as a raw Buffer, so we ship the
         * wire bytes + format metadata directly to TelemetryBodyStore and the
         * worker runs protobuf decode (OtlpWireDecoder) or JSON parse off the
         * request event loop. Wrap non-Buffer Uint8Arrays as a zero-copy view.
         */
        const buffer: Buffer = Buffer.isBuffer(req.body)
          ? (req.body as Buffer)
          : Buffer.from(
              (req.body as Uint8Array).buffer,
              (req.body as Uint8Array).byteOffset,
              (req.body as Uint8Array).byteLength,
            );
        /*
         * Every coding in the header is read, not just the first array
         * element - "gzip, zstd" must not pass as gzip.
         */
        const bodyEncoding: OtelPayloadEncoding | null =
          OtelPayloadDecoder.encodingFromContentEncoding(
            req.headers["content-encoding"],
          );

        /*
         * Backstop for OtelRequestMiddleware.parseBody, which answers 415
         * for these on every OTLP/HTTP route before the handler runs, so a
         * throw here means a new raw-body OTel producer skipped that check
         * (the ingest handlers turn it into a 503, so it fails loudly).
         * Refuse before storing anything: the worker cannot decode the
         * body, and falling back to "none" is the silent drop GH#3978 was.
         * Syslog / Fluent / security-event producers hand over the batch
         * their handler shaped (an object, staged as JSON below), never a
         * raw body, so the check is the OTel types' alone, as it was.
         */
        if (bodyEncoding === null && isOtelType) {
          throw new Error(
            `TelemetryQueueService: refusing ${type} body with unsupported Content-Encoding; OTLP/HTTP admission must answer 415 for it`,
          );
        }

        const contentType: string | undefined = headerValueToString(
          req.headers["content-type"],
        );
        const isProtobuf: boolean =
          !contentType ||
          contentType.includes("application/x-protobuf") ||
          contentType.includes("application/protobuf");

        const isBudgetAdmitted: boolean = await admitToBudget(
          (): TelemetryIngestBodySize => {
            /*
             * At the size its producer says a budget counts it at, when it
             * says (ingestBytes): a compatible endpoint's body decompressed,
             * or the OTLP JSON it became, which is stored compressed here
             * (CompatibleIngestService); an OTLP/gRPC export's protobuf
             * size, which is this body's own length. Else measured off the
             * body as it was sent.
             */
            if (jobData.ingestBytes !== undefined) {
              return { bytes: jobData.ingestBytes, isExact: true };
            }

            return measureRawTelemetryIngestBody({
              body: buffer,
              contentEncoding: req.headers["content-encoding"],
            });
          },
        );

        if (!isBudgetAdmitted) {
          return;
        }

        /*
         * Store the raw bytes out-of-band via TelemetryBodyStore
         * (binary Redis SET). The worker reads them back through
         * the same store. We only carry a small key reference in
         * the BullMQ job payload, which:
         *   - removes the synchronous base64 encode that used to
         *     burn ~150 ms on a 50 MB payload on the Express thread,
         *   - removes the ~33 % inflation from base64 in the BullMQ
         *     job state stored in Redis,
         *   - removes the matching base64 decode on the worker side.
         * The body SET completes before the BullMQ enqueue so a
         * worker can never pick up a job whose body hasn't landed.
         */
        const sentEncoding: OtelPayloadEncoding = bodyEncoding ?? "none";

        /*
         * An OTel body that came uncompressed - every OTLP/gRPC export,
         * whose grpc-encoding grpc-js undid - is zstd-coded before it is
         * stored (codeBodyForStore, #12285). One that came compressed is
         * stored exactly as it was sent.
         */
        const coded: Buffer | null =
          isOtelType && sentEncoding === "none"
            ? await codeBodyForStore(buffer)
            : null;

        jobData.bodyKey = await TelemetryBodyStore.storeBody(coded ?? buffer);
        jobData.bodyFormat = isProtobuf
          ? OtelPayloadFormat.Protobuf
          : OtelPayloadFormat.Json;
        jobData.bodyEncoding = coded ? "zstd" : sentEncoding;

        /*
         * The size the body declares it decodes to (#12284): the worker
         * reserves its decode bytes from it instead of the 64 MiB ceiling
         * every gzipped export used to hold while it was read. Read off the
         * body as it was sent: one coded here declares its own length.
         */
        if (isOtelType) {
          const decodeSizeHint: number | null = readDecodeSizeHint(
            buffer,
            sentEncoding,
          );

          if (decodeSizeHint !== null) {
            jobData.decodeSizeHint = decodeSizeHint;
          }
        }
        jobData.productType =
          req.productType ?? PRODUCT_TYPE_BY_TELEMETRY_TYPE[type];
      } else if (isOtelType) {
        /*
         * Parsed-object producers (e.g. the cloud streams, the probe
         * collections, or legacy decoded-object callers) hand us a decoded
         * JS object. The worker resolves OTel
         * payloads exclusively through `bodyKey` (resolveOtelBody throws
         * without it), so serialize the object back to JSON and store it
         * the same way as a raw body — every OTel-type job then carries
         * `bodyKey` + `bodyFormat` + `productType`, regardless of which
         * producer enqueued it. A body its producer built as OTLP JSON is
         * written without the replacer (stringifyDecodedBody, #12283).
         */
        const buffer: Buffer = Buffer.from(
          TelemetryQueueService.stringifyDecodedBody(req, type),
        );

        /*
         * Counted at the size it is stored with, unless a gate counted it -
         * or at the size its producer says a budget counts it at
         * (ingestBytes: a compatible endpoint's body decompressed, which
         * the OTLP JSON it became can be several times).
         */
        const isBudgetAdmitted: boolean = await admitToBudget(
          (): TelemetryIngestBodySize => {
            return {
              bytes: jobData.ingestBytes ?? buffer.length,
              isExact: true,
            };
          },
        );

        if (!isBudgetAdmitted) {
          return;
        }

        // zstd-coded once it is 64 KiB or more (codeBodyForStore, #12285).
        const coded: Buffer | null = await codeBodyForStore(buffer);

        jobData.bodyKey = await TelemetryBodyStore.storeBody(coded ?? buffer);
        jobData.bodyFormat = OtelPayloadFormat.Json;
        jobData.bodyEncoding = coded ? "zstd" : "none";
        // The JSON's length: what the worker reserves for it (#12284).
        jobData.decodeSizeHint = buffer.length;
        jobData.productType =
          req.productType ?? PRODUCT_TYPE_BY_TELEMETRY_TYPE[type];
      } else {
        const isBudgetAdmitted: boolean = await admitToBudget(
          (): TelemetryIngestBodySize => {
            return measureParsedTelemetryIngestBody({
              body: req.body,
              rawBody: (req as { rawBody?: string | undefined }).rawBody,
            });
          },
        );

        if (!isBudgetAdmitted) {
          return;
        }

        const stagedType: TelemetryType | null = getStagedTelemetryType(type);

        if (stagedType) {
          /*
           * Syslog / Fluent / security events: the batch its handler shaped
           * is staged out of the job (#12279) - serialized once, as the
           * job's data was, zstd-coded off the event loop and stored as an
           * OTLP body is - so the job's hash holds a key, not megabytes,
           * the body is deleted once the job succeeds, and the worker reads
           * it under its decode byte budget.
           */
          const staged: StagedJsonBody = await TelemetryJsonStaging.stage(
            req.body,
          );

          jobData.type = stagedType;
          jobData.bodyKey = await TelemetryBodyStore.storeBody(staged.body);
          jobData.bodyFormat = OtelPayloadFormat.Json;
          jobData.bodyEncoding = staged.encoding;
          jobData.stagedBodyBytes = staged.jsonBytes;
        } else {
          jobData.requestBody = req.body;
        }
      }

      /*
       * Named for the type the batch was handed in as, a staged one's too
       * (STAGED_TELEMETRY_TYPE): TelemetryIngestShedding reads the project
       * and signal off the id.
       */
      const jobId: string = `${type}-${req.projectId?.toString()}-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      try {
        await Queue.addJob(
          getQueueNameForTelemetryType(jobData.type),
          jobId,
          "ProcessTelemetry",
          jobData as unknown as JSONObject,
          {
            /*
             * Job ids carry a random UUID suffix and are therefore unique
             * (the unix-nano prefix alone is millisecond-precision and
             * collides under concurrency) — skip the duplicate-id
             * existence check (2 Redis round trips).
             */
            skipExistenceCheck: true,
          },
        );
      } catch (addJobError) {
        /*
         * The batch is refused (the exporter is answered 5xx and sends it
         * again), so no job will ever read the body stored for it: reclaim
         * it now rather than leave it in Valkey for the body's TTL.
         */
        if (jobData.bodyKey) {
          await TelemetryBodyStore.deleteBody(jobData.bodyKey);
        }

        throw addJobError;
      }

      logger.debug(`Added ${type} ingestion job: ${jobId}`);
    } catch (error) {
      /*
       * A refused batch is not an error of this server's: the flood it is
       * part of is logged once, where it is decided.
       */
      if (!(error instanceof TelemetryIngestShedError)) {
        logger.error(`Error adding ${type} ingestion job:`);
        logger.error(error);
      }
      throw error;
    }
  }

  public static async addLogIngestJob(req: TelemetryRequest): Promise<void> {
    return this.addTelemetryIngestJob(req, TelemetryType.Logs);
  }

  public static async addTraceIngestJob(req: TelemetryRequest): Promise<void> {
    return this.addTelemetryIngestJob(req, TelemetryType.Traces);
  }

  public static async addMetricIngestJob(req: TelemetryRequest): Promise<void> {
    return this.addTelemetryIngestJob(req, TelemetryType.Metrics);
  }

  public static async addProfileIngestJob(
    req: TelemetryRequest,
  ): Promise<void> {
    return this.addTelemetryIngestJob(req, TelemetryType.Profiles);
  }

  public static async addFluentLogIngestJob(
    req: TelemetryRequest,
  ): Promise<void> {
    return this.addTelemetryIngestJob(req, TelemetryType.FluentLogs);
  }

  public static async addSecurityEventsIngestJob(
    req: TelemetryRequest,
  ): Promise<void> {
    return this.addTelemetryIngestJob(req, TelemetryType.SecurityEvents);
  }

  /*
   * Queues one probe's check result (or monitor test result). `probeId` is
   * the probe that sent it, as it authenticated: the worker records the
   * result as that probe's and nobody else's (ProbeReportIdentity). Only
   * the result itself is queued with it - never the request body, which
   * carries the probe's key.
   */
  public static async addProbeIngestJob(data: {
    probeId: ObjectID;
    probeMonitorResponse: JSONObject;
    jobType: "probe-response" | "monitor-test";
    testId?: string;
    /*
     * When the ingest API received it, before any queueing: the worker
     * times a page its evaluation starts from then (OnCallPageTiming).
     */
    receivedAt?: Date | undefined;
  }): Promise<void> {
    try {
      const probeData: ProbeIngestJobData = {
        probeMonitorResponse: {
          probeId: data.probeId.toString(),
          probeMonitorResponse: data.probeMonitorResponse,
        },
        jobType: data.jobType,
        testId: data.testId,
        ingestionTimestamp: data.receivedAt || OneUptimeDate.getCurrentDate(),
      };

      const jobId: string = `probe-${data.jobType}-${data.testId || "general"}-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await this.queueProbeChecksJob({ probeIngest: probeData, jobId: jobId });

      logger.debug(`Added probe ingestion job: ${jobId}`);
    } catch (error) {
      logger.error(`Error adding probe ingestion job:`);
      logger.error(error);
      throw error;
    }
  }

  /*
   * Queues a bounded batch of check results from one authenticated probe
   * (POST /probe/response/ingest-batch, #11744). Cuts HTTP, auth, and BullMQ
   * enqueue overhead by 50x-200x while keeping per-probe identity binding.
   */
  public static async addProbeIngestBatchJob(data: {
    probeId: ObjectID;
    probeMonitorResponses: Array<JSONObject>;
    receivedAt?: Date | undefined;
  }): Promise<void> {
    if (data.probeMonitorResponses.length === 0) {
      return;
    }

    try {
      const receivedAt: Date =
        data.receivedAt || OneUptimeDate.getCurrentDate();
      const probeData: ProbeIngestJobData = {
        jobType: "probe-response-batch",
        ingestionTimestamp: receivedAt,
        probeMonitorResponses: {
          probeId: data.probeId.toString(),
          probeMonitorResponses: data.probeMonitorResponses,
        },
      };

      const jobId: string = `probe-probe-response-batch-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await this.queueProbeChecksJob({ probeIngest: probeData, jobId: jobId });

      logger.debug(
        `Added probe batch ingestion job (${data.probeMonitorResponses.length} responses): ${jobId}`,
      );
    } catch (error) {
      logger.error(`Error adding probe batch ingestion job:`);
      logger.error(error);
      throw error;
    }
  }

  /*
   * Queues a job of a probe's checks on MonitorIngest. Their screenshots
   * wait in the job-body store, not in the job (ProbeIngestScreenshots,
   * #12681), and a job the queue refuses leaves no body behind.
   */
  private static async queueProbeChecksJob(data: {
    probeIngest: ProbeIngestJobData;
    jobId: string;
  }): Promise<void> {
    const staged: StagedProbeIngestJob | null =
      await ProbeIngestScreenshots.stageJob(data.probeIngest);

    const jobData: TelemetryIngestJobData = {
      type: TelemetryType.ProbeIngest,
      ingestionTimestamp: OneUptimeDate.getCurrentDate(),
      probeIngest: staged ? staged.probeIngest : data.probeIngest,
      ...(staged ? { bodyKey: staged.bodyKey } : {}),
    };

    try {
      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        data.jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          /*
           * Job ids carry a random UUID suffix and are therefore unique
           * (the unix-nano prefix alone is millisecond-precision and
           * collides under concurrency) — skip the duplicate-id
           * existence check (2 Redis round trips).
           */
          skipExistenceCheck: true,
        },
      );
    } catch (addJobError) {
      // No job will read the screenshots stored for it.
      if (staged) {
        await TelemetryBodyStore.deleteBody(staged.bodyKey);
      }

      throw addJobError;
    }
  }

  /*
   * Queues one trap a probe received. `probeId` is that probe, as it
   * authenticated: traps are matched only to the devices it polls.
   *
   * At most one job per sender waits in a backlog: the trap is pushed onto
   * its sender's list (SnmpTrapPendingStore) and the sender's job, keyed by
   * (probe, source address) with BullMQ deduplication, works through the
   * list in order. No trap is skipped - traps are events, and the order of
   * a linkDown and the linkUp after it matters. A trap with no source
   * address to key it by is queued on its own, as before (the worker
   * refuses it).
   */
  public static async addSnmpTrapIngestJob(data: {
    probeId: ObjectID;
    snmpTrap: JSONObject;
    /*
     * When the ingest API received it, before any queueing: the worker
     * times a page its evaluation starts from then (OnCallPageTiming).
     */
    receivedAt?: Date | undefined;
  }): Promise<void> {
    try {
      const probeData: ProbeIngestJobData =
        TelemetryQueueService.getSnmpTrapJobData(data);

      const sourceIpAddress: string | undefined =
        TelemetryQueueService.getTrapSender(data.snmpTrap);

      if (sourceIpAddress) {
        await SnmpTrapPendingStore.push({
          probeId: data.probeId.toString(),
          sourceIpAddress: sourceIpAddress,
          payload: probeData,
        });

        await TelemetryQueueService.addSnmpTrapBatchJob({
          probeId: data.probeId.toString(),
          sourceIpAddress: sourceIpAddress,
        });

        return;
      }

      const jobData: TelemetryIngestJobData =
        TelemetryQueueService.getSnmpTrapJobDataWithoutSender(probeData);

      const jobId: string = `probe-snmp-trap-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          skipExistenceCheck: true,
        },
      );

      logger.debug(`Added SNMP trap ingestion job: ${jobId}`);
    } catch (error) {
      logger.error(`Error adding SNMP trap ingestion job:`);
      logger.error(error);
      throw error;
    }
  }

  /*
   * Queues the traps of a batch one probe received (POST
   * /probe/snmp-trap/batch, #12315) as addSnmpTrapIngestJob queues one
   * trap, in fewer round trips: each sender's traps are pushed onto its list
   * in one push, in the order the probe took them, every sender's push goes
   * in one pipeline, and the jobs - one per sender, deduplicated as each
   * trap's was - in one bulk add. So a storm's fifty traps from one device
   * cost one push and one job, not fifty of each. A trap with no source
   * address is queued on its own, as before.
   */
  public static async addSnmpTrapIngestJobs(data: {
    probeId: ObjectID;
    snmpTraps: Array<JSONObject>;
    // When the ingest API received the batch, as for one trap.
    receivedAt?: Date | undefined;
  }): Promise<void> {
    if (data.snmpTraps.length === 0) {
      return;
    }

    try {
      const probeId: string = data.probeId.toString();
      const receivedAt: Date =
        data.receivedAt || OneUptimeDate.getCurrentDate();

      // Each sender's traps, in order; a Map keeps the senders in order too.
      const trapsBySender: Map<string, Array<ProbeIngestJobData>> = new Map<
        string,
        Array<ProbeIngestJobData>
      >();
      const trapsWithoutSender: Array<ProbeIngestJobData> = [];

      for (const snmpTrap of data.snmpTraps) {
        const probeData: ProbeIngestJobData =
          TelemetryQueueService.getSnmpTrapJobData({
            probeId: data.probeId,
            snmpTrap: snmpTrap,
            receivedAt: receivedAt,
          });

        const sourceIpAddress: string | undefined =
          TelemetryQueueService.getTrapSender(snmpTrap);

        if (!sourceIpAddress) {
          trapsWithoutSender.push(probeData);
          continue;
        }

        const senderTraps: Array<ProbeIngestJobData> =
          trapsBySender.get(sourceIpAddress) || [];
        senderTraps.push(probeData);
        trapsBySender.set(sourceIpAddress, senderTraps);
      }

      // Stored BEFORE any job is added: every job that runs finds its traps.
      await SnmpTrapPendingStore.pushMany(
        Array.from(trapsBySender.entries()).map(
          ([sourceIpAddress, payloads]: [
            string,
            Array<ProbeIngestJobData>,
          ]) => {
            return {
              probeId: probeId,
              sourceIpAddress: sourceIpAddress,
              payloads: payloads,
            };
          },
        ),
      );

      const jobs: Array<QueueBulkJobInput> = [];

      for (const sourceIpAddress of trapsBySender.keys()) {
        const sender: { probeId: string; sourceIpAddress: string } = {
          probeId: probeId,
          sourceIpAddress: sourceIpAddress,
        };

        jobs.push({
          jobId: `probe-snmp-trap-batch-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`,
          jobName: "ProcessTelemetry",
          data: TelemetryQueueService.getSnmpTrapBatchJobData(
            sender,
          ) as unknown as JSONObject,
          options: {
            deduplication:
              TelemetryQueueService.getSnmpTrapBatchJobDeduplication(sender),
          },
        });
      }

      for (const probeData of trapsWithoutSender) {
        jobs.push({
          jobId: `probe-snmp-trap-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`,
          jobName: "ProcessTelemetry",
          data: TelemetryQueueService.getSnmpTrapJobDataWithoutSender(
            probeData,
          ) as unknown as JSONObject,
        });
      }

      // Every one a probe-ingest job, routed as one trap's is.
      await Queue.addJobs(
        getQueueNameForTelemetryType(TelemetryType.ProbeIngest),
        jobs,
      );

      logger.debug(
        `Added ${jobs.length} SNMP trap job(s) for a batch of ${data.snmpTraps.length} trap(s) from probe ${probeId}`,
      );
    } catch (error) {
      logger.error(`Error adding a batch of SNMP trap ingestion jobs:`);
      logger.error(error);
      throw error;
    }
  }

  /*
   * Queues the job that processes a sender's waiting traps - unless one is
   * waiting already, which will process them. Added while the sender's job
   * is running, it is queued after it (keepLastIfActive), so a trap pushed
   * while a job drains the list is never left behind.
   */
  public static async addSnmpTrapBatchJob(data: {
    probeId: string;
    sourceIpAddress: string;
  }): Promise<void> {
    const jobData: TelemetryIngestJobData =
      TelemetryQueueService.getSnmpTrapBatchJobData(data);

    const jobId: string = `probe-snmp-trap-batch-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

    await Queue.addJob(
      getQueueNameForTelemetryType(jobData.type),
      jobId,
      "ProcessTelemetry",
      jobData as unknown as JSONObject,
      {
        skipExistenceCheck: true,
        deduplication:
          TelemetryQueueService.getSnmpTrapBatchJobDeduplication(data),
      },
    );

    logger.debug(`Added SNMP trap batch job: ${jobId}`);
  }

  // A trap as its sender's list - or its own job - carries it.
  private static getSnmpTrapJobData(data: {
    probeId: ObjectID;
    snmpTrap: JSONObject;
    receivedAt?: Date | undefined;
  }): ProbeIngestJobData {
    return {
      jobType: "snmp-trap",
      snmpTrap: {
        probeId: data.probeId.toString(),
        snmpTrap: data.snmpTrap,
      },
      ingestionTimestamp: data.receivedAt || OneUptimeDate.getCurrentDate(),
    };
  }

  // The data of the job that processes a sender's waiting traps.
  private static getSnmpTrapBatchJobData(data: {
    probeId: string;
    sourceIpAddress: string;
  }): TelemetryIngestJobData {
    return {
      type: TelemetryType.ProbeIngest,
      ingestionTimestamp: OneUptimeDate.getCurrentDate(),
      probeIngest: {
        jobType: "snmp-trap-batch",
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        snmpTrapBatch: {
          probeId: data.probeId,
          sourceIpAddress: data.sourceIpAddress,
        },
      },
    };
  }

  /*
   * One job per sender: added while the sender's job waits, it is dropped;
   * while it runs, it is queued after it (keepLastIfActive).
   */
  private static getSnmpTrapBatchJobDeduplication(data: {
    probeId: string;
    sourceIpAddress: string;
  }): { id: string; keepLastIfActive: boolean } {
    return {
      id: TelemetryQueueService.getSnmpTrapDeduplicationId(data),
      keepLastIfActive: true,
    };
  }

  // The data of the job of a trap with no source address to key a list by.
  private static getSnmpTrapJobDataWithoutSender(
    probeData: ProbeIngestJobData,
  ): TelemetryIngestJobData {
    return {
      type: TelemetryType.ProbeIngest,
      ingestionTimestamp: OneUptimeDate.getCurrentDate(),
      probeIngest: probeData,
    };
  }

  public static getSnmpTrapDeduplicationId(data: {
    probeId: string;
    sourceIpAddress: string;
  }): string {
    return `snmp-trap-${data.probeId}-${data.sourceIpAddress}`;
  }

  // The address a trap came from, as its sender's key; undefined when none.
  public static getTrapSender(snmpTrap: JSONObject): string | undefined {
    const source: unknown = snmpTrap["sourceIpAddress"];

    if (typeof source !== "string") {
      return undefined;
    }

    const trimmed: string = source.trim();

    return trimmed && trimmed.length <= 100 ? trimmed : undefined;
  }

  /*
   * Queues one device poll. At most one per device waits in a backlog: the
   * poll is stored as the device's newest (NetworkDevicePollLatestStore) and
   * the device's job, keyed by (probe, device) with BullMQ deduplication,
   * processes whatever is newest when it runs. What a poll skipped that way
   * loses - and what it does not - is written up in
   * NetworkDevicePollLatestStore. A poll with no ids to key it by is queued
   * on its own, as before (the worker refuses it).
   */
  public static async addNetworkDeviceWalkJob(data: {
    walkRequestBody: JSONObject;
    /*
     * When the ingest API received it, before any queueing: the worker
     * times a page its evaluation starts from then (OnCallPageTiming).
     */
    receivedAt?: Date | undefined;
  }): Promise<void> {
    try {
      const probeData: ProbeIngestJobData = {
        jobType: "network-device-walk",
        networkDeviceWalk: data.walkRequestBody,
        ingestionTimestamp: data.receivedAt || OneUptimeDate.getCurrentDate(),
      };

      const probeId: unknown = data.walkRequestBody["probeId"];
      const networkDeviceId: unknown = data.walkRequestBody["networkDeviceId"];

      const canCoalesce: boolean =
        typeof probeId === "string" &&
        typeof networkDeviceId === "string" &&
        ObjectID.isValidUUID(probeId) &&
        ObjectID.isValidUUID(networkDeviceId);

      let jobData: TelemetryIngestJobData;

      if (canCoalesce) {
        const pollId: string = ObjectID.generate().toString();

        // Stored BEFORE the job is added: the job that runs finds it.
        await NetworkDevicePollLatestStore.store({
          probeId: probeId as string,
          networkDeviceId: networkDeviceId as string,
          pollId: pollId,
          payload: probeData,
        });

        jobData = {
          type: TelemetryType.ProbeIngest,
          ingestionTimestamp: OneUptimeDate.getCurrentDate(),
          probeIngest: {
            jobType: "network-device-poll",
            ingestionTimestamp: probeData.ingestionTimestamp,
            networkDevicePoll: {
              probeId: probeId as string,
              networkDeviceId: networkDeviceId as string,
              pollId: pollId,
            },
          },
        };
      } else {
        jobData = {
          type: TelemetryType.ProbeIngest,
          ingestionTimestamp: OneUptimeDate.getCurrentDate(),
          probeIngest: probeData,
        };
      }

      const jobId: string = `probe-network-device-walk-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          skipExistenceCheck: true,
          ...(canCoalesce
            ? {
                deduplication: {
                  id: TelemetryQueueService.getNetworkDevicePollDeduplicationId(
                    {
                      probeId: probeId as string,
                      networkDeviceId: networkDeviceId as string,
                    },
                  ),
                  keepLastIfActive: true,
                },
              }
            : {}),
        },
      );

      logger.debug(`Added network device walk ingestion job: ${jobId}`);
    } catch (error) {
      logger.error(`Error adding network device walk ingestion job:`);
      logger.error(error);
      throw error;
    }
  }

  /*
   * Queues a bounded batch of device polls from one authenticated probe
   * (POST /probe/network-device/response/ingest-batch, #11922).
   *
   * Preserves per-device coalescing (NetworkDevicePollLatestStore + BullMQ
   * deduplication with keepLastIfActive) while reducing N sequential Redis
   * writes and N BullMQ enqueues to one Redis pipeline plus one BullMQ bulk
   * pipeline. If the same (probeId, networkDeviceId) appears multiple times
   * in one batch, the last report wins (matching sequential store order) and
   * only one deduplicated job is enqueued for that device.
   */
  public static async addNetworkDeviceWalkJobBatch(data: {
    probeId: ObjectID;
    walkRequestBodies: Array<JSONObject>;
    receivedAt?: Date | undefined;
  }): Promise<void> {
    if (data.walkRequestBodies.length === 0) {
      return;
    }

    try {
      const receivedAt: Date =
        data.receivedAt || OneUptimeDate.getCurrentDate();
      const queuedAt: Date = OneUptimeDate.getCurrentDate();
      const baseNano: number = OneUptimeDate.getCurrentDateAsUnixNano();
      const authenticatedProbeId: string = data.probeId.toString();

      interface CoalescedPollEntry {
        probeId: string;
        networkDeviceId: string;
        pollId: string;
        payload: ProbeIngestJobData;
      }

      const coalescedByKey: Map<string, CoalescedPollEntry> = new Map<
        string,
        CoalescedPollEntry
      >();
      const nonCoalescedPayloads: Array<ProbeIngestJobData> = [];

      for (const walkRequestBody of data.walkRequestBodies) {
        const boundWalkRequestBody: JSONObject = {
          ...walkRequestBody,
          probeId: authenticatedProbeId,
        };
        const probeData: ProbeIngestJobData = {
          jobType: "network-device-walk",
          networkDeviceWalk: boundWalkRequestBody,
          ingestionTimestamp: receivedAt,
        };

        const networkDeviceId: unknown =
          boundWalkRequestBody["networkDeviceId"];

        const canCoalesce: boolean =
          typeof networkDeviceId === "string" &&
          ObjectID.isValidUUID(authenticatedProbeId) &&
          ObjectID.isValidUUID(networkDeviceId);

        if (canCoalesce) {
          const deviceIdStr: string = networkDeviceId as string;
          const dedupKey: string = `${authenticatedProbeId}:${deviceIdStr}`;

          coalescedByKey.set(dedupKey, {
            probeId: authenticatedProbeId,
            networkDeviceId: deviceIdStr,
            pollId: ObjectID.generate().toString(),
            payload: probeData,
          });
        } else {
          nonCoalescedPayloads.push(probeData);
        }
      }

      const coalescedEntries: Array<CoalescedPollEntry> = Array.from(
        coalescedByKey.values(),
      );

      if (coalescedEntries.length > 0) {
        // Stored BEFORE any job is added: every job that runs finds its newest poll.
        await NetworkDevicePollLatestStore.storeMany(coalescedEntries);
      }

      const bulkJobs: Array<QueueBulkJobInput> = [];

      for (const entry of coalescedEntries) {
        const jobData: TelemetryIngestJobData = {
          type: TelemetryType.ProbeIngest,
          ingestionTimestamp: queuedAt,
          probeIngest: {
            jobType: "network-device-poll",
            ingestionTimestamp: entry.payload.ingestionTimestamp,
            networkDevicePoll: {
              probeId: entry.probeId,
              networkDeviceId: entry.networkDeviceId,
              pollId: entry.pollId,
            },
          },
        };

        bulkJobs.push({
          jobId: `probe-network-device-walk-${baseNano}-${ObjectID.generate().toString()}`,
          jobName: "ProcessTelemetry",
          data: jobData as unknown as JSONObject,
          options: {
            deduplication: {
              id: TelemetryQueueService.getNetworkDevicePollDeduplicationId({
                probeId: entry.probeId,
                networkDeviceId: entry.networkDeviceId,
              }),
              keepLastIfActive: true,
            },
          },
        });
      }

      for (const probeData of nonCoalescedPayloads) {
        const jobData: TelemetryIngestJobData = {
          type: TelemetryType.ProbeIngest,
          ingestionTimestamp: queuedAt,
          probeIngest: probeData,
        };

        bulkJobs.push({
          jobId: `probe-network-device-walk-${baseNano}-${ObjectID.generate().toString()}`,
          jobName: "ProcessTelemetry",
          data: jobData as unknown as JSONObject,
        });
      }

      await Queue.addJobs(
        getQueueNameForTelemetryType(TelemetryType.ProbeIngest),
        bulkJobs,
      );

      logger.debug(
        `Added ${bulkJobs.length} network device walk ingestion job(s) from batch of ${data.walkRequestBodies.length} poll(s)`,
      );
    } catch (error) {
      logger.error(`Error adding network device walk batch ingestion jobs:`);
      logger.error(error);
      throw error;
    }
  }

  public static getNetworkDevicePollDeduplicationId(data: {
    probeId: string;
    networkDeviceId: string;
  }): string {
    return `network-device-poll-${data.probeId}-${data.networkDeviceId}`;
  }

  public static async addIncomingEmailJob(data: {
    secretKey?: string | undefined;
    customLocalPart?: string | undefined;
    workflowSecretKey?: string | undefined;
    emailFrom: string;
    emailTo: string;
    emailToAddresses?: Array<string> | undefined;
    emailCcAddresses?: Array<string> | undefined;
    emailSubject: string;
    emailBody: string;
    emailBodyHtml?: string | undefined;
    emailHeaders?: Dictionary<string> | undefined;
    attachments?:
      | Array<{
          filename: string;
          contentType: string;
          size: number;
        }>
      | undefined;
    /*
     * When the ingest API received it, before any queueing: the worker
     * times a page its evaluation starts from then (OnCallPageTiming).
     */
    receivedAt?: Date | undefined;
  }): Promise<void> {
    try {
      const probeData: ProbeIngestJobData = {
        jobType: "incoming-email",
        ingestionTimestamp: data.receivedAt || OneUptimeDate.getCurrentDate(),
        incomingEmail: {
          secretKey: data.secretKey,
          customLocalPart: data.customLocalPart,
          workflowSecretKey: data.workflowSecretKey,
          emailFrom: data.emailFrom,
          emailTo: data.emailTo,
          emailToAddresses: data.emailToAddresses,
          emailCcAddresses: data.emailCcAddresses,
          emailSubject: data.emailSubject,
          emailBody: data.emailBody,
          emailBodyHtml: data.emailBodyHtml,
          emailHeaders: data.emailHeaders,
          attachments: data.attachments,
        },
      };

      const jobData: TelemetryIngestJobData = {
        type: TelemetryType.ProbeIngest,
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        probeIngest: probeData,
      };

      /*
       * The recipient is deliberately not part of the id: it is the monitor's
       * or the workflow's credential, and job ids end up in queue dashboards
       * and logs.
       */
      const jobId: string = `incoming-email-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          /*
           * Job ids carry a random UUID suffix and are therefore unique
           * (the unix-nano prefix alone is millisecond-precision and
           * collides under concurrency) — skip the duplicate-id
           * existence check (2 Redis round trips).
           */
          skipExistenceCheck: true,
        },
      );

      logger.debug(`Added incoming email ingestion job: ${jobId}`);
    } catch (error) {
      logger.error(`Error adding incoming email ingestion job:`);
      logger.error(error);
      throw error;
    }
  }

  public static async addServerMonitorIngestJob(data: {
    secretKey: string;
    serverMonitorResponse: JSONObject;
    /*
     * When the ingest API received it, before any queueing: the worker
     * times a page its evaluation starts from then (OnCallPageTiming).
     */
    receivedAt?: Date | undefined;
  }): Promise<void> {
    try {
      const serverMonitorData: ServerMonitorIngestJobData = {
        secretKey: data.secretKey,
        serverMonitorResponse: data.serverMonitorResponse,
        ingestionTimestamp: data.receivedAt || OneUptimeDate.getCurrentDate(),
      };

      const jobData: TelemetryIngestJobData = {
        type: TelemetryType.ServerMonitorIngest,
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        serverMonitorIngest: serverMonitorData,
      };

      const jobId: string = `server-monitor-${data.secretKey}-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          /*
           * Job ids carry a random UUID suffix and are therefore unique
           * (the unix-nano prefix alone is millisecond-precision and
           * collides under concurrency) — skip the duplicate-id
           * existence check (2 Redis round trips).
           */
          skipExistenceCheck: true,
        },
      );

      logger.debug(`Added server monitor ingestion job: ${jobId}`);
    } catch (error) {
      logger.error(`Error adding server monitor ingestion job:`);
      logger.error(error);
      throw error;
    }
  }

  public static async addIncomingRequestIngestJob(data: {
    secretKey: string;
    requestHeaders: Dictionary<string>;
    requestBody: string | JSONObject;
    requestMethod: string;
    receivedViaProbeId?: string | undefined;
    /*
     * When the endpoint received the request. Carried on the job so the
     * worker records the heartbeat at its arrival time, not at the time the
     * queue got around to it.
     */
    receivedAt?: Date | undefined;
    // See IncomingRequestIngestJobData.presentedSecretHashes.
    presentedSecretHashes?: Array<string> | undefined;
    // See IncomingRequestIngestJobData.signatureProblem.
    signatureProblem?: IncomingRequestSecretProblem | undefined;
    // See IncomingRequestIngestJobData.answeredVerification.
    answeredVerification?: WebhookVerificationProvider | undefined;
    // See IncomingRequestIngestJobData.cronJobEvent and exitCode.
    cronJobEvent?: CronJobPingEvent | undefined;
    exitCode?: number | undefined;
  }): Promise<void> {
    try {
      const incomingRequestData: IncomingRequestIngestJobData = {
        secretKey: data.secretKey,
        requestHeaders: data.requestHeaders,
        requestBody: data.requestBody,
        requestMethod: data.requestMethod,
        ingestionTimestamp: data.receivedAt || OneUptimeDate.getCurrentDate(),
        receivedViaProbeId: data.receivedViaProbeId,
        presentedSecretHashes: data.presentedSecretHashes,
        ...(data.signatureProblem
          ? { signatureProblem: data.signatureProblem }
          : {}),
        ...(data.answeredVerification
          ? { answeredVerification: data.answeredVerification }
          : {}),
        ...(data.cronJobEvent ? { cronJobEvent: data.cronJobEvent } : {}),
        ...(data.exitCode !== undefined ? { exitCode: data.exitCode } : {}),
      };

      if (INCOMING_REQUEST_INGEST_COALESCE_ENABLED) {
        /*
         * Coalesce same-monitor incoming requests. An external sender can
         * hammer one monitor's incoming-request URL at an arbitrary rate;
         * as a job each, they would fan out into many concurrent
         * monitorResource() calls all contending on the same per-monitor
         * lock ("Acquire mutex ... timeout"), and be judged in whatever order
         * they won it. So the request is kept behind the monitor's others
         * (IncomingRequestPendingStore), and the monitor has one job at a
         * time that works through them in the order they arrived: every one
         * of them for a monitor whose criteria group by a payload field, the
         * newest for any other (ProcessIncomingRequestIngest). Kept BEFORE
         * the job is added, so the job that runs always finds it.
         */
        const kept: PushedIncomingRequest =
          await IncomingRequestPendingStore.push({
            secretKey: data.secretKey,
            requestId: ObjectID.generate().toString(),
            payload: incomingRequestData,
          });

        if (kept.skipped > 0) {
          logger.debug(
            `Incoming request kept; ${kept.skipped} older waiting request(s) of its monitor were skipped to stay within the limit.`,
          );
        }

        await TelemetryQueueService.addIncomingRequestPendingJob({
          secretKeyHash: IncomingRequestPendingStore.getSecretKeyHash(
            data.secretKey,
          ),
        });

        return;
      }

      /*
       * Coalescing turned off (INCOMING_REQUEST_INGEST_COALESCE_ENABLED=false,
       * an operator's switch): every request is a job of its own, carrying
       * it, evaluated whenever a worker takes it.
       */
      const jobData: TelemetryIngestJobData = {
        type: TelemetryType.IncomingRequestIngest,
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        incomingRequestIngest: incomingRequestData,
      };

      const jobId: string = `incoming-request-${data.secretKey}-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          /*
           * Job ids carry a random UUID suffix and are therefore unique
           * (the unix-nano prefix alone is millisecond-precision and
           * collides under concurrency) — skip the duplicate-id
           * existence check (2 Redis round trips).
           */
          skipExistenceCheck: true,
        },
      );

      logger.debug(`Added incoming request ingestion job: ${jobId}`);
    } catch (error) {
      logger.error(`Error adding incoming request ingestion job:`);
      logger.error(error);
      throw error;
    }
  }

  /*
   * Queues the job that works through a monitor's waiting requests - unless
   * one is waiting already, which will. Added while the monitor's job is
   * running, it is queued after it (keepLastIfActive), so a request kept
   * while a job works through the list is never left behind. A job that
   * stopped before the end of the list queues itself this way, behind every
   * job already waiting, so one sender takes its turn with everyone else.
   *
   * `delayInMs` holds the job back: a job whose last attempt failed queues
   * the next one a while later, so the requests still waiting are not left
   * without a job.
   */
  public static async addIncomingRequestPendingJob(data: {
    secretKeyHash: string;
    delayInMs?: number | undefined;
  }): Promise<void> {
    const jobData: TelemetryIngestJobData = {
      type: TelemetryType.IncomingRequestPending,
      ingestionTimestamp: OneUptimeDate.getCurrentDate(),
      incomingRequestPending: {
        secretKeyHash: data.secretKeyHash,
      },
    };

    /*
     * Neither the id nor the deduplication id spells out the secret key: it
     * is the monitor's credential, and ids end up in queue dashboards and
     * logs.
     */
    const jobId: string = `incoming-request-pending-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

    await Queue.addJob(
      getQueueNameForTelemetryType(jobData.type),
      jobId,
      "ProcessTelemetry",
      jobData as unknown as JSONObject,
      {
        skipExistenceCheck: true,
        ...(data.delayInMs && data.delayInMs > 0
          ? { delayInMs: data.delayInMs }
          : {}),
        deduplication: {
          id: TelemetryQueueService.getIncomingRequestPendingDeduplicationId(
            data.secretKeyHash,
          ),
          keepLastIfActive: true,
        },
      },
    );

    logger.debug(`Added incoming request job: ${jobId}`);
  }

  /*
   * One job at a time per monitor. Not the id an earlier release's jobs were
   * deduplicated by (`incoming-request-<secret key>`): during an upgrade a
   * job of each kind may be queued for a monitor, and neither may swallow the
   * other's add.
   */
  public static getIncomingRequestPendingDeduplicationId(
    secretKeyHash: string,
  ): string {
    return `incoming-request-pending-${secretKeyHash}`;
  }

  public static async addTelemetryMonitorEvaluationJob(data: {
    monitorId: ObjectID;
    projectId?: ObjectID | undefined;
    // When the check was due: the end of the window it judges.
    dueAt?: Date | undefined;
  }): Promise<void> {
    try {
      const monitorId: string = data.monitorId.toString();
      const projectId: string | undefined = data.projectId?.toString();
      const telemetryMonitorEvaluation: TelemetryMonitorEvaluationJobData = {
        monitorId,
        queuedAt: OneUptimeDate.getCurrentDate(),
      };

      if (data.dueAt) {
        telemetryMonitorEvaluation.dueAt = data.dueAt;
      }

      const jobData: TelemetryIngestJobData = {
        type: TelemetryType.TelemetryMonitorEvaluation,
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        telemetryMonitorEvaluation,
      };

      if (projectId) {
        telemetryMonitorEvaluation.projectId = projectId;
        jobData.projectId = projectId;
      }

      const jobId: string = `telemetry-monitor-evaluation-${monitorId}-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          skipExistenceCheck: true,
          /*
           * Serialize evaluations per monitor at enqueue time. If one evaluation
           * is active and another tick arrives, BullMQ keeps the latest waiting
           * job instead of letting same-monitor ClickHouse reads pile up.
           */
          deduplication: {
            id: `telemetry-monitor-evaluation-${monitorId}`,
            keepLastIfActive: true,
          },
        },
      );

      logger.debug(`Added telemetry monitor evaluation job: ${jobId}`);
    } catch (error) {
      logger.error(`Error adding telemetry monitor evaluation job:`);
      logger.error(error);
      throw error;
    }
  }

  /**
   * Bulk-enqueue telemetry monitor evaluation jobs in a single BullMQ
   * `addBulk` pipeline per chunk instead of one Redis round-trip per monitor
   * (#11746).
   */
  public static async addTelemetryMonitorEvaluationJobsBulk(
    items: Array<{
      monitorId: ObjectID;
      projectId?: ObjectID | undefined;
      dueAt?: Date | undefined;
    }>,
  ): Promise<void> {
    if (items.length === 0) {
      return;
    }

    const queueName: QueueName = getQueueNameForTelemetryType(
      TelemetryType.TelemetryMonitorEvaluation,
    );
    const queue: ReturnType<typeof Queue.getQueue> = Queue.getQueue(queueName);
    const now: Date = OneUptimeDate.getCurrentDate();
    const unixNano: number = OneUptimeDate.getCurrentDateAsUnixNano();
    const bulkChunkSize: number = 500;

    type BulkJob = Parameters<typeof queue.addBulk>[0][number];

    for (let start: number = 0; start < items.length; start += bulkChunkSize) {
      const chunk: Array<{
        monitorId: ObjectID;
        projectId?: ObjectID | undefined;
        dueAt?: Date | undefined;
      }> = items.slice(start, start + bulkChunkSize);

      const bulkJobs: Array<BulkJob> = chunk.map(
        (item: {
          monitorId: ObjectID;
          projectId?: ObjectID | undefined;
          dueAt?: Date | undefined;
        }): BulkJob => {
          const monitorId: string = item.monitorId.toString();
          const projectId: string | undefined = item.projectId?.toString();
          const telemetryMonitorEvaluation: TelemetryMonitorEvaluationJobData =
            {
              monitorId,
              queuedAt: now,
            };

          if (item.dueAt) {
            telemetryMonitorEvaluation.dueAt = item.dueAt;
          }

          const jobData: TelemetryIngestJobData = {
            type: TelemetryType.TelemetryMonitorEvaluation,
            ingestionTimestamp: now,
            telemetryMonitorEvaluation,
          };

          if (projectId) {
            telemetryMonitorEvaluation.projectId = projectId;
            jobData.projectId = projectId;
          }

          const rawJobId: string = `telemetry-monitor-evaluation-${monitorId}-${unixNano}-${ObjectID.generate().toString()}`;
          const sanitizedJobId: string = rawJobId.replace(/:/g, "-");
          const sanitizedDedupId: string =
            `telemetry-monitor-evaluation-${monitorId}`.replace(/:/g, "-");

          return {
            name: "ProcessTelemetry",
            data: jobData as unknown as JSONObject,
            opts: {
              jobId: sanitizedJobId,
              attempts: 3,
              backoff: {
                type: "exponential",
                delay: 5000,
              },
              deduplication: {
                id: sanitizedDedupId,
                keepLastIfActive: true,
              },
            },
          };
        },
      );

      await queue.addBulk(bulkJobs);
    }
  }

  /**
   * Bulk-enqueue monitor sweep evaluations onto `QueueName.MonitorIngest` in
   * a single BullMQ `addBulk` pipeline per chunk so heartbeat, server-monitor,
   * and probe-status sweeps fan out across all worker pods instead of running
   * inline on one pod at concurrency 10 (#11746).
   */
  public static async addMonitorSweepEvaluationJobsBulk(
    items: Array<MonitorSweepEvaluationJobData>,
  ): Promise<void> {
    if (items.length === 0) {
      return;
    }

    const queueName: QueueName = getQueueNameForTelemetryType(
      TelemetryType.ProbeIngest,
    );
    const queue: ReturnType<typeof Queue.getQueue> = Queue.getQueue(queueName);
    const now: Date = OneUptimeDate.getCurrentDate();
    const unixNano: number = OneUptimeDate.getCurrentDateAsUnixNano();
    const bulkChunkSize: number = 500;

    type BulkJob = Parameters<typeof queue.addBulk>[0][number];

    for (let start: number = 0; start < items.length; start += bulkChunkSize) {
      const chunk: Array<MonitorSweepEvaluationJobData> = items.slice(
        start,
        start + bulkChunkSize,
      );

      const bulkJobs: Array<BulkJob> = chunk.map(
        (item: MonitorSweepEvaluationJobData): BulkJob => {
          const probeIngest: ProbeIngestJobData = {
            jobType: "monitor-sweep-evaluation",
            ingestionTimestamp: now,
            monitorSweepEvaluation: item,
          };

          const jobData: TelemetryIngestJobData = {
            type: TelemetryType.ProbeIngest,
            projectId: item.projectId,
            ingestionTimestamp: now,
            probeIngest: probeIngest,
          };

          const rawJobId: string = `monitor-sweep-${item.kind}-${item.monitorId}-${unixNano}-${ObjectID.generate().toString()}`;
          const sanitizedJobId: string = rawJobId.replace(/:/g, "-");
          const sanitizedDedupId: string =
            `monitor-sweep-${item.kind}-${item.monitorId}`.replace(/:/g, "-");

          return {
            name: "ProcessTelemetry",
            data: jobData as unknown as JSONObject,
            opts: {
              jobId: sanitizedJobId,
              attempts: 3,
              backoff: {
                type: "exponential",
                delay: 5000,
              },
              deduplication: {
                id: sanitizedDedupId,
                keepLastIfActive: true,
              },
            },
          };
        },
      );

      await queue.addBulk(bulkJobs);
    }
  }

  public static async addKubernetesCostIngestJob(data: {
    projectId: ObjectID;
    costPayload: JSONObject;
  }): Promise<void> {
    try {
      const shed: TelemetryIngestionBudgetRefusal | null =
        TelemetryIngestShedding.getRefusal({
          projectId: data.projectId,
          signal: "kubernetes-cost",
        });

      if (shed) {
        throw new TelemetryIngestShedError(shed);
      }

      /*
       * The report is staged out of the job (#12279), as a syslog or Fluent
       * batch is: its job carries the key of its body.
       */
      const staged: StagedJsonBody = await TelemetryJsonStaging.stage(
        data.costPayload,
      );

      const jobData: TelemetryIngestJobData = {
        type: TelemetryType.KubernetesCostIngestStaged,
        projectId: data.projectId.toString(),
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        kubernetesCostIngest: {
          projectId: data.projectId.toString(),
          ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        },
        bodyKey: await TelemetryBodyStore.storeBody(staged.body),
        bodyFormat: OtelPayloadFormat.Json,
        bodyEncoding: staged.encoding,
        stagedBodyBytes: staged.jsonBytes,
      };

      const jobId: string = `kubernetes-cost-${data.projectId.toString()}-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      try {
        await Queue.addJob(
          getQueueNameForTelemetryType(jobData.type),
          jobId,
          "ProcessTelemetry",
          jobData as unknown as JSONObject,
          {
            /*
             * Job ids carry a random UUID suffix and are therefore unique
             * (the unix-nano prefix alone is millisecond-precision and
             * collides under concurrency) — skip the duplicate-id
             * existence check (2 Redis round trips).
             */
            skipExistenceCheck: true,
          },
        );
      } catch (addJobError) {
        // No job will read the body: reclaim it now, not at its TTL.
        if (jobData.bodyKey) {
          await TelemetryBodyStore.deleteBody(jobData.bodyKey);
        }

        throw addJobError;
      }

      logger.debug(`Added kubernetes cost ingestion job: ${jobId}`);
    } catch (error) {
      if (!(error instanceof TelemetryIngestShedError)) {
        logger.error(`Error adding kubernetes cost ingestion job:`);
        logger.error(error);
      }
      throw error;
    }
  }

  /*
   * Stage and enqueue one session-replay chunk POST.
   *
   * The caller MUST await this before answering the recorder, and must
   * answer 503 if it throws. The trace path does the opposite - it sends 200
   * and then awaits the enqueue - which loses the payload behind a success
   * response when Redis is down (StartServer's error handler bails out once
   * headersSent). For a recording that cannot be re-derived, the recorder
   * has to be able to learn that its chunk did not land so it can retry.
   *
   * Staging is inline as base64 under the threshold and out-of-band above
   * it. The out-of-band key goes at the TOP level of the job data so
   * ProcessTelemetry's existing post-success reclaim finds it.
   */
  public static async addSessionReplayIngestJob(data: {
    projectId: ObjectID;
    appIdentifier: string;
    body: Buffer;
    serverReceiveUnixMs: number;
    samplePercentageAtCapture: number;
    countryCode: string;
    inlineStagingMaxBytes: number;
  }): Promise<void> {
    try {
      const shed: TelemetryIngestionBudgetRefusal | null =
        TelemetryIngestShedding.getRefusal({
          projectId: data.projectId,
          signal: ProductType.SessionReplay,
        });

      if (shed) {
        throw new TelemetryIngestShedError(shed);
      }

      const sessionReplayIngest: SessionReplayIngestJobData = {
        projectId: data.projectId.toString(),
        appIdentifier: data.appIdentifier,
        serverReceiveUnixMs: data.serverReceiveUnixMs,
        samplePercentageAtCapture: data.samplePercentageAtCapture,
        countryCode: data.countryCode,
      };

      const jobData: TelemetryIngestJobData = {
        type: TelemetryType.SessionReplay,
        projectId: data.projectId.toString(),
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        sessionReplayIngest,
      };

      if (data.body.length <= data.inlineStagingMaxBytes) {
        sessionReplayIngest.inlineBodyBase64 = data.body.toString("base64");
      } else {
        /*
         * The body SET completes before the BullMQ enqueue, so a worker can
         * never pick up a job whose body has not landed yet.
         */
        jobData.bodyKey = await SessionReplayChunkStore.storeBody(data.body);
      }

      const jobId: string = `session-replay-${data.projectId.toString()}-${OneUptimeDate.getCurrentDateAsUnixNano()}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          /*
           * Job ids carry a random UUID suffix and are therefore unique
           * (the unix-nano prefix alone is millisecond-precision and
           * collides under concurrency) — skip the duplicate-id
           * existence check (2 Redis round trips).
           */
          skipExistenceCheck: true,
        },
      );

      logger.debug(`Added session replay ingestion job: ${jobId}`);
    } catch (error) {
      if (!(error instanceof TelemetryIngestShedError)) {
        logger.error(`Error adding session replay ingestion job:`);
        logger.error(error);
      }
      throw error;
    }
  }

  /*
   * Enqueue one product analytics batch. Like the replay chunk, the caller
   * awaits this before answering the recorder and answers 503 if it throws,
   * so a batch that never reached the queue is sent again. The batch is
   * small (a hundred events at most) and already parsed, so it travels in
   * the job itself.
   */
  public static async addProductAnalyticsEventsJob(
    data: ProductAnalyticsEventsJobData,
  ): Promise<void> {
    try {
      const shed: TelemetryIngestionBudgetRefusal | null =
        TelemetryIngestShedding.getRefusal({
          projectId: data.projectId,
          signal: "product-analytics-events",
        });

      if (shed) {
        throw new TelemetryIngestShedError(shed);
      }

      const jobData: TelemetryIngestJobData = {
        type: TelemetryType.ProductAnalyticsEvents,
        projectId: data.projectId,
        ingestionTimestamp: OneUptimeDate.getCurrentDate(),
        productAnalyticsEvents: data,
      };

      const jobId: string = `product-analytics-events-${data.projectId}-${data.batchId}-${ObjectID.generate().toString()}`;

      await Queue.addJob(
        getQueueNameForTelemetryType(jobData.type),
        jobId,
        "ProcessTelemetry",
        jobData as unknown as JSONObject,
        {
          /* The random suffix makes the id unique; see the replay job. */
          skipExistenceCheck: true,
        },
      );

      logger.debug(`Added product analytics events job: ${jobId}`);
    } catch (error) {
      if (!(error instanceof TelemetryIngestShedError)) {
        logger.error(`Error adding product analytics events job:`);
        logger.error(error);
      }
      throw error;
    }
  }

  /*
   * Telemetry queue BACKLOG (waiting + delayed) for autoscaling signals.
   * Active jobs are excluded on purpose: telemetry jobs park in the active
   * state for the fan-in writer's flush window while awaiting their
   * ClickHouse ack, so counting them makes a scaler read busy-but-healthy
   * capacity as demand — see Queue.getQueueBacklogSize. Queue.getQueueSize
   * stays active-inclusive for the ingest backpressure checks, where
   * in-flight work genuinely counts against capacity.
   */
  /*
   * The Telemetry queue's backlog for its KEDA endpoint: without the bulk
   * telemetry while ClickHouse is refusing inserts, which more pods could
   * not store faster (TelemetryInsertBackpressure).
   */
  public static async getQueueBacklogSize(): Promise<number> {
    return TelemetryInsertBackpressure.getTelemetryBacklogForScaling();
  }
}
