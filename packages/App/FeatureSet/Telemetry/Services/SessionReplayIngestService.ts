import RumApplicationService from "Common/Server/Services/RumApplicationService";
import { TelemetryBatch } from "Common/Server/Utils/PatternWorkScope";
import RumSessionChunkService from "Common/Server/Services/RumSessionChunkService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import GlobalCache, {
  CacheStringEntry,
} from "Common/Server/Infrastructure/GlobalCache";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import {
  getErasedSessionsKey,
  isSessionErased,
} from "Common/Server/Utils/SessionReplay/SessionReplayErasureTombstone";
import SessionReplayHealthCounters from "Common/Server/Utils/SessionReplay/SessionReplayHealthCounters";
import SessionReplayIdentity from "Common/Server/Utils/SessionReplay/SessionReplayIdentity";
import SessionReplayGateCache, {
  SessionReplayGatePolicy,
  SessionReplayPolicyRefusal,
  SessionReplayPolicyResolution,
} from "Common/Server/Utils/SessionReplay/SessionReplayGateCache";
import TelemetryFanInWriter, {
  FanInSubmitResult,
  pushObservedAck,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import SessionReplayTriggerReason from "Common/Types/Rum/SessionReplayTriggerReason";
import {
  MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
  SESSION_REPLAY_ALLOWED_RETENTION_DAYS,
  SESSION_REPLAY_MAX_DECOMPRESSED_FRAME_BYTES,
  SESSION_REPLAY_MAX_TAG_KEYS,
  SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
  SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
  SESSION_REPLAY_MAX_TRAIT_KEYS,
  SESSION_REPLAY_MAX_TRAIT_KEY_LENGTH,
  SESSION_REPLAY_MAX_TRAIT_VALUE_LENGTH,
  SESSION_REPLAY_SCHEMA_VERSION,
  SESSION_REPLAY_USER_KEY_PATTERN,
  SESSION_REPLAY_WIRE_VERSION,
  SessionReplayChunkEnvelope,
  SessionReplayDirective,
  SessionReplaySealedReason,
} from "Common/Types/Rum/SessionReplay";
import { sanitizeSessionReplayStringMap } from "Common/Utils/Rum/SessionReplayStringMap";
import {
  SESSION_REPLAY_MAX_CUSTOM_SIGNAL_NAME_LENGTH,
  SESSION_REPLAY_MAX_CUSTOM_SIGNAL_NAMES_PER_SESSION,
  SessionReplayCustomSignalCount,
} from "Common/Types/Rum/SessionReplayFrustrationSignals";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import SessionIdentity from "Common/Utils/Rum/SessionIdentity";
import SessionReplayIngestBounds from "Common/Utils/Rum/SessionReplayIngestBounds";
import SessionSampling from "Common/Utils/Rum/SessionSampling";
import UrlScrubber from "Common/Utils/Rum/UrlScrubber";
import zlib from "zlib";
import { promisify } from "util";
import {
  SESSION_REPLAY_ENABLED_BY_DEFAULT,
  SESSION_REPLAY_INGEST_ENABLED,
  SESSION_REPLAY_INLINE_STAGING_MAX_BYTES,
} from "../Config";
import SessionReplayChunkStore from "../Utils/SessionReplayChunkStore";
import SessionReplayFormFields, {
  SessionReplayFormFieldNames,
} from "../Utils/SessionReplayFormFields";
import SessionReplaySignalMetrics from "../Utils/SessionReplaySignalMetrics";
import SessionReplayEnvelopeParser, {
  MAX_SESSION_REPLAY_ENVELOPE_COUNT,
  ParsedSessionReplayFrame,
  RefusedSessionReplayFrame,
  SessionReplayEnvelopeError,
  SessionReplayParseResult,
} from "../Utils/SessionReplayEnvelopeParser";
import SessionReplayRateLimiter, {
  SessionReplayLimit,
  SessionReplayLimitDecision,
  SessionReplayLimitOutcome,
  SessionReplayMonthlyBudget,
} from "../Utils/SessionReplayRateLimiter";
import SessionReplayActiveIndex, {
  SessionReplayActiveIndexWrite,
} from "../Utils/SessionReplayActiveIndex";
import SessionReplayScrubService, {
  CompiledScrubRule,
  SessionReplayScrubResult,
} from "./SessionReplayScrubService";
import { SessionReplayIngestJobData } from "./Queue/TelemetryQueueService";

/*
 * Session replay ingest: the gate that runs on the HTTP path, and the
 * decode / scrub / write that runs in the worker.
 *
 * The gate is deliberately not a middleware. All three of its checks - the
 * per-application enable flag, the origin allowlist and the byte budget -
 * need the RumApplication, and at gate time the body is still an undecoded
 * gzip Buffer, which is exactly why appIdentifier travels in a header. A
 * middleware could not return the structured decision the route needs to
 * pick between 204-with-a-directive, 429-with-Retry-After and 503.
 */

export class SessionReplayStorageFlushError extends Error {
  public constructor(cause: Error) {
    super(
      `Session replay ingest failed to flush rows to storage: ${cause.message}`,
    );
    this.name = "SessionReplayStorageFlushError";
  }
}

/*
 * ---- Redis contract shared with App/FeatureSet/Workers/Jobs/Rum/FinalizeSessions.ts ----
 *
 * The literals are mirrored there rather than imported: the finalizer is a
 * cron job module, and importing it from the API process would register the
 * cron in the wrong process. Keep the two in step.
 *
 *   replay:active:projects              SET of projectId. SADD on every
 *                                       accepted chunk (audit finding
 *                                       ingest-15), so a newly active project
 *                                       is finalized on the next 5-minute run
 *                                       rather than after the finalizer's
 *                                       bounded SCAN happens to reach it.
 *   replay:active:<projectId>           ZSET member "<sessionId>:<tabId>",
 *                                       score = server receive unix ms.
 *   replay:ended:<projectId>            ZSET, same member format, holding
 *                                       only the (session, tab) pairs for
 *                                       which this worker wrote a chunk row
 *                                       that ENDS the tab: its final chunk,
 *                                       or its last permitted chunk index
 *                                       (MAX_SESSION_REPLAY_CHUNKS_PER_SESSION
 *                                       - 1), past which the gate refuses
 *                                       everything, the recorder's own
 *                                       truncation seal included. Each
 *                                       member is written in the same call,
 *                                       with the SAME score, as its
 *                                       replay:active:<projectId> entry, so
 *                                       the finalizer can remove a member
 *                                       only while its score is still the
 *                                       one it read (a chunk that landed in
 *                                       between re-ZADDs it with a newer
 *                                       score).
 *                                       A candidate list, not a verdict: the
 *                                       finalizer re-checks the chunk rows
 *                                       (Common/Utils/Rum/
 *                                       SessionReplayRecordingEnded) before
 *                                       finalizing early, and measures the
 *                                       grace on those rows' server write
 *                                       time, never on this score. A missing
 *                                       member therefore only costs the
 *                                       early trigger, never the grace.
 *                                       Same TTL as active.
 *   replay:seal:<projectId>:<sessionId> STRING, a SessionReplaySealedReason
 *                                       the GATE knows and the finalizer
 *                                       cannot derive from chunk rows: today
 *                                       "budget". Written when a session's
 *                                       upload is refused for budget reasons
 *                                       so the finalized header can say "your
 *                                       quota cut this recording" instead of
 *                                       "the recorder went away".
 *   replay:session-start:<projectId>:<sessionId>
 *                                       STRING JSON {startUnixMs, retentionDate}
 *                                       written by the first chunk processed
 *                                       and reused by every later chunk of the
 *                                       session (audit finding ingest-6).
 *   replay:form-fields:<projectId>:<sessionId>
 *                                       HASH node id -> JSON list of the names
 *                                       of a form field that change what a
 *                                       scrub rule reads: what a later chunk's
 *                                       input events are read under (#11563,
 *                                       Utils/SessionReplayFormFields). Field
 *                                       names only, never what was typed. Same
 *                                       TTL as the session-start memo; nothing
 *                                       outside this file reads it.
 */
const ACTIVE_SESSION_KEY_PREFIX: string = "replay:active:";
/*
 * Deliberately NOT under replay:active:. The finalizer's project-index
 * reconcile SCANs replay:active:* and reads every match as a project's
 * active ZSET; an ended key there would be mistaken for a project called
 * "ended:<projectId>".
 */
const ENDED_SESSION_KEY_PREFIX: string = "replay:ended:";
const ACTIVE_PROJECTS_KEY: string = "replay:active:projects";
const SEAL_HINT_KEY_PREFIX: string = "replay:seal:";
const SESSION_START_KEY_PREFIX: string = "replay:session-start:";

/*
 *   replay:session-carry:<projectId>:<sessionId>
 *                                       STRING JSON, the session-wide facts a
 *                                       later provisional header write must not
 *                                       lose (signal counters, routes, entry
 *                                       URL). Read and re-written only by the
 *                                       chunks that write a header. Nothing
 *                                       outside this file consumes it - the
 *                                       finalizer derives the same facts from
 *                                       the chunk rows, which are authoritative.
 */
const SESSION_CARRY_KEY_PREFIX: string = "replay:session-carry:";

/*
 * Long enough that a session idle for the finalizer's whole 10-minute
 * window is still present when the cron next runs, short enough that a
 * project's set cannot grow without bound if the finalizer stops. Shared
 * by replay:ended:<projectId>, whose members are a subset of active's and
 * must not outlive them.
 */
const ACTIVE_SESSION_TTL_SECONDS: number = 6 * 60 * 60;

/*
 * The seal hint and the session-start memo outlive the longest session
 * (4h) plus the finalizer's idle window and the chunk store's staging TTL,
 * so a late chunk or a late finalization still finds them.
 */
const SESSION_SIDECAR_TTL_SECONDS: number = 6 * 60 * 60;

// A command's reply in a pipeline, as ioredis hands it back: the error it failed with, or what it answered.
type PipelinedReply = [Error | null, unknown];

/*
 * What processFromQueue reads of a session in Valkey ahead of its frames
 * (readAhead), each read taken once, by the first frame that needs it.
 */
enum SessionReplayRead {
  // SISMEMBER of the project's erasure tombstone.
  ErasureTombstone = "erasure-tombstone",
  // GET of the session-start memo.
  SessionStart = "session-start",
  // HGETALL of the session's form fields, where a rule reads them.
  FormFields = "form-fields",
  // GET of the header carry, where a frame of the session writes a header.
  HeaderCarry = "header-carry",
}

/*
 * Header attribute carrying the recorder's capability list. The manifest
 * reads it back as recorderCapabilities; the name is shared with the read
 * service by convention, not import.
 */
const RECORDER_CAPABILITIES_ATTRIBUTE: string = "recorder.capabilities";

/*
 * The one refusal-counter bucket for requests refused BEFORE any
 * application was proven to exist. Not a legal appIdentifier (identifiers
 * come from RumApplication.appIdentifier, which is never this), so it can
 * never collide with a real application's counters. See
 * resolveRefusalCounterScope.
 */
const UNRESOLVED_APPLICATION_COUNTER_SCOPE: string = "(unresolved-application)";

/* What one session's chunks agree on once the first of them is written. */
interface SessionStartMemo {
  startUnixMs: number;
  /* ClickHouse Date text, exactly as written to retentionDate. */
  retentionDate: string;
}

/*
 * The provisional header's session-wide facts, carried across chunks.
 *
 * Signals and routes are PER CHUNK on the wire; the header column is
 * per SESSION. A header written from a later meta-bearing chunk used to
 * copy that chunk's values verbatim, and because the list reads
 * argMax(col, version) the newest row wins - so a session captured
 * BECAUSE chunk 0 threw dropped out of the "With errors" tab the moment
 * its (usually clean) final chunk landed, and its route pills shrank to
 * the last page, for the whole 10-15 minute provisional window. That is
 * exactly the incident window the seeded counters exist for.
 *
 * Every field merges with an IDEMPOTENT operation - max for counters and
 * offsets, set-union for routes and trace ids, "first non-empty wins" for
 * the entry URL and trigger reason - so a re-delivered chunk or a retried
 * job re-merges to the same answer instead of double counting. The
 * finalizer still replaces the whole row with its GROUP BY over the chunk
 * rows, which are the authoritative per-chunk record; this only has to
 * stop the provisional row going BACKWARDS.
 */
interface SessionHeaderCarry {
  errorCount: number;
  rageClickCount: number;
  deadClickCount: number;
  errorClickCount: number;
  refreshRageCount: number;
  /*
   * The application's own signals (issue #6443): hits, the hits that were
   * frustration, and the names hit. Carried like the built-in counters so
   * a session captured BECAUSE one of its own frustration signals fired
   * stays in the Frustration tab for the provisional window.
   */
  customSignalCount: number;
  customSignalFrustrationCount: number;
  customSignalNames: Array<string>;
  pageCount: number;
  chunkEndOffsetMs: number;
  routes: Array<string>;
  traceIds: Array<string>;
  entryUrl: string;
  triggerReason: string;
  isFinal: boolean;
  /*
   * The recorder's per-browser anonymous visitor id, "" until a
   * meta-bearing chunk supplies one. Carried for the same reason as
   * entryUrl: the final chunk writes a header version too, and a version
   * whose meta lacks the id (an older recorder, a hand-crafted POST) must
   * not blank what chunk 0 established.
   */
  visitorId: string;
  /*
   * Who the session belongs to, already derived under the policy (the
   * HMAC key, the raw label, the capped traits), "" / {} until a chunk
   * supplies a usable reference while identity capture is on.
   *
   * Carried because every page load and every tab of a session writes
   * header versions of its own - its chunk 0 and its final chunk - and
   * the list reads argMax(col, version). A page that had not called
   * identify() yet (the login page, a link opened in a new tab, a page
   * whose identify() waits on a /me request) used to publish an EMPTY
   * identity as the newest version, so a session the user had signed in
   * to was listed as "Visitor <id>" (#4206). The finalizer copies the
   * newest version too, so the blank became permanent.
   *
   * The newest NON-empty reference wins: a chunk that names nobody adds
   * nothing, and one that names someone else replaces the person (the
   * recorder starts a new session when a different user signs in, so on
   * a current recorder that only happens for a hand-crafted POST).
   * Traits follow the person: kept while later chunks name the same
   * person without any (a later page that did not repeat them, or an
   * envelope that shed them for size), dropped with the person when
   * someone else is named.
   */
  identifiedUserKey: string;
  identifiedUserLabel: string;
  identifiedUserTraits: Record<string, string>;
  /*
   * The session's tags, newest non-empty set wins - for the same reason
   * as the identity: setTags() is per page, so a later page that never
   * set any must not wipe the ones an earlier page did.
   */
  tags: Record<string, string>;
}

/* One chunk's signals of the application's own, summed and named. */
interface ChunkCustomSignals {
  count: number;
  frustrationCount: number;
  names: Array<string>;
}

/* The person half of the carry, as one chunk's meta yields it. */
type SessionHeaderIdentity = Pick<
  SessionHeaderCarry,
  "identifiedUserKey" | "identifiedUserLabel" | "identifiedUserTraits"
>;

/*
 * Bounds on what the carry may hold, so the memo cannot grow without
 * limit for a long session that visits thousands of pages. The finalizer's
 * own caps (MAX_ROUTES_PER_SESSION 500, MAX_TRACE_IDS_PER_SESSION 200) are
 * the ceiling for the FINAL row; the provisional row is a stopgap and is
 * capped lower so the Redis value stays small.
 */
const PROVISIONAL_HEADER_MAX_ROUTES: number = 100;
const PROVISIONAL_HEADER_MAX_TRACE_IDS: number = 100;

/*
 * Decompressed-payload ceiling for ONE frame. gzip of JSON routinely reaches
 * 10-20x, so a 2MiB frame could inflate to tens of MB; a hostile one could
 * inflate far more. Enforced with the stream's own maxOutputLength so the
 * guard fires during inflation rather than after we have already allocated
 * the memory.
 *
 * Imported from Common rather than declared here because the recorder's
 * chunker enforces the SAME number as its ceiling for an indivisible event it
 * posts whole. Two independently-maintained copies of that number is a chunk
 * the recorder is willing to send and the worker refuses to inflate, which
 * shows up as a permanent hole in a recording.
 */
const MAX_DECOMPRESSED_FRAME_BYTES: number =
  SESSION_REPLAY_MAX_DECOMPRESSED_FRAME_BYTES;

/*
 * Decompressed-payload ceiling for the WHOLE job, which is the number that
 * actually bounds the worker. A request may carry
 * MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST frames and processFromQueue holds
 * every frame's decoded events (plus its serialized string) until the submit
 * at the end, so a per-frame cap alone multiplies by the frame count and
 * again by SESSION_REPLAY_WORKER_CONCURRENCY - low gigabytes from a single
 * authenticated client sending highly compressible padding.
 */
const MAX_DECOMPRESSED_JOB_BYTES: number = 32 * 1024 * 1024;

/*
 * Async, not gunzipSync. A multi-MB synchronous inflate pins the worker's
 * event loop, which defeats the EventLoop.yieldToEventLoop() care the
 * scrubber takes immediately afterwards and can stall the liveness probe.
 */
const gunzipAsync: (
  buffer: Uint8Array,
  options: zlib.ZlibOptions,
) => Promise<Buffer> = promisify(zlib.gunzip) as unknown as (
  buffer: Uint8Array,
  options: zlib.ZlibOptions,
) => Promise<Buffer>;

interface DecodedSessionReplayPayload {
  events: Array<JSONValue>;

  /* Charged against the per-job budget, so 0 for an uncompressed frame. */
  decompressedBytes: number;
}

/* Why a chunk was refused at the gate, and what to tell the recorder. */
export enum SessionReplayGateOutcome {
  Accepted = "accepted",

  /*
   * Terminal for now: the recorder should stop recording. Instance kill
   * switch, project not opted in, application disabled, unsampled session,
   * per-session chunk cap, exhausted byte budget.
   */
  Stop = "stop",

  /*
   * Not stored, and the recorder should NOT stop: the refusal is about this
   * request, not about the recorder. Today that is a request asserting
   * "consent Unknown" against a policy that requires explicit consent - the
   * page may grant consent a moment later, and a stop would silence the
   * session it is about to earn. Answered 204 with directive "continue".
   */
  Refused = "refused",

  /* Origin not on the allowlist. Terminal and a configuration error. */
  OriginRefused = "origin-refused",

  /* Over the per-minute rate. Retryable, with a Retry-After. */
  RateLimited = "rate-limited",

  /*
   * Our own storage could not answer. Retryable - and it MUST be answered
   * 503, never 202, or the recorder drops a buffer that never landed.
   */
  StorageUnavailable = "storage-unavailable",
}

export interface SessionReplayGateDecision {
  outcome: SessionReplayGateOutcome;
  directive: SessionReplayDirective;
  configEpoch: number;
  retryAfterSeconds?: number | undefined;
  reason: string;
  policy?: SessionReplayGatePolicy | undefined;
  /*
   * Which of the four "not enabled" causes applied (audit finding
   * ingest-9). Only set with reason "not-enabled"; the wire reason keeps the
   * gate's closed vocabulary, this names the switch for logs and metrics.
   */
  policyRefusal?: SessionReplayPolicyRefusal | undefined;
}

/* The gate's input, shared with the route. */
export interface SessionReplayGateInput {
  projectId: ObjectID;
  appIdentifier: string;
  origin: string | undefined;
  sessionIds: Array<string>;
  /*
   * Why the recorder decided to upload. A frame that fired a real trigger
   * bypasses the sample check - see the comment there.
   */
  triggerReasons?: Array<string> | undefined;
  /*
   * Each frame's asserted consent state. When the policy requires explicit
   * consent and EVERY frame says Unknown, the request is refused here, with
   * a reason, instead of being accepted and dropped in the worker where the
   * recorder can never learn about it (audit finding ingest-5).
   */
  consentStates?: Array<string> | undefined;
  /* Highest chunkIndex among the frames the route intends to stage. */
  maxChunkIndex: number;
  /* Frames the route intends to stage. */
  chunkCount: number;
  /*
   * Frames the route has already set aside because their chunkIndex is at
   * or past MAX_SESSION_REPLAY_CHUNKS_PER_SESSION (audit finding ingest-4).
   * When the rest is accepted, the decision still carries a "stop" so the
   * recorder stands down after what landed.
   */
  overCapChunkCount?: number | undefined;
  /* Bytes of the frames the route intends to stage. */
  payloadBytes: number;
}

export default class SessionReplayIngestService {
  /*
   * Evaluate everything that can be decided before the body is staged.
   *
   * Ordering is by cost, cheapest first, so a flood costs as little as
   * possible: process-local switch, then the cached policy, then the origin
   * string compare, then the two Redis counters.
   */
  @CaptureSpan()
  public static async gateChunkRequest(
    data: SessionReplayGateInput,
  ): Promise<SessionReplayGateDecision> {
    const decision: SessionReplayGateDecision =
      await this.decideChunkRequest(data);

    /*
     * Every reason other than a clean accept is counted, exactly once per
     * request, under the application it was refused for. This is the
     * server-side memory the health surface reads: a recorder's console
     * says "not-sampled" to one visitor, the counter says "1,204 refused:
     * not-sampled" to the person trying to work out why the list is empty.
     * A partial accept (frames under the cap stored, the rest refused) is
     * counted too, because chunks WERE refused.
     *
     * NOT awaited. The gate has already decided, the response is what the
     * recorder is waiting for, and a counter is bookkeeping - the module's
     * own contract says a write must never delay a response. recordRefusal
     * never throws, and the .catch is belt and braces for a rejection
     * escaping a future edit rather than becoming an unhandled rejection.
     */
    if (decision.reason !== "accepted") {
      SessionReplayHealthCounters.recordRefusal({
        projectId: data.projectId,
        appIdentifier: this.resolveRefusalCounterScope(data, decision),
        reason: decision.reason,
      }).catch((err: unknown) => {
        logger.debug(err);
      });
    }

    /*
     * A session cut off by a byte budget is sealed "budget" by the
     * finalizer, which cannot see budgets: leave it a hint. Best-effort.
     */
    if (
      decision.reason === "budget-exhausted" ||
      decision.reason === "app-monthly-budget-exhausted"
    ) {
      await this.rememberSealHint({
        projectId: data.projectId,
        sessionIds: data.sessionIds,
        sealedReason: SessionReplaySealedReason.Budget,
      });
    }

    return decision;
  }

  /*
   * Which counter bucket a refusal belongs in.
   *
   * appIdentifier is a request HEADER. Its only obligation is to equal the
   * one inside the envelope, so any holder of a browser ingestion key can
   * invent a fresh identifier per request and, unchecked, mint a fresh
   * Redis hash per invention with a stream of tiny 204'd requests. The
   * identifier is only trustworthy once the policy lookup has PROVEN a
   * RumApplication carries it: either a policy came back, or the refusal
   * itself is "this application exists and has replay switched off".
   *
   * Everything decided before that proof - the instance kill switch, a
   * project that does not allow replay, a missing or unknown identifier -
   * is counted in ONE bucket per project. Those refusals name no
   * application, so the per-application health card would never have shown
   * them anyway; what matters is that they cannot open new keys.
   */
  private static resolveRefusalCounterScope(
    data: SessionReplayGateInput,
    decision: SessionReplayGateDecision,
  ): string {
    const isApplicationProven: boolean =
      Boolean(decision.policy) ||
      decision.policyRefusal ===
        SessionReplayPolicyRefusal.ApplicationNotEnabled;

    return isApplicationProven
      ? data.appIdentifier
      : UNRESOLVED_APPLICATION_COUNTER_SCOPE;
  }

  private static async decideChunkRequest(
    data: SessionReplayGateInput,
  ): Promise<SessionReplayGateDecision> {
    if (!SESSION_REPLAY_INGEST_ENABLED) {
      return {
        outcome: SessionReplayGateOutcome.Stop,
        directive: "stop",
        configEpoch: 0,
        reason: "ingest-disabled",
      };
    }

    /*
     * The deployment-level switch. The config endpoint already answers
     * "disabled" when this is off, so an operator who sets it to false
     * believes replay is off instance-wide - and it has to actually be off,
     * or a stale recorder that never re-fetched its config keeps uploading
     * and we keep writing. This is the billing-independent protection for
     * self-hosted installs, where plan gating enforces nothing.
     */
    if (!SESSION_REPLAY_ENABLED_BY_DEFAULT) {
      return {
        outcome: SessionReplayGateOutcome.Stop,
        directive: "stop",
        configEpoch: 0,
        reason: "instance-not-offering-replay",
      };
    }

    let resolution: SessionReplayPolicyResolution;

    try {
      resolution = await SessionReplayGateCache.resolvePolicy({
        projectId: data.projectId,
        appIdentifier: data.appIdentifier,
      });
    } catch (err) {
      /*
       * The policy lookup itself failed, which is different from the policy
       * saying no. Answer retryably so a Postgres blip does not silently
       * discard recordings, and do NOT fall back to a permissive default.
       */
      logger.error("SessionReplayIngestService: policy lookup failed");
      logger.error(err);

      return {
        outcome: SessionReplayGateOutcome.StorageUnavailable,
        directive: "throttle",
        configEpoch: 0,
        retryAfterSeconds: 30,
        reason: "policy-unavailable",
      };
    }

    const policy: SessionReplayGatePolicy | null = resolution.policy;

    if (!policy) {
      return {
        outcome: SessionReplayGateOutcome.Stop,
        directive: "stop",
        configEpoch: 0,
        reason: "not-enabled",
        policyRefusal:
          resolution.refusal ?? SessionReplayPolicyRefusal.ApplicationUnknown,
      };
    }

    if (!SessionReplayGateCache.isOriginAllowed(policy, data.origin)) {
      return {
        outcome: SessionReplayGateOutcome.OriginRefused,
        directive: "stop",
        configEpoch: policy.configEpoch,
        reason: "origin-not-allowed",
        policy,
      };
    }

    /*
     * Per-session chunk cap. A pathological tab would otherwise write an
     * unbounded row sequence under one sort-key prefix. The route has
     * already set over-cap frames aside; reaching here with an over-cap
     * maxChunkIndex means EVERY frame was over it, so nothing lands and the
     * recorder is told to stand down.
     */
    if (data.maxChunkIndex >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION) {
      return {
        outcome: SessionReplayGateOutcome.Stop,
        directive: "stop",
        configEpoch: policy.configEpoch,
        reason: "session-chunk-cap",
        policy,
      };
    }

    /*
     * Consent is asserted by the recorder and verified here. Under an
     * explicit-consent policy, only a Granted frame is eligible to land.
     * Unknown can come from a recorder that skipped the handshake, while
     * NotRequired can come from a recorder using a stale policy after the
     * application switched to RequireExplicit. Refuse an all-non-Granted
     * request HERE, with a reason, and WITHOUT a stop: the application may
     * call grantConsent() a moment from now, and the frames it sends after
     * that are the ones this feature exists to keep. The worker keeps its
     * own check for mixed jobs and queue races.
     */
    const consentStates: Array<string> = data.consentStates || [];

    if (
      policy.consentMode === SessionReplayConsentMode.RequireExplicit &&
      !consentStates.some((state: string): boolean => {
        return state === "Granted";
      })
    ) {
      return {
        outcome: SessionReplayGateOutcome.Refused,
        directive: "continue",
        configEpoch: policy.configEpoch,
        reason: "consent-required",
        policy,
      };
    }

    /*
     * Deterministic sampling, recomputed here from the same shared function
     * the recorder used. This catches a misconfigured or stale recorder that
     * is still uploading after the sample rate was lowered. It is NOT an
     * anti-abuse control - a client can regenerate ids until one passes -
     * which is what the origin allowlist, the rate limit and the byte budget
     * are for.
     *
     * A request is refused only when EVERY session in it is out of the
     * sample, so a catch-up post carrying several sessions is not thrown
     * away wholesale.
     */
    /*
     * Sampling is ADDITIONAL to the capture trigger, not a gate in front of
     * it. A frame the recorder uploaded because something actually went wrong
     * has already earned its place; re-deciding it by dice roll would discard
     * exactly the sessions the feature exists to keep.
     *
     * This used to be the default configuration, and it recorded nothing:
     * the shipped defaults were captureTrigger OnErrorOrFrustration with
     * samplePercentage 0, so isSampled() was false for every session and
     * every chunk was refused with a 204. Only a project that had
     * explicitly turned sampling up could record at all. The defaults are
     * now Always at 100%, but the reasoning below still governs any
     * project that has since dialled sampling down.
     *
     * "sampled" is the one reason that must still pass the check, because that
     * is the recorder saying it uploaded on the dice roll alone - and the
     * server re-rolls it to catch a stale recorder still uploading after the
     * rate was lowered.
     */
    const isEveryFrameSampleTriggered: boolean =
      (data.triggerReasons || []).length > 0 &&
      (data.triggerReasons || []).every((reason: string): boolean => {
        return reason === SessionReplayTriggerReason.Sampled;
      });

    const shouldApplySampleCheck: boolean =
      !data.triggerReasons ||
      data.triggerReasons.length === 0 ||
      isEveryFrameSampleTriggered;

    if (data.sessionIds.length > 0 && shouldApplySampleCheck) {
      const samplePercentage: number = policy.samplePercentage;

      const anySampled: boolean = data.sessionIds.some(
        (sessionId: string): boolean => {
          return SessionSampling.isSampled(sessionId, samplePercentage);
        },
      );

      if (!anySampled && samplePercentage < 100) {
        return {
          outcome: SessionReplayGateOutcome.Stop,
          directive: "stop",
          configEpoch: policy.configEpoch,
          reason: "not-sampled",
          policy,
        };
      }
    }

    /*
     * The customer's own monthly ceiling on this application, distinct from
     * the operator's instance-wide daily cap. It is the one budget a
     * customer can configure, so it must actually be enforced - a budget
     * field that is stored and displayed but never consulted is worse than
     * no field, because it promises a protection that does not exist.
     */
    let monthly: SessionReplayMonthlyBudget | null = null;

    if (policy.monthlyBudgetInGB !== null && policy.monthlyBudgetInGB > 0) {
      monthly = {
        rumApplicationId: policy.rumApplicationId,
        budgetBytes: Math.floor(policy.monthlyBudgetInGB * 1024 * 1024 * 1024),
      };
    }

    /*
     * The chunk rate, the project's day and, while the application has a
     * budget of its own, its month: charged in that order, in one call
     * (#12294). The limiter stops where a counter refuses the request or
     * cannot be charged, so a rate-limited request charges no budget, and
     * gives back the day's bytes of a request the month refused or could
     * not charge, so one exhausted application does not eat its sibling
     * applications' daily headroom (audit finding ingest-7).
     *
     * Nothing is refunded here. The limiter has already decided what to
     * give back: everything after the crossing request, nothing of the
     * crossing request itself, so the counter rests at or over the limit
     * and /config's budget pause and the health card's daily-budget-spent
     * state can actually fire. Refunding again from here would push the
     * counter back under the limit and make both unreachable while the gate
     * refuses every chunk.
     */
    const limitDecision: SessionReplayLimitDecision =
      await SessionReplayRateLimiter.consumeChunk({
        projectId: data.projectId,
        chunkCount: Math.max(1, data.chunkCount),
        bytes: data.payloadBytes,
        monthly: monthly,
      });

    if (limitDecision.outcome === SessionReplayLimitOutcome.RateLimited) {
      return {
        outcome: SessionReplayGateOutcome.RateLimited,
        directive: "throttle",
        configEpoch: policy.configEpoch,
        retryAfterSeconds: limitDecision.retryAfterSeconds,
        reason: "rate-limited",
        policy,
      };
    }

    if (
      limitDecision.outcome === SessionReplayLimitOutcome.CounterUnavailable
    ) {
      return {
        outcome: SessionReplayGateOutcome.StorageUnavailable,
        directive: "throttle",
        configEpoch: policy.configEpoch,
        retryAfterSeconds: 30,
        reason:
          limitDecision.limit === SessionReplayLimit.ChunkRate
            ? "rate-counter-unavailable"
            : "budget-counter-unavailable",
        policy,
      };
    }

    if (limitDecision.outcome === SessionReplayLimitOutcome.BudgetExhausted) {
      return {
        outcome: SessionReplayGateOutcome.Stop,
        directive: "stop",
        configEpoch: policy.configEpoch,
        reason:
          limitDecision.limit === SessionReplayLimit.MonthlyBytes
            ? "app-monthly-budget-exhausted"
            : "budget-exhausted",
        policy,
      };
    }

    /*
     * Accepted - but when the route set frames aside for being past the
     * per-session cap, the recorder is still told to stand down: what was
     * under the cap has landed, and nothing after it ever will. A 202 with
     * a "stop" is the honest answer; the old all-or-nothing 204 threw away
     * the frames in front of the first over-cap one (audit finding
     * ingest-4).
     */
    if ((data.overCapChunkCount || 0) > 0) {
      return {
        outcome: SessionReplayGateOutcome.Accepted,
        directive: "stop",
        configEpoch: policy.configEpoch,
        reason: "session-chunk-cap",
        policy,
      };
    }

    return {
      outcome: SessionReplayGateOutcome.Accepted,
      directive: "continue",
      configEpoch: policy.configEpoch,
      reason: "accepted",
      policy,
    };
  }

  private static async rememberSealHint(data: {
    projectId: ObjectID;
    sessionIds: Array<string>;
    sealedReason: SessionReplaySealedReason;
  }): Promise<void> {
    if (data.sessionIds.length === 0) {
      return;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    const projectIdStr: string = data.projectId.toString();
    const entries: Array<CacheStringEntry> = Array.from(
      new Set<string>(data.sessionIds),
    ).map((sessionId: string): CacheStringEntry => {
      return {
        key: `${SEAL_HINT_KEY_PREFIX}${projectIdStr}:${sessionId}`,
        value: data.sealedReason,
      };
    });

    try {
      await GlobalCache.setStrings("", entries, {
        expiresInSeconds: SESSION_SIDECAR_TTL_SECONDS,
      });
    } catch (err) {
      logger.warn(
        `SessionReplayIngestService: could not record the ${data.sealedReason} seal hint for project ${projectIdStr}`,
      );
      logger.warn(err);
    }
  }

  /*
   * Worker side: decode, verify policy again, scrub, and write.
   *
   * Every failure branch in here either DROPS the chunk (with a labelled
   * counter, so a silent drop is impossible to miss on a dashboard) or
   * THROWS so BullMQ retries. The distinction is whether a retry could
   * plausibly succeed: a policy that says no will say no again, a
   * ClickHouse insert failure will not.
   */
  @CaptureSpan()
  @TelemetryBatch()
  public static async processFromQueue(
    jobData: SessionReplayIngestJobData,
    bodyKey?: string | undefined,
  ): Promise<void> {
    /*
     * Mirror of the two deployment switches in the gate. A job enqueued
     * before replay was switched off must not be written by a worker that
     * came up after it: both flags are read from the environment at process
     * start, so the worker's answer here is the one that reflects the
     * operator's current intent.
     */
    if (!SESSION_REPLAY_INGEST_ENABLED) {
      this.recordDrop("ingest-disabled");
      return;
    }

    if (!SESSION_REPLAY_ENABLED_BY_DEFAULT) {
      this.recordDrop("instance-not-offering-replay");
      return;
    }

    const projectId: ObjectID = new ObjectID(jobData.projectId);

    /*
     * Every drop below is counted twice: once as a metric for the operator
     * and once under the application for the customer's health surface,
     * because a chunk dropped after a 202 is invisible to the recorder and
     * this is the only place that knows it happened (audit finding
     * ingest-5).
     */
    const dropScope: { projectId: ObjectID; appIdentifier: string } = {
      projectId: projectId,
      appIdentifier: jobData.appIdentifier,
    };

    const body: Buffer | null = await this.resolveStagedBody(jobData, bodyKey);

    if (!body) {
      /*
       * The staged body is gone (TTL elapsed on a very deep backlog, or the
       * queue was purged). There is nothing to retry against, so drop
       * loudly rather than failing forever.
       */
      this.recordDrop("staged-body-missing", dropScope);
      return;
    }

    const parsed: SessionReplayParseResult = SessionReplayEnvelopeParser.parse(
      body,
      jobData.appIdentifier,
    );

    if (!parsed.isValid) {
      /*
       * The route already parsed this body successfully, so reaching here
       * means the staged bytes are not what was accepted. Not retryable.
       */
      this.recordDrop(`worker-parse-${parsed.error}`, dropScope);
      logger.warn(
        `SessionReplayIngestService: staged body failed to parse (${parsed.error}): ${parsed.message}`,
      );
      return;
    }

    /*
     * The route stages only the frames it kept, so these come from a body a
     * route staged before the parser refused such frames. They are left out
     * all the same, since no row can say what one claims (see
     * MAX_SESSION_REPLAY_CHUNK_OFFSET_MS), and counted.
     */
    this.recordRefusedFrames(parsed.refusedFrames, dropScope);

    /*
     * FAIL CLOSED. Re-resolve the policy in the worker rather than trusting
     * the gate's copy: the application may have been switched off between
     * the 202 and the job running, and a chunk accepted a minute ago must
     * not be written after that. A THROW here would be wrong (the retry
     * would re-read the same disabled policy forever), so a null policy
     * drops.
     */
    let policy: SessionReplayGatePolicy | null = null;

    try {
      policy = await SessionReplayGateCache.getPolicy({
        projectId: projectId,
        appIdentifier: jobData.appIdentifier,
      });
    } catch (err) {
      /*
       * Could not tell. Throw so the job retries - writing an unverified
       * recording is the one outcome that is not recoverable.
       */
      logger.error(
        "SessionReplayIngestService: policy lookup failed in the worker",
      );
      throw err;
    }

    if (!policy) {
      this.recordDrop("policy-disabled", dropScope);
      return;
    }

    /*
     * Scrub rules are loaded once per job, not per frame. A throw here is
     * deliberately NOT caught: the log and trace scrubbers continue with an
     * empty rule array on a load failure, and doing that for replay would
     * store an unscrubbed recording of a real person because Postgres was
     * briefly unreachable.
     */
    const compiledRules: Array<CompiledScrubRule> =
      await SessionReplayScrubService.loadRules(
        projectId,
        // The application's own rules: one for a service is no replay's (#10433).
        policy.rumApplicationId,
      );

    const chunkRows: Array<JSONObject> = [];
    const headerRows: Array<JSONObject> = [];

    /*
     * The frames that END their tab (see isTabEndingEnvelope) and actually
     * became chunk rows, for replay:ended. See recordActiveSessions for why
     * a dropped one is left out.
     */
    const writtenEndingEnvelopes: Array<SessionReplayChunkEnvelope> = [];

    /*
     * The frames that became chunk rows and name signals of the
     * application's own, counted once the rows are durable (issue #6518).
     */
    const writtenSignalEnvelopes: Array<SessionReplayChunkEnvelope> = [];

    /*
     * Running job-wide decompression allowance, spent frame by frame. This
     * is what bounds the worker: every decoded frame stays resident until
     * the submit below, so the ceiling has to be per job, not per frame.
     */
    let decompressionBudgetRemaining: number = MAX_DECOMPRESSED_JOB_BYTES;

    /*
     * Erasure-tombstone answers for this job. One request commonly carries
     * several frames of one session, and the lookup is a Redis round trip.
     */
    const erasedSessionCache: Map<string, boolean> = new Map<string, boolean>();

    /*
     * One clamped start (and retention date) per session for this job,
     * read from or written to the Redis memo. See resolveSessionStart.
     */
    const sessionStartCache: Map<string, SessionStartMemo> = new Map<
      string,
      SessionStartMemo
    >();

    /*
     * The running provisional-header facts per session for this job. Also
     * what makes two header-writing frames of one session in ONE request
     * merge with each other and not just with Redis.
     */
    const headerCarryCache: Map<string, SessionHeaderCarry> = new Map<
      string,
      SessionHeaderCarry
    >();

    /*
     * Each session's form fields for this job (#11563): read from Valkey for
     * its first chunk here, and added to by every chunk after it, so an
     * input event reads its field's names whichever chunk serialized the
     * field (SessionReplayFormFields).
     */
    const formFieldsCache: Map<string, SessionReplayFormFieldNames> = new Map<
      string,
      SessionReplayFormFieldNames
    >();

    /*
     * What the loop reads of each session in Valkey - its erasure
     * tombstone, its start memo, its form fields where a rule reads them,
     * its header carry where a frame writes a header - read for every
     * session of the job in one round trip before it (#12294). See
     * readAhead.
     */
    const readAhead: Map<string, PipelinedReply> = await this.readAhead({
      projectId: projectId,
      frames: parsed.frames,
      readsFormFields: compiledRules.length > 0,
    });

    for (const frame of parsed.frames) {
      const envelope: SessionReplayChunkEnvelope = frame.envelope;

      /*
       * Defence in depth behind the gate's per-frame cap: a body staged by
       * an older route, or replayed from the queue, must not write an
       * unbounded row sequence under one sort-key prefix.
       */
      if (envelope.chunkIndex >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION) {
        this.recordDrop("session-chunk-cap", dropScope);
        continue;
      }

      /*
       * A FRAGMENT of a snapshot, from a recorder built before this file's
       * sibling change.
       *
       * Recorders up to 12.0.x cut an oversized FullSnapshot into raw slices
       * of the array text and posted each as its own chunk, tagged
       * snapshotPart {index, total}, on the understanding that the receiving
       * side would concatenate them before parsing. Nothing here ever did, so
       * every part fell through decodePayload's JSON.parse and was dropped as
       * "payload-undecodable" - a misleading label for a frame that is
       * exactly as it was sent, and one that hid the real fault (every page
       * with a DOM over the flush threshold lost its snapshot, and the chunk
       * indexes with it) for as long as it existed.
       *
       * They cannot be accepted retroactively: the parts arrive in SEPARATE
       * requests, so no single job ever holds the whole snapshot, and a
       * fragment cannot be run through the scrubber - storing one would mean
       * writing unscrubbed end-user content. So they are refused, by name, and
       * the recorder that produced them is named in the log. Recorders are
       * version-pinned by the config endpoint, so this drains within one
       * config TTL of a deploy.
       */
      if (envelope.snapshotPart && envelope.snapshotPart.total > 1) {
        this.recordDrop("snapshot-fragment-unsupported", dropScope);
        logger.warn(
          `SessionReplayIngestService: refused snapshot fragment ${
            envelope.snapshotPart.index + 1
          }/${envelope.snapshotPart.total} of chunk ${
            envelope.chunkIndex
          } (session ${envelope.sessionId}, recorder ${
            envelope.recorderVersion
          }). Fragments are never reassembled; upgrade the recorder artifact.`,
        );
        continue;
      }

      /*
       * Consent is asserted by the recorder and verified here, so a
       * recorder that skips the handshake or uses a stale NotRequired
       * policy fails closed server-side too. The gate refuses requests with
       * no Granted frames; this worker check drops every non-Granted frame
       * from a mixed job and covers bodies that reached the queue by another
       * route.
       */
      if (
        policy.consentMode === SessionReplayConsentMode.RequireExplicit &&
        envelope.consentState !== "Granted"
      ) {
        this.recordDrop("consent-not-granted", dropScope);
        continue;
      }

      /*
       * Erasure tombstone check, BEFORE any decode work.
       *
       * A chunk can be staged in Redis, or sitting in the queue, at the
       * moment an erasure request completes. Without this check the worker
       * happily writes it afterwards and the "erased" session partially
       * reappears - which is not a cosmetic bug, it is a failed
       * right-to-erasure obligation that nothing else in the system would
       * ever notice or correct.
       *
       * Memoised per job because one request can carry several frames of the
       * same session and this is a Redis round trip.
       *
       * Availability failures are deliberately fatal to the frame rather
       * than ignored: if we cannot prove a session was NOT erased, writing
       * it is the unrecoverable direction. Throwing (rather than dropping)
       * lets the job retry once Redis is back, so a transient outage costs
       * latency instead of the recording.
       */
      let sessionIsErased: boolean | undefined = erasedSessionCache.get(
        envelope.sessionId,
      );

      if (sessionIsErased === undefined) {
        /*
         * Not wrapped in a try/catch on purpose. ErasureTombstoneUnavailable
         * and any other failure both mean "we could not prove this session
         * is safe to write", and both must propagate so the job retries.
         */
        sessionIsErased = await isSessionErased({
          projectId: projectId.toString(),
          sessionId: envelope.sessionId,
          answered: this.takeReadAhead(
            readAhead,
            SessionReplayRead.ErasureTombstone,
            envelope.sessionId,
          ),
        });

        erasedSessionCache.set(envelope.sessionId, sessionIsErased);
      }

      if (sessionIsErased) {
        this.recordDrop("session-erased", dropScope);
        logger.info(
          `SessionReplayIngestService: dropped chunk ${envelope.chunkIndex} of session ${envelope.sessionId} - the session has been erased`,
        );
        continue;
      }

      if (decompressionBudgetRemaining <= 0) {
        /*
         * Earlier frames in this same request already spent the whole
         * allowance. Drop the rest rather than growing the worker's peak
         * footprint; the recorder learns nothing was written from the
         * missing chunk indexes the finalizer reports.
         */
        this.recordDrop("job-decompression-budget-exhausted", dropScope);
        continue;
      }

      let decoded: DecodedSessionReplayPayload | null = null;

      try {
        decoded = await this.decodePayload(frame, decompressionBudgetRemaining);
      } catch (err) {
        /*
         * A payload that will not gunzip or will not parse will never do
         * so. Drop the frame and keep the rest of the request. A payload
         * that blew the budget lands here too, via the inflate's own
         * ERR_BUFFER_TOO_LARGE abort.
         */
        this.recordDrop("payload-undecodable", dropScope);
        logger.warn(
          `SessionReplayIngestService: could not decode chunk ${envelope.chunkIndex} of session ${envelope.sessionId}`,
        );
        logger.warn(err);
        continue;
      }

      if (!decoded) {
        this.recordDrop("payload-not-an-event-array", dropScope);
        continue;
      }

      decompressionBudgetRemaining -= decoded.decompressedBytes;

      const events: Array<JSONValue> = decoded.events;

      /*
       * The session's form fields its earlier chunks serialized: what an input
       * event of a field this chunk never serialized is read under (#11563).
       * Read only where a rule reads them.
       */
      let formFields: SessionReplayFormFieldNames | undefined =
        formFieldsCache.get(envelope.sessionId);

      if (!formFields && compiledRules.length > 0) {
        formFields = await SessionReplayFormFields.load({
          projectId: projectId,
          sessionId: envelope.sessionId,
          held: this.takeReadAhead(
            readAhead,
            SessionReplayRead.FormFields,
            envelope.sessionId,
          ),
        });
        formFieldsCache.set(envelope.sessionId, formFields);
      }

      const scrubResult: SessionReplayScrubResult =
        await SessionReplayScrubService.scrubEvents(
          events,
          compiledRules,
          formFields,
        );

      // The fields this chunk serialized, for the session's chunks after it.
      if (formFields) {
        await SessionReplayFormFields.save({
          projectId: projectId,
          sessionId: envelope.sessionId,
          names: formFields,
        });
      }

      if (!scrubResult.isComplete) {
        /*
         * We ran out of depth or node budget, so part of the tree was never
         * examined. Storing it would mean storing content the second net
         * never looked at, which defeats the point of having one.
         */
        this.recordDrop("scrub-incomplete", dropScope);
        logger.warn(
          `SessionReplayIngestService: dropped chunk ${envelope.chunkIndex} of session ${envelope.sessionId} - scrub did not complete (nodes=${scrubResult.nodesVisited}, depthTruncated=${scrubResult.truncatedAtDepth})`,
        );
        continue;
      }

      /*
       * Server-authoritative clock, derived ONCE per session. See
       * resolveSessionStart for why later chunks reuse the first chunk's
       * answer instead of clamping their own.
       */
      const startMemo: SessionStartMemo = await this.resolveSessionStart({
        projectId: projectId,
        policy: policy,
        envelope: envelope,
        jobData: jobData,
        cache: sessionStartCache,
        readAhead: readAhead,
      });

      const clockSkewMs: number = SessionReplayIngestBounds.getClockSkewMs(
        envelope.clientSendUnixMs,
        jobData.serverReceiveUnixMs,
      );

      const sessionStartDate: Date = new Date(startMemo.startUnixMs);
      const retentionDate: Date = new Date(startMemo.retentionDate);

      chunkRows.push(
        this.buildChunkRow({
          projectId: projectId,
          policy: policy,
          envelope: envelope,
          events: events,
          sessionStartDate: sessionStartDate,
          retentionDate: retentionDate,
        }),
      );

      if (this.isTabEndingEnvelope(envelope)) {
        writtenEndingEnvelopes.push(envelope);
      }

      if ((envelope.signals.customSignals ?? []).length > 0) {
        writtenSignalEnvelopes.push(envelope);
      }

      /*
       * The provisional header is written on chunk 0, and again on a later
       * chunk that carries meta with something the header must learn - a
       * tag set after chunk 0, traits from a late identify() call, or the
       * terminal chunk's sealedReason "final-chunk". It carries ONLY
       * chunk-invariant identity plus whatever that chunk knew. Every
       * aggregate is left at zero for the finalizer to compute with one
       * GROUP BY: ReplacingMergeTree is pure last-write-wins, so a
       * read-modify-write increment here would be a lost-update bug at the
       * worker's concurrency. The finalizer reads the NEWEST header version
       * - and the newest one that names a person, and has tags - so the
       * identity and tags the carry holds are what reach the list.
       *
       * Even the terminal chunk's version stays isFinalized=false. A final
       * chunk ends one TAB, not necessarily the session (every page load of
       * a multi-page app shares the session id), and a header this worker
       * marked finalized would carry zero aggregates. Ending the recording
       * early is the finalizer's job: recordActiveSessions lists the tab in
       * replay:ended:<projectId>, and the finalizer finalizes the session
       * once every tab's chunk rows say it ended and the grace has passed.
       */
      if (this.shouldWriteProvisionalHeader(envelope)) {
        /*
         * Merged with everything earlier chunks of this session already
         * told a header, so a later write can only ever add. See
         * SessionHeaderCarry.
         */
        const carry: SessionHeaderCarry = await this.resolveHeaderCarry({
          projectId: projectId,
          policy: policy,
          envelope: envelope,
          cache: headerCarryCache,
          compiledRules: compiledRules,
          readAhead: readAhead,
        });

        headerRows.push(
          this.buildProvisionalHeaderRow({
            projectId: projectId,
            policy: policy,
            envelope: envelope,
            jobData: jobData,
            sessionStartDate: sessionStartDate,
            clockSkewMs: clockSkewMs,
            retentionDate: retentionDate,
            carry: carry,
          }),
        );
      }
    }

    if (chunkRows.length === 0) {
      return;
    }

    const pendingAcks: Array<Promise<void>> = [];

    const chunkSubmission: FanInSubmitResult =
      await TelemetryFanInWriter.submit(RumSessionChunkService, chunkRows);

    pushObservedAck(pendingAcks, chunkSubmission.flushed, (error: Error) => {
      return new SessionReplayStorageFlushError(error);
    });

    if (headerRows.length > 0) {
      const headerSubmission: FanInSubmitResult =
        await TelemetryFanInWriter.submit(RumSessionService, headerRows);

      pushObservedAck(pendingAcks, headerSubmission.flushed, (error: Error) => {
        return new SessionReplayStorageFlushError(error);
      });
    }

    /*
     * Ack-after-flush: the job only succeeds once the rows durably landed,
     * so a failed insert fails the job and BullMQ re-processes it. The retry
     * is idempotent because the chunk table is a ReplacingMergeTree keyed on
     * (projectId, sessionId, tabId, chunkIndex) and reads dedup with
     * LIMIT 1 BY - which is also why this type is deliberately absent from
     * ProcessTelemetry's useInsertDedup list.
     */
    await Promise.all(pendingAcks);

    /*
     * Recording health, stamped only now that the rows are durable. The
     * route used to stamp it right after the enqueue, so "last chunk
     * received" read as "accepted" while every chunk was being dropped in
     * here - the ingest-status panel said recordings were arriving and the
     * list stayed empty (audit finding ingest-5). Throttled inside the
     * service and fire-and-forget: bookkeeping must never fail the job.
     */
    RumApplicationService.markSessionReplayChunkReceived(
      policy.rumApplicationId,
    ).catch((err: unknown) => {
      logger.warn("Could not record replay chunk receipt:");
      logger.warn(err);
    });

    /*
     * How many sessions hit each of the application's own signals, the
     * series its "Sessions hit <signal>" alerts read (issue #6518): only
     * now that the rows are durable, so a job that fails and runs again
     * counts nothing twice - the session's set of counted signals already
     * holds them. Never throws.
     */
    for (const envelope of writtenSignalEnvelopes) {
      await SessionReplaySignalMetrics.countChunk({
        projectId: projectId.toString(),
        rumApplicationId: policy.rumApplicationId.toString(),
        sessionId: envelope.sessionId,
        customSignals: envelope.signals.customSignals,
        customSignalIds: policy.customSignalIds,
        receivedAtUnixMs: jobData.serverReceiveUnixMs,
      });
    }

    /*
     * Register the session with the finalizer only after its rows landed, so
     * the finalizer never sees a session with nothing to aggregate. Recorded
     * per frame's (session, tab) pair, keyed so a re-delivered chunk just
     * refreshes the score. A tab whose final chunk (or last permitted chunk)
     * was written is also listed as ended, which is what lets a closed tab
     * stop reading "Recording now" within the finalizer's short grace
     * instead of its 10-minute idle window.
     */
    await this.recordActiveSessions(
      projectId,
      parsed.frames,
      writtenEndingEnvelopes,
    );
  }

  /*
   * WHAT THE FRAME LOOP READS OF A JOB'S SESSIONS, IN ONE ROUND TRIP (#12294).
   *
   * The loop reads four things of a session in Valkey, at its first frame
   * that gets that far: the erasure tombstone (SISMEMBER), the session-start
   * memo (GET), the form fields where a rule reads them (HGETALL) and the
   * header carry where a frame writes a header (GET). Each was a round trip
   * of its own, awaited in turn, on every chunk a recorder uploads. They
   * are plain reads, so they are read here, for every session of the job,
   * in one pipeline before the loop; each reply is then taken by the frame
   * that would have made the read, and makes of the reply - an answer or
   * an error - what that read made of it: a tombstone that could not be
   * read still fails the job, and a memo, carry or form fields that could
   * not be read are still logged and done without.
   *
   * The writes stay where they were, after the frames they depend on. When
   * the pipeline cannot be sent at all, nothing is read ahead, and each
   * read is made on its own, as before.
   */
  private static async readAhead(data: {
    projectId: ObjectID;
    frames: Array<ParsedSessionReplayFrame>;
    readsFormFields: boolean;
  }): Promise<Map<string, PipelinedReply>> {
    const replies: Map<string, PipelinedReply> = new Map<
      string,
      PipelinedReply
    >();

    // Each session of the job, and whether a frame of it writes a header.
    const sessions: Map<string, boolean> = new Map<string, boolean>();

    for (const frame of data.frames) {
      const envelope: SessionReplayChunkEnvelope = frame.envelope;

      if (!envelope.sessionId) {
        continue;
      }

      sessions.set(
        envelope.sessionId,
        sessions.get(envelope.sessionId) === true ||
          this.shouldWriteProvisionalHeader(envelope),
      );
    }

    const client: ClientType | null = Redis.getClient();

    if (sessions.size === 0 || !client || !Redis.isConnected()) {
      return replies;
    }

    const projectId: string = data.projectId.toString();
    const reads: Array<string> = [];

    try {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (const [sessionId, writesHeader] of sessions) {
        pipeline.sismember(getErasedSessionsKey(projectId), sessionId);
        reads.push(
          this.readAheadKey(SessionReplayRead.ErasureTombstone, sessionId),
        );

        pipeline.get(`${SESSION_START_KEY_PREFIX}${projectId}:${sessionId}`);
        reads.push(
          this.readAheadKey(SessionReplayRead.SessionStart, sessionId),
        );

        if (data.readsFormFields) {
          pipeline.hgetall(
            SessionReplayFormFields.keyFor(projectId, sessionId),
          );
          reads.push(
            this.readAheadKey(SessionReplayRead.FormFields, sessionId),
          );
        }

        if (writesHeader) {
          pipeline.get(`${SESSION_CARRY_KEY_PREFIX}${projectId}:${sessionId}`);
          reads.push(
            this.readAheadKey(SessionReplayRead.HeaderCarry, sessionId),
          );
        }
      }

      const answered: Array<PipelinedReply> | null = await pipeline.exec();

      if (!answered || answered.length !== reads.length) {
        return replies;
      }

      reads.forEach((read: string, index: number): void => {
        replies.set(read, answered[index]!);
      });
    } catch (err) {
      // Each read is made on its own, and says for itself what failed.
      logger.debug(
        `SessionReplayIngestService: could not read ahead the sessions of a job for project ${projectId}`,
      );
      logger.debug(err);
      replies.clear();
    }

    return replies;
  }

  private static readAheadKey(
    read: SessionReplayRead,
    sessionId: string,
  ): string {
    return `${read}:${sessionId}`;
  }

  /*
   * A read the job made ahead of its frames, taken out of it: each is
   * taken once, by the first frame that needs it, and the frames after it
   * use what this job made of it. Undefined when it was not read ahead,
   * and the caller reads it on its own.
   */
  private static takeReadAhead(
    readAhead: Map<string, PipelinedReply>,
    read: SessionReplayRead,
    sessionId: string,
  ): PipelinedReply | undefined {
    const key: string = this.readAheadKey(read, sessionId);
    const reply: PipelinedReply | undefined = readAhead.get(key);

    readAhead.delete(key);

    return reply;
  }

  // A GET read ahead, as the GET itself answered: its value, or the error it threw.
  private static heldString(reply: PipelinedReply): string | null {
    if (reply[0]) {
      throw reply[0];
    }

    return typeof reply[1] === "string" ? reply[1] : null;
  }

  /*
   * Does this chunk, once written, end its tab by the shared rule
   * (Common/Utils/Rum/SessionReplayRecordingEnded, hasTabRecordingEnded)?
   *
   * - A final chunk: the recorder sealed the tab on pagehide or stop.
   * - The tab's LAST PERMITTED index, MAX_SESSION_REPLAY_CHUNKS_PER_SESSION
   *   - 1. The recorder's truncation seal is minted the next index, which
   *   the gate and the cap check in processFromQueue both refuse, and the
   *   recorder shuts down right after it, so the chunk at this index is the
   *   last row the tab will ever have. Without listing it here a capped tab
   *   has no ended member at all, and a closed long-lived tab keeps
   *   "Recording now" for the whole idle window even though the rule already
   *   counts it as ended.
   *
   * Exactly the last index, not ">=": anything past it was dropped above
   * and never reaches the caller.
   */
  private static isTabEndingEnvelope(
    envelope: SessionReplayChunkEnvelope,
  ): boolean {
    return (
      envelope.isFinal === true ||
      envelope.chunkIndex === MAX_SESSION_REPLAY_CHUNKS_PER_SESSION - 1
    );
  }

  /*
   * Chunk 0 always. A later chunk only when its meta carries something the
   * header must learn: an end-user reference, tags or traits (all of which
   * the recorder forces onto the next flushed chunk after identify() /
   * setTags(), which is neither chunk 0 nor final - the post-login
   * identify() case), or the terminal flag. Every other chunk writes no
   * header, so a re-delivered mid-session frame cannot churn header
   * versions.
   *
   * The terminal flag's header version records sealedReason "final-chunk"
   * and nothing more: it stays isFinalized=false, and it is NOT what ends
   * the recording early (a header-level reason cannot, since the session id
   * spans every tab). That is replay:ended:<projectId> plus the finalizer;
   * see recordActiveSessions.
   */
  private static shouldWriteProvisionalHeader(
    envelope: SessionReplayChunkEnvelope,
  ): boolean {
    if (envelope.chunkIndex === 0) {
      return true;
    }

    if (!envelope.meta) {
      return false;
    }

    const hasUserRef: boolean =
      typeof envelope.meta.identifiedUserRef === "string" &&
      envelope.meta.identifiedUserRef.length > 0;
    const hasTags: boolean =
      envelope.meta.tags !== undefined &&
      Object.keys(envelope.meta.tags).length > 0;
    const hasTraits: boolean =
      envelope.meta.identifiedUserTraits !== undefined &&
      Object.keys(envelope.meta.identifiedUserTraits).length > 0;

    return hasUserRef || hasTags || hasTraits || envelope.isFinal;
  }

  /*
   * The session's clamped start and retention date, decided ONCE.
   *
   * Every chunk used to clamp its own copy of sessionStartUnixMs against
   * its own serverReceive time, and derive retentionDate from the policy
   * current at write time. A session near the 4h cap, a chunk that sat in
   * the transport's retry queue, a deep queue backlog, or a retention
   * change mid-session then produced chunks whose sessionStartTime and
   * retentionDate disagreed with chunk 0's header - and because reads
   * append `retentionDate >= now()`, the tail of such a session expired on
   * a different day from its head (audit finding ingest-6).
   *
   * The first chunk of a session to be processed writes its answer to a
   * Redis memo (SET NX, so the first writer wins even across workers); every
   * later chunk reads it back. When the memo is unavailable the fallback
   * clamp is offset-aware: the reference instant is the chunk's receive time
   * minus its own start offset, which is when the session must have begun
   * if the device clock is honest, so a late chunk of a 3h50m session is
   * no longer dragged to "now - 4h".
   */
  private static async resolveSessionStart(data: {
    projectId: ObjectID;
    policy: SessionReplayGatePolicy;
    envelope: SessionReplayChunkEnvelope;
    jobData: SessionReplayIngestJobData;
    cache: Map<string, SessionStartMemo>;
    // The job's reads ahead of its frames: the memo's GET, when it was read.
    readAhead: Map<string, PipelinedReply>;
  }): Promise<SessionStartMemo> {
    const cached: SessionStartMemo | undefined = data.cache.get(
      data.envelope.sessionId,
    );

    if (cached) {
      return cached;
    }

    const key: string = `${SESSION_START_KEY_PREFIX}${data.projectId.toString()}:${data.envelope.sessionId}`;

    const client: ClientType | null = Redis.getClient();
    const isRedisUsable: boolean = Boolean(client) && Redis.isConnected();

    const held: PipelinedReply | undefined = this.takeReadAhead(
      data.readAhead,
      SessionReplayRead.SessionStart,
      data.envelope.sessionId,
    );

    if (held || (client && isRedisUsable)) {
      try {
        const remembered: SessionStartMemo | null = this.parseSessionStartMemo(
          held ? this.heldString(held) : await client!.get(key),
        );

        if (remembered) {
          data.cache.set(data.envelope.sessionId, remembered);
          return remembered;
        }
      } catch (err) {
        logger.warn(
          `SessionReplayIngestService: could not read the session start memo for ${data.envelope.sessionId}`,
        );
        logger.warn(err);
      }
    }

    /*
     * Offline mode: a chunk the device queued while it had no connection
     * was not sent when it was recorded, so "receive time minus its start
     * offset" is later than the session really began by exactly the time it
     * sat in that queue - hours, for a flight. The recorder stamps the send
     * time on the envelope as it actually sends, so the device's own clock
     * says how long that was, and the reference instant moves back by it.
     * Without this every chunk uploaded more than four hours late dragged
     * its whole session to "four hours before it arrived".
     */
    const queueDelayMs: number =
      SessionReplayIngestBounds.getClientQueueDelayMs({
        sessionStartUnixMs: data.envelope.sessionStartUnixMs,
        chunkEndOffsetMs: data.envelope.chunkEndOffsetMs,
        clientSendUnixMs: data.envelope.clientSendUnixMs,
      });

    const referenceUnixMs: number = Math.max(
      0,
      data.jobData.serverReceiveUnixMs -
        data.envelope.chunkStartOffsetMs -
        queueDelayMs,
    );

    const startUnixMs: number = SessionReplayIngestBounds.clampSessionStart(
      data.envelope.sessionStartUnixMs,
      referenceUnixMs,
    );

    /*
     * Retention is measured from the CLAMPED SESSION START, not from the
     * ingest date every other pillar uses. A chunk buffered offline and
     * flushed hours later would otherwise get full retention from arrival,
     * so one session's chunks would expire on different days, TTL-drop
     * mid-session, and leave an unplayable fragment.
     */
    const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
      new Date(startUnixMs),
      SessionReplayIngestBounds.clampRetentionDays(
        data.policy.retentionInDays,
        SESSION_REPLAY_ALLOWED_RETENTION_DAYS,
        data.policy.retentionInDays,
      ),
    );

    const computed: SessionStartMemo = {
      startUnixMs: startUnixMs,
      retentionDate: retentionDate.toISOString(),
    };

    if (client && isRedisUsable) {
      try {
        const stored: "OK" | null = await client.set(
          key,
          JSON.stringify(computed),
          "EX",
          SESSION_SIDECAR_TTL_SECONDS,
          "NX",
        );

        /*
         * Lost the race to another worker: adopt ITS answer, because the
         * two must agree and the memo is the tie-break.
         */
        if (stored !== "OK") {
          const winner: SessionStartMemo | null = this.parseSessionStartMemo(
            await client.get(key),
          );

          if (winner) {
            data.cache.set(data.envelope.sessionId, winner);
            return winner;
          }
        }
      } catch (err) {
        logger.warn(
          `SessionReplayIngestService: could not write the session start memo for ${data.envelope.sessionId}`,
        );
        logger.warn(err);
      }
    }

    data.cache.set(data.envelope.sessionId, computed);
    return computed;
  }

  /*
   * The session-wide header facts, this chunk's contribution merged in.
   *
   * Read-modify-write against a Redis memo, which is safe here in a way an
   * increment would not be: every merge is max or set-union, so two workers
   * racing on the same session converge and a retried job re-merges to the
   * same answer. The worst a lost race can do is delay one chunk's routes
   * to the next header write.
   *
   * When Redis cannot answer, the merge degrades to this job's own
   * knowledge - the chunk's own values on a cold start. That is the
   * behaviour this whole helper replaced, so an outage is no worse than
   * before it existed, and the finalizer corrects the row regardless.
   */
  private static async resolveHeaderCarry(data: {
    projectId: ObjectID;
    policy: SessionReplayGatePolicy;
    envelope: SessionReplayChunkEnvelope;
    cache: Map<string, SessionHeaderCarry>;
    // The project's rules for the application, which a session's tags go through.
    compiledRules: Array<CompiledScrubRule>;
    // The job's reads ahead of its frames: the carry's GET, when it was read.
    readAhead: Map<string, PipelinedReply>;
  }): Promise<SessionHeaderCarry> {
    const envelope: SessionReplayChunkEnvelope = data.envelope;

    const exitUrl: string = UrlScrubber.scrub(envelope.url, []);

    const identity: SessionHeaderIdentity = this.deriveChunkIdentity({
      projectId: data.projectId,
      policy: data.policy,
      envelope: envelope,
    });

    const customSignals: ChunkCustomSignals =
      SessionReplayIngestService.summarizeCustomSignals(
        envelope.signals.customSignals,
      );

    const fromThisChunk: SessionHeaderCarry = {
      errorCount: envelope.signals.errorCount,
      rageClickCount: envelope.signals.rageClickCount,
      deadClickCount: envelope.signals.deadClickCount,
      errorClickCount: envelope.signals.errorClickCount,
      refreshRageCount: envelope.signals.refreshRageCount,
      customSignalCount: customSignals.count,
      customSignalFrustrationCount: customSignals.frustrationCount,
      customSignalNames: customSignals.names,
      pageCount: envelope.signals.routeCount,
      chunkEndOffsetMs: envelope.chunkEndOffsetMs,
      routes: SessionReplayIngestService.buildChunkRoutes(
        envelope.routes,
        exitUrl,
      ),
      traceIds: envelope.traceIds ?? [],
      /*
       * The entry URL belongs to chunk 0. A later chunk's meta repeats it
       * in the shipped recorder, but a hand-crafted POST need not, and
       * "first non-empty wins" is what keeps the landing page even then.
       */
      entryUrl: UrlScrubber.scrub(envelope.meta?.entryUrl || envelope.url, []),
      triggerReason: envelope.triggerReason,
      isFinal: envelope.isFinal,
      /*
       * Already shape-checked by the envelope parser, which drops anything
       * the recorder could not have minted; absent meta reads as "".
       */
      visitorId: envelope.meta?.visitorId ?? "",
      identifiedUserKey: identity.identifiedUserKey,
      identifiedUserLabel: identity.identifiedUserLabel,
      identifiedUserTraits: identity.identifiedUserTraits,
      /*
       * Scrubbed before they reach the carry, Redis or a row (#11458): the
       * project's rules hide what they find in a session's tags as they do
       * in a log's attributes, so a rule Scrub It made for a tag reaches it.
       */
      tags: SessionReplayScrubService.scrubTags({
        tags: this.deriveChunkTags(envelope),
        compiledRules: data.compiledRules,
        rumApplicationId: data.policy.rumApplicationId,
        appVersion: envelope.meta?.appVersion,
      }),
    };

    const key: string = `${SESSION_CARRY_KEY_PREFIX}${data.projectId.toString()}:${envelope.sessionId}`;

    const cached: SessionHeaderCarry | undefined = data.cache.get(
      envelope.sessionId,
    );

    const client: ClientType | null = Redis.getClient();
    const isRedisUsable: boolean = Boolean(client) && Redis.isConnected();

    let previous: SessionHeaderCarry | null = cached ?? null;

    const held: PipelinedReply | undefined = previous
      ? undefined
      : this.takeReadAhead(
          data.readAhead,
          SessionReplayRead.HeaderCarry,
          envelope.sessionId,
        );

    if (!previous && (held || (client && isRedisUsable))) {
      try {
        previous = this.parseHeaderCarry(
          held ? this.heldString(held) : await client!.get(key),
        );
      } catch (err) {
        logger.warn(
          `SessionReplayIngestService: could not read the header carry for ${envelope.sessionId}`,
        );
        logger.warn(err);
      }
    }

    const merged: SessionHeaderCarry = this.mergeHeaderCarry(
      previous,
      fromThisChunk,
    );

    data.cache.set(envelope.sessionId, merged);

    if (client && isRedisUsable) {
      try {
        await client.set(
          key,
          JSON.stringify(merged),
          "EX",
          SESSION_SIDECAR_TTL_SECONDS,
        );
      } catch (err) {
        logger.warn(
          `SessionReplayIngestService: could not write the header carry for ${envelope.sessionId}`,
        );
        logger.warn(err);
      }
    }

    return merged;
  }

  /* Idempotent merge: max for counters, union for sets, first non-empty for text. */
  private static mergeHeaderCarry(
    previous: SessionHeaderCarry | null,
    next: SessionHeaderCarry,
  ): SessionHeaderCarry {
    if (!previous) {
      return {
        ...next,
        /* A chunk's list repeats a page it returned to; a header's never does. */
        routes: this.mergeCappedList(
          [],
          next.routes,
          PROVISIONAL_HEADER_MAX_ROUTES,
        ),
        traceIds: next.traceIds.slice(0, PROVISIONAL_HEADER_MAX_TRACE_IDS),
        customSignalNames: this.mergeSignalNames([], next.customSignalNames),
      };
    }

    return {
      /*
       * MAX, not sum. Sums are what the finalizer computes from the chunk
       * rows; summing here would double count the moment a chunk is
       * re-delivered, and the only thing the provisional row has to get
       * right is "did this session error at all".
       */
      errorCount: Math.max(previous.errorCount, next.errorCount),
      rageClickCount: Math.max(previous.rageClickCount, next.rageClickCount),
      deadClickCount: Math.max(previous.deadClickCount, next.deadClickCount),
      errorClickCount: Math.max(previous.errorClickCount, next.errorClickCount),
      refreshRageCount: Math.max(
        previous.refreshRageCount,
        next.refreshRageCount,
      ),
      customSignalCount: Math.max(
        previous.customSignalCount,
        next.customSignalCount,
      ),
      customSignalFrustrationCount: Math.max(
        previous.customSignalFrustrationCount,
        next.customSignalFrustrationCount,
      ),
      customSignalNames: this.mergeSignalNames(
        previous.customSignalNames,
        next.customSignalNames,
      ),
      pageCount: Math.max(previous.pageCount, next.pageCount),
      chunkEndOffsetMs: Math.max(
        previous.chunkEndOffsetMs,
        next.chunkEndOffsetMs,
      ),
      routes: this.mergeCappedList(
        previous.routes,
        next.routes,
        PROVISIONAL_HEADER_MAX_ROUTES,
      ),
      traceIds: this.mergeCappedList(
        previous.traceIds,
        next.traceIds,
        PROVISIONAL_HEADER_MAX_TRACE_IDS,
      ),
      entryUrl: previous.entryUrl || next.entryUrl,
      triggerReason: previous.triggerReason || next.triggerReason,
      /*
       * Sticky. A re-delivered mid-session chunk arriving after the final
       * one must not un-seal the session.
       */
      isFinal: previous.isFinal || next.isFinal,
      /*
       * First non-empty wins, like the entry URL: the id is per browser and
       * the recorder repeats the same one, so the only way a later chunk
       * disagrees is a recorder that stopped sending it (blank) or a
       * hand-crafted POST, and neither should rewrite the link.
       */
      visitorId: previous.visitorId || next.visitorId,
      ...this.mergeCarriedIdentity(previous, next),
      /* Newest non-empty set wins; see SessionHeaderCarry.tags. */
      tags: Object.keys(next.tags).length > 0 ? next.tags : previous.tags,
    };
  }

  /*
   * The newest chunk that names a person decides who the session belongs
   * to; a chunk that names nobody changes nothing. See
   * SessionHeaderCarry.identifiedUserKey for why a blank must never win.
   */
  private static mergeCarriedIdentity(
    previous: SessionHeaderIdentity,
    next: SessionHeaderIdentity,
  ): SessionHeaderIdentity {
    if (!next.identifiedUserKey) {
      return {
        identifiedUserKey: previous.identifiedUserKey,
        identifiedUserLabel: previous.identifiedUserLabel,
        identifiedUserTraits: previous.identifiedUserTraits,
      };
    }

    const isSamePerson: boolean =
      next.identifiedUserKey === previous.identifiedUserKey;

    return {
      identifiedUserKey: next.identifiedUserKey,
      identifiedUserLabel: next.identifiedUserLabel,
      identifiedUserTraits:
        isSamePerson && Object.keys(next.identifiedUserTraits).length === 0
          ? previous.identifiedUserTraits
          : next.identifiedUserTraits,
    };
  }

  /*
   * End-user identity, when the application asked for it.
   *
   * The recorder only puts identifiedUserRef on the wire when the policy
   * has captureUserIdentity on (see Recorder.buildMeta), so an absent ref
   * is the normal case and every field stays empty. The policy is checked
   * again here anyway: the recorder's copy of the policy can be up to a
   * config-cache TTL stale, and a hand-crafted POST is not bound by it at
   * all, so the server must not store a label for an application that has
   * identity capture switched off.
   *
   * The key is an HMAC so the column is searchable and erasable without
   * being a directory of the customer's users; the label is the raw
   * reference and carries its own narrower column ACL.
   *
   * Traits ride under the same switch as the label: they describe the
   * person, and an application that has not turned identity capture on
   * must store nothing about who was recorded, whatever the recorder (or a
   * hand-crafted POST) put on the wire. They are kept only beside a usable
   * reference - traits that name nobody cannot be attached to anybody -
   * and re-capped with the shared sanitiser so the header can never hold
   * more than the recorder sends.
   *
   * Derived only on the few chunks that write a header (chunk 0 and any
   * later chunk carrying meta), so it is a handful of SHA-256s over at
   * most SESSION_REPLAY_MAX_USER_REF_LENGTH bytes per recording, never one
   * per chunk.
   */
  private static deriveChunkIdentity(data: {
    projectId: ObjectID;
    policy: SessionReplayGatePolicy;
    envelope: SessionReplayChunkEnvelope;
  }): SessionHeaderIdentity {
    const userRef: unknown = data.envelope.meta?.identifiedUserRef;

    if (
      !data.policy.captureUserIdentity ||
      !SessionReplayIdentity.isUsableUserRef(userRef)
    ) {
      return {
        identifiedUserKey: "",
        identifiedUserLabel: "",
        identifiedUserTraits: {},
      };
    }

    return {
      identifiedUserKey: SessionReplayIdentity.buildUserKey({
        projectId: data.projectId,
        userRef: userRef,
      }),
      identifiedUserLabel: SessionReplayIdentity.buildUserLabel(userRef),
      identifiedUserTraits: this.sanitizeTraits(
        data.envelope.meta?.identifiedUserTraits,
      ),
    };
  }

  /* Tags describe the session, not the person: no identity switch. */
  private static deriveChunkTags(
    envelope: SessionReplayChunkEnvelope,
  ): Record<string, string> {
    return this.sanitizeTags(envelope.meta?.tags);
  }

  private static sanitizeTraits(value: unknown): Record<string, string> {
    return sanitizeSessionReplayStringMap(value, {
      maxKeys: SESSION_REPLAY_MAX_TRAIT_KEYS,
      maxKeyLength: SESSION_REPLAY_MAX_TRAIT_KEY_LENGTH,
      maxValueLength: SESSION_REPLAY_MAX_TRAIT_VALUE_LENGTH,
    });
  }

  private static sanitizeTags(value: unknown): Record<string, string> {
    return sanitizeSessionReplayStringMap(value, {
      maxKeys: SESSION_REPLAY_MAX_TAG_KEYS,
      maxKeyLength: SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
      maxValueLength: SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
    });
  }

  /*
   * One chunk's signals of the application's own, as the chunk row and the
   * header carry store them: every hit, the hits that were frustration,
   * and the names, sorted so the same chunk always writes the same bytes.
   */
  private static summarizeCustomSignals(
    counts: Array<SessionReplayCustomSignalCount> | undefined,
  ): ChunkCustomSignals {
    const summary: ChunkCustomSignals = {
      count: 0,
      frustrationCount: 0,
      names: [],
    };

    for (const entry of counts ?? []) {
      summary.count += entry.count;
      summary.frustrationCount += entry.frustrationCount;
      summary.names.push(entry.name);
    }

    summary.names.sort();

    return summary;
  }

  /*
   * The names of the application's own signals a session hit: a set, sorted
   * and then cut to the session's budget, exactly as the finalizer writes
   * it. Cutting after sorting is what makes the kept names independent of
   * the order chunks arrived in, so a re-merge is byte-identical.
   */
  private static mergeSignalNames(
    previous: Array<string>,
    next: Array<string>,
  ): Array<string> {
    return Array.from(
      new Set<string>(
        [...previous, ...next].filter((name: string): boolean => {
          return name.length > 0;
        }),
      ),
    )
      .sort()
      .slice(0, SESSION_REPLAY_MAX_CUSTOM_SIGNAL_NAMES_PER_SESSION);
  }

  private static mergeCappedList(
    previous: Array<string>,
    next: Array<string>,
    cap: number,
  ): Array<string> {
    const seen: Set<string> = new Set<string>();
    const merged: Array<string> = [];

    for (const value of [...previous, ...next]) {
      if (!value || seen.has(value)) {
        continue;
      }

      seen.add(value);
      merged.push(value);

      if (merged.length >= cap) {
        break;
      }
    }

    return merged;
  }

  private static parseHeaderCarry(
    raw: string | null,
  ): SessionHeaderCarry | null {
    if (!raw) {
      return null;
    }

    try {
      const parsed: unknown = JSON.parse(raw);

      if (!parsed || typeof parsed !== "object") {
        return null;
      }

      const view: JSONObject = parsed as JSONObject;

      return {
        errorCount: this.readCarryCount(view["errorCount"]),
        rageClickCount: this.readCarryCount(view["rageClickCount"]),
        deadClickCount: this.readCarryCount(view["deadClickCount"]),
        errorClickCount: this.readCarryCount(view["errorClickCount"]),
        refreshRageCount: this.readCarryCount(view["refreshRageCount"]),
        /* A memo written before custom signals existed reads as none. */
        customSignalCount: this.readCarryCount(view["customSignalCount"]),
        customSignalFrustrationCount: this.readCarryCount(
          view["customSignalFrustrationCount"],
        ),
        customSignalNames: this.mergeSignalNames(
          [],
          this.readCarryStrings(view["customSignalNames"]).filter(
            (name: string): boolean => {
              return (
                name.length <= SESSION_REPLAY_MAX_CUSTOM_SIGNAL_NAME_LENGTH
              );
            },
          ),
        ),
        pageCount: this.readCarryCount(view["pageCount"]),
        chunkEndOffsetMs: this.readCarryCount(view["chunkEndOffsetMs"]),
        routes: this.readCarryStrings(view["routes"]),
        traceIds: this.readCarryStrings(view["traceIds"]),
        entryUrl: typeof view["entryUrl"] === "string" ? view["entryUrl"] : "",
        triggerReason:
          typeof view["triggerReason"] === "string"
            ? view["triggerReason"]
            : "",
        isFinal: view["isFinal"] === true,
        /*
         * Re-checked against the recorder's shape even though we wrote it:
         * the memo is the one place a value reaches the header row without
         * passing the envelope parser, and a memo written before this field
         * existed simply reads as "".
         */
        visitorId: SessionIdentity.isVisitorId(view["visitorId"])
          ? view["visitorId"]
          : "",
        ...this.parseCarriedIdentity(view),
        /* Re-capped for the same reason; a memo from before reads as {}. */
        tags: this.sanitizeTags(view["tags"]),
      };
    } catch {
      /* A memo we cannot read is a memo we do not have. */
      return null;
    }
  }

  /*
   * All or nothing: a memo whose key is not the HMAC shape, or whose label
   * is missing, carries nobody - publishing a key without its label (or a
   * label under a key that cannot be erased by it) would be worse than
   * publishing no identity at all. A memo written before identity was
   * carried has neither field and reads as anonymous, which is what every
   * header version of it published.
   */
  private static parseCarriedIdentity(view: JSONObject): SessionHeaderIdentity {
    const key: JSONValue | undefined = view["identifiedUserKey"];
    const label: JSONValue | undefined = view["identifiedUserLabel"];

    if (
      typeof key !== "string" ||
      !SESSION_REPLAY_USER_KEY_PATTERN.test(key) ||
      !SessionReplayIdentity.isUsableUserRef(label)
    ) {
      return {
        identifiedUserKey: "",
        identifiedUserLabel: "",
        identifiedUserTraits: {},
      };
    }

    return {
      identifiedUserKey: key,
      identifiedUserLabel: label,
      identifiedUserTraits: this.sanitizeTraits(view["identifiedUserTraits"]),
    };
  }

  /*
   * Held to the envelope's own bound (MAX_SESSION_REPLAY_ENVELOPE_COUNT): a
   * memo written before the parser bounded the envelope can carry a count,
   * or a chunk end, no column holds, and every header the session wrote
   * would carry it until the memo expired.
   */
  private static readCarryCount(value: JSONValue | undefined): number {
    return typeof value === "number" &&
      Number.isFinite(value) &&
      value > 0 &&
      value <= MAX_SESSION_REPLAY_ENVELOPE_COUNT
      ? Math.trunc(value)
      : 0;
  }

  private static readCarryStrings(value: JSONValue | undefined): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    const strings: Array<string> = [];

    for (const item of value as Array<unknown>) {
      if (typeof item === "string" && item.length > 0) {
        strings.push(item);
      }
    }

    return strings;
  }

  private static parseSessionStartMemo(
    raw: string | null,
  ): SessionStartMemo | null {
    if (!raw) {
      return null;
    }

    try {
      const parsed: unknown = JSON.parse(raw);

      if (!parsed || typeof parsed !== "object") {
        return null;
      }

      const startUnixMs: unknown = (parsed as JSONObject)["startUnixMs"];
      const retentionDate: unknown = (parsed as JSONObject)["retentionDate"];

      if (
        typeof startUnixMs !== "number" ||
        !Number.isFinite(startUnixMs) ||
        startUnixMs <= 0 ||
        typeof retentionDate !== "string" ||
        !Number.isFinite(new Date(retentionDate).getTime())
      ) {
        return null;
      }

      return { startUnixMs: startUnixMs, retentionDate: retentionDate };
    } catch {
      return null;
    }
  }

  private static async resolveStagedBody(
    jobData: SessionReplayIngestJobData,
    bodyKey: string | undefined,
  ): Promise<Buffer | null> {
    if (jobData.inlineBodyBase64) {
      return Buffer.from(jobData.inlineBodyBase64, "base64");
    }

    if (!bodyKey) {
      /*
       * A producer bug, not a data problem: every replay job carries either
       * an inline body or a top-level bodyKey.
       */
      throw new Error(
        "SessionReplayIngestService: job carries neither an inline body nor a bodyKey.",
      );
    }

    return await SessionReplayChunkStore.readBody(bodyKey);
  }

  /*
   * gunzip (or pass through) and parse. Returns null when the payload is not
   * an event array, which is a data problem rather than an error.
   *
   * `budgetBytes` is what is left of the job-wide decompression allowance.
   * It is folded into maxOutputLength so the inflate ABORTS at the budget
   * rather than completing and being rejected after the memory was already
   * allocated.
   */
  private static async decodePayload(
    frame: ParsedSessionReplayFrame,
    budgetBytes: number,
  ): Promise<DecodedSessionReplayPayload | null> {
    let raw: Buffer = frame.payload;
    let decompressedBytes: number = 0;

    if (frame.envelope.payloadEncoding === "gzip") {
      raw = await gunzipAsync(new Uint8Array(frame.payload), {
        maxOutputLength: Math.min(MAX_DECOMPRESSED_FRAME_BYTES, budgetBytes),
      });

      decompressedBytes = raw.length;
    }

    const parsed: unknown = JSON.parse(raw.toString("utf-8"));

    if (!Array.isArray(parsed)) {
      return null;
    }

    return {
      events: parsed as Array<JSONValue>,
      decompressedBytes: decompressedBytes,
    };
  }

  private static buildChunkRow(data: {
    projectId: ObjectID;
    policy: SessionReplayGatePolicy;
    envelope: SessionReplayChunkEnvelope;
    events: Array<JSONValue>;
    sessionStartDate: Date;
    retentionDate: Date;
  }): JSONObject {
    const envelope: SessionReplayChunkEnvelope = data.envelope;

    const chunkStartDate: Date = new Date(
      data.sessionStartDate.getTime() + envelope.chunkStartOffsetMs,
    );
    const chunkEndDate: Date = new Date(
      data.sessionStartDate.getTime() + envelope.chunkEndOffsetMs,
    );

    /*
     * `version` is unix MILLIS, not nanos: nanos are ~1.75e18, past
     * Number.MAX_SAFE_INTEGER, so arithmetic on them silently loses
     * precision and two writes a microsecond apart could compare equal.
     */
    const version: number = OneUptimeDate.getCurrentDate().getTime();

    /*
     * Stored DECOMPRESSED as JSON text. base64-of-gzip would inflate 33%
     * and hand the column's ZSTD(3) incompressible input, so the naive
     * approach is both larger on disk and more CPU.
     */
    const payload: string = JSON.stringify(data.events);

    const chunkUrl: string = UrlScrubber.scrub(envelope.url, []);

    const chunkRoutes: Array<string> =
      SessionReplayIngestService.buildChunkRoutes(envelope.routes, chunkUrl);

    const chunkCustomSignals: ChunkCustomSignals =
      SessionReplayIngestService.summarizeCustomSignals(
        envelope.signals.customSignals,
      );

    return {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: OneUptimeDate.toClickhouseDateTime(
        OneUptimeDate.getCurrentDate(),
      ),
      projectId: data.projectId.toString(),
      sessionId: envelope.sessionId,
      tabId: envelope.tabId,
      chunkIndex: envelope.chunkIndex,
      version: version.toString(),
      rumApplicationId: data.policy.rumApplicationId.toString(),
      primaryEntityId: data.policy.rumApplicationId.toString(),
      primaryEntityType: ServiceType.RealUserMonitor,
      sessionStartTime: OneUptimeDate.toClickhouseDateTime64(
        data.sessionStartDate,
      ),
      chunkStartOffsetMs: envelope.chunkStartOffsetMs,
      chunkEndOffsetMs: envelope.chunkEndOffsetMs,
      chunkStartTime: OneUptimeDate.toClickhouseDateTime64(chunkStartDate),
      chunkEndTime: OneUptimeDate.toClickhouseDateTime64(chunkEndDate),
      eventCount: envelope.eventCount,
      hasFullSnapshot: envelope.hasFullSnapshot,
      isFinal: envelope.isFinal,
      isPinnedCopy: false,
      snapshotPartIndex: envelope.snapshotPart?.index ?? 0,
      snapshotPartTotal: envelope.snapshotPart?.total ?? 0,
      recorderKind: envelope.recorderKind,
      /*
       * The encoding of what is IN the column, not what arrived on the wire.
       *
       * The payload above was gunzipped, scrubbed and re-serialised, so a
       * chunk uploaded as gzip is stored as plain JSON. Copying the
       * envelope's value through left the column saying "gzip" over bytes
       * that were not - true of nearly every row, since the recorder gzips
       * whenever CompressionStream exists. Today's reader ignores the column
       * and JSON.parses regardless, so nothing is broken yet; the next
       * consumer to trust it would be the one that breaks. The wire encoding
       * is not lost - payloadBytes is still the compressed size the customer
       * uploaded, which is what metering reads.
       */
      payloadEncoding: "identity",
      schemaVersion: Math.min(
        envelope.schemaVersion || SESSION_REPLAY_SCHEMA_VERSION,
        255,
      ),
      payload: payload,
      /*
       * The WIRE size, not the stored size. This is the metering signal, and
       * metering the compressed bytes the customer actually sent is both
       * cheaper to explain and stable against a change of storage codec.
       */
      payloadBytes: envelope.payloadBytes.toString(),
      errorCount: envelope.signals.errorCount,
      rageClickCount: envelope.signals.rageClickCount,
      deadClickCount: envelope.signals.deadClickCount,
      errorClickCount: envelope.signals.errorClickCount,
      refreshRageCount: envelope.signals.refreshRageCount,
      routeCount: envelope.signals.routeCount,
      /*
       * Engagement counters. Absent from an older recorder's envelope, and
       * the column has to hold something, so absence is stored as 0 - the
       * manifest can still tell "not counted" from "counted zero" through
       * the recorder capabilities on the header.
       */
      clickCount: envelope.signals.clickCount ?? 0,
      customEventCount: envelope.signals.customEventCount ?? 0,
      /*
       * The application's own signals (issue #6443), as the envelope parser
       * bounded them. Absent from an older recorder: none.
       */
      customSignalCount: chunkCustomSignals.count,
      customSignalFrustrationCount: chunkCustomSignals.frustrationCount,
      customSignalNames: chunkCustomSignals.names,

      /*
       * RE-SCRUBBED SERVER SIDE, for the same reason the header's URLs are
       * (see buildProvisionalHeaderRow): the recorder scrubs, but a stale
       * bundle or a hand-crafted POST with a scraped ingestion key does not,
       * and these columns render under the WIDER session-metadata ACL than
       * the payload.
       *
       * `routes` falls back to the chunk's own URL so a recorder built
       * before the field existed still contributes to the session's route
       * list rather than silently contributing nothing.
       */
      url: chunkUrl,
      routes: chunkRoutes,

      retentionDate: OneUptimeDate.toClickhouseDateTime(data.retentionDate),
    };
  }

  /*
   * The scrubbed URLs this chunk covers, in the order they were visited.
   *
   * The order is what User Flows reads a journey from, so a page the user
   * came back to stays: A -> B -> A is three entries, and the list ends on
   * the page the chunk was flushed from. Only a back-to-back repeat is
   * dropped. The session header takes these as a membership set
   * (mergeHeaderCarry), and the finalizer sorts the route union in SQL
   * because routes[] has to be byte-identical across re-finalizations; it
   * derives exitUrl from the scalar `url` column with argMaxIf.
   *
   * Always non-empty when the chunk has a URL at all, because a route list
   * that omitted the page the chunk was flushed from would make a session
   * that never navigates report no routes.
   */
  private static buildChunkRoutes(
    envelopeRoutes: Array<string> | undefined,
    chunkUrl: string,
  ): Array<string> {
    const routes: Array<string> = [];

    for (const route of envelopeRoutes || []) {
      const scrubbed: string = UrlScrubber.scrub(route, []);

      if (scrubbed && routes[routes.length - 1] !== scrubbed) {
        routes.push(scrubbed);
      }
    }

    if (chunkUrl && routes[routes.length - 1] !== chunkUrl) {
      routes.push(chunkUrl);
    }

    return routes;
  }

  /*
   * Provisional header, written once per session from chunk 0.
   *
   * isFinalized is false, and the aggregates that need every chunk to be
   * correct (duration, chunk and event counts, payload bytes) are zero on
   * purpose. The ones chunk 0 already knows - its own signal counters, its
   * URLs and its route list - are seeded, because a row that under-claims
   * for the 10-15 minutes before finalization sends people looking in the
   * wrong place. The finalizer replaces this row wholesale with one
   * authoritative version computed by a single GROUP BY over the chunk
   * table's own key range - exact, idempotent and race-free, which per-chunk
   * increments onto a ReplacingMergeTree could never be.
   */
  private static buildProvisionalHeaderRow(data: {
    projectId: ObjectID;
    policy: SessionReplayGatePolicy;
    envelope: SessionReplayChunkEnvelope;
    jobData: SessionReplayIngestJobData;
    sessionStartDate: Date;
    clockSkewMs: number;
    retentionDate: Date;
    /*
     * Every session-wide fact merged across the chunks that have written a
     * header so far. Without it a later meta-bearing chunk publishes ITS
     * counters and ITS single route as the whole session's - see
     * SessionHeaderCarry.
     */
    carry: SessionHeaderCarry;
  }): JSONObject {
    const envelope: SessionReplayChunkEnvelope = data.envelope;
    const carry: SessionHeaderCarry = data.carry;

    /*
     * The device's own reading, unclamped but for what the column holds: a
     * clock past 2262 or before 1900 is stored at that end of the range,
     * still plainly wrong, rather than failing the header's insert.
     */
    const clientReportedStart: Date = Number.isFinite(
      envelope.sessionStartUnixMs,
    )
      ? new Date(
          SessionReplayIngestBounds.clampToStorableUnixMs(
            envelope.sessionStartUnixMs,
          ),
        )
      : data.sessionStartDate;

    /*
     * RE-SCRUB SERVER SIDE. The recorder already scrubs these, but
     * client-side scrubbing is not a control the server may assume held: a
     * stale bundle, a self-hosted recorder, or a hand-crafted POST with a
     * scraped ingestion key all put whatever URL they like on the wire, and
     * the envelope parser only length-caps it. This is the one PII channel
     * maskAllText does not cover, and entryUrl / exitUrl / routes sit in the
     * WIDER session-metadata ACL and render in the session list - so an
     * unscrubbed `/reset-password?token=...` leaks to more readers than an
     * unscrubbed payload would.
     *
     * No allowlist is passed: per-application query-parameter allowlisting
     * is not wired to the ingest path yet, and the safe default is to drop
     * every parameter.
     */
    const exitUrl: string = UrlScrubber.scrub(envelope.url, []);

    /*
     * From the carry, so a later meta-bearing chunk cannot re-brand the
     * session's landing page as whatever page it happened to flush on.
     */
    const entryUrl: string =
      carry.entryUrl ||
      UrlScrubber.scrub(envelope.meta?.entryUrl || envelope.url, []);

    /*
     * Who the session belongs to: the carried identity, so a header version
     * from a page that never named anyone cannot make an identified session
     * anonymous again (#4206) - see SessionHeaderCarry.identifiedUserKey.
     *
     * The identity switch was applied where the reference ARRIVED
     * (deriveChunkIdentity): nothing a chunk names while capture is off
     * ever enters the carry. It is deliberately not applied again here. An
     * identity accepted while the switch was on belongs to its session the
     * way it belongs to every session finalized before the switch moved,
     * and the finalizer keeps it on the same terms (the newest header
     * version that names a person), so the provisional row and the
     * finalized one cannot disagree about who the session was.
     */
    const identifiedUserKey: string = carry.identifiedUserKey;
    const identifiedUserLabel: string = carry.identifiedUserLabel;
    const identifiedUserTraits: Record<string, string> =
      carry.identifiedUserTraits;

    /*
     * Tags describe the session, not the person: no identity switch. From
     * the carry for the same reason as the identity.
     */
    const tags: Record<string, string> = carry.tags;

    /*
     * What this recorder build could capture, on the header as an
     * attribute rather than a column: it is informational, read by the
     * manifest as recorderCapabilities so the player can say "this
     * recording predates click labels" instead of drawing an empty tab.
     * Comma-joined because the attributes column is Map(String, String).
     */
    const attributes: JSONObject = {};
    const attributeKeys: Array<string> = [];

    if (envelope.capabilities && envelope.capabilities.length > 0) {
      attributes[RECORDER_CAPABILITIES_ATTRIBUTE] =
        envelope.capabilities.join(",");
      attributeKeys.push(RECORDER_CAPABILITIES_ATTRIBUTE);
    }

    return {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: OneUptimeDate.toClickhouseDateTime(
        OneUptimeDate.getCurrentDate(),
      ),
      projectId: data.projectId.toString(),
      rumApplicationId: data.policy.rumApplicationId.toString(),
      primaryEntityId: data.policy.rumApplicationId.toString(),
      primaryEntityType: ServiceType.RealUserMonitor,
      startTime: OneUptimeDate.toClickhouseDateTime64(data.sessionStartDate),
      sessionId: envelope.sessionId,
      version: OneUptimeDate.getCurrentDate().getTime().toString(),
      isFinalized: false,
      /*
       * Sticky through the carry: a re-delivered mid-session chunk that
       * writes a header after the terminal one must not un-seal the row.
       */
      sealedReason: carry.isFinal ? SessionReplaySealedReason.FinalChunk : "",
      /*
       * endTime provisionally equals the chunk's own end, so a session that
       * is never finalized still renders a sane (if short) timeline instead
       * of a zero-length one.
       */
      /*
       * The furthest chunk end this session has reached, from the carry: an
       * out-of-order or re-delivered chunk must not shorten the timeline
       * the player draws.
       */
      endTime: OneUptimeDate.toClickhouseDateTime64(
        new Date(data.sessionStartDate.getTime() + carry.chunkEndOffsetMs),
      ),
      clientReportedStartTime:
        OneUptimeDate.toClickhouseDateTime64(clientReportedStart),
      durationMs: "0",
      chunkCount: 0,
      maxChunkIndex: 0,
      missingChunkCount: 0,
      eventCount: "0",
      payloadBytes: "0",
      viewportWidth: envelope.meta?.viewportWidth ?? 0,
      viewportHeight: envelope.meta?.viewportHeight ?? 0,
      clockSkewMs: Math.trunc(data.clockSkewMs).toString(),
      /*
       * Seeded from the session's signals so far, not zeroed and not this
       * chunk's alone.
       *
       * These are provisional - the finalizer replaces the whole row with a
       * GROUP BY over every chunk, so there is no lost-update risk in
       * writing them here - but zeroing them made the list contradict
       * itself for the 10-15 minutes before finalization: the same row
       * literal set hasError from the envelope's signals while errorCount
       * stayed 0, so a session WAS returned by the "With errors" tab and its
       * Signals cell read "Clean". "With frustration" had the inverse
       * problem: a session captured BECAUSE of a rage click was excluded
       * from the tab named after it, which is exactly when someone is
       * looking - during the incident.
       *
       * Taking them from THIS chunk was the mirror-image bug: the list reads
       * argMax(col, version), so the final chunk's (usually clean) header
       * version made an errored session vanish from the same tab. The carry
       * is what keeps every header version monotonic.
       */
      errorCount: carry.errorCount,
      rageClickCount: carry.rageClickCount,
      deadClickCount: carry.deadClickCount,
      errorClickCount: carry.errorClickCount,
      refreshRageCount: carry.refreshRageCount,
      customSignalCount: carry.customSignalCount,
      customSignalFrustrationCount: carry.customSignalFrustrationCount,
      customSignalNames: carry.customSignalNames,
      pageCount: carry.pageCount,
      browserName: envelope.meta?.browserName ?? "",
      browserVersion: envelope.meta?.browserVersion ?? "",
      osName: envelope.meta?.osName ?? "",
      deviceType: envelope.meta?.deviceType ?? "",
      maskingMode: envelope.maskingMode,
      consentState: envelope.consentState,
      recorderKind: envelope.recorderKind,
      recorderVersion: envelope.recorderVersion,
      rrwebVersion: envelope.rrwebVersion,
      /*
       * The page's own app version (issue #6625), as the device fields
       * beside it: from this chunk's meta, which every chunk that writes a
       * header carries in the shipped recorder.
       */
      appVersion: envelope.meta?.appVersion ?? "",
      hasError: carry.errorCount > 0,
      triggerReason: carry.triggerReason,
      samplePercentageAtCapture: SessionSampling.clampPercentage(
        data.jobData.samplePercentageAtCapture,
      ),
      entryUrl: entryUrl,
      exitUrl: exitUrl,
      /*
       * Every route the session has reached so far, not just this chunk's
       * flush URL.
       *
       * The header is not rewritten until the finalizer runs, so a one-entry
       * list here made the "Page URL visited (exact)" filter miss a page the
       * user demonstrably reached for the whole 10-15 minute provisional
       * window - on the same row that reported pageCount 2, which is the
       * kind of self-contradiction the seeded signal counters above exist to
       * remove. The union comes from the carry (a later header version that
       * published only its own page shrank the pills back to one); the
       * finalizer still replaces this with the union across every chunk of
       * every tab.
       */
      routes: carry.routes,
      /*
       * Country only, derived from the forwarded address by the route.
       * The IP itself is never stored.
       */
      countryCode: data.policy.captureGeo ? data.jobData.countryCode : "",
      /* From the carry; see above. */
      identifiedUserKey: identifiedUserKey,
      identifiedUserLabel: identifiedUserLabel,
      identifiedUserTraits: identifiedUserTraits,
      /*
       * From the carry, like entryUrl: chunk 0 is the one chunk that always
       * carries the id, and a later header version (the final chunk, an
       * older recorder, a hand-crafted POST) whose meta lacks it must not
       * blank what chunk 0 established - the list reads argMax(col, version).
       *
       * Deliberately NOT gated on policy.captureUserIdentity. That switch
       * exists because identifiedUserRef is a reference the HOST PAGE
       * supplied about a person, and traits describe that person. The
       * visitor id is a random token the recorder minted for itself: it
       * carries no identity, resolves to nothing outside this table, and is
       * filed under the same ACL as the session id for that reason. Gating
       * it would leave exactly the anonymous applications it exists for
       * with nothing to group on.
       */
      visitorId: carry.visitorId,
      tags: tags,
      /*
       * Engagement counters are aggregates like eventCount: zero here, the
       * finalizer's GROUP BY owns them.
       */
      clickCount: 0,
      customEventCount: 0,
      firstErrorOffsetMs: "0",
      activeMs: "0",
      traceIds: carry.traceIds,
      exceptionFingerprints: [],
      fidelityNotices: envelope.fidelityNotices,
      fullSnapshotChunkIndexes: [],
      schemaVersion: Math.min(
        envelope.schemaVersion || SESSION_REPLAY_SCHEMA_VERSION,
        255,
      ),
      wireVersion: Math.min(envelope.v || SESSION_REPLAY_WIRE_VERSION, 255),
      isLegalHold: false,
      isPinnedCopy: false,
      attributes: attributes,
      attributeKeys: attributeKeys,
      entityKeys: [],
      retentionDate: OneUptimeDate.toClickhouseDateTime(data.retentionDate),
    };
  }

  /*
   * ZADD one entry per (session, tab) so the finalizer can find expired
   * sessions in O(expired) rather than scanning every session it has ever
   * seen. Best-effort: a missed ZADD means the session stays provisional
   * until a later chunk re-registers it, which is a degraded read rather
   * than lost data - so it must never fail an otherwise-successful job.
   *
   * ---- Ended tabs ----
   *
   * A tab's final chunk used to register exactly like any other chunk, so
   * the finalizer only learned a closed tab was gone by waiting out the
   * 10-minute idle window, and the list said "Recording now" about it for
   * 10-15 minutes. Every (session, tab) for which this job WROTE a chunk
   * that ends the tab is now also ZADDed into replay:ended:<projectId>,
   * with the same member and the SAME score as its active entry, so the
   * every-minute Rum:FinalizeEndedSessions job can finalize the session
   * once the shared rule (Common/Utils/Rum/SessionReplayRecordingEnded)
   * says every one of its tabs has ended and the grace has passed.
   *
   * "Ends the tab" follows that rule (isTabEndingEnvelope): a final chunk,
   * or the tab's last permitted chunk index. The second matters for a
   * long-lived tab that hit MAX_SESSION_REPLAY_CHUNKS_PER_SESSION: its
   * truncation seal is refused by the gate, so its last permitted chunk is
   * the only row that can ever say it is over.
   *
   * What this set is NOT is the grace clock. The rule measures the grace on
   * the chunk rows' own server write time (their `version`), so the list,
   * the player and the finalizer all hold back the same session for the
   * same time, and none of them needs Redis to do it. The score only
   * triggers the check early and bounds the finalizer's conditional
   * removals; see the ended key in the layout comment at the top.
   *
   * Only frames that became chunk rows, not every ending frame in the body.
   * A frame dropped in the loop above (erased session, consent,
   * scrub-incomplete, undecodable, over the chunk cap) left nothing in
   * ClickHouse, so listing it would only buy the finalizer a chunk-table
   * query that finds nothing that ends the tab. Harmless, but pointless,
   * and a candidate list the finalizer can trust to mean "an ending chunk
   * row exists" is easier to reason about. The active registration still
   * covers every frame, as it always has.
   *
   * Ingest never REMOVES an ended member. A chunk that arrives after the
   * final one (an older recorder's trailing visibility chunk, posted at
   * pagehide) only advances the active score, and the finalizer decides
   * from the chunk rows, where the shared rule applies the trailing-chunk
   * tolerance. Membership is a hint, the rows are the verdict.
   */
  private static async recordActiveSessions(
    projectId: ObjectID,
    frames: Array<ParsedSessionReplayFrame>,
    writtenEndingEnvelopes: Array<SessionReplayChunkEnvelope>,
  ): Promise<void> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      /*
       * Not silent. These rows landed, but nothing told the finalizer, so
       * the session reads "Recording now" until a later chunk registers it
       * once Redis is back - or, if none ever comes (the tab was closed),
       * until the hourly never-finalized sweep finds the provisional
       * header. An operator looking at a stuck badge needs to see why.
       */
      logger.warn(
        `SessionReplayIngestService: Redis is not connected, so session replay chunks for project ${projectId.toString()} were not registered with the finalizer. Their sessions stay unfinalized until a later chunk registers them or the never-finalized sweep seals them.`,
      );
      return;
    }

    const activeKey: string = `${ACTIVE_SESSION_KEY_PREFIX}${projectId.toString()}`;
    const endedKey: string = `${ENDED_SESSION_KEY_PREFIX}${projectId.toString()}`;

    /*
     * ONE score for both sets. The finalizer uses an ended candidate's score
     * as the threshold for removing the matching active member (and removes
     * either only while its score is no newer than that), which depends on
     * the two being written equal, so this must never become two
     * Date.now() calls.
     */
    const score: number = Date.now();

    const activeMembers: Set<string> = new Set<string>();

    for (const frame of frames) {
      activeMembers.add(this.getSessionTabMember(frame.envelope));
    }

    if (activeMembers.size === 0) {
      return;
    }

    /*
     * A Set, so a tab whose ending chunk appears twice in one body (a
     * catch-up request re-sending it), or whose last permitted chunk is
     * also its final one, is still one member.
     */
    const endedMembers: Set<string> = new Set<string>();

    for (const envelope of writtenEndingEnvelopes) {
      endedMembers.add(this.getSessionTabMember(envelope));
    }

    /*
     * One call, in the order the commands were awaited one by one, each
     * going on or stopping where it did (SessionReplayActiveIndex, #12294):
     *
     *  - one multi-member ZADD of the active tabs, not one round trip per
     *    (session, tab), and its EXPIRE;
     *  - the SADD of the finalizer's project index. Without it the first
     *    recordings of a newly enabled project sat provisional (0 chunks,
     *    0 duration) until the finalizer's periodic keyspace SCAN happened
     *    to find the key - which on a large keyspace it can miss for good
     *    (audit findings ingest-15, workers-lifecycle-6). The ended job
     *    walks the same index;
     *  - the ended tabs' ZADD and its EXPIRE - never an ended member
     *    without its active one: the finalizer removes active members up to
     *    an ended candidate's score, and an ended entry newer than (or
     *    without) its active entry has no meaning. If the active ZADD
     *    failed the tab simply falls back to the idle path, like a tab that
     *    never sent a final chunk.
     */
    let written: SessionReplayActiveIndexWrite;

    try {
      written = await SessionReplayActiveIndex.record({
        client: client,
        activeKey: activeKey,
        projectsKey: ACTIVE_PROJECTS_KEY,
        endedKey: endedKey,
        projectId: projectId.toString(),
        score: score,
        ttlSeconds: ACTIVE_SESSION_TTL_SECONDS,
        activeMembers: Array.from(activeMembers),
        endedMembers: Array.from(endedMembers),
      });
    } catch (err) {
      // The call itself failed: as the first ZADD throwing did.
      logger.warn(
        `SessionReplayIngestService: could not register active sessions for project ${projectId.toString()}`,
      );
      logger.warn(err);
      return;
    }

    if (written.activeFailure) {
      logger.warn(
        `SessionReplayIngestService: could not register active sessions for project ${projectId.toString()}`,
      );
      logger.warn(written.activeFailure);
    }

    if (written.endedFailure) {
      /*
       * Only the EARLY trigger is lost, never correctness: the rows are
       * written and the active member stands. The session is still
       * finalized early if another of its tabs has a candidate (that check
       * reads every tab's rows, this one's included, and applies the grace
       * to them), and otherwise on the idle window.
       */
      logger.warn(
        `SessionReplayIngestService: could not register ended sessions for project ${projectId.toString()}; they will be finalized early only if another tab of the same session is a candidate, otherwise on the idle window`,
      );
      logger.warn(written.endedFailure);
    }
  }

  /*
   * "<sessionId>:<tabId>", the member format of both replay:active:* and
   * replay:ended:*. Mirrored by the finalizer, which splits on the colon.
   */
  private static getSessionTabMember(
    envelope: SessionReplayChunkEnvelope,
  ): string {
    return `${envelope.sessionId}:${envelope.tabId}`;
  }

  /*
   * Every drop is counted with its reason. A replay pipeline that discards
   * chunks silently is indistinguishable from one nobody is using, and the
   * fail-closed branches above are exactly the ones an operator needs to be
   * able to see.
   */
  private static recordDrop(
    reason: string,
    scope?: { projectId: ObjectID; appIdentifier: string } | undefined,
  ): void {
    AppMetrics.getIngestCounter().add(1, {
      "telemetry.signal": "session-replay",
      outcome: "dropped",
      "drop.reason": reason,
    });

    if (scope) {
      SessionReplayHealthCounters.recordDrop({
        projectId: scope.projectId,
        appIdentifier: scope.appIdentifier,
        reason: reason,
      }).catch((err: unknown) => {
        logger.debug(err);
      });
    }
  }

  /* Exposed so the route and the tests share one threshold. */
  public static getInlineStagingMaxBytes(): number {
    return SESSION_REPLAY_INLINE_STAGING_MAX_BYTES;
  }

  /* Exposed so the route can map a parse error to the right status code. */
  public static isUnprocessableParseError(
    error: SessionReplayEnvelopeError,
  ): boolean {
    return (
      error === SessionReplayEnvelopeError.SnapshotTooLarge ||
      error === SessionReplayEnvelopeError.ChunkOffsetOutOfBounds
    );
  }

  /*
   * Frames the envelope parser left out of a body that otherwise parsed
   * (SessionReplayParseResult.refusedFrames), each counted as a drop with
   * its reason: the route's for a request it answered 202, so the recorder
   * never hears of them, and the worker's for a body staged before the
   * parser refused such frames.
   */
  public static recordRefusedFrames(
    refusedFrames: Array<RefusedSessionReplayFrame>,
    scope: { projectId: ObjectID; appIdentifier: string },
  ): void {
    for (const refused of refusedFrames) {
      this.recordDrop(refused.reason, scope);
    }
  }
}
