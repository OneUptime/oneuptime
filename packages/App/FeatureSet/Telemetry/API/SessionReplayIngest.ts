import { createHash } from "crypto";
import TelemetryIngest, {
  TelemetryRequest,
} from "Common/Server/Middleware/TelemetryIngest";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import TelemetryIngestionKeyGuard, {
  MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
  TelemetryIngestionKeyRefusal,
  TelemetryIngestionKeyRefusalReason,
  isMobileKeyPinnedToApp,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyGuard";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import SessionReplayGateCache, {
  SessionReplayGatePolicy,
  SessionReplayPolicyRefusal,
  SessionReplayPolicyResolution,
} from "Common/Server/Utils/SessionReplay/SessionReplayGateCache";
import SessionReplayUsage from "Common/Server/Utils/SessionReplay/SessionReplayUsage";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import RumApplicationService from "Common/Server/Services/RumApplicationService";
import logger from "Common/Server/Utils/Logger";
import PrecompressedFiles from "Common/Server/Utils/PrecompressedFiles";
import StatusCode from "Common/Types/API/StatusCode";
import ObjectID from "Common/Types/ObjectID";
import OriginAllowList from "Common/Utils/Telemetry/OriginAllowList";
import {
  MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_USER_REF_HEADER,
  SessionReplayChunkResponse,
  SessionReplayConfigResponse,
  SessionReplayDisabledReason,
  SessionReplayRecorderKind,
  parseSessionReplayRecorderKindHeader,
} from "Common/Types/Rum/SessionReplay";
import {
  SESSION_REPLAY_CONFIG_NO_STORE,
  SESSION_REPLAY_CONFIG_VARY,
  getSessionReplayConfigCacheControl,
} from "Common/Types/Rum/SessionReplayConfigCaching";
import SessionReplayTargeting from "Common/Server/Utils/SessionReplay/SessionReplayTargeting";
import SessionReplayCaptureTrigger from "Common/Types/Rum/SessionReplayCaptureTrigger";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import { JSONObject } from "Common/Types/JSON";
import { readSessionReplayFrustrationSignalsConfig } from "Common/Types/Rum/SessionReplayFrustrationSignals";
import {
  SESSION_REPLAY_DEBUG,
  SESSION_REPLAY_ENABLED_BY_DEFAULT,
  SESSION_REPLAY_INGEST_ENABLED,
  SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
  SESSION_REPLAY_TRUSTED_GEO_HEADER,
} from "../Config";
import {
  ARTIFACT_CONTENT_TYPE,
  IMMUTABLE_RECORDER_CACHE_CONTROL,
  LOADER_CACHE_CONTROL,
  RECORDER_CACHE_CONTROL,
  getArtifactFilePath,
  getImmutableRecorderPath,
  getLatestRecorderPath,
  getRecorderContentHash,
  getRecorderIntegrity,
  getRecorderVersion,
} from "../../BrowserRecorder/Manifest";
import SessionReplayRequestMiddleware from "../Middleware/SessionReplayRequestMiddleware";
import SessionReplayIngestService, {
  SessionReplayGateDecision,
  SessionReplayGateOutcome,
} from "../Services/SessionReplayIngestService";
import TelemetryQueueService from "../Services/Queue/TelemetryQueueService";
import SessionReplayEnvelopeParser, {
  ParsedSessionReplayFrame,
  SessionReplayParseResult,
} from "../Utils/SessionReplayEnvelopeParser";

const router: ExpressRouter = Express.getRouter();

/*
 * Session replay ingest.
 *
 * Mounted under TELEMETRY_PREFIXES, so both /session-replay/v1/... and
 * /telemetry/session-replay/v1/... are live. That is precisely why the
 * body-parser bypass predicates in StartServer test `.includes()` rather
 * than `.startsWith()`: the prefixed path would otherwise fall into the
 * global gzip fast-path, which has no size limit at all and would hand this
 * router an already-decompressed body, silently skipping the byte cap.
 *
 * Response vocabulary, and why each one:
 *
 *   202 - staged and enqueued. Only ever sent AFTER the enqueue succeeds.
 *         May carry directive "stop" (reason "session-chunk-cap") when the
 *         request also held frames past the per-session cap: what was under
 *         the cap landed, nothing after it ever will.
 *   204 - not stored, with a directive. "stop" when the recorder should
 *         stand down (disabled, unsampled, over budget, at the cap);
 *         "continue" when only THIS request was refused (consent not yet
 *         granted). Not an error.
 *   400 - malformed frame, or a recorder that cannot be served (wire
 *         version, identifier mismatch, missing header). Deterministic: the
 *         next chunk from the same build gets the same answer, so the body
 *         carries directive "stop" and a stable error code the recorder
 *         disables on (audit finding ingest-11).
 *   401 - bad or missing ingestion key (from the shared auth middleware,
 *         which runs BEFORE the body is read - see the route table).
 *   403 - origin not on the application's allowlist. Terminal.
 *   413 - body over the cap (sent from the middleware, before it stops
 *         reading, and without destroying the socket). Per-chunk.
 *   422 - a frame DECLARING a payload over the cap: the recorder's way of
 *         saying an indivisible full snapshot will not fit. Per-chunk; the
 *         session survives with a fidelity notice instead of vanishing.
 *   429 - over the per-minute rate. Carries Retry-After.
 *   503 - our storage could not accept it. Retryable, and never 202.
 */

/*
 * Ingest metric for the replay signal. A local copy rather than the shared
 * ingestMetricsMiddleware (Middleware/IngestRequestMetrics) the OTLP routes
 * and the compatible endpoints use: a replay's outcomes are its own - 202
 * accepted, 204 refused with the gate's reason - which their reading of
 * 2xx, 4xx and 5xx would lose.
 */
type ReplayMetricsMiddleware = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void;

const replayIngestMetricsMiddleware: ReplayMetricsMiddleware = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
): void => {
  const startNs: bigint = process.hrtime.bigint();

  const body: unknown = (req as { body?: unknown }).body;
  let payloadBytes: number = 0;

  if (Buffer.isBuffer(body)) {
    payloadBytes = body.length;
  } else if (body instanceof Uint8Array) {
    payloadBytes = body.byteLength;
  }

  if (payloadBytes > 0) {
    const payloadAttributes: Record<string, string> = {
      "telemetry.signal": "session-replay",
      "telemetry.surface": TelemetryIngestSurface.SessionReplay,
    };
    AppMetrics.getIngestPayloadBytes().record(payloadBytes, payloadAttributes);
    AppMetrics.getIngestBytesCounter().add(payloadBytes, payloadAttributes);
  }

  let recorded: boolean = false;

  const recordOnce: () => void = (): void => {
    if (recorded) {
      return;
    }
    recorded = true;

    const elapsedNs: bigint = process.hrtime.bigint() - startNs;
    const headersSent: boolean | undefined = (
      res as ExpressResponse & { headersSent?: boolean }
    ).headersSent;
    const statusCode: number = headersSent === false ? 0 : res.statusCode || 0;

    /*
     * 204 is counted as "refused" rather than "accepted": it means we chose
     * not to record, and conflating it with a stored chunk would make the
     * accept rate meaningless.
     */
    const outcome: string =
      statusCode === 202
        ? "accepted"
        : statusCode === 204
          ? "refused"
          : statusCode >= 400 && statusCode < 500
            ? "rejected"
            : statusCode >= 500 || statusCode === 0
              ? "error"
              : "other";

    const attributes: Record<string, string> = {
      "telemetry.signal": "session-replay",
      "telemetry.surface": TelemetryIngestSurface.SessionReplay,
      outcome,
    };

    /*
     * The gate's reason ("budget-exhausted", "not-sampled", ...) is a small
     * closed vocabulary, so it is safe as a metric label - and it is the
     * difference between an alertable "replay refused: budget" series and
     * an undifferentiated refusal count nobody can act on.
     */
    const gateReason: unknown = res.locals
      ? res.locals["replayGateReason"]
      : undefined;

    if (typeof gateReason === "string" && gateReason.length > 0) {
      attributes["reason"] = gateReason;
    }

    /* Which "not enabled" switch, when that was the reason. */
    const gateReasonDetail: unknown = res.locals
      ? res.locals["replayGateReasonDetail"]
      : undefined;

    if (typeof gateReasonDetail === "string" && gateReasonDetail.length > 0) {
      attributes["reason.detail"] = gateReasonDetail;
    }

    AppMetrics.getIngestCounter().add(1, attributes);
    AppMetrics.getIngestDuration().record(Number(elapsedNs) / 1e6, attributes);
  };

  res.on("finish", recordOnce);
  res.on("close", recordOnce);

  next();
};

function readAppIdentifier(req: ExpressRequest): string {
  return (
    headerValueToString(
      req.headers[SESSION_REPLAY_APP_IDENTIFIER_HEADER],
    )?.trim() || ""
  );
}

/*
 * Every request header that can change a config response. Keeping this in a
 * single helper means early disabled/budget responses cannot accidentally
 * omit one and be reused across web/mobile or across installed apps by an
 * intermediary cache.
 */
function setSessionReplayConfigVary(res: ExpressResponse): void {
  res.setHeader("Vary", SESSION_REPLAY_CONFIG_VARY);
}

/*
 * The validator of a config answer the browser may keep: a hash of the
 * answer itself, so any change to the policy, the recorder build or the
 * debug switch is a new tag. Weak, because the bytes on the wire are
 * compressed or not on the way (nginx gzips JSON and weakens a strong tag
 * when it does), and the answer is the same either way.
 */
function getConfigETag(config: SessionReplayConfigResponse): string {
  const digest: string = createHash("sha256")
    .update(JSON.stringify(config))
    .digest("base64url");

  return `W/"${digest}"`;
}

/*
 * Did a dashboard user ask for this end user's next session?
 *
 * The recorder URI-component-encodes the reference (a raw non-ASCII header
 * value would make its fetch() throw), so decode here; a value that does
 * not decode is matched as sent, since an older or third-party client may
 * not encode at all. Every failure path answers false: targeting is a
 * convenience, and it must never break a config response.
 */
async function resolveIsTargeted(
  req: ExpressRequest,
  projectId: ObjectID,
  appIdentifier: string,
): Promise<boolean> {
  const rawHeader: string =
    headerValueToString(req.headers[SESSION_REPLAY_USER_REF_HEADER]) || "";

  if (!rawHeader) {
    return false;
  }

  let userRef: string = rawHeader;

  try {
    userRef = decodeURIComponent(rawHeader);
  } catch {
    /* Malformed percent-encoding; match the literal value instead. */
  }

  if (!SessionReplayTargeting.isUsableUserRef(userRef)) {
    return false;
  }

  return SessionReplayTargeting.consumeTarget({
    projectId: projectId,
    appIdentifier: appIdentifier,
    userRef: userRef,
  });
}

/*
 * Country from a CDN-supplied header, and ONLY when the deployment declares
 * that it is actually behind that CDN.
 *
 * There is no IP-geolocation database in this deployment, and adding one to
 * satisfy a nice-to-have column would be a poor trade. But a request header
 * is client-controlled unless something in front of the app overwrites it:
 * nothing in Nginx/default.conf.template strips cf-ipcountry, so on an
 * install that is not behind Cloudflare any client - including a plain curl
 * with a scraped ingestion key - could stamp arbitrary countries onto
 * RumSession.countryCode and poison every per-country analytic or compliance
 * filter built on that column.
 *
 * So the header to honour is named explicitly by SESSION_REPLAY_TRUSTED_GEO_
 * HEADER, and the default is to trust none and leave the column empty. That
 * is the fail-closed direction: an empty country is a missing nice-to-have,
 * a forged one is bad data that looks derived.
 */
const TWO_LETTER_COUNTRY_CODE: RegExp = new RegExp("^[A-Z]{2}$");

function readCountryCode(req: ExpressRequest): string {
  if (!SESSION_REPLAY_TRUSTED_GEO_HEADER) {
    return "";
  }

  const candidate: string | undefined = headerValueToString(
    req.headers[SESSION_REPLAY_TRUSTED_GEO_HEADER],
  );

  const trimmed: string = (candidate || "").trim().toUpperCase();

  /*
   * Cloudflare sends "XX" for an unknown country and "T1" for Tor exits;
   * neither is a country, so only real two-letter codes are kept.
   */
  if (
    TWO_LETTER_COUNTRY_CODE.test(trimmed) &&
    trimmed !== "XX" &&
    trimmed !== "T1"
  ) {
    return trimmed;
  }

  return "";
}

/*
 * Session replay traffic is telemetry, so it keeps the application ALIVE.
 *
 * RumApplicationService.updateLastSeen used to be reachable only from the
 * OTel path (OtelIngestBaseService), so an application instrumented with the
 * replay snippet alone never had its lastSeenAt refreshed at all:
 * markDisconnectedApplications flipped it to "disconnected" fifteen minutes
 * after whatever OTel batch last touched it, and the Dashboard showed
 * "Disconnected" with a Last Seen days old while recorders on the customer's
 * site were talking to this very process. That is issue #3527's headline
 * symptom, and it is not a cosmetic one: "Disconnected" is what somebody
 * reads before concluding their install is broken and giving up.
 *
 * Called from BOTH replay entry points. The config fetch is the one the
 * health surface depends on: lastSeenAt is what /ingest-status reports as
 * lastConfigFetchAt, and "the recorder loaded on your site" is decided from
 * it. It is also the only request a page makes under a policy that records
 * nothing by design - capture trigger OnErrorOrFrustration on a quiet day,
 * sample percentage 0, consent never granted - so a chunk-only heartbeat
 * would leave such an installation looking dead while working exactly as
 * configured. (The shipped defaults are now Always at 100%, so a healthy
 * page also posts a chunk every 15s; the config stamp still matters for the
 * policies above.)
 *
 * Fire-and-forget, and throttled to one Postgres write per application per
 * minute inside ResourceHeartbeat, which fails OPEN: an unreachable throttle
 * cache means a write, not a skipped stamp. It must never delay or fail a
 * response on either path.
 */
function markApplicationAlive(rumApplicationId: ObjectID): void {
  RumApplicationService.updateLastSeen(rumApplicationId).catch(
    (err: unknown) => {
      logger.warn(
        "Could not refresh RUM application liveness from session replay:",
      );
      logger.warn(err);
    },
  );
}

/*
 * disabledReason answered when a byte budget is spent. Not (yet) a member
 * of SessionReplayDisabledReason - that enum is a shared contract owned
 * elsewhere - but the recorder logs whatever string arrives, so this is
 * additive on the wire and lands in the customer's console verbatim.
 */
const SESSION_REPLAY_BUDGET_EXHAUSTED_DISABLED_REASON: string =
  "budget-exhausted";

interface SessionReplayBudgetPause {
  /* Which ceiling: the operator's daily one or the customer's monthly one. */
  detail: "project-daily-budget-exhausted" | "app-monthly-budget-exhausted";
  /* When the exhausted counter's window rolls over (UTC). */
  resetsAt: Date;
}

/*
 * Is either byte budget already spent for this application? Read-only
 * against the same counters the chunk gate charges, so config and gate
 * can never disagree about the key. null means "not exhausted, or could
 * not tell" - both answer "enabled".
 */
async function resolveBudgetPause(
  projectId: ObjectID,
  policy: SessionReplayGatePolicy,
): Promise<SessionReplayBudgetPause | null> {
  const now: Date = new Date();

  try {
    const dailyLimit: number = Number(
      SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
    );

    if (Number.isFinite(dailyLimit) && dailyLimit > 0) {
      const usedToday: number | null =
        await SessionReplayUsage.getProjectBytesUsedToday(projectId);

      if (usedToday !== null && usedToday >= dailyLimit) {
        return {
          detail: "project-daily-budget-exhausted",
          resetsAt: new Date(
            Date.UTC(
              now.getUTCFullYear(),
              now.getUTCMonth(),
              now.getUTCDate() + 1,
            ),
          ),
        };
      }
    }

    if (policy.monthlyBudgetInGB !== null && policy.monthlyBudgetInGB > 0) {
      const usedThisMonth: number | null =
        await SessionReplayUsage.getApplicationBytesUsedThisMonth({
          projectId: projectId,
          rumApplicationId: policy.rumApplicationId,
        });

      const monthlyLimit: number = Math.floor(
        policy.monthlyBudgetInGB * 1024 * 1024 * 1024,
      );

      if (usedThisMonth !== null && usedThisMonth >= monthlyLimit) {
        return {
          detail: "app-monthly-budget-exhausted",
          resetsAt: new Date(
            Date.UTC(now.getUTCFullYear(), now.getUTCMonth() + 1, 1),
          ),
        };
      }
    }
  } catch (err) {
    logger.warn("Could not read the session replay budget for the config:");
    logger.warn(err);
  }

  return null;
}

/*
 * Stamp a disabled config with WHY, and with the debug flag.
 *
 * A helper rather than five inline spreads so no future disabled branch can
 * quietly ship without a reason: the customer-visible symptom of a missing
 * one is total silence in the browser, which is precisely the failure mode
 * the field exists to end.
 */
function sendDisabledConfig(
  disabledResponse: SessionReplayConfigResponse,
  reason: SessionReplayDisabledReason,
): JSONObject {
  return {
    ...disabledResponse,
    disabledReason: reason,
    debug: SESSION_REPLAY_DEBUG,
  } as unknown as JSONObject;
}

/*
 * A 400 the recorder should give up on.
 *
 * The recorder's 400 branch used to be "drop this chunk, keep going", which
 * is right for a frame the server could not read once and wrong for a
 * recorder the server can never serve: a wire version it does not speak,
 * an identifier that does not match the header, a missing header. Such a
 * recorder recorded, compressed and posted every 15s for the life of the
 * page, got 400 every time, and stored nothing. The body now carries the
 * same directive shape a 2xx does, plus a stable `error` code, so the
 * recorder stops on it (audit finding ingest-11).
 */
function sendDeterministicRejection(
  req: ExpressRequest,
  res: ExpressResponse,
  data: { error: string; message: string; statusCode: number },
): void {
  if (res.locals) {
    res.locals["replayGateReason"] = data.error;
  }

  Response.sendJsonObjectResponse(
    req,
    res,
    {
      error: data.error,
      message: data.message,
      directive: "stop",
      reason: data.error,
      /* No policy was resolved; 0 is "unknown" to the recorder. */
      configEpoch: 0,
    },
    { statusCode: new StatusCode(data.statusCode) },
  );
}

function sendChunkDirective(
  req: ExpressRequest,
  res: ExpressResponse,
  statusCode: number,
  decision: SessionReplayGateDecision,
): void {
  const payload: SessionReplayChunkResponse = {
    directive: decision.directive,
    configEpoch: decision.configEpoch,
    reason: decision.reason,
  };

  /*
   * Stashed for the metrics middleware, which fires on response finish and
   * has no other way to see WHY a request was refused. Without the label an
   * operator cannot tell budget exhaustion from sampling on a dashboard.
   */
  if (res.locals) {
    res.locals["replayGateReason"] = decision.reason;

    if (decision.policyRefusal) {
      res.locals["replayGateReasonDetail"] = decision.policyRefusal;
    }
  }

  if (decision.retryAfterSeconds !== undefined) {
    payload.retryAfterSeconds = decision.retryAfterSeconds;
    res.setHeader("Retry-After", String(decision.retryAfterSeconds));
  }

  /*
   * 204 must not carry a body, so the directive rides in a header for that
   * one case. The recorder reads the header when the body is empty.
   */
  if (statusCode === 204) {
    res.setHeader("x-oneuptime-replay-directive", decision.directive);
    res.setHeader(
      "x-oneuptime-replay-config-epoch",
      String(decision.configEpoch),
    );

    if (decision.reason) {
      res.setHeader("x-oneuptime-replay-reason", decision.reason);
    }

    res.status(204).end();
    return;
  }

  Response.sendJsonObjectResponse(req, res, payload as unknown as JSONObject, {
    statusCode: new StatusCode(statusCode),
  });
}

/*
 * Middleware ORDER is load-bearing. The ingestion-key check reads headers
 * only, so it runs BEFORE the body reader: an unauthenticated client is
 * answered 401 without this process buffering 2 MiB per request into
 * memory, and the ingest-bytes metric counts only bytes somebody with a
 * key actually sent (audit finding ingest-2). The byte cap in parseBody
 * still bounds every authenticated body.
 */
router.post(
  "/session-replay/v1/chunk",
  TelemetryIngestionDisabled.middleware,
  TelemetryIngest.forSurface(TelemetryIngestSurface.SessionReplay),
  SessionReplayRequestMiddleware.parseBody,
  replayIngestMetricsMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const serverReceiveUnixMs: number = Date.now();

      const projectId: ObjectID = (req as TelemetryRequest).projectId;

      const body: unknown = req.body;

      if (!Buffer.isBuffer(body)) {
        sendDeterministicRejection(req, res, {
          error: "malformed-body",
          message:
            "Session replay chunks must be posted as a raw body. Received a parsed value instead, which means the request did not reach the replay body reader.",
          statusCode: 400,
        });
        return;
      }

      const appIdentifier: string = readAppIdentifier(req);

      if (!appIdentifier) {
        /*
         * The identifier has to be a header: all three gates below need the
         * RumApplication while the body is still an undecoded gzip Buffer.
         * Moving the gates to the worker instead would mean the client has
         * already been told 202 and can never learn it was dropped.
         */
        sendDeterministicRejection(req, res, {
          error: "missing-app-identifier",
          message: `Send the RUM application identifier in the ${SESSION_REPLAY_APP_IDENTIFIER_HEADER} header.`,
          statusCode: 400,
        });
        return;
      }

      const requestRecorderKind: SessionReplayRecorderKind | null =
        parseSessionReplayRecorderKindHeader(
          req.headers[SESSION_REPLAY_RECORDER_KIND_HEADER],
        );

      if (!requestRecorderKind) {
        sendDeterministicRejection(req, res, {
          error: "unsupported-recorder-kind",
          message: `The ${SESSION_REPLAY_RECORDER_KIND_HEADER} header must be omitted, "dom", or "rn-view-tree".`,
          statusCode: 400,
        });
        return;
      }

      if (requestRecorderKind === "rn-view-tree") {
        const mobileAppIdentifier: string | undefined = headerValueToString(
          req.headers[SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER],
        );

        if (
          !mobileAppIdentifier ||
          !OriginAllowList.getMobileAppOrigin(mobileAppIdentifier)
        ) {
          sendDeterministicRejection(req, res, {
            error: "invalid-mobile-app-identifier",
            message: `Send a valid Android package name or iOS bundle identifier in the ${SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER} header.`,
            statusCode: 400,
          });
          return;
        }
      }

      const parsed: SessionReplayParseResult =
        SessionReplayEnvelopeParser.parse(body, appIdentifier);

      if (!parsed.isValid) {
        /*
         * 422 is the PER-CHUNK parse answer: a frame declaring an over-cap
         * payload is one indivisible snapshot that will not fit, and a
         * chunk placed past where any session reaches (every frame of the
         * body was one; with others beside it, it is left out below) is one
         * clock's mistake, and the next frame is fine. Every other parse
         * error describes the recorder build (its framing, its wire
         * version, its identifier), so it is answered as deterministic and
         * carries a stop.
         */
        if (
          SessionReplayIngestService.isUnprocessableParseError(parsed.error)
        ) {
          if (res.locals) {
            res.locals["replayGateReason"] = parsed.error;
          }

          Response.sendJsonObjectResponse(
            req,
            res,
            {
              error: parsed.error,
              message: parsed.message,
            },
            { statusCode: new StatusCode(422) },
          );
          return;
        }

        sendDeterministicRejection(req, res, {
          error: parsed.error,
          message: parsed.message,
          statusCode: 400,
        });
        return;
      }

      /*
       * Authentication selected its Origin identity from the request header
       * before the body was read. Every frame must describe that same
       * recorder surface; otherwise a request admitted as one trust boundary
       * could be stored and presented as the other. Checking every frame also
       * rejects a mixed catch-up batch rather than silently splitting it.
       */
      if (
        parsed.frames.some((frame: ParsedSessionReplayFrame): boolean => {
          return frame.envelope.recorderKind !== requestRecorderKind;
        })
      ) {
        sendDeterministicRejection(req, res, {
          error: "recorder-kind-mismatch",
          message: `Every replay frame recorderKind must match the ${SESSION_REPLAY_RECORDER_KIND_HEADER} request header (${requestRecorderKind}).`,
          statusCode: 400,
        });
        return;
      }

      /*
       * Per-FRAME chunk cap. Reaching MAX_SESSION_REPLAY_CHUNKS_PER_SESSION
       * is a normal end-of-session condition for a long-lived tab, and a
       * catch-up post can straddle it. The frames under the cap are staged
       * and the ones at or past it are set aside; the gate turns "some were
       * set aside" into a 202 with a stop, and "all were" into a 204 with a
       * stop (audit finding ingest-4).
       */
      const stagedFrames: Array<ParsedSessionReplayFrame> = [];
      const overCapFrames: Array<ParsedSessionReplayFrame> = [];

      for (const frame of parsed.frames) {
        if (
          frame.envelope.chunkIndex >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION
        ) {
          overCapFrames.push(frame);
        } else {
          stagedFrames.push(frame);
        }
      }

      const gatedFrames: Array<ParsedSessionReplayFrame> =
        stagedFrames.length > 0 ? stagedFrames : overCapFrames;

      const sessionIds: Array<string> = Array.from(
        new Set(
          gatedFrames.map((frame: ParsedSessionReplayFrame): string => {
            return frame.envelope.sessionId;
          }),
        ),
      );

      const maxChunkIndex: number = gatedFrames.reduce(
        (highest: number, frame: ParsedSessionReplayFrame): number => {
          return Math.max(highest, frame.envelope.chunkIndex);
        },
        0,
      );

      /*
       * Carried into the gate so a frame uploaded because something actually
       * went wrong is not then re-judged by the sample percentage.
       */
      const triggerReasons: Array<string> = gatedFrames.map(
        (frame: ParsedSessionReplayFrame): string => {
          return frame.envelope.triggerReason;
        },
      );

      const consentStates: Array<string> = gatedFrames.map(
        (frame: ParsedSessionReplayFrame): string => {
          return frame.envelope.consentState;
        },
      );

      /*
       * The bytes that will actually be staged. Usually the whole body; a
       * request that straddled the cap, or had a frame the parser refused
       * (parsed.refusedFrames), re-assembles the frames kept from their
       * original bytes, so nothing is re-serialised.
       */
      const stagedBody: Buffer =
        stagedFrames.length === parsed.frames.length &&
        parsed.refusedFrames.length === 0
          ? body
          : Buffer.concat(
              stagedFrames.map(
                (frame: ParsedSessionReplayFrame): Uint8Array => {
                  return new Uint8Array(frame.raw);
                },
              ),
            );

      const decision: SessionReplayGateDecision =
        await SessionReplayIngestService.gateChunkRequest({
          projectId: projectId,
          appIdentifier: appIdentifier,
          /*
           * The outer public-key guard already chose this identity and
           * authorized it (a Browser key against its origins, a Mobile key
           * for its own app). Native replay stores a normalized app:// value
           * here; web and Server-key requests retain their real Origin.
           * Re-reading only the raw header would make the two allowlists
           * disagree and refuse every authorized mobile chunk.
           */
          origin:
            (req as TelemetryRequest).resolvedClientOrigin !== undefined
              ? (req as TelemetryRequest).resolvedClientOrigin
              : headerValueToString(req.headers["origin"]),
          sessionIds: sessionIds,
          triggerReasons: triggerReasons,
          consentStates: consentStates,
          maxChunkIndex: maxChunkIndex,
          chunkCount: gatedFrames.length,
          overCapChunkCount: overCapFrames.length,
          payloadBytes: stagedBody.length,
        });

      /*
       * Budget exhaustion is recorded on the application row (throttled,
       * fire-and-forget) so the Dashboard can show WHY recordings stopped.
       * Without this the customer's only signal is silence.
       */
      if (
        decision.policy?.rumApplicationId &&
        (decision.reason === "budget-exhausted" ||
          decision.reason === "app-monthly-budget-exhausted")
      ) {
        RumApplicationService.markSessionReplayBudgetExceeded(
          decision.policy.rumApplicationId,
        ).catch((err: unknown) => {
          logger.warn("Could not record replay budget exhaustion:");
          logger.warn(err);
        });
      }

      switch (decision.outcome) {
        case SessionReplayGateOutcome.Stop:
        case SessionReplayGateOutcome.Refused:
          sendChunkDirective(req, res, 204, decision);
          return;

        case SessionReplayGateOutcome.OriginRefused:
          sendChunkDirective(req, res, 403, decision);
          return;

        case SessionReplayGateOutcome.RateLimited:
          sendChunkDirective(req, res, 429, decision);
          return;

        case SessionReplayGateOutcome.StorageUnavailable:
          sendChunkDirective(req, res, 503, decision);
          return;

        case SessionReplayGateOutcome.Accepted:
          break;

        default:
          sendChunkDirective(req, res, 503, decision);
          return;
      }

      /*
       * ENQUEUE FIRST, THEN RESPOND. The trace path sends 200 and awaits the
       * enqueue afterwards, which loses the payload behind a success
       * response when Redis is down - StartServer's error handler bails out
       * once headersSent. A recording cannot be re-derived, and the recorder
       * releases its buffer on success, so it has to be able to learn that
       * its chunk did not land.
       */
      try {
        await TelemetryQueueService.addSessionReplayIngestJob({
          projectId: projectId,
          appIdentifier: appIdentifier,
          body: stagedBody,
          serverReceiveUnixMs: serverReceiveUnixMs,
          samplePercentageAtCapture: decision.policy?.samplePercentage ?? 0,
          countryCode: readCountryCode(req),
          inlineStagingMaxBytes:
            SessionReplayIngestService.getInlineStagingMaxBytes(),
        });
      } catch (err) {
        logger.error("Error staging a session replay chunk:");
        logger.error(err);

        sendChunkDirective(req, res, 503, {
          outcome: SessionReplayGateOutcome.StorageUnavailable,
          directive: "throttle",
          configEpoch: decision.configEpoch,
          retryAfterSeconds: 30,
          reason: "staging-failed",
        });
        return;
      }

      /*
       * Liveness only. "Last chunk received" is NOT stamped here any more:
       * a staged chunk can still be dropped in the worker (consent, scrub,
       * decode), and a stamp taken at the enqueue told the Dashboard that
       * recordings were arriving while none were being stored. The worker
       * stamps it after the ClickHouse flush acknowledges (audit finding
       * ingest-5). Liveness ("a recorder is talking to us") is true here.
       */
      if (decision.policy?.rumApplicationId) {
        markApplicationAlive(decision.policy.rumApplicationId);
      }

      /*
       * Frames the parser left out of a request now answered 202: the
       * recorder will never hear of them, so they are counted as drops.
       * Only here, once the gate took the request: an application the gate
       * refuses is not one whose health a request may write to.
       */
      SessionReplayIngestService.recordRefusedFrames(parsed.refusedFrames, {
        projectId: projectId,
        appIdentifier: appIdentifier,
      });

      sendChunkDirective(req, res, 202, decision);
      return;
    } catch (err) {
      logger.error("Error in /session-replay/v1/chunk:");
      logger.error(err);
      return next(err);
    }
  },
);

/*
 * Policy snapshot for a live recorder.
 *
 * This endpoint is what makes every server-side privacy control actually
 * reachable: without it, changing a masking mode or a block selector would
 * never take effect in a browser that had already loaded the recorder. It
 * also carries the `latest` artifact label, the recorder build's content
 * hash and SRI hash, and a directive so a disabled application stops
 * recording rather than merely stopping ingest.
 *
 * no-store, except a live answer to a web page that names no visitor, which
 * that browser may keep for a minute and revalidate by ETag: see
 * Common/Types/Rum/SessionReplayConfigCaching for which answers, and why.
 */
router.get(
  "/session-replay/v1/config",
  TelemetryIngest.forSurface(TelemetryIngestSurface.SessionReplay),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      setSessionReplayConfigVary(res);
      res.setHeader("Cache-Control", "no-store");

      const projectId: ObjectID = (req as TelemetryRequest).projectId;
      const appIdentifier: string = readAppIdentifier(req);

      if (!appIdentifier) {
        Response.sendJsonObjectResponse(
          req,
          res,
          {
            error: "missing-app-identifier",
            message: `Send the RUM application identifier in the ${SESSION_REPLAY_APP_IDENTIFIER_HEADER} header.`,
          },
          { statusCode: new StatusCode(400) },
        );
        return;
      }

      const recorderKind: SessionReplayRecorderKind | null =
        parseSessionReplayRecorderKindHeader(
          req.headers[SESSION_REPLAY_RECORDER_KIND_HEADER],
        );

      if (!recorderKind) {
        Response.sendJsonObjectResponse(
          req,
          res,
          {
            error: "unsupported-recorder-kind",
            message: `The ${SESSION_REPLAY_RECORDER_KIND_HEADER} header must be omitted, "dom", or "rn-view-tree".`,
          },
          { statusCode: new StatusCode(400) },
        );
        return;
      }

      if (recorderKind === "rn-view-tree") {
        const mobileAppIdentifier: string | undefined = headerValueToString(
          req.headers[SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER],
        );

        if (
          !mobileAppIdentifier ||
          !OriginAllowList.getMobileAppOrigin(mobileAppIdentifier)
        ) {
          Response.sendJsonObjectResponse(
            req,
            res,
            {
              error: "invalid-mobile-app-identifier",
              message: `Send a valid Android package name or iOS bundle identifier in the ${SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER} header.`,
            },
            { statusCode: new StatusCode(400) },
          );
          return;
        }
      }

      /*
       * The disabled response is a complete, well-formed config with
       * enabled=false rather than a 404. A recorder that cannot parse the
       * config must refuse to record, so handing it something it understands
       * and that says "no" is strictly safer than handing it an error it
       * might treat as transient and retry past.
       */
      /*
       * The published artifact label comes from the build manifest, never
       * from an env var. Current builds advertise `latest`, and with it the
       * build's content hash: the loader injects recorder.<hash>.js, which
       * never changes, and falls back to the mutable, never cached
       * latest/recorder.js only when no hash is advertised.
       *
       * null means nothing has been built, in which case replay reports
       * itself disabled rather than advertising an artifact that is not there.
       */
      const publishedRecorderVersion: string | null =
        recorderKind === "dom" ? getRecorderVersion() : null;

      const disabledResponse: SessionReplayConfigResponse = {
        enabled: false,
        recorderVersion: publishedRecorderVersion || "",
        maskingMode: SessionReplayMaskingMode.MaskAllText,
        captureTrigger: SessionReplayCaptureTrigger.OnErrorOrFrustration,
        consentMode: SessionReplayConsentMode.RequireExplicit,
        samplePercentage: 0,
        maskSelectors: [],
        blockSelectors: [],
        urlAllowlist: [],
        ignoreErrorPatterns: [],
        tracePropagationOrigins: [],
        sameOriginTracePropagation: false,
        lcpBudgetMs: 0,
        longTaskBudgetMs: 0,
        slowRequestBudgetMs: 0,
        isTargeted: false,
        /*
         * The built-in rules, so the field is always there; a recorder told
         * to stop records nothing for them to apply to.
         */
        frustrationSignals: readSessionReplayFrustrationSignalsConfig(null),
        recordCanvas: false,
        captureUserIdentity: false,
        respectDoNotTrack: true,
        configEpoch: 0,
        directive: "stop",
      };

      if (
        !SESSION_REPLAY_INGEST_ENABLED ||
        !SESSION_REPLAY_ENABLED_BY_DEFAULT ||
        (recorderKind === "dom" && !publishedRecorderVersion)
      ) {
        /*
         * Three deployment-level causes that a customer cannot fix from the
         * Dashboard, and which used to be indistinguishable from "somebody
         * switched this application off". `recorder-not-built` in particular
         * is a self-hosted install whose recorder bundle was never produced:
         * there is no artifact to serve, replay has never worked there and
         * never will until the build runs, and nothing anywhere said so.
         */
        Response.sendJsonObjectResponse(
          req,
          res,
          sendDisabledConfig(
            disabledResponse,
            !SESSION_REPLAY_INGEST_ENABLED
              ? SessionReplayDisabledReason.IngestDisabled
              : !SESSION_REPLAY_ENABLED_BY_DEFAULT
                ? SessionReplayDisabledReason.DisabledByDefault
                : SessionReplayDisabledReason.RecorderNotBuilt,
          ),
        );
        return;
      }

      let resolution: SessionReplayPolicyResolution;

      try {
        resolution = await SessionReplayGateCache.resolvePolicy({
          projectId: projectId,
          appIdentifier: appIdentifier,
        });
      } catch (err) {
        /*
         * Fail CLOSED even here. A recorder told "enabled" by mistake starts
         * recording real people; a recorder told "disabled" by mistake loses
         * five minutes of coverage.
         */
        logger.error("Error resolving the session replay config policy:");
        logger.error(err);

        Response.sendJsonObjectResponse(
          req,
          res,
          sendDisabledConfig(
            disabledResponse,
            SessionReplayDisabledReason.PolicyUnavailable,
          ),
        );
        return;
      }

      const policy: SessionReplayGatePolicy | null = resolution.policy;

      if (!policy) {
        /*
         * One disabledReason for the recorder's closed vocabulary, plus
         * WHICH switch as an additive field: a customer whose PROJECT was
         * switched off used to be told the APPLICATION was disabled and sent
         * to the wrong settings page (audit finding ingest-9).
         */
        Response.sendJsonObjectResponse(req, res, {
          ...sendDisabledConfig(
            disabledResponse,
            SessionReplayDisabledReason.NotEnabledForApplication,
          ),
          disabledDetail:
            resolution.refusal ?? SessionReplayPolicyRefusal.ApplicationUnknown,
        });
        return;
      }

      /*
       * A recorder asked this application for its policy, so a recorder is
       * running on it right now. See markApplicationAlive: this stamp is
       * what the health surface reads as "recorder loaded on your site".
       */
      markApplicationAlive(policy.rumApplicationId);

      /*
       * Budget exhaustion at CONFIG time. Every chunk would be refused
       * anyway, so a page told "enabled" here loaded rrweb, buffered,
       * compressed and posted just to be told no - once per page load, for
       * the rest of the day (audit finding ingest-10). Answered as a
       * complete disabled config with its own reason and a reset time. It is
       * no-store, as every answer that says stop is: the first page load
       * after the reset must ask again, and record. An unknown counter
       * (Redis down) does NOT disable: the chunk gate fails closed on its
       * own.
       */
      const budgetPause: SessionReplayBudgetPause | null =
        await resolveBudgetPause(projectId, policy);

      if (budgetPause) {
        Response.sendJsonObjectResponse(req, res, {
          ...sendDisabledConfig(
            disabledResponse,
            SESSION_REPLAY_BUDGET_EXHAUSTED_DISABLED_REASON as unknown as SessionReplayDisabledReason,
          ),
          disabledDetail: budgetPause.detail,
          budgetResetsAt: budgetPause.resetsAt.toISOString(),
        });
        return;
      }

      const config: SessionReplayConfigResponse = {
        enabled: true,
        /* Native code is linked into the app; only web imports an artifact. */
        recorderVersion: publishedRecorderVersion || "",
        maskingMode: policy.maskingMode,
        captureTrigger: policy.captureTrigger,
        consentMode: policy.consentMode,
        samplePercentage: policy.samplePercentage,
        maskSelectors: policy.maskSelectors,
        blockSelectors: policy.blockSelectors,
        /*
         * No query parameter survives scrubbing by default. Per-application
         * allowlisting is a settings-page concern; shipping an empty list
         * here means the default cannot leak a reset token or a magic link.
         */
        urlAllowlist: [],
        /*
         * Trigger noise control, not a privacy control, so it ships to the
         * recorder verbatim: patterns are matched against error messages
         * and source URLs in the browser, and a live recorder picks up a
         * dashboard edit on its next config refresh.
         */
        ignoreErrorPatterns: policy.ignoreErrorPatterns,
        /*
         * Correlation and performance knobs ship to the recorder verbatim;
         * the artifact normalises them defensively (see the recorder's
         * ExtendedConfig). Empty origins mean nothing is injected into
         * CROSS-origin requests, which is the safe default the column
         * migration sets: a header there makes the request preflighted.
         *
         * Same-origin propagation is the policy switch alone, sent as an
         * explicit boolean because the recorder reads anything but `true`
         * as off. It needs no origin list: a request to the page's own
         * origin is never preflighted.
         */
        tracePropagationOrigins: policy.tracePropagationOrigins,
        sameOriginTracePropagation: policy.sameOriginTracePropagation,
        lcpBudgetMs: policy.lcpBudgetMs,
        longTaskBudgetMs: policy.longTaskBudgetMs,
        slowRequestBudgetMs: policy.slowRequestBudgetMs,
        isTargeted: await resolveIsTargeted(req, projectId, appIdentifier),
        /*
         * What counts as frustration in this application (its Frustration
         * Signals page): the browser and the React Native recorders detect
         * against these and send counts and markers. A recorder applies
         * them from its next page load or app start, which is what the page
         * says: changes apply to sessions recorded from now on.
         */
        frustrationSignals: policy.frustrationSignals,
        /*
         * Events from every session, sampled or not (issue #6444). The
         * traits are named only when identity is captured: without it no
         * reference, and so no trait, may leave the page.
         */
        productAnalytics: {
          enabled: policy.isProductAnalyticsEnabled,
          userPropertyKeys: policy.captureUserIdentity
            ? policy.productAnalyticsUserPropertyKeys
            : [],
        },
        /*
         * Which pages a recording may hold (issue #7502), always sent, the
         * empty lists too. The browser recorder pauses on a page they keep
         * out, before the page is drawn, and names it nowhere. The React
         * Native recorder records screens, not pages, and ignores them.
         */
        pageRules: policy.pageRules,
        /*
         * Readable event properties (issue #7501): the keys whose short
         * token values stay as written under every masking mode. Empty
         * unless the application listed some.
         */
        readableEventPropertyKeys: policy.readableEventPropertyKeys,
        recordCanvas: policy.recordCanvas,
        captureUserIdentity: policy.captureUserIdentity,
        /*
         * The deployment's default answer on DNT, not the final word. A page
         * that explicitly sets data-oneuptime-respect-do-not-track="false" on
         * its own script tag overrides it, because the customer owns the
         * lawful basis for their own site. Omitting the attribute leaves this
         * in force, so doing nothing still honours the signal.
         */
        respectDoNotTrack: true,
        configEpoch: policy.configEpoch,
        directive: "continue",
      };

      /*
       * SRI for the latest artifact. Without it the loader injects the script
       * with no integrity attribute. Optional on the wire: a server that
       * cannot produce one yields a script tag without integrity rather than
       * no recording at all.
       */
      /*
       * Deployment-wide recorder diagnostics. Adds console output on the
       * customer's page and changes no policy; see SESSION_REPLAY_DEBUG.
       */
      if (SESSION_REPLAY_DEBUG) {
        config.debug = true;
      }

      const recorderIntegrity: string | null =
        recorderKind === "dom" ? getRecorderIntegrity() : null;

      if (recorderIntegrity) {
        (config as unknown as Record<string, unknown>)["recorderIntegrity"] =
          recorderIntegrity;
      }

      const recorderArtifactHash: string | null =
        recorderKind === "dom" && typeof getRecorderContentHash === "function"
          ? getRecorderContentHash()
          : null;

      if (recorderArtifactHash) {
        (config as unknown as Record<string, unknown>)["recorderArtifactHash"] =
          recorderArtifactHash;
      }

      /*
       * A web page that names no visitor loads the same policy page after
       * page: its browser may keep this answer for a minute, and asks with
       * If-None-Match after that, which an unchanged policy answers with a
       * 304 and no body. Everything else stays no-store (set above): an
       * identified or targeted fetch, so the targeting handshake survives a
       * reload; and an answer naming the mutable `latest` URL rather than a
       * content hash, whose SRI hash a kept answer could pair with newer
       * bytes. The liveness stamp above has already been taken either way.
       */
      const cacheControl: string = getSessionReplayConfigCacheControl({
        recorderKind: recorderKind,
        hasUserRef: Boolean(
          headerValueToString(req.headers[SESSION_REPLAY_USER_REF_HEADER]),
        ),
        enabled: config.enabled,
        directive: config.directive,
        isTargeted: config.isTargeted === true,
        recorderArtifactHash: recorderArtifactHash,
      });

      if (cacheControl !== SESSION_REPLAY_CONFIG_NO_STORE) {
        const etag: string = getConfigETag(config);

        res.setHeader("Cache-Control", cacheControl);
        res.setHeader("ETag", etag);

        if (Response.isETagMatched(req, etag)) {
          res.status(304).end();
          return;
        }
      }

      Response.sendJsonObjectResponse(
        req,
        res,
        config as unknown as JSONObject,
      );
      return;
    } catch (err) {
      logger.error("Error in /session-replay/v1/config:");
      logger.error(err);
      return next(err);
    }
  },
);

/*
 * Key-validity probe, mirroring /otlp/v1/validate.
 *
 * The chunk endpoint answers 401 for a bad key, but a recorder embedded in a
 * customer's page has nowhere useful to surface that. This gives an install
 * script or a "Test your installation" panel a real answer. It ingests
 * nothing and writes nothing, and reads the token from headers only so it
 * cannot leak into access logs.
 *
 * `valid` means "the chunk endpoint would accept this key", so it also
 * accounts for the kill switch, the expiry and the browser-key surface rule.
 * A key that resolves but is switched off answers false, because answering
 * true would send someone away believing their install works while every
 * chunk is refused. Existing keys are all enabled and never expire, so their
 * answer is unchanged.
 *
 * What this deliberately does NOT check is the ORIGIN allowlist, even though
 * ingest enforces it for a browser key. This probe is overwhelmingly run
 * from curl, CI or a settings page - none of which sends the Origin the
 * recorder will send - so enforcing it here would report a correctly
 * configured key as broken and send customers hunting a problem they do not
 * have. Origin is a property of the real recorder request, and that is where
 * it is checked.
 */
router.get(
  "/session-replay/v1/validate",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const token: string | undefined =
        headerValueToString(req.headers["x-oneuptime-token"]) ||
        headerValueToString(req.headers["x-oneuptime-service-token"]) ||
        headerValueToString(req.headers["x-oneuptime-ingestion-key"]);

      if (!token) {
        Response.sendJsonObjectResponse(
          req,
          res,
          {
            tokenProvided: false,
            valid: false,
            message:
              "No ingestion token provided. Send it in the x-oneuptime-token header.",
          },
          { statusCode: new StatusCode(401) },
        );
        return;
      }

      const keyPolicy: TelemetryIngestionKeyPolicy | null =
        await TelemetryIngestionKeyService.getPolicyFromSecretKey(
          token.toString(),
        );

      if (!keyPolicy) {
        Response.sendJsonObjectResponse(
          req,
          res,
          {
            tokenProvided: true,
            valid: false,
            message:
              "This ingestion token is unknown or has been revoked. Create or copy a live key from Project Settings > Telemetry & APM > Ingestion Keys, then update the recorder snippet.",
          },
          { statusCode: new StatusCode(401) },
        );
        return;
      }

      /*
       * The same kill-switch / expiry / browser-surface triad the ingest
       * guard applies, evaluated against the session-replay surface so the
       * probe and the chunk endpoint can never disagree about the same key.
       *
       * Session replay IS one of the surfaces a browser key may write to,
       * and a mobile key too for its own app (issue #10540, checked below),
       * so this rejects either only if that ever stops being true. It is
       * written as the shared check rather than an inline isEnabled/expiresAt
       * pair precisely so that change lands here for free.
       */
      const refusal: TelemetryIngestionKeyRefusal | null =
        TelemetryIngestionKeyGuard.getRefusal({
          policy: keyPolicy,
          surface: TelemetryIngestSurface.SessionReplay,
        });

      if (refusal) {
        Response.sendJsonObjectResponse(
          req,
          res,
          {
            tokenProvided: true,
            valid: false,
            keyType: keyPolicy.keyType,
            reason: refusal.reason,
            message: refusal.message,
          },
          { statusCode: new StatusCode(401) },
        );
        return;
      }

      const projectId: ObjectID = keyPolicy.projectId;

      const appIdentifier: string = readAppIdentifier(req);

      /*
       * A Mobile key records only the app it is pinned to (issue #10540):
       * named another, every chunk would be refused, so the probe says so
       * too, with the guard's own reason and sentence. Without an app
       * identifier there is nothing to compare, as for the policy below.
       */
      if (
        keyPolicy.keyType === TelemetryIngestionKeyType.Mobile &&
        appIdentifier &&
        !isMobileKeyPinnedToApp({
          pinnedServiceName: keyPolicy.pinnedServiceName,
          appIdentifier: appIdentifier,
        })
      ) {
        Response.sendJsonObjectResponse(
          req,
          res,
          {
            tokenProvided: true,
            valid: false,
            keyType: keyPolicy.keyType,
            reason:
              TelemetryIngestionKeyRefusalReason.SurfaceNotAllowedForMobileKey,
            message: MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
          },
          { statusCode: new StatusCode(401) },
        );
        return;
      }

      /*
       * When an app identifier is supplied we also report whether replay is
       * actually enabled for it. A valid key against a disabled application
       * is the single most common "why are there no recordings?" case, and
       * without this the customer has no way to tell the two apart.
       */
      let isSessionReplayEnabled: boolean = false;
      let sessionReplayDisabledDetail: string | null = null;

      if (appIdentifier) {
        try {
          const resolution: SessionReplayPolicyResolution =
            await SessionReplayGateCache.resolvePolicy({
              projectId: projectId,
              appIdentifier: appIdentifier,
            });

          isSessionReplayEnabled = Boolean(resolution.policy);
          sessionReplayDisabledDetail = resolution.refusal;
        } catch (err) {
          logger.warn(
            "Error resolving the session replay policy during validation:",
          );
          logger.warn(err);
        }
      }

      Response.sendJsonObjectResponse(req, res, {
        tokenProvided: true,
        valid: true,
        projectId: projectId.toString(),
        appIdentifierProvided: Boolean(appIdentifier),
        isSessionReplayEnabled: isSessionReplayEnabled,
        /*
         * Which switch is off when isSessionReplayEnabled is false
         * (project-not-allowed / application-not-enabled / ...), so the
         * install-test panel can point at the right settings page.
         */
        sessionReplayDisabledDetail: sessionReplayDisabledDetail,
        isIngestEnabledOnThisInstance: SESSION_REPLAY_INGEST_ENABLED,
        /*
         * A recorder snippet is meant to carry a Browser key, and a React
         * Native app's its Mobile key (issue #10540), so unlike
         * /otlp/v1/validate this is reported without editorialising - a
         * Server key here still works and is not a misconfiguration, it just
         * gives up the origin binding that makes a published key safe. The
         * field lets a "Test your installation" panel say so.
         */
        keyType: keyPolicy.keyType,
        message: "Ingestion token is valid.",
      });
      return;
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Artifact delivery.
 *
 * Both routes are deliberately UNAUTHENTICATED: this is a public static
 * script that a customer's page loads with a plain <script src> from an
 * arbitrary origin, exactly like any CDN-hosted analytics snippet. It
 * contains no secrets and no project data - the ingestion key lives in the
 * customer's own markup, not in the bundle - and the recorder can do nothing
 * at all until the authenticated /config call succeeds.
 *
 * They are mounted here, in the Telemetry featureset, and not at the root,
 * because Frontend's DashboardFallbackRoutePrefixesToSkip contains
 * "/telemetry" and FrontendRoutes.init() runs BEFORE TelemetryRoutes.init().
 * A root-level /recorder.js would be swallowed by the Dashboard SPA fallback
 * and served as HTML on self-hosted installs - a failure that looks like a
 * broken recorder rather than a routing mistake.
 */

type ArtifactSender = (
  req: ExpressRequest,
  res: ExpressResponse,
  filePath: string,
  cacheControl: string,
) => Promise<void>;

/*
 * The image writes each artifact's brotli and gzip beside it
 * (Common/UI/esbuild-precompress.js --write), and a browser that takes one is
 * sent it, where the ingress gzipped the same bytes for every page view on a
 * customer's site that loaded them (#12519). Its integrity hash is of the
 * script itself, which is what a browser checks once it has decoded it.
 */
const sendArtifact: ArtifactSender = async (
  req: ExpressRequest,
  res: ExpressResponse,
  filePath: string,
  cacheControl: string,
): Promise<void> => {
  const setArtifactHeaders: (response: ExpressResponse) => void = (
    response: ExpressResponse,
  ): void => {
    response.setHeader("Content-Type", ARTIFACT_CONTENT_TYPE);
    response.setHeader("Cache-Control", cacheControl);

    /*
     * Any origin may load it, and it is served without credentials. The
     * explicit header matters for a customer who adds crossorigin="anonymous"
     * to get useful error reporting, or an SRI integrity attribute - both
     * require CORS to be granted or the browser refuses the script outright.
     */
    response.setHeader("Access-Control-Allow-Origin", "*");
    response.setHeader("X-Content-Type-Options", "nosniff");
  };

  const sendAsItIs: () => void = (): void => {
    setArtifactHeaders(res);

    res.sendFile(filePath, (err: Error | undefined): void => {
      if (!err) {
        return;
      }

      logger.error("Error sending the session replay artifact:");
      logger.error(err);

      if (!res.headersSent) {
        res.status(500).end();
      }
    });
  };

  try {
    await PrecompressedFiles.sendFile({
      req,
      res,
      filePath,
      setHeaders: setArtifactHeaders,
      sendAsItIs,
    });
  } catch (error) {
    logger.error("Error sending the session replay artifact:");
    logger.error(error);

    if (!res.headersSent) {
      res.status(500).end();
    }
  }
};

/*
 * The loader stub, at a FIXED v1 path with a short cache. This is the URL
 * customers paste into their site and never change. Everything version-
 * specific is resolved at runtime from the config response, which is what
 * makes a bad recorder release rollback-able without asking customers to
 * change their installed snippet.
 */
router.get(
  "/session-replay/v1/recorder.js",
  async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
    const filePath: string | null = getArtifactFilePath("loader.js");

    if (!filePath) {
      /*
       * Not built. 404 rather than a stub, so a misconfigured deployment is
       * loud in the customer's console instead of silently never recording.
       */
      res.status(404).end();
      return;
    }

    await sendArtifact(req, res, filePath, LOADER_CACHE_CONTROL);
  },
);

/*
 * The content-hashed immutable recorder artifact. Because the hash is derived
 * from the SHA-384 digest of recorder.js, browsers and CDNs can cache it for a
 * year (`public, max-age=31536000, immutable`) without risking an SRI mismatch
 * across deploys. Requests for an unknown or stale hash return 404 (no-store).
 */
router.get(
  "/session-replay/latest/recorder.:hash.js",
  async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
    const hash: string =
      typeof req.params?.["hash"] === "string" ? req.params["hash"] : "";

    const filePath: string | null =
      typeof getImmutableRecorderPath === "function"
        ? getImmutableRecorderPath(hash)
        : null;

    if (!filePath) {
      res.setHeader("Cache-Control", RECORDER_CACHE_CONTROL);
      res.status(404).end();
      return;
    }

    await sendArtifact(req, res, filePath, IMMUTABLE_RECORDER_CACHE_CONTROL);
  },
);

/*
 * The mutable recorder artifact. Its stable `latest` URL is intentionally
 * no-store: config supplies SRI for the current bytes, so reusing an older
 * cached response would make the browser reject the script.
 */
router.get(
  "/session-replay/latest/recorder.js",
  async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
    /* A missing build must not become a cached negative for this stable URL. */
    res.setHeader("Cache-Control", RECORDER_CACHE_CONTROL);

    const filePath: string | null = getLatestRecorderPath();

    if (!filePath) {
      res.status(404).end();
      return;
    }

    await sendArtifact(req, res, filePath, RECORDER_CACHE_CONTROL);
  },
);

export default router;
