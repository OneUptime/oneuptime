import {
  MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST,
  MAX_SESSION_REPLAY_CHUNK_BYTES,
  SESSION_REPLAY_MAX_OFFLINE_DELAY_MS,
  SESSION_REPLAY_MAX_SESSION_MS,
  SESSION_REPLAY_MAX_TAG_KEYS,
  SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
  SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
  SESSION_REPLAY_MAX_TRAIT_KEYS,
  SESSION_REPLAY_MAX_TRAIT_KEY_LENGTH,
  SESSION_REPLAY_MAX_TRAIT_VALUE_LENGTH,
  SESSION_REPLAY_MAX_USER_REF_LENGTH,
  SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES,
  SESSION_REPLAY_RECORDER_CAPABILITIES,
  SESSION_REPLAY_WIRE_VERSION,
  SessionReplayChunkEnvelope,
  SessionReplayChunkMeta,
  SessionReplayConsentState,
  SessionReplayPayloadEncoding,
  SessionReplayRecorderKind,
  SessionReplaySignalCounts,
  toSessionReplayAppVersion,
} from "Common/Types/Rum/SessionReplay";
import {
  SESSION_REPLAY_MAX_CUSTOM_SIGNAL_EVENTS_PER_CHUNK,
  SESSION_REPLAY_MAX_CUSTOM_SIGNAL_NAME_LENGTH,
  SESSION_REPLAY_MAX_CUSTOM_SIGNALS,
  SessionReplayCustomSignalCount,
} from "Common/Types/Rum/SessionReplayFrustrationSignals";
import { sanitizeSessionReplayStringMap } from "Common/Utils/Rum/SessionReplayStringMap";
import SessionIdentity from "Common/Utils/Rum/SessionIdentity";
import SessionReplayMaskingMode, {
  parseSessionReplayMaskingMode,
} from "Common/Types/Rum/SessionReplayMaskingMode";
import SessionReplayTriggerReason from "Common/Types/Rum/SessionReplayTriggerReason";
import { JSONObject } from "Common/Types/JSON";

/*
 * Wire format decoder for a session-replay chunk POST.
 *
 * The body is one or more frames concatenated, each frame being
 *
 *   <envelope JSON>\n<payload bytes>
 *
 * with the payload length taken from the envelope's own `payloadBytes`.
 * That makes the stream self-delimiting without a separate length prefix,
 * and it makes `payloadBytes` load-bearing rather than advisory - which is
 * good, because it is also the metering signal, so a recorder that lies
 * about it produces a body that will not parse.
 *
 * The envelope lives in the body rather than in a dozen custom headers on
 * purpose: every extra request header widens the CORS preflight surface on
 * a browser endpoint, whereas scanning for the first 0x0A and parsing a
 * ~200 byte JSON object costs microseconds.
 *
 * Nothing here decompresses anything. The payload stays an opaque buffer
 * until the worker, so the HTTP path never spends CPU on gunzip.
 */

/*
 * Hard ceiling on the envelope JSON itself. Bounds both the newline scan
 * and the JSON.parse: without it a 2MiB body containing no newline would be
 * scanned in full, and a 2MiB "envelope" would be handed to JSON.parse on
 * the request thread.
 */
const MAX_ENVELOPE_JSON_BYTES: number = 8 * 1024;

/* Field length caps. Every one of these lands in a ClickHouse row. */
const MAX_ID_LENGTH: number = 64;
const MAX_URL_LENGTH: number = 2048;
const MAX_VERSION_STRING_LENGTH: number = 32;
const MAX_FIDELITY_NOTICES: number = 32;
const MAX_TRACE_IDS: number = 64;

/*
 * Mirrors MAX_ROUTES_PER_CHUNK in the recorder's Chunker. Kept a little
 * higher than the client cap so a legitimate client is never truncated by
 * the parser - the parser's job here is to bound a hostile envelope, not to
 * second-guess the recorder.
 */
const MAX_ROUTES: number = 64;
const MAX_TRACE_ID_LENGTH: number = 64;
const MAX_META_STRING_LENGTH: number = 128;

/*
 * Sanity ceiling on chunkIndex, well above anything a recorder can mint
 * (MAX_SESSION_REPLAY_CHUNKS_PER_SESSION is 480). The PER-SESSION cap is
 * deliberately NOT enforced here: reaching it is a normal end-of-session
 * condition that the gate answers per frame with an orderly "stop", and a
 * parser that rejected the whole body on the first over-cap frame threw
 * away the valid frames in front of it (audit finding ingest-4). What the
 * parser bounds is the shape: a non-integer, negative or absurd index is a
 * malformed frame, and a frame missing the field is a recorder bug that
 * used to be answered as "session-chunk-cap" (ingest-3).
 */
const MAX_PLAUSIBLE_CHUNK_INDEX: number = 1_000_000;

/*
 * The furthest after its session's start a chunk may begin or end.
 *
 * A recorder measures both offsets from the session's start on the
 * device's clock, and rotates a session before it runs 4 hours
 * (SESSION_REPLAY_MAX_SESSION_MS). The offline-queue bound
 * (SESSION_REPLAY_MAX_OFFLINE_DELAY_MS, 3 days) rides on top as slack for
 * a clock that moved while a chunk was open: a laptop asleep with the page
 * open stamps what it records on waking days after the session began.
 * 3 days 4 hours, 273,600,000 ms.
 *
 * A frame past it is refused on its own, and the rest of its request goes
 * on (refusedFrames), because no row can say what it claims (#12594):
 *
 *  - the offset columns are Int32, so an offset past 2^31 - 1 (24.8 days)
 *    wrapped without an error, and the chunk was dated centuries out;
 *  - a chunk dated past 2262-04-11 23:47:16 is past what DateTime64(9)
 *    holds, and ClickHouse refused the insert that carried it, with every
 *    other frame of its request in it;
 *  - and the start offset moves the instant ingest clamps the session's
 *    start against: 30 days dragged the session, and its retention date,
 *    30 days back, so its rows were deleted by their TTL as they arrived,
 *    and through the session-start memo so were every later chunk's.
 */
export const MAX_SESSION_REPLAY_CHUNK_OFFSET_MS: number =
  SESSION_REPLAY_MAX_SESSION_MS + SESSION_REPLAY_MAX_OFFLINE_DELAY_MS;

/*
 * The largest count an envelope may carry: 2^31 - 1, the most the Int32
 * counter columns it lands in hold. Past it a count wrapped without an
 * error (2^31 is stored as -2147483648), and from 1e21 up JSON writes it
 * with an exponent, which ClickHouse will not read as an integer, so the
 * insert carrying the row failed. Nothing a recorder counts in one chunk
 * comes near it; a larger count is held at it, as the per-chunk caps below
 * hold theirs.
 */
export const MAX_SESSION_REPLAY_ENVELOPE_COUNT: number = 2_147_483_647;

/*
 * Reasons a body is refused, kept as codes rather than prose so the route
 * can map them to distinct status codes and the metrics can be labelled by
 * cause. The split that matters is SnapshotTooLarge (422) against
 * everything else (400): an indivisible full snapshot that will not fit is
 * a fidelity problem for one chunk, and the session should survive it with
 * a disclosure rather than vanishing behind a size error.
 */
export enum SessionReplayEnvelopeError {
  EmptyBody = "empty-body",
  MissingEnvelope = "missing-envelope",
  EnvelopeTooLarge = "envelope-too-large",
  MalformedEnvelope = "malformed-envelope",
  UnsupportedWireVersion = "unsupported-wire-version",
  TruncatedPayload = "truncated-payload",
  TooManyFrames = "too-many-frames",
  SnapshotTooLarge = "snapshot-too-large",
  AppIdentifierMismatch = "app-identifier-mismatch",

  /*
   * chunkIndex missing, negative, fractional or absurd. A 400 for the
   * recorder, and a deterministic one: the same build will mint the same
   * shape again. Distinct from the per-session cap, which is not a parse
   * error at all (see MAX_PLAUSIBLE_CHUNK_INDEX).
   */
  ChunkIndexMalformed = "chunk-index-malformed",

  /*
   * A chunk that starts or ends past MAX_SESSION_REPLAY_CHUNK_OFFSET_MS.
   * Refused per FRAME (RefusedSessionReplayFrame), so it is a body's error
   * only when every frame in it is one, and then a 422 like
   * SnapshotTooLarge: the next chunk from the same recorder can be fine.
   */
  ChunkOffsetOutOfBounds = "chunk-offset-out-of-bounds",
}

/*
 * A frame left out of a body that otherwise parsed: well formed, and for the
 * application the request was authorized against, but not storable. What is
 * kept of it is what it is counted by.
 */
export interface RefusedSessionReplayFrame {
  reason: SessionReplayEnvelopeError;
  sessionId: string;
  tabId: string;
  chunkIndex: number;
}

export interface ParsedSessionReplayFrame {
  envelope: SessionReplayChunkEnvelope;

  /*
   * A view onto the request buffer, not a copy. Callers must not hold it
   * past the request unless they copy it - which the staging path does when
   * it base64-encodes or writes to Redis.
   */
  payload: Buffer;

  /*
   * The whole frame as it arrived - envelope line, separator and payload -
   * also a view. Lets the route stage a SUBSET of a request's frames byte
   * for byte (the frames under the per-session cap when later ones are
   * over it) without re-serialising an envelope it did not author.
   */
  raw: Buffer;
}

export type SessionReplayParseResult =
  | {
      isValid: true;
      // At least one.
      frames: Array<ParsedSessionReplayFrame>;
      // Left out of `frames`, in body order; usually none.
      refusedFrames: Array<RefusedSessionReplayFrame>;
      // Of `frames` alone.
      totalPayloadBytes: number;
    }
  | {
      isValid: false;
      error: SessionReplayEnvelopeError;
      message: string;
    };

export default class SessionReplayEnvelopeParser {
  /*
   * Decode a chunk POST body.
   *
   * `expectedAppIdentifier` is the value from the x-oneuptime-app-identifier
   * header, which is what the ingest gates were evaluated against. Every
   * frame must agree with it: otherwise a client could pass the gate for an
   * application with a permissive policy and write rows attributed to a
   * different one.
   */
  public static parse(
    body: Buffer,
    expectedAppIdentifier: string,
  ): SessionReplayParseResult {
    if (!body || body.length === 0) {
      return {
        isValid: false,
        error: SessionReplayEnvelopeError.EmptyBody,
        message: "Request body is empty.",
      };
    }

    const frames: Array<ParsedSessionReplayFrame> = [];
    const refusedFrames: Array<RefusedSessionReplayFrame> = [];
    let offset: number = 0;
    let totalPayloadBytes: number = 0;

    while (offset < body.length) {
      // A refused frame was read like any other, so it counts toward the cap.
      if (
        frames.length + refusedFrames.length >=
        MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST
      ) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.TooManyFrames,
          message: `A request may carry at most ${MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST} frames.`,
        };
      }

      /*
       * Scan for the separator only across the window an envelope is
       * allowed to occupy, so a 2MiB body with no newline in it costs one
       * bounded memchr rather than a full-body one.
       */
      const scanEnd: number = Math.min(
        body.length,
        offset + MAX_ENVELOPE_JSON_BYTES + 1,
      );

      const relativeNewlineIndex: number = body
        .subarray(offset, scanEnd)
        .indexOf(0x0a);

      if (relativeNewlineIndex === -1) {
        /*
         * Distinguish "no separator anywhere" from "envelope longer than
         * the cap" only by how much of the body we were allowed to look at:
         * if the window covered the whole remaining body there is genuinely
         * no separator, otherwise the envelope is oversized.
         */
        return {
          isValid: false,
          error:
            scanEnd === body.length
              ? SessionReplayEnvelopeError.MissingEnvelope
              : SessionReplayEnvelopeError.EnvelopeTooLarge,
          message:
            scanEnd === body.length
              ? "Frame is missing the newline separating its envelope from its payload."
              : `Frame envelope exceeds ${MAX_ENVELOPE_JSON_BYTES} bytes.`,
        };
      }

      const newlineIndex: number = offset + relativeNewlineIndex;

      let parsedJson: unknown = undefined;

      try {
        parsedJson = JSON.parse(
          body.subarray(offset, newlineIndex).toString("utf-8"),
        );
      } catch {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.MalformedEnvelope,
          message: "Frame envelope is not valid JSON.",
        };
      }

      if (!parsedJson || typeof parsedJson !== "object") {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.MalformedEnvelope,
          message: "Frame envelope must be a JSON object.",
        };
      }

      const raw: JSONObject = parsedJson as JSONObject;

      const wireVersion: number = this.readNumber(raw["v"], -1);

      if (wireVersion < 1 || wireVersion > SESSION_REPLAY_WIRE_VERSION) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.UnsupportedWireVersion,
          message: `Unsupported session replay wire version: ${String(raw["v"])}.`,
        };
      }

      const declaredPayloadBytes: number = this.readNumber(
        raw["payloadBytes"],
        -1,
      );

      if (declaredPayloadBytes < 0 || !Number.isInteger(declaredPayloadBytes)) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.MalformedEnvelope,
          message: "payloadBytes must be a non-negative integer.",
        };
      }

      /*
       * A recorder that could not split an indivisible full snapshot small
       * enough tells us by declaring an over-cap frame. 422 rather than 413
       * so the session is still recorded, with a fidelity notice, instead
       * of disappearing behind a size error.
       */
      if (declaredPayloadBytes > MAX_SESSION_REPLAY_CHUNK_BYTES) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.SnapshotTooLarge,
          message: `A single frame may not exceed ${MAX_SESSION_REPLAY_CHUNK_BYTES} bytes.`,
        };
      }

      const payloadStart: number = newlineIndex + 1;
      const payloadEnd: number = payloadStart + declaredPayloadBytes;

      if (payloadEnd > body.length) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.TruncatedPayload,
          message:
            "Frame declares more payload bytes than the request body contains.",
        };
      }

      const appIdentifier: string = this.readString(
        raw["appIdentifier"],
        MAX_ID_LENGTH,
      );

      /*
       * Case-insensitive because RumApplication lookup is
       * case-insensitive (QueryHelper.findWithSameText), so a case-only
       * difference resolves to the same application and rejecting it would
       * be a confusing false negative.
       */
      if (
        appIdentifier.toLowerCase() !==
        expectedAppIdentifier.trim().toLowerCase()
      ) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.AppIdentifierMismatch,
          message:
            "Frame appIdentifier does not match the x-oneuptime-app-identifier header the request was authorized against.",
        };
      }

      const sessionId: string = this.readString(
        raw["sessionId"],
        MAX_ID_LENGTH,
      );
      const tabId: string = this.readString(raw["tabId"], MAX_ID_LENGTH);

      if (!sessionId || !tabId) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.MalformedEnvelope,
          message: "sessionId and tabId are required.",
        };
      }

      const chunkIndex: number = this.readNumber(raw["chunkIndex"], -1);

      if (
        !Number.isInteger(chunkIndex) ||
        chunkIndex < 0 ||
        chunkIndex > MAX_PLAUSIBLE_CHUNK_INDEX
      ) {
        return {
          isValid: false,
          error: SessionReplayEnvelopeError.ChunkIndexMalformed,
          message: `chunkIndex must be a non-negative integer no greater than ${MAX_PLAUSIBLE_CHUNK_INDEX}.`,
        };
      }

      /*
       * Past where any session reaches: this frame is left out, and the
       * frames beside it are not (MAX_SESSION_REPLAY_CHUNK_OFFSET_MS). A
       * chunk that ends before it starts is NOT refused: a device clock
       * stepped back mid-chunk sends one, and what reads the offsets
       * already treats that span as empty.
       */
      if (
        this.isChunkOffsetOutOfBounds(raw["chunkStartOffsetMs"]) ||
        this.isChunkOffsetOutOfBounds(raw["chunkEndOffsetMs"])
      ) {
        refusedFrames.push({
          reason: SessionReplayEnvelopeError.ChunkOffsetOutOfBounds,
          sessionId: sessionId,
          tabId: tabId,
          chunkIndex: chunkIndex,
        });

        offset = payloadEnd;
        continue;
      }

      const envelope: SessionReplayChunkEnvelope = {
        v: wireVersion,
        appIdentifier: appIdentifier,
        sessionId: sessionId,
        tabId: tabId,
        chunkIndex: chunkIndex,
        sessionStartUnixMs: this.readNumber(raw["sessionStartUnixMs"], 0),
        clientSendUnixMs: this.readNumber(raw["clientSendUnixMs"], 0),
        chunkStartOffsetMs: this.readNonNegativeInteger(
          raw["chunkStartOffsetMs"],
        ),
        chunkEndOffsetMs: this.readNonNegativeInteger(raw["chunkEndOffsetMs"]),
        eventCount: this.readNonNegativeInteger(raw["eventCount"]),
        hasFullSnapshot: raw["hasFullSnapshot"] === true,
        isFinal: raw["isFinal"] === true,
        recorderKind: this.readRecorderKind(raw["recorderKind"]),
        schemaVersion: this.readNonNegativeInteger(raw["schemaVersion"]),
        rrwebVersion: this.readString(
          raw["rrwebVersion"],
          MAX_VERSION_STRING_LENGTH,
        ),
        recorderVersion: this.readString(
          raw["recorderVersion"],
          MAX_VERSION_STRING_LENGTH,
        ),
        maskingMode: this.readMaskingMode(raw["maskingMode"]),
        consentState: this.readConsentState(raw["consentState"]),
        triggerReason: this.readTriggerReason(raw["triggerReason"]),
        payloadEncoding: this.readPayloadEncoding(raw["payloadEncoding"]),
        payloadBytes: declaredPayloadBytes,
        url: this.readString(raw["url"], MAX_URL_LENGTH),
        signals: this.readSignals(raw["signals"]),
        fidelityNotices: this.readStringArray(
          raw["fidelityNotices"],
          MAX_FIDELITY_NOTICES,
          MAX_ID_LENGTH,
        ),
        droppedEvents: this.readNonNegativeInteger(raw["droppedEvents"]),
        flushFailures: this.readNonNegativeInteger(raw["flushFailures"]),
      };

      const snapshotPart: { index: number; total: number } | undefined =
        this.readSnapshotPart(raw["snapshotPart"]);

      /*
       * exactOptionalPropertyTypes means assigning `undefined` to an
       * optional property is not the same as leaving it out, so the
       * optional members are attached conditionally.
       */
      if (snapshotPart) {
        envelope.snapshotPart = snapshotPart;
      }

      const meta: SessionReplayChunkMeta | undefined = this.readMeta(
        raw["meta"],
      );

      if (meta) {
        envelope.meta = meta;
      }

      const traceIds: Array<string> = this.readStringArray(
        raw["traceIds"],
        MAX_TRACE_IDS,
        MAX_TRACE_ID_LENGTH,
      );

      if (traceIds.length > 0) {
        envelope.traceIds = traceIds;
      }

      /*
       * Optional and additive: a recorder built before this field existed
       * simply sends none, and the ingest falls back to `url`. Capped and
       * length-limited like every other array on the wire, because the
       * envelope is attacker-controllable - a scraped ingestion key is a
       * public credential by design.
       */
      const routes: Array<string> = this.readStringArray(
        raw["routes"],
        MAX_ROUTES,
        MAX_URL_LENGTH,
      );

      if (routes.length > 0) {
        envelope.routes = routes;
      }

      /*
       * What this recorder build can capture. Filtered against the known
       * list rather than stored verbatim: the header quotes these strings
       * to the player, and an attacker-controllable envelope must not be
       * able to put arbitrary text there. Absence (an older recorder, or a
       * frame other than chunk 0) is simply absence.
       */
      const capabilities: Array<string> = this.readCapabilities(
        raw["capabilities"],
        envelope.recorderKind,
      );

      if (capabilities.length > 0) {
        envelope.capabilities = capabilities;
      }

      frames.push({
        envelope: envelope,
        payload: body.subarray(payloadStart, payloadEnd),
        raw: body.subarray(offset, payloadEnd),
      });

      totalPayloadBytes += declaredPayloadBytes;

      offset = payloadEnd;
    }

    if (frames.length === 0 && refusedFrames.length > 0) {
      return {
        isValid: false,
        error: SessionReplayEnvelopeError.ChunkOffsetOutOfBounds,
        message: `chunkStartOffsetMs and chunkEndOffsetMs may be at most ${MAX_SESSION_REPLAY_CHUNK_OFFSET_MS} ms after the session's start.`,
      };
    }

    if (frames.length === 0) {
      return {
        isValid: false,
        error: SessionReplayEnvelopeError.EmptyBody,
        message: "Request body contained no frames.",
      };
    }

    return {
      isValid: true,
      frames: frames,
      refusedFrames: refusedFrames,
      totalPayloadBytes: totalPayloadBytes,
    };
  }

  private static readString(value: unknown, maxLength: number): string {
    if (typeof value !== "string") {
      return "";
    }

    const trimmed: string = value.trim();

    return trimmed.length > maxLength
      ? trimmed.substring(0, maxLength)
      : trimmed;
  }

  private static readNumber(value: unknown, fallback: number): number {
    if (typeof value === "number" && Number.isFinite(value)) {
      return value;
    }

    return fallback;
  }

  // Held at MAX_SESSION_REPLAY_ENVELOPE_COUNT, the most its column holds.
  private static readNonNegativeInteger(value: unknown): number {
    const parsed: number = this.readNumber(value, 0);

    if (!Number.isInteger(parsed) || parsed < 0) {
      return 0;
    }

    return Math.min(parsed, MAX_SESSION_REPLAY_ENVELOPE_COUNT);
  }

  /*
   * A number past MAX_SESSION_REPLAY_CHUNK_OFFSET_MS, Infinity (what JSON
   * reads 1e400 as) included. An offset that is not a usable number at all
   * (absent, negative, fractional, a string) still reads as 0, as it did.
   */
  private static isChunkOffsetOutOfBounds(value: unknown): boolean {
    return (
      typeof value === "number" && value > MAX_SESSION_REPLAY_CHUNK_OFFSET_MS
    );
  }

  private static readRecorderKind(value: unknown): SessionReplayRecorderKind {
    return value === "rn-view-tree" ? "rn-view-tree" : "dom";
  }

  private static readPayloadEncoding(
    value: unknown,
  ): SessionReplayPayloadEncoding {
    /*
     * Defaults to gzip because that is what every shipped recorder sends;
     * "identity" is the fallback for a browser with no CompressionStream.
     * Never widened beyond these two: the whole server decode vocabulary is
     * gzip-or-nothing, and raw DEFLATE would be stored as garbage.
     */
    return value === "identity" ? "identity" : "gzip";
  }

  private static readConsentState(value: unknown): SessionReplayConsentState {
    if (value === "Granted") {
      return "Granted";
    }

    if (value === "NotRequired") {
      return "NotRequired";
    }

    /*
     * Anything unrecognised is Unknown, not Granted. A recorder that omits
     * or garbles the field must not be treated as having consent.
     */
    return "Unknown";
  }

  private static readMaskingMode(value: unknown): SessionReplayMaskingMode {
    return parseSessionReplayMaskingMode(value);
  }

  private static readTriggerReason(value: unknown): SessionReplayTriggerReason {
    switch (value) {
      case SessionReplayTriggerReason.Error:
        return SessionReplayTriggerReason.Error;
      case SessionReplayTriggerReason.Frustration:
        return SessionReplayTriggerReason.Frustration;
      case SessionReplayTriggerReason.Manual:
        return SessionReplayTriggerReason.Manual;
      case SessionReplayTriggerReason.Performance:
        return SessionReplayTriggerReason.Performance;
      default:
        return SessionReplayTriggerReason.Sampled;
    }
  }

  private static readSignals(value: unknown): SessionReplaySignalCounts {
    const raw: JSONObject =
      value && typeof value === "object" ? (value as JSONObject) : {};

    const signals: SessionReplaySignalCounts = {
      errorCount: this.readNonNegativeInteger(raw["errorCount"]),
      rageClickCount: this.readNonNegativeInteger(raw["rageClickCount"]),
      deadClickCount: this.readNonNegativeInteger(raw["deadClickCount"]),
      errorClickCount: this.readNonNegativeInteger(raw["errorClickCount"]),
      refreshRageCount: this.readNonNegativeInteger(raw["refreshRageCount"]),
      routeCount: this.readNonNegativeInteger(raw["routeCount"]),
    };

    /*
     * Engagement counters are OPTIONAL on the wire and stay absent here
     * when the recorder did not send them, so the ingest can write 0 to the
     * column (the column has to hold something) while an older envelope
     * still parses to exactly the object it parsed to before these fields
     * existed. A garbled value reads as absent, never as a rejection.
     */
    const clickCount: number | undefined = this.readOptionalNonNegativeInteger(
      raw["clickCount"],
    );

    if (clickCount !== undefined) {
      signals.clickCount = clickCount;
    }

    const customEventCount: number | undefined =
      this.readOptionalNonNegativeInteger(raw["customEventCount"]);

    if (customEventCount !== undefined) {
      signals.customEventCount = customEventCount;
    }

    const customSignals: Array<SessionReplayCustomSignalCount> =
      this.readCustomSignalCounts(raw["customSignals"]);

    if (customSignals.length > 0) {
      signals.customSignals = customSignals;
    }

    return signals;
  }

  /*
   * The application's own signals, counted by name (issue #6443). Optional
   * and additive like the engagement counters: absent from an older
   * recorder, and anything malformed is dropped entry by entry rather than
   * rejecting the chunk.
   *
   * The envelope is attacker-controllable (a scraped ingestion key is a
   * public credential by design), and these names render on the session
   * list, so each one is held to what a recorder could have sent: a name
   * the settings page would accept, whole counts no larger than the markers
   * one chunk can hold, and no more than one application's worth of names.
   * A name sent twice is counted once, with its larger counts - a merge
   * that cannot be used to inflate a total.
   */
  private static readCustomSignalCounts(
    value: unknown,
  ): Array<SessionReplayCustomSignalCount> {
    if (!Array.isArray(value)) {
      return [];
    }

    const counts: Array<SessionReplayCustomSignalCount> = [];

    for (const entry of value.slice(0, SESSION_REPLAY_MAX_CUSTOM_SIGNALS * 2)) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const raw: JSONObject = entry as JSONObject;
      const name: string =
        typeof raw["name"] === "string" ? raw["name"].trim() : "";

      if (
        name.length === 0 ||
        name.length > SESSION_REPLAY_MAX_CUSTOM_SIGNAL_NAME_LENGTH ||
        this.hasControlCharacter(name)
      ) {
        continue;
      }

      const count: number = Math.min(
        this.readNonNegativeInteger(raw["count"]),
        SESSION_REPLAY_MAX_CUSTOM_SIGNAL_EVENTS_PER_CHUNK,
      );

      if (count === 0) {
        continue;
      }

      const frustrationCount: number = Math.min(
        this.readNonNegativeInteger(raw["frustrationCount"]),
        count,
      );

      const existing: SessionReplayCustomSignalCount | undefined = counts.find(
        (candidate: SessionReplayCustomSignalCount): boolean => {
          return candidate.name === name;
        },
      );

      if (existing) {
        existing.count = Math.max(existing.count, count);
        existing.frustrationCount = Math.max(
          existing.frustrationCount,
          frustrationCount,
        );
        continue;
      }

      if (counts.length >= SESSION_REPLAY_MAX_CUSTOM_SIGNALS) {
        continue;
      }

      counts.push({ name, count, frustrationCount });
    }

    return counts;
  }

  /* Control characters, which no name the settings page accepts holds. */
  private static hasControlCharacter(value: string): boolean {
    for (let index: number = 0; index < value.length; index++) {
      const code: number = value.charCodeAt(index);

      if (code < 0x20 || code === 0x7f) {
        return true;
      }
    }

    return false;
  }

  private static readOptionalNonNegativeInteger(
    value: unknown,
  ): number | undefined {
    if (
      typeof value !== "number" ||
      !Number.isFinite(value) ||
      !Number.isInteger(value) ||
      value < 0
    ) {
      return undefined;
    }

    // Held as readNonNegativeInteger holds a count.
    return Math.min(value, MAX_SESSION_REPLAY_ENVELOPE_COUNT);
  }

  /*
   * The subset of the recorder-kind-specific canonical capability list the
   * envelope names, in canonical order and without duplicates, so two
   * recorders that spell the same set differently store the same header
   * value. Never union the lists: a DOM frame must not claim native view-tree
   * capture, and a native frame must not claim web-vitals it cannot produce.
   */
  private static readCapabilities(
    value: unknown,
    recorderKind: SessionReplayRecorderKind,
  ): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    const named: Set<string> = new Set<string>();

    for (const entry of value) {
      if (typeof entry === "string") {
        named.add(entry.trim());
      }
    }

    const allowedCapabilities: ReadonlyArray<string> =
      recorderKind === "rn-view-tree"
        ? SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES
        : SESSION_REPLAY_RECORDER_CAPABILITIES;

    return allowedCapabilities.filter((capability: string): boolean => {
      return named.has(capability);
    });
  }

  private static readSnapshotPart(
    value: unknown,
  ): { index: number; total: number } | undefined {
    if (!value || typeof value !== "object") {
      return undefined;
    }

    const raw: JSONObject = value as JSONObject;

    const index: number = this.readNonNegativeInteger(raw["index"]);
    const total: number = this.readNonNegativeInteger(raw["total"]);

    if (total <= 1 || index >= total) {
      return undefined;
    }

    return { index: index, total: total };
  }

  private static readMeta(value: unknown): SessionReplayChunkMeta | undefined {
    if (!value || typeof value !== "object") {
      return undefined;
    }

    const raw: JSONObject = value as JSONObject;

    const meta: SessionReplayChunkMeta = {
      entryUrl: this.readString(raw["entryUrl"], MAX_URL_LENGTH),
      browserName: this.readString(raw["browserName"], MAX_META_STRING_LENGTH),
      browserVersion: this.readString(
        raw["browserVersion"],
        MAX_META_STRING_LENGTH,
      ),
      osName: this.readString(raw["osName"], MAX_META_STRING_LENGTH),
      deviceType: this.readString(raw["deviceType"], MAX_META_STRING_LENGTH),
      viewportWidth: this.readNonNegativeInteger(raw["viewportWidth"]),
      viewportHeight: this.readNonNegativeInteger(raw["viewportHeight"]),
    };

    /*
     * Capped at SESSION_REPLAY_MAX_USER_REF_LENGTH, not at the 128-byte cap
     * the device strings beside it use.
     *
     * This value has to survive a round trip that the other meta fields do
     * not. The recorder slices the CONFIG request's user-ref header to
     * exactly this length and the targeting handshake hashes it there, while
     * on the chunk path this truncation is the only bound - so the two paths
     * agree only if both cut at the same place. Truncating further HERE
     * would silently make the stored key the HMAC of a different string than
     * the one a dashboard lookup or an erasure request hashes: a long
     * reference (a signed customer id, a namespaced email) would file
     * recordings under a key nothing can ever resolve, and a
     * right-to-erasure request naming that person would under-delete without
     * erroring.
     */
    const identifiedUserRef: string = this.readString(
      raw["identifiedUserRef"],
      SESSION_REPLAY_MAX_USER_REF_LENGTH,
    );

    if (identifiedUserRef) {
      meta.identifiedUserRef = identifiedUserRef;
    }

    /*
     * The recorder's per-browser anonymous visitor id. Attached only when it
     * has exactly the shape the recorder mints (32 lowercase hex, checked by
     * the SAME predicate the recorder stores against), so a hand-crafted
     * POST can never file a recording under an arbitrary string. Anything
     * else - wrong length, uppercase, a non-string - is DROPPED, never an
     * error: the field is optional, and losing the visitor link costs a
     * grouping whereas refusing the chunk costs the footage. Left off the
     * parsed meta when absent from the wire, so an envelope from a recorder
     * that predates it parses to the object it always parsed to.
     */
    const visitorId: unknown = raw["visitorId"];

    if (SessionIdentity.isVisitorId(visitorId)) {
      meta.visitorId = visitorId;
    }

    /*
     * Host-page supplied maps, re-capped with the SAME function and the SAME
     * limits the recorder applied before sending. Oversized input is
     * TRUNCATED, never rejected: a page that sets one tag too many must not
     * lose its recording over it, and the caps exist to bound a row, not to
     * police the page. Attached only when non-empty so an envelope from a
     * recorder that predates these fields parses to the object it always
     * parsed to.
     */
    const identifiedUserTraits: Record<string, string> =
      sanitizeSessionReplayStringMap(raw["identifiedUserTraits"], {
        maxKeys: SESSION_REPLAY_MAX_TRAIT_KEYS,
        maxKeyLength: SESSION_REPLAY_MAX_TRAIT_KEY_LENGTH,
        maxValueLength: SESSION_REPLAY_MAX_TRAIT_VALUE_LENGTH,
      });

    if (Object.keys(identifiedUserTraits).length > 0) {
      meta.identifiedUserTraits = identifiedUserTraits;
    }

    const tags: Record<string, string> = sanitizeSessionReplayStringMap(
      raw["tags"],
      {
        maxKeys: SESSION_REPLAY_MAX_TAG_KEYS,
        maxKeyLength: SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
        maxValueLength: SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
      },
    );

    if (Object.keys(tags).length > 0) {
      meta.tags = tags;
    }

    /*
     * The page's own app version (issue #6625), kept as the recorder keeps
     * it (toSessionReplayAppVersion): a value with a control character is
     * dropped, never an error. Left off when absent or unusable, like the
     * maps above, so an envelope from a recorder that predates it parses to
     * the object it always parsed to.
     */
    const appVersion: string = toSessionReplayAppVersion(raw["appVersion"]);

    if (appVersion) {
      meta.appVersion = appVersion;
    }

    return meta;
  }

  private static readStringArray(
    value: unknown,
    maxEntries: number,
    maxEntryLength: number,
  ): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    const result: Array<string> = [];

    for (const entry of value) {
      if (result.length >= maxEntries) {
        break;
      }

      const asString: string = this.readString(entry, maxEntryLength);

      if (asString) {
        result.push(asString);
      }
    }

    return result;
  }
}
