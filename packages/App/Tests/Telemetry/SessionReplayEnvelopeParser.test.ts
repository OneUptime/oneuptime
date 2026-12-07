import { describe, expect, test } from "@jest/globals";
import SessionReplayEnvelopeParser, {
  MAX_SESSION_REPLAY_CHUNK_OFFSET_MS,
  MAX_SESSION_REPLAY_ENVELOPE_COUNT,
  ParsedSessionReplayFrame,
  SessionReplayEnvelopeError,
  SessionReplayParseResult,
} from "../../FeatureSet/Telemetry/Utils/SessionReplayEnvelopeParser";
import {
  MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
  MAX_SESSION_REPLAY_CHUNK_BYTES,
  SESSION_REPLAY_MAX_OFFLINE_DELAY_MS,
  SESSION_REPLAY_MAX_SESSION_MS,
  SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
  SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
  SESSION_REPLAY_MAX_TRAIT_KEYS,
  SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES,
  SESSION_REPLAY_RECORDER_CAPABILITIES,
  SESSION_REPLAY_WIRE_VERSION,
  SessionReplayChunkEnvelope,
} from "Common/Types/Rum/SessionReplay";
import SessionReplayTriggerReason from "Common/Types/Rum/SessionReplayTriggerReason";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import SessionReplayWireEncoding from "Common/Utils/Rum/SessionReplayWireEncoding";

/*
 * Wire decoder for a session-replay chunk POST. The body is one or more
 * `<envelope JSON>\n<payload bytes>` frames, the payload length taken from the
 * envelope's own `payloadBytes`, which makes that field load-bearing (it is
 * also the metering signal — a recorder that lies about it produces a body that
 * will not parse).
 *
 * The envelope is attacker-controllable (a scraped ingestion key is a public
 * credential by design), so every field is bounded and every unknown enum value
 * fails toward the safe default. These tests pin, through the public parse
 * contract: the frame framing and its distinct error codes; the wire-version
 * gate; the payloadBytes size / truncation gates; the app-identifier binding;
 * and the field-coercion defaults (recorderKind→dom, encoding→gzip,
 * consent→Unknown, masking→MaskAllText, trigger→Sampled).
 */

const APP_ID: string = "app-identifier-123";

interface Frame {
  envelope: JSONObject;
  payload: string;
}

/*
 * Build one `<envelope>\n<payload>` frame. payloadBytes defaults to the actual
 * payload byte length; pass it explicitly in the envelope to simulate a lying
 * recorder (over-cap, truncated, non-integer).
 */
function frameBuffer(frame: Frame): Buffer {
  const payloadBuf: Buffer = Buffer.from(frame.payload, "utf-8");
  const envelope: JSONObject = { ...frame.envelope };
  if (envelope["payloadBytes"] === undefined) {
    envelope["payloadBytes"] = payloadBuf.length;
  }
  const json: Buffer = Buffer.from(JSON.stringify(envelope), "utf-8");
  return Buffer.concat([json, Buffer.from("\n", "utf-8"), payloadBuf]);
}

function concatFrames(frames: Array<Frame>): Buffer {
  return Buffer.concat(frames.map(frameBuffer));
}

function baseEnvelope(overrides: JSONObject = {}): JSONObject {
  return {
    v: SESSION_REPLAY_WIRE_VERSION,
    appIdentifier: APP_ID,
    sessionId: "session-1",
    tabId: "tab-1",
    chunkIndex: 0,
    ...overrides,
  };
}

function parseValid(
  body: Buffer,
  appId: string = APP_ID,
): Extract<SessionReplayParseResult, { isValid: true }> {
  const result: SessionReplayParseResult = SessionReplayEnvelopeParser.parse(
    body,
    appId,
  );
  if (!result.isValid) {
    throw new Error(`Expected a valid parse, got ${result.error}`);
  }
  return result;
}

function parseError(
  body: Buffer,
  appId: string = APP_ID,
): SessionReplayEnvelopeError {
  const result: SessionReplayParseResult = SessionReplayEnvelopeParser.parse(
    body,
    appId,
  );
  if (result.isValid) {
    throw new Error("Expected an invalid parse, got a valid one");
  }
  return result.error;
}

describe("SessionReplayEnvelopeParser.parse — a well-formed body", () => {
  test("decodes a single frame and returns its payload as a view", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({ envelope: baseEnvelope(), payload: "hello-payload" }),
      );

    expect(result.frames).toHaveLength(1);
    expect(result.totalPayloadBytes).toBe("hello-payload".length);

    const frame: (typeof result.frames)[0] = result.frames[0]!;
    expect(frame.payload.toString("utf-8")).toBe("hello-payload");
    expect(frame.envelope.sessionId).toBe("session-1");
    expect(frame.envelope.tabId).toBe("tab-1");
    expect(frame.envelope.chunkIndex).toBe(0);
    expect(frame.envelope.payloadBytes).toBe("hello-payload".length);
  });

  test("decodes several concatenated frames and sums payload bytes", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        concatFrames([
          { envelope: baseEnvelope({ chunkIndex: 0 }), payload: "aaa" },
          { envelope: baseEnvelope({ chunkIndex: 1 }), payload: "bbbb" },
          { envelope: baseEnvelope({ chunkIndex: 2 }), payload: "cc" },
        ]),
      );

    expect(result.frames).toHaveLength(3);
    expect(result.totalPayloadBytes).toBe(3 + 4 + 2);
    expect(
      result.frames.map((f: (typeof result.frames)[0]): number => {
        return f.envelope.chunkIndex;
      }),
    ).toEqual([0, 1, 2]);
    expect(result.frames[1]!.payload.toString("utf-8")).toBe("bbbb");
  });

  test("accepts an empty payload (payloadBytes 0)", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(frameBuffer({ envelope: baseEnvelope(), payload: "" }));

    expect(result.frames).toHaveLength(1);
    expect(result.frames[0]!.payload.length).toBe(0);
    expect(result.totalPayloadBytes).toBe(0);
  });

  test("app identifier binding is case-insensitive and whitespace-tolerant", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({ appIdentifier: APP_ID.toUpperCase() }),
          payload: "x",
        }),
        `  ${APP_ID}  `,
      );

    expect(result.frames).toHaveLength(1);
  });

  test("over-long id fields are capped rather than rejected", () => {
    const longSession: string = "s".repeat(200);
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({ sessionId: longSession }),
          payload: "x",
        }),
      );

    // MAX_ID_LENGTH is 64; the parser truncates instead of failing.
    expect(result.frames[0]!.envelope.sessionId).toBe("s".repeat(64));
  });
});

describe("SessionReplayEnvelopeParser.parse — field coercion defaults", () => {
  test("unknown / missing enum fields fall to their safe defaults", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(frameBuffer({ envelope: baseEnvelope(), payload: "x" }));
    const env: (typeof result.frames)[0]["envelope"] =
      result.frames[0]!.envelope;

    expect(env.recorderKind).toBe("dom");
    expect(env.payloadEncoding).toBe("gzip");
    expect(env.consentState).toBe("Unknown");
    expect(env.maskingMode).toBe(SessionReplayMaskingMode.MaskAllText);
    expect(env.triggerReason).toBe(SessionReplayTriggerReason.Sampled);
    expect(env.hasFullSnapshot).toBe(false);
    expect(env.isFinal).toBe(false);
    // Signals default to an all-zero object, never undefined.
    expect(env.signals.errorCount).toBe(0);
    expect(env.signals.rageClickCount).toBe(0);
  });

  test("recognised enum values pass through unchanged", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            recorderKind: "rn-view-tree",
            payloadEncoding: "identity",
            consentState: "Granted",
            maskingMode: SessionReplayMaskingMode.MaskInputsOnly,
            triggerReason: SessionReplayTriggerReason.Error,
            hasFullSnapshot: true,
            isFinal: true,
          }),
          payload: "x",
        }),
      );
    const env: (typeof result.frames)[0]["envelope"] =
      result.frames[0]!.envelope;

    expect(env.recorderKind).toBe("rn-view-tree");
    expect(env.payloadEncoding).toBe("identity");
    expect(env.consentState).toBe("Granted");
    expect(env.maskingMode).toBe(SessionReplayMaskingMode.MaskInputsOnly);
    expect(env.triggerReason).toBe(SessionReplayTriggerReason.Error);
    expect(env.hasFullSnapshot).toBe(true);
    expect(env.isFinal).toBe(true);
  });

  test("non-boolean hasFullSnapshot / isFinal are treated as false (=== true only)", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({ hasFullSnapshot: "true", isFinal: 1 }),
          payload: "x",
        }),
      );

    expect(result.frames[0]!.envelope.hasFullSnapshot).toBe(false);
    expect(result.frames[0]!.envelope.isFinal).toBe(false);
  });

  test("signal counts are parsed and clamped to non-negative integers", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            signals: {
              errorCount: 3,
              rageClickCount: -5, // clamped to 0
              deadClickCount: 2.7, // non-integer -> 0
            },
          }),
          payload: "x",
        }),
      );
    const signals: (typeof result.frames)[0]["envelope"]["signals"] =
      result.frames[0]!.envelope.signals;

    expect(signals.errorCount).toBe(3);
    expect(signals.rageClickCount).toBe(0);
    expect(signals.deadClickCount).toBe(0);
  });

  test("traceIds / routes are attached only when non-empty", () => {
    const withArrays: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            traceIds: ["abc", "", "def"], // blanks dropped
            routes: ["/home", "/settings"],
          }),
          payload: "x",
        }),
      );
    expect(withArrays.frames[0]!.envelope.traceIds).toEqual(["abc", "def"]);
    expect(withArrays.frames[0]!.envelope.routes).toEqual([
      "/home",
      "/settings",
    ]);

    const withoutArrays: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(frameBuffer({ envelope: baseEnvelope(), payload: "x" }));
    expect(withoutArrays.frames[0]!.envelope.traceIds).toBeUndefined();
    expect(withoutArrays.frames[0]!.envelope.routes).toBeUndefined();
  });

  test("snapshotPart is kept only when total > 1 and index < total", () => {
    const kept: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({ snapshotPart: { index: 1, total: 3 } }),
          payload: "x",
        }),
      );
    expect(kept.frames[0]!.envelope.snapshotPart).toEqual({
      index: 1,
      total: 3,
    });

    const droppedSingle: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({ snapshotPart: { index: 0, total: 1 } }),
          payload: "x",
        }),
      );
    expect(droppedSingle.frames[0]!.envelope.snapshotPart).toBeUndefined();

    const droppedOutOfRange: Extract<
      SessionReplayParseResult,
      { isValid: true }
    > = parseValid(
      frameBuffer({
        envelope: baseEnvelope({ snapshotPart: { index: 3, total: 3 } }),
        payload: "x",
      }),
    );
    expect(droppedOutOfRange.frames[0]!.envelope.snapshotPart).toBeUndefined();
  });
});

describe("SessionReplayEnvelopeParser.parse — rejection codes", () => {
  test("empty body → EmptyBody", () => {
    expect(parseError(Buffer.alloc(0))).toBe(
      SessionReplayEnvelopeError.EmptyBody,
    );
  });

  test("no newline in a short body → MissingEnvelope", () => {
    expect(parseError(Buffer.from('{"v":1}', "utf-8"))).toBe(
      SessionReplayEnvelopeError.MissingEnvelope,
    );
  });

  test("no newline within the 8KiB envelope window → EnvelopeTooLarge", () => {
    // A long body whose separator (if any) is past the scan window.
    const huge: Buffer = Buffer.from("x".repeat(9000), "utf-8");
    expect(parseError(huge)).toBe(SessionReplayEnvelopeError.EnvelopeTooLarge);
  });

  test("non-JSON envelope → MalformedEnvelope", () => {
    expect(parseError(Buffer.from("{not json\npayload", "utf-8"))).toBe(
      SessionReplayEnvelopeError.MalformedEnvelope,
    );
  });

  test("a JSON envelope that is not an object → MalformedEnvelope", () => {
    expect(parseError(Buffer.from("123\npayload", "utf-8"))).toBe(
      SessionReplayEnvelopeError.MalformedEnvelope,
    );
  });

  test("wire version below 1 or above the current → UnsupportedWireVersion", () => {
    expect(
      parseError(
        frameBuffer({ envelope: baseEnvelope({ v: 0 }), payload: "x" }),
      ),
    ).toBe(SessionReplayEnvelopeError.UnsupportedWireVersion);
    expect(
      parseError(
        frameBuffer({
          envelope: baseEnvelope({ v: SESSION_REPLAY_WIRE_VERSION + 1 }),
          payload: "x",
        }),
      ),
    ).toBe(SessionReplayEnvelopeError.UnsupportedWireVersion);
  });

  test("missing / negative / non-integer payloadBytes → MalformedEnvelope", () => {
    // Missing entirely.
    const noBytes: JSONObject = baseEnvelope();
    const json: Buffer = Buffer.from(JSON.stringify(noBytes), "utf-8");
    const body: Buffer = Buffer.concat([
      json,
      Buffer.from("\npayload", "utf-8"),
    ]);
    expect(parseError(body)).toBe(SessionReplayEnvelopeError.MalformedEnvelope);

    // Non-integer.
    expect(
      parseError(
        frameBuffer({
          envelope: baseEnvelope({ payloadBytes: 3.5 }),
          payload: "abc",
        }),
      ),
    ).toBe(SessionReplayEnvelopeError.MalformedEnvelope);
  });

  test("payloadBytes over the per-frame cap → SnapshotTooLarge (its own code)", () => {
    expect(
      parseError(
        frameBuffer({
          envelope: baseEnvelope({
            payloadBytes: MAX_SESSION_REPLAY_CHUNK_BYTES + 1,
          }),
          payload: "",
        }),
      ),
    ).toBe(SessionReplayEnvelopeError.SnapshotTooLarge);
  });

  test("payloadBytes larger than the body provides → TruncatedPayload", () => {
    expect(
      parseError(
        frameBuffer({
          envelope: baseEnvelope({ payloadBytes: 100 }),
          payload: "abc",
        }),
      ),
    ).toBe(SessionReplayEnvelopeError.TruncatedPayload);
  });

  test("app identifier mismatch → AppIdentifierMismatch", () => {
    expect(
      parseError(
        frameBuffer({
          envelope: baseEnvelope({ appIdentifier: "some-other-app" }),
          payload: "x",
        }),
      ),
    ).toBe(SessionReplayEnvelopeError.AppIdentifierMismatch);
  });

  test("missing sessionId or tabId → MalformedEnvelope", () => {
    expect(
      parseError(
        frameBuffer({
          envelope: baseEnvelope({ sessionId: "" }),
          payload: "x",
        }),
      ),
    ).toBe(SessionReplayEnvelopeError.MalformedEnvelope);
    expect(
      parseError(
        frameBuffer({ envelope: baseEnvelope({ tabId: "" }), payload: "x" }),
      ),
    ).toBe(SessionReplayEnvelopeError.MalformedEnvelope);
  });

  /*
   * Audit finding ingest-3: a MISSING or garbled chunkIndex used to share the
   * out-of-range code with the per-session cap, so the route answered it as
   * "session-chunk-cap" and stopped the recorder after chunk 0 with a reason
   * that sent the customer looking at the wrong thing. Malformed is now its
   * own 400 code.
   */
  test("negative / fractional / missing / absurd chunkIndex → ChunkIndexMalformed", () => {
    for (const chunkIndex of [-1, 2.5, undefined, "3", 5_000_000_000]) {
      const envelope: JSONObject = baseEnvelope();

      if (chunkIndex === undefined) {
        delete envelope["chunkIndex"];
      } else {
        envelope["chunkIndex"] = chunkIndex as number | string;
      }

      expect(
        parseError(frameBuffer({ envelope: envelope, payload: "x" })),
      ).toBe(SessionReplayEnvelopeError.ChunkIndexMalformed);
    }
  });

  /*
   * Audit finding ingest-4: the per-session cap is a GATE decision taken per
   * frame, not a parse failure. A body carrying frames on both sides of the
   * cap parses whole, so the route can keep the frames under it.
   */
  test("a chunkIndex at or past the per-session cap still parses", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        concatFrames([
          {
            envelope: baseEnvelope({
              chunkIndex: MAX_SESSION_REPLAY_CHUNKS_PER_SESSION - 1,
            }),
            payload: "a",
          },
          {
            envelope: baseEnvelope({
              chunkIndex: MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
            }),
            payload: "b",
          },
        ]),
      );

    expect(
      result.frames.map((frame: ParsedSessionReplayFrame): number => {
        return frame.envelope.chunkIndex;
      }),
    ).toEqual([
      MAX_SESSION_REPLAY_CHUNKS_PER_SESSION - 1,
      MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
    ]);
  });

  test("more frames than a request may carry → TooManyFrames", () => {
    // 9 frames; the request cap is 8, and the guard fires before parsing #9.
    const frames: Array<Frame> = [];
    for (let i: number = 0; i < 9; i++) {
      frames.push({ envelope: baseEnvelope({ chunkIndex: i }), payload: "y" });
    }
    expect(parseError(concatFrames(frames))).toBe(
      SessionReplayEnvelopeError.TooManyFrames,
    );
  });
});

describe("SessionReplayEnvelopeParser.parse — raw frame views", () => {
  test("each frame carries its own bytes so a subset can be re-staged verbatim", () => {
    const first: Buffer = frameBuffer({
      envelope: baseEnvelope({ chunkIndex: 0 }),
      payload: "first-payload",
    });
    const second: Buffer = frameBuffer({
      envelope: baseEnvelope({ chunkIndex: 1 }),
      payload: "second",
    });

    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(Buffer.concat([first, second]));

    expect(Buffer.from(result.frames[0]!.raw).equals(first)).toBe(true);
    expect(Buffer.from(result.frames[1]!.raw).equals(second)).toBe(true);

    /* Re-parsing one frame's raw bytes yields that frame alone. */
    const reparsed: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(Buffer.from(result.frames[1]!.raw));

    expect(reparsed.frames).toHaveLength(1);
    expect(reparsed.frames[0]!.envelope.chunkIndex).toBe(1);
    expect(reparsed.frames[0]!.payload.toString("utf-8")).toBe("second");
  });
});

/*
 * The additive wire fields: traits, tags, engagement counters and recorder
 * capabilities. Every one is optional, every one is capped by truncation
 * rather than rejection, and an envelope that predates them parses to
 * exactly what it parsed to before.
 */
describe("SessionReplayEnvelopeParser.parse — additive fields", () => {
  test("an old envelope parses identically: no traits, tags, counters or capabilities", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            meta: { entryUrl: "https://x.example/", browserName: "Chrome" },
            signals: { errorCount: 1 },
          }),
          payload: "x",
        }),
      );

    const envelope: (typeof result.frames)[0]["envelope"] =
      result.frames[0]!.envelope;

    expect(envelope.meta).toBeDefined();
    expect("identifiedUserTraits" in envelope.meta!).toBe(false);
    expect("tags" in envelope.meta!).toBe(false);
    expect("clickCount" in envelope.signals).toBe(false);
    expect("customEventCount" in envelope.signals).toBe(false);
    expect("capabilities" in envelope).toBe(false);
  });

  test("traits and tags are read through the shared sanitiser with their caps", () => {
    const tooManyTraits: Record<string, unknown> = {};

    for (let i: number = 0; i < SESSION_REPLAY_MAX_TRAIT_KEYS + 5; i++) {
      tooManyTraits[`trait-${i}`] = `value-${i}`;
    }

    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            meta: {
              entryUrl: "https://x.example/",
              identifiedUserTraits: {
                ...tooManyTraits,
                plan: "pro",
                seats: 12,
                nested: { not: "a string" },
              },
              tags: {
                ["k".repeat(SESSION_REPLAY_MAX_TAG_KEY_LENGTH + 10)]:
                  "v".repeat(SESSION_REPLAY_MAX_TAG_VALUE_LENGTH + 50),
                build: "abc123",
              },
            },
          }),
          payload: "x",
        }),
      );

    const meta: NonNullable<(typeof result.frames)[0]["envelope"]["meta"]> =
      result.frames[0]!.envelope.meta!;

    /* Truncated to the cap, never rejected: the first N keys survive. */
    expect(Object.keys(meta.identifiedUserTraits!)).toHaveLength(
      SESSION_REPLAY_MAX_TRAIT_KEYS,
    );
    expect(meta.identifiedUserTraits!["trait-0"]).toBe("value-0");
    expect(meta.identifiedUserTraits!["nested"]).toBeUndefined();

    const tagKeys: Array<string> = Object.keys(meta.tags!);
    expect(tagKeys).toHaveLength(2);
    expect(tagKeys[0]!.length).toBe(SESSION_REPLAY_MAX_TAG_KEY_LENGTH);
    expect(meta.tags![tagKeys[0]!]!.length).toBe(
      SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
    );
    expect(meta.tags!["build"]).toBe("abc123");
  });

  test("a non-object traits / tags value yields no map rather than a failure", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            meta: {
              entryUrl: "https://x.example/",
              identifiedUserTraits: ["not", "a", "map"],
              tags: "nope",
            },
          }),
          payload: "x",
        }),
      );

    const meta: NonNullable<(typeof result.frames)[0]["envelope"]["meta"]> =
      result.frames[0]!.envelope.meta!;

    expect(meta.identifiedUserTraits).toBeUndefined();
    expect(meta.tags).toBeUndefined();
  });

  /*
   * The per-browser anonymous visitor id. Optional, and validated by the
   * SAME predicate the recorder stores against (SessionIdentity.isVisitorId):
   * anything the recorder could not have minted is dropped without touching
   * the rest of the meta, and never turns into a refusal - losing the
   * visitor link costs a grouping, losing the chunk costs the footage.
   */
  test("a well-formed visitorId is kept verbatim", () => {
    const visitorId: string = "3f1a9c7e5b2d4801f6a3c9e7b1d5028f";

    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            meta: {
              entryUrl: "https://x.example/",
              browserName: "Chrome",
              visitorId: visitorId,
            },
          }),
          payload: "x",
        }),
      );

    const meta: NonNullable<(typeof result.frames)[0]["envelope"]["meta"]> =
      result.frames[0]!.envelope.meta!;

    expect(meta.visitorId).toBe(visitorId);
    expect(meta.entryUrl).toBe("https://x.example/");
    expect(meta.browserName).toBe("Chrome");
  });

  test("a visitorId the recorder could not have minted is dropped, with the rest of the meta intact", () => {
    const valid: string = "3f1a9c7e5b2d4801f6a3c9e7b1d5028f";

    const malformed: Array<JSONValue> = [
      /* Uppercase: the recorder only ever mints lowercase. */
      valid.toUpperCase(),
      /* 31 characters. */
      valid.slice(0, 31),
      /* 33 characters. */
      `${valid}0`,
      /* Non-hex. */
      `${valid.slice(0, 31)}g`,
      "",
      /* Not a string at all. */
      42,
      { id: valid },
      [valid],
    ];

    for (const visitorId of malformed) {
      const result: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          frameBuffer({
            envelope: baseEnvelope({
              meta: {
                entryUrl: "https://x.example/",
                browserName: "Chrome",
                identifiedUserRef: "user-42",
                visitorId: visitorId,
              },
            }),
            payload: "x",
          }),
        );

      const meta: NonNullable<(typeof result.frames)[0]["envelope"]["meta"]> =
        result.frames[0]!.envelope.meta!;

      /* Dropped, not blanked: no key at all, exactly like an old envelope. */
      expect("visitorId" in meta).toBe(false);
      expect(meta.visitorId).toBeUndefined();

      /* And nothing beside it was disturbed. */
      expect(meta.entryUrl).toBe("https://x.example/");
      expect(meta.browserName).toBe("Chrome");
      expect(meta.identifiedUserRef).toBe("user-42");
    }
  });

  test("an envelope without a visitorId parses to a meta with no visitorId key", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            meta: { entryUrl: "https://x.example/", browserName: "Chrome" },
          }),
          payload: "x",
        }),
      );

    const meta: NonNullable<(typeof result.frames)[0]["envelope"]["meta"]> =
      result.frames[0]!.envelope.meta!;

    expect("visitorId" in meta).toBe(false);
    expect(Object.keys(meta).sort()).toEqual(
      [
        "entryUrl",
        "browserName",
        "browserVersion",
        "osName",
        "deviceType",
        "viewportWidth",
        "viewportHeight",
      ].sort(),
    );
  });

  /*
   * The page's own app version (issue #6625), kept as the recorder keeps it
   * (toSessionReplayAppVersion): trimmed and cut to 64 characters, and
   * dropped - never an error - when it holds a control character or is no
   * string, so a hand-crafted POST cannot file a session under a version
   * nobody typed.
   */
  test("an app version is kept, trimmed and cut to 64 characters", () => {
    for (const [sent, kept] of [
      ["2.3.1", "2.3.1"],
      ["  2026.11.18-rc1+build.5 ", "2026.11.18-rc1+build.5"],
      ["7".repeat(90), "7".repeat(64)],
      ["1.0.0-β", "1.0.0-β"],
    ] as Array<[string, string]>) {
      const result: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          frameBuffer({
            envelope: baseEnvelope({
              meta: {
                entryUrl: "https://x.example/",
                browserName: "Chrome",
                appVersion: sent,
              },
            }),
            payload: "x",
          }),
        );

      expect(result.frames[0]!.envelope.meta?.appVersion).toBe(kept);
    }
  });

  test("an unusable app version is dropped, and nothing beside it is disturbed", () => {
    for (const appVersion of [
      "2.3.1\n<b>",
      "1\u0000",
      "\u0085",
      "",
      "   ",
      231,
      null,
      ["2.3.1"],
    ]) {
      const result: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          frameBuffer({
            envelope: baseEnvelope({
              meta: {
                entryUrl: "https://x.example/",
                browserName: "Chrome",
                appVersion: appVersion,
              },
            }),
            payload: "x",
          }),
        );

      const meta: NonNullable<(typeof result.frames)[0]["envelope"]["meta"]> =
        result.frames[0]!.envelope.meta!;

      expect("appVersion" in meta).toBe(false);
      expect(meta.entryUrl).toBe("https://x.example/");
      expect(meta.browserName).toBe("Chrome");
    }
  });

  test("clickCount / customEventCount are kept when sane and absent when garbled", () => {
    const sane: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            signals: { clickCount: 41, customEventCount: 0 },
          }),
          payload: "x",
        }),
      );

    expect(sane.frames[0]!.envelope.signals.clickCount).toBe(41);
    expect(sane.frames[0]!.envelope.signals.customEventCount).toBe(0);

    const garbled: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            signals: { clickCount: -3, customEventCount: "12" },
          }),
          payload: "x",
        }),
      );

    expect("clickCount" in garbled.frames[0]!.envelope.signals).toBe(false);
    expect("customEventCount" in garbled.frames[0]!.envelope.signals).toBe(
      false,
    );
  });

  /*
   * Issue #6443: the application's own signals, counted by name. The names
   * render on the session list and the envelope is attacker-controllable,
   * so each entry is held to what a recorder could have sent.
   */
  describe("customSignals", () => {
    function signalsOf(customSignals: JSONValue): JSONValue {
      const parsed: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          frameBuffer({
            envelope: baseEnvelope({
              signals: { errorCount: 1, customSignals },
            }),
            payload: "x",
          }),
        );

      return (parsed.frames[0]!.envelope.signals.customSignals ??
        null) as JSONValue;
    }

    test("keeps sane counts by name", () => {
      expect(
        signalsOf([
          { name: "Checkout error", count: 2, frustrationCount: 2 },
          { name: "  Help opened  ", count: 1, frustrationCount: 0 },
        ]),
      ).toEqual([
        { name: "Checkout error", count: 2, frustrationCount: 2 },
        { name: "Help opened", count: 1, frustrationCount: 0 },
      ]);
    });

    test("is absent from an older recorder's envelope, and when nothing usable is sent", () => {
      const older: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          frameBuffer({
            envelope: baseEnvelope({ signals: { errorCount: 1 } }),
            payload: "x",
          }),
        );

      expect("customSignals" in older.frames[0]!.envelope.signals).toBe(false);
      expect(signalsOf("Checkout error")).toBeNull();
      expect(signalsOf({ name: "Checkout error", count: 1 })).toBeNull();
      expect(signalsOf([])).toBeNull();
    });

    test("drops entries no recorder could have sent", () => {
      expect(
        signalsOf([
          null,
          "Checkout error",
          ["Checkout error", 1],
          { name: "", count: 1 },
          { name: "   ", count: 1 },
          { name: "x".repeat(41), count: 1 },
          { name: "Line\nbreak", count: 1 },
          { name: 7, count: 1 },
          { name: "No hits", count: 0, frustrationCount: 0 },
          { name: "Negative", count: -2 },
          { name: "Fraction", count: 1.5 },
          { name: "Text count", count: "3" },
          { name: "Kept", count: 1 },
        ]),
      ).toEqual([{ name: "Kept", count: 1, frustrationCount: 0 }]);
    });

    test("caps counts at what one chunk can hold, and frustration at the count", () => {
      expect(
        signalsOf([
          { name: "Flood", count: 1_000_000_000, frustrationCount: 9e15 },
          { name: "More frustrated than hit", count: 2, frustrationCount: 5 },
        ]),
      ).toEqual([
        { name: "Flood", count: 50, frustrationCount: 50 },
        { name: "More frustrated than hit", count: 2, frustrationCount: 2 },
      ]);
    });

    test("counts a name sent twice once, with its larger counts", () => {
      expect(
        signalsOf([
          { name: "Retry", count: 3, frustrationCount: 1 },
          { name: "Retry", count: 2, frustrationCount: 2 },
        ]),
      ).toEqual([{ name: "Retry", count: 3, frustrationCount: 2 }]);
    });

    test("keeps at most twenty names", () => {
      const many: Array<JSONValue> = [];

      for (let index: number = 0; index < 30; index++) {
        many.push({ name: `Signal ${index}`, count: 1, frustrationCount: 1 });
      }

      const kept: Array<{ name: string }> = signalsOf(many) as Array<{
        name: string;
      }>;

      expect(kept).toHaveLength(20);
      expect(kept[0]!.name).toBe("Signal 0");
      expect(kept[19]!.name).toBe("Signal 19");
    });
  });

  test("capabilities are filtered to the known list, deduplicated and canonically ordered", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            capabilities: [
              "web-vitals",
              "click-events",
              "web-vitals",
              "made-up-capability",
              42,
            ],
          }),
          payload: "x",
        }),
      );

    expect(result.frames[0]!.envelope.capabilities).toEqual([
      "click-events",
      "web-vitals",
    ]);

    for (const capability of result.frames[0]!.envelope.capabilities!) {
      expect(SESSION_REPLAY_RECORDER_CAPABILITIES).toContain(capability);
    }
  });

  test("rn-view-tree capabilities survive in the canonical mobile order", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            recorderKind: "rn-view-tree",
            capabilities: [
              "js-errors",
              "mobile-touch-events",
              "custom-events",
              "mobile-view-tree",
              "traits",
              "tags",
              "visibility",
              "visitor-id",
              "route-events",
            ],
          }),
          payload: "x",
        }),
      );

    expect(result.frames[0]!.envelope.capabilities).toEqual(
      SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES,
    );
  });

  test("mobile capability filtering drops arbitrary and web-only claims, trims entries and deduplicates", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            recorderKind: "rn-view-tree",
            capabilities: [
              " route-events ",
              "web-vitals",
              "mobile-view-tree",
              "mobile-view-tree",
              "mousemove-50ms",
              "attacker-controlled-capability",
              17,
              null,
            ],
          }),
          payload: "x",
        }),
      );

    expect(result.frames[0]!.envelope.capabilities).toEqual([
      "mobile-view-tree",
      "route-events",
    ]);
  });

  test("a mobile frame with only unknown or DOM-only capabilities stores no capabilities field", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            recorderKind: "rn-view-tree",
            capabilities: ["click-events", "web-vitals", "made-up-capability"],
          }),
          payload: "x",
        }),
      );

    expect("capabilities" in result.frames[0]!.envelope).toBe(false);
  });

  test("DOM frames retain web capabilities and cannot claim mobile-only capture", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            recorderKind: "dom",
            capabilities: [
              "mobile-view-tree",
              "web-vitals",
              "click-events",
              "mobile-touch-events",
            ],
          }),
          payload: "x",
        }),
      );

    expect(result.frames[0]!.envelope.capabilities).toEqual([
      "click-events",
      "web-vitals",
    ]);
  });

  test("an unknown recorderKind keeps the legacy DOM fallback and web capability vocabulary", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer({
          envelope: baseEnvelope({
            recorderKind: "future-recorder-kind",
            capabilities: ["mobile-view-tree", "click-events"],
          }),
          payload: "x",
        }),
      );

    expect(result.frames[0]!.envelope.recorderKind).toBe("dom");
    expect(result.frames[0]!.envelope.capabilities).toEqual(["click-events"]);
  });

  test("each concatenated frame is filtered against its own recorder kind", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        concatFrames([
          {
            envelope: baseEnvelope({
              chunkIndex: 0,
              recorderKind: "dom",
              capabilities: ["click-events", "mobile-view-tree"],
            }),
            payload: "web",
          },
          {
            envelope: baseEnvelope({
              chunkIndex: 1,
              recorderKind: "rn-view-tree",
              capabilities: ["click-events", "mobile-view-tree"],
            }),
            payload: "mobile",
          },
        ]),
      );

    expect(result.frames[0]!.envelope.capabilities).toEqual(["click-events"]);
    expect(result.frames[1]!.envelope.capabilities).toEqual([
      "mobile-view-tree",
    ]);
  });

  test("an empty or non-array capabilities field is simply absent", () => {
    for (const capabilities of [[], "click-events", {}]) {
      const result: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          frameBuffer({
            envelope: baseEnvelope({
              capabilities: capabilities as Array<string>,
            }),
            payload: "x",
          }),
        );

      expect("capabilities" in result.frames[0]!.envelope).toBe(false);
    }
  });
});

/*
 * Recorders now write each envelope line through SessionReplayWireEncoding,
 * so a customer's web application firewall does not read the chunk as a
 * smuggled HTTP request (CRS rule 921110): `%`, `&` and `http/` go out as
 * JSON escapes, and a space precedes the newline. The parser was not
 * changed for it - JSON.parse already reads both - and these tests keep it
 * that way: an escaped frame and a plain one mean exactly the same thing.
 */
describe("SessionReplayEnvelopeParser.parse — the firewall-safe frame encoding", () => {
  function encodedFrameBuffer(frame: Frame): Buffer {
    const payloadBuf: Buffer = Buffer.from(frame.payload, "utf-8");
    const envelope: JSONObject = {
      ...frame.envelope,
      payloadBytes: payloadBuf.length,
    };

    return Buffer.concat([
      Buffer.from(
        SessionReplayWireEncoding.encodeEnvelopeLine(envelope),
        "utf-8",
      ),
      payloadBuf,
    ]);
  }

  const hostile: JSONObject = baseEnvelope({
    url: "https://shop.example.com/search/gadget+case%20x%0Ay?a=REDACTED&b=REDACTED",
    routes: [
      "https://shop.example.com/widget%20list",
      "https://shop.example.com/",
    ],
    fidelityNotices: ["50%&more"],
    meta: {
      entryUrl: "https://shop.example.com/%E6%97%A5%E6%9C%AC",
      browserName: "Chrome",
      browserVersion: "140",
      osName: "macOS",
      deviceType: "desktop",
      viewportWidth: 1440,
      viewportHeight: 900,
      identifiedUserRef: "bridget&co",
      identifiedUserTraits: {
        name: "Bridget Jones",
        note: "GET /v1/users HTTP/1.1 & 50%",
      },
      tags: { plan: "Budget & Co" },
    },
  });

  test("an escaped envelope parses to exactly what the plain one does", () => {
    const plain: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(frameBuffer({ envelope: hostile, payload: "[]" }));
    const encoded: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(encodedFrameBuffer({ envelope: hostile, payload: "[]" }));

    expect(encoded.frames[0]!.envelope).toEqual(plain.frames[0]!.envelope);
    expect(encoded.frames[0]!.envelope.url).toBe(hostile["url"]);
    expect(encoded.frames[0]!.envelope.meta?.identifiedUserTraits).toEqual({
      name: "Bridget Jones",
      note: "GET /v1/users HTTP/1.1 & 50%",
    });
  });

  test("the escapes really are on the wire, and the space before the newline", () => {
    const body: Buffer = encodedFrameBuffer({
      envelope: hostile,
      payload: "[]",
    });
    const newline: number = body.indexOf(0x0a);
    const line: string = body.subarray(0, newline).toString("utf-8");

    expect(line).not.toMatch(/[%&]|http\//i);
    expect(body[newline - 1]).toBe(0x20);
  });

  test("several escaped frames back to back keep their payloads byte for byte", () => {
    const payloads: Array<string> = [
      '[{"text":"50\\u0025 off \\u0026 more HTTP\\/1.1"}]',
      "",
      "[1,2,3]",
    ];

    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        Buffer.concat(
          payloads.map((payload: string, index: number): Buffer => {
            return encodedFrameBuffer({
              envelope: { ...hostile, chunkIndex: index },
              payload: payload,
            });
          }),
        ),
      );

    expect(result.frames).toHaveLength(3);

    result.frames.forEach(
      (frame: (typeof result.frames)[0], index: number): void => {
        expect(frame.envelope.chunkIndex).toBe(index);
        expect(frame.payload.toString("utf-8")).toBe(payloads[index]);
      },
    );

    /* And the identity payload still decodes to the text the page showed. */
    expect(JSON.parse(result.frames[0]!.payload.toString("utf-8"))).toEqual([
      { text: "50% off & more HTTP/1.1" },
    ]);
  });

  test("a body mixing an old recorder's frame with a new one parses both", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        Buffer.concat([
          frameBuffer({
            envelope: { ...hostile, chunkIndex: 0 },
            payload: "old",
          }),
          encodedFrameBuffer({
            envelope: { ...hostile, chunkIndex: 1 },
            payload: "new",
          }),
        ]),
      );

    expect(result.frames[0]!.envelope).toEqual({
      ...result.frames[1]!.envelope,
      chunkIndex: 0,
      payloadBytes: 3,
    });
    expect(result.frames[1]!.payload.toString("utf-8")).toBe("new");
  });

  test("the raw frame view is the escaped line verbatim, for byte-exact restaging", () => {
    const body: Buffer = encodedFrameBuffer({
      envelope: hostile,
      payload: "[]",
    });

    expect(Buffer.compare(parseValid(body).frames[0]!.raw, body)).toBe(0);
  });

  test("the 8 KiB envelope ceiling counts the escaped line, space included", () => {
    /*
     * The recorder measures the same line (and stops at 7 KiB); pin where
     * the parser's edge is so the two cannot drift apart unnoticed.
     */
    const lineOfLength: (bytes: number) => Buffer = (bytes: number): Buffer => {
      const bare: string = SessionReplayWireEncoding.encodeEnvelopeLine({
        ...baseEnvelope(),
        payloadBytes: 0,
        pad: "",
      });
      const padding: number = bytes - Buffer.byteLength(bare, "utf-8");

      return Buffer.from(
        SessionReplayWireEncoding.encodeEnvelopeLine({
          ...baseEnvelope(),
          payloadBytes: 0,
          pad: "x".repeat(padding),
        }),
        "utf-8",
      );
    };

    /* 8192 bytes of JSON-and-space, then the newline: the largest allowed. */
    const largest: Buffer = lineOfLength(8 * 1024 + 1);
    expect(largest.indexOf(0x0a)).toBe(8 * 1024);
    expect(parseValid(largest).frames).toHaveLength(1);

    const tooLarge: Buffer = lineOfLength(8 * 1024 + 2);
    expect(
      parseError(Buffer.concat([tooLarge, Buffer.from("x".repeat(64))])),
    ).toBe(SessionReplayEnvelopeError.EnvelopeTooLarge);
  });
});

/*
 * A chunk placed past where any session reaches (#12594). Offsets are
 * measured from the session's start, and a session runs at most 4 hours.
 * Past MAX_SESSION_REPLAY_CHUNK_OFFSET_MS no row can say what a frame
 * claims: an Int32 offset column wraps, a DateTime64(9) chunk time
 * overflows and fails the insert that carries it, and the start offset
 * drags the session's start back with it. The frame is left out, alone.
 */
describe("SessionReplayEnvelopeParser.parse — a chunk past where any session reaches", () => {
  const BOUND: number = MAX_SESSION_REPLAY_CHUNK_OFFSET_MS;

  // The last whole second a DateTime64(9) holds: 2262-04-11 23:47:16 UTC.
  const DATE_TIME64_9_LAST_SECOND_UNIX_MS: number = Date.UTC(
    2262,
    3,
    11,
    23,
    47,
    16,
  );

  const OFFSET_FIELDS: Array<string> = [
    "chunkStartOffsetMs",
    "chunkEndOffsetMs",
  ];

  // A healthy frame of the session, and one with an offset of `value`.
  function chunk(chunkIndex: number, offsets: JSONObject = {}): Frame {
    return {
      envelope: baseEnvelope({
        chunkIndex: chunkIndex,
        chunkStartOffsetMs: chunkIndex * 15_000,
        chunkEndOffsetMs: chunkIndex * 15_000 + 15_000,
        ...offsets,
      }),
      payload: `payload-${chunkIndex}`,
    };
  }

  function chunkIndexesOf(
    frames: Array<ParsedSessionReplayFrame>,
  ): Array<number> {
    return frames.map((frame: ParsedSessionReplayFrame): number => {
      return frame.envelope.chunkIndex;
    });
  }

  test("the bound is the longest a session runs plus the offline-queue bound: 3 days 4 hours", () => {
    expect(BOUND).toBe(
      SESSION_REPLAY_MAX_SESSION_MS + SESSION_REPLAY_MAX_OFFLINE_DELAY_MS,
    );
    expect(BOUND).toBe(273_600_000);
  });

  test("everything the bound lets through fits the columns it lands in", () => {
    // The offset columns are Int32.
    expect(BOUND).toBeLessThan(2 ** 31 - 1);

    /*
     * Ingest clamps a session's start to no later than it received the
     * chunk, so the latest a kept chunk can be dated is now plus the bound:
     * centuries inside DateTime64(9).
     */
    expect(Date.now() + BOUND).toBeLessThan(DATE_TIME64_9_LAST_SECOND_UNIX_MS);
  });

  test("an offset at the bound is kept, as the start and as the end", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        concatFrames([
          chunk(0, { chunkStartOffsetMs: BOUND, chunkEndOffsetMs: BOUND }),
          chunk(1, { chunkStartOffsetMs: 0, chunkEndOffsetMs: BOUND }),
        ]),
      );

    expect(chunkIndexesOf(result.frames)).toEqual([0, 1]);
    expect(result.refusedFrames).toEqual([]);
    expect(result.frames[0]!.envelope.chunkStartOffsetMs).toBe(BOUND);
    expect(result.frames[0]!.envelope.chunkEndOffsetMs).toBe(BOUND);
  });

  const PAST_THE_BOUND: Array<[string, number]> = [
    ["one millisecond past the bound", BOUND + 1],
    ["half a millisecond past it", BOUND + 0.5],
    ["2^31, which an Int32 column wraps to -2147483648", 2 ** 31],
    [
      "one that dates a chunk of a session started now past what DateTime64(9) holds",
      DATE_TIME64_9_LAST_SECOND_UNIX_MS - Date.now() + 1000,
    ],
    ["7,430,000,000,000, stored as -293422080", 7_430_000_000_000],
    ["Number.MAX_SAFE_INTEGER", Number.MAX_SAFE_INTEGER],
    ["1e21, which JSON writes with an exponent", 1e21],
    ["8.64e15, past which a Date is Invalid", 8.64e15 + 1],
    ["1e300", 1e300],
  ];

  test.each(PAST_THE_BOUND)(
    "%s: the frame alone is left out, as the start or as the end",
    (_label: string, value: number) => {
      for (const field of OFFSET_FIELDS) {
        const result: Extract<SessionReplayParseResult, { isValid: true }> =
          parseValid(
            concatFrames([chunk(0), chunk(1, { [field]: value }), chunk(2)]),
          );

        expect(chunkIndexesOf(result.frames)).toEqual([0, 2]);
        expect(result.refusedFrames).toEqual([
          {
            reason: SessionReplayEnvelopeError.ChunkOffsetOutOfBounds,
            sessionId: "session-1",
            tabId: "tab-1",
            chunkIndex: 1,
          },
        ]);
      }
    },
  );

  test("Infinity, what JSON reads 1e400 as, is past the bound too", () => {
    for (const field of OFFSET_FIELDS) {
      // JSON.stringify writes Infinity as null, so the literal goes in by hand.
      const line: string = JSON.stringify(
        baseEnvelope({ chunkIndex: 1, payloadBytes: 1, [field]: 7 }),
      ).replace(`"${field}":7`, `"${field}":1e400`);

      expect(line).toContain("1e400");

      const result: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          Buffer.concat([
            frameBuffer(chunk(0)),
            Buffer.from(`${line}\nx`, "utf-8"),
          ]),
        );

      expect(chunkIndexesOf(result.frames)).toEqual([0]);
      expect(result.refusedFrames).toHaveLength(1);
      expect(result.refusedFrames[0]!.chunkIndex).toBe(1);
    }
  });

  test("the frames kept keep their own bytes and order, and only their payload is counted", () => {
    const kept: Array<Frame> = [chunk(0), chunk(2), chunk(3)];
    const refused: Frame = chunk(1, { chunkEndOffsetMs: 2 ** 31 });

    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(concatFrames([kept[0]!, refused, kept[1]!, kept[2]!]));

    /*
     * What the route stages for a request with a frame refused: the kept
     * frames' bytes, back to back, which parse again to exactly them.
     */
    const restaged: Buffer = Buffer.concat(
      result.frames.map((frame: ParsedSessionReplayFrame): Uint8Array => {
        return new Uint8Array(frame.raw);
      }),
    );

    expect(restaged.equals(concatFrames(kept))).toBe(true);
    expect(chunkIndexesOf(parseValid(restaged).frames)).toEqual([0, 2, 3]);
    expect(parseValid(restaged).refusedFrames).toEqual([]);

    expect(result.totalPayloadBytes).toBe(
      "payload-0".length + "payload-2".length + "payload-3".length,
    );
  });

  test("a refused frame is reported by its own session, tab and index", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        concatFrames([
          chunk(4),
          {
            envelope: baseEnvelope({
              sessionId: "session-2",
              tabId: "tab-9",
              chunkIndex: 7,
              chunkStartOffsetMs: BOUND + 1,
            }),
            payload: "x",
          },
        ]),
      );

    expect(result.refusedFrames).toEqual([
      {
        reason: SessionReplayEnvelopeError.ChunkOffsetOutOfBounds,
        sessionId: "session-2",
        tabId: "tab-9",
        chunkIndex: 7,
      },
    ]);
  });

  test("a body whose every frame is past the bound is refused as ChunkOffsetOutOfBounds", () => {
    expect(
      parseError(
        concatFrames([
          chunk(0, { chunkEndOffsetMs: BOUND + 1 }),
          chunk(1, { chunkStartOffsetMs: 7_430_000_000_000 }),
        ]),
      ),
    ).toBe(SessionReplayEnvelopeError.ChunkOffsetOutOfBounds);

    const single: SessionReplayParseResult = SessionReplayEnvelopeParser.parse(
      frameBuffer(chunk(0, { chunkEndOffsetMs: Number.MAX_SAFE_INTEGER })),
      APP_ID,
    );

    expect(single.isValid).toBe(false);

    if (!single.isValid) {
      expect(single.error).toBe(
        SessionReplayEnvelopeError.ChunkOffsetOutOfBounds,
      );
      expect(single.message).toContain(String(BOUND));
    }
  });

  test("a refused frame counts toward the frames a request may carry", () => {
    // 8 frames are allowed; the 9th is one too many whatever became of the 8.
    const frames: Array<Frame> = [];

    for (let i: number = 0; i < 8; i++) {
      frames.push(chunk(i, { chunkEndOffsetMs: BOUND + 1 }));
    }

    frames.push(chunk(8));

    expect(parseError(concatFrames(frames))).toBe(
      SessionReplayEnvelopeError.TooManyFrames,
    );
  });

  test("a chunk that ends before it starts is kept: a clock stepped back mid-chunk sends one", () => {
    const result: Extract<SessionReplayParseResult, { isValid: true }> =
      parseValid(
        frameBuffer(
          chunk(0, { chunkStartOffsetMs: 90_000, chunkEndOffsetMs: 60_000 }),
        ),
      );

    expect(result.refusedFrames).toEqual([]);
    expect(result.frames[0]!.envelope.chunkStartOffsetMs).toBe(90_000);
    expect(result.frames[0]!.envelope.chunkEndOffsetMs).toBe(60_000);
  });

  test("an offset that is not a usable number still reads as 0, and the frame is kept", () => {
    for (const unusable of [-5, -1e300, 2.5, "100", null, true]) {
      const result: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(
          frameBuffer(
            chunk(0, {
              chunkStartOffsetMs: unusable as JSONValue,
              chunkEndOffsetMs: unusable as JSONValue,
            }),
          ),
        );

      expect(result.refusedFrames).toEqual([]);
      expect(result.frames[0]!.envelope.chunkStartOffsetMs).toBe(0);
      expect(result.frames[0]!.envelope.chunkEndOffsetMs).toBe(0);
    }

    // baseEnvelope sends no offsets at all.
    expect(
      parseValid(frameBuffer({ envelope: baseEnvelope(), payload: "x" }))
        .frames[0]!.envelope.chunkEndOffsetMs,
    ).toBe(0);
  });

  test("a body with a frame for another application is refused whole, offsets or not", () => {
    expect(
      parseError(
        concatFrames([
          chunk(0, { chunkEndOffsetMs: BOUND + 1 }),
          {
            envelope: baseEnvelope({
              chunkIndex: 1,
              appIdentifier: "some-other-app",
            }),
            payload: "x",
          },
        ]),
      ),
    ).toBe(SessionReplayEnvelopeError.AppIdentifierMismatch);
  });

  test("a malformed frame is still refused as malformed before its offsets are read", () => {
    expect(
      parseError(frameBuffer(chunk(-1, { chunkEndOffsetMs: BOUND + 1 }))),
    ).toBe(SessionReplayEnvelopeError.ChunkIndexMalformed);
  });
});

/*
 * A count no column holds (#12594). Every count the envelope carries lands
 * in an Int32 column: past 2^31 - 1 it wrapped, and from 1e21 up JSON
 * wrote it as "1e+21", which ClickHouse refuses to read as an integer, so
 * the insert carrying the row failed. A count past the bound is held at it,
 * as the per-chunk caps hold theirs.
 */
describe("SessionReplayEnvelopeParser.parse — a count no column holds", () => {
  const LARGEST: number = MAX_SESSION_REPLAY_ENVELOPE_COUNT;

  function countsOf(count: number): JSONObject {
    return baseEnvelope({
      eventCount: count,
      schemaVersion: count,
      droppedEvents: count,
      flushFailures: count,
      signals: {
        errorCount: count,
        rageClickCount: count,
        deadClickCount: count,
        errorClickCount: count,
        refreshRageCount: count,
        routeCount: count,
        clickCount: count,
        customEventCount: count,
      },
      meta: { viewportWidth: count, viewportHeight: count },
      snapshotPart: { index: 0, total: count },
    });
  }

  function expectEveryCount(
    envelope: SessionReplayChunkEnvelope,
    count: number,
  ): void {
    expect(envelope.eventCount).toBe(count);
    expect(envelope.schemaVersion).toBe(count);
    expect(envelope.droppedEvents).toBe(count);
    expect(envelope.flushFailures).toBe(count);
    expect(envelope.signals.errorCount).toBe(count);
    expect(envelope.signals.rageClickCount).toBe(count);
    expect(envelope.signals.deadClickCount).toBe(count);
    expect(envelope.signals.errorClickCount).toBe(count);
    expect(envelope.signals.refreshRageCount).toBe(count);
    expect(envelope.signals.routeCount).toBe(count);
    expect(envelope.signals.clickCount).toBe(count);
    expect(envelope.signals.customEventCount).toBe(count);
    expect(envelope.meta?.viewportWidth).toBe(count);
    expect(envelope.meta?.viewportHeight).toBe(count);
    expect(envelope.snapshotPart).toEqual({ index: 0, total: count });
  }

  test("the bound is the largest an Int32 holds", () => {
    expect(LARGEST).toBe(2 ** 31 - 1);
  });

  test("a count at the bound is kept as sent", () => {
    expectEveryCount(
      parseValid(frameBuffer({ envelope: countsOf(LARGEST), payload: "x" }))
        .frames[0]!.envelope,
      LARGEST,
    );
  });

  test.each([
    ["2^31", 2 ** 31],
    ["7,430,000,000,000", 7_430_000_000_000],
    ["Number.MAX_SAFE_INTEGER", Number.MAX_SAFE_INTEGER],
    ["1e21", 1e21],
    ["1e300", 1e300],
  ])(
    "%s is held at the bound, and the frame kept",
    (_label: string, count: number) => {
      const result: Extract<SessionReplayParseResult, { isValid: true }> =
        parseValid(frameBuffer({ envelope: countsOf(count), payload: "x" }));

      expect(result.refusedFrames).toEqual([]);
      expectEveryCount(result.frames[0]!.envelope, LARGEST);
    },
  );

  test("a garbled count still reads as 0, or as absent where absence is a value", () => {
    const envelope: SessionReplayChunkEnvelope = parseValid(
      frameBuffer({ envelope: countsOf(-1), payload: "x" }),
    ).frames[0]!.envelope;

    expect(envelope.eventCount).toBe(0);
    expect(envelope.signals.errorCount).toBe(0);
    expect(envelope.meta?.viewportWidth).toBe(0);
    expect("clickCount" in envelope.signals).toBe(false);
    expect("customEventCount" in envelope.signals).toBe(false);
    expect(envelope.snapshotPart).toBeUndefined();
  });
});
