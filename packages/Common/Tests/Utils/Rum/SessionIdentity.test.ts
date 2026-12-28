import { SESSION_REPLAY_MAX_OFFLINE_DELAY_MS } from "../../../Types/Rum/SessionReplay";
import SessionIdentity, {
  SessionIdentifyDecision,
  SessionRotationReason,
  StoredSessionState,
} from "../../../Utils/Rum/SessionIdentity";
import SessionReplayIngestBounds, {
  STORABLE_DATE_TIME64_MAX_UNIX_MS,
  STORABLE_DATE_TIME64_MIN_UNIX_MS,
} from "../../../Utils/Rum/SessionReplayIngestBounds";
import OneUptimeDate from "../../../Types/Date";

const NOW: number = 1_700_000_000_000;
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

const makeState: (
  overrides?: Partial<StoredSessionState>,
) => StoredSessionState = (
  overrides?: Partial<StoredSessionState>,
): StoredSessionState => {
  return {
    sessionId: "3f1a9c7e5b2d4801f6a3c9e7b1d5028f",
    sessionStartUnixMs: NOW - 5 * MINUTE,
    lastActivityUnixMs: NOW - MINUTE,
    ...overrides,
  };
};

describe("SessionIdentity", () => {
  /*
   * #4206: what identify() does to the session it is called in. The
   * comparison must agree with how the server keys a reference (trimmed,
   * case kept), or one person could split a session or two could share one.
   */
  describe("isSameUserRef", () => {
    test("compares trimmed, as the server keys a reference", () => {
      expect(SessionIdentity.isSameUserRef("user-42", "user-42")).toBe(true);
      expect(SessionIdentity.isSameUserRef(" user-42 ", "user-42")).toBe(true);
      expect(SessionIdentity.isSameUserRef("user-42", "user-7")).toBe(false);
    });

    test("never folds case: U-1000 and u-1000 may be two customers", () => {
      expect(SessionIdentity.isSameUserRef("U-1000", "u-1000")).toBe(false);
    });
  });

  describe("decideIdentify", () => {
    test("an anonymous session is attached to the user", () => {
      expect(SessionIdentity.decideIdentify(null, "user-42")).toBe(
        SessionIdentifyDecision.Attach,
      );
      expect(SessionIdentity.decideIdentify("   ", "user-42")).toBe(
        SessionIdentifyDecision.Attach,
      );
    });

    test("the same user changes nothing", () => {
      expect(SessionIdentity.decideIdentify("user-42", " user-42")).toBe(
        SessionIdentifyDecision.Same,
      );
    });

    test("a different user starts a session of their own", () => {
      expect(SessionIdentity.decideIdentify("user-42", "user-7")).toBe(
        SessionIdentifyDecision.SwitchUser,
      );
      expect(SessionIdentity.decideIdentify("U-1000", "u-1000")).toBe(
        SessionIdentifyDecision.SwitchUser,
      );
    });

    test("the rotation it causes has a reason of its own", () => {
      expect(SessionRotationReason.IdentityChange).toBe("identity-change");
    });
  });

  describe("shouldRotateSession", () => {
    it("rotates when there is no stored session", () => {
      const decision: ReturnType<typeof SessionIdentity.shouldRotateSession> =
        SessionIdentity.shouldRotateSession(null, NOW);

      expect(decision.shouldRotate).toBe(true);
      expect(decision.reason).toBe(SessionRotationReason.New);
    });

    it("keeps an active session", () => {
      expect(
        SessionIdentity.shouldRotateSession(makeState(), NOW).shouldRotate,
      ).toBe(false);
    });

    it("rotates after the idle window elapses", () => {
      /*
       * A single "session" that spans a lunch break is not a session, and
       * stitching one produces a recording with a 40-minute dead zone.
       */
      const state: StoredSessionState = makeState({
        sessionStartUnixMs: NOW - 40 * MINUTE,
        lastActivityUnixMs: NOW - 31 * MINUTE,
      });

      const decision: ReturnType<typeof SessionIdentity.shouldRotateSession> =
        SessionIdentity.shouldRotateSession(state, NOW);

      expect(decision.shouldRotate).toBe(true);
      expect(decision.reason).toBe(SessionRotationReason.Idle);
    });

    it("does not rotate one millisecond before the idle boundary", () => {
      const state: StoredSessionState = makeState({
        sessionStartUnixMs: NOW - 40 * MINUTE,
        lastActivityUnixMs: NOW - (30 * MINUTE - 1),
      });

      expect(SessionIdentity.shouldRotateSession(state, NOW).shouldRotate).toBe(
        false,
      );
    });

    it("rotates exactly at the idle boundary", () => {
      const state: StoredSessionState = makeState({
        sessionStartUnixMs: NOW - 40 * MINUTE,
        lastActivityUnixMs: NOW - 30 * MINUTE,
      });

      expect(SessionIdentity.shouldRotateSession(state, NOW).reason).toBe(
        SessionRotationReason.Idle,
      );
    });

    it("rotates at the absolute duration cap even while still active", () => {
      /*
       * A tab left open for days would otherwise accumulate an unbounded
       * chunk sequence under a single sort-key prefix.
       */
      const state: StoredSessionState = makeState({
        sessionStartUnixMs: NOW - 5 * HOUR,
        lastActivityUnixMs: NOW - 1000,
      });

      const decision: ReturnType<typeof SessionIdentity.shouldRotateSession> =
        SessionIdentity.shouldRotateSession(state, NOW);

      expect(decision.shouldRotate).toBe(true);
      expect(decision.reason).toBe(SessionRotationReason.DurationCap);
    });

    it("prefers the idle reason when both conditions hold", () => {
      const state: StoredSessionState = makeState({
        sessionStartUnixMs: NOW - 5 * HOUR,
        lastActivityUnixMs: NOW - 2 * HOUR,
      });

      expect(SessionIdentity.shouldRotateSession(state, NOW).reason).toBe(
        SessionRotationReason.Idle,
      );
    });

    it("rotates on corrupt stored state rather than trusting it", () => {
      /*
       * Trusting inconsistent state can attribute one user's chunks to
       * another user's session id. A fresh session loses a little context;
       * a mis-attributed session is a privacy incident.
       */
      const corruptStates: Array<StoredSessionState> = [
        makeState({ sessionId: "" }),
        makeState({ sessionStartUnixMs: Number.NaN }),
        makeState({ lastActivityUnixMs: Number.NaN }),
        makeState({ sessionStartUnixMs: 0 }),
        makeState({ lastActivityUnixMs: -1 }),
        /* Activity before the session started. */
        makeState({
          sessionStartUnixMs: NOW - MINUTE,
          lastActivityUnixMs: NOW - 10 * MINUTE,
        }),
        /* Stamped far in the future: clock jump or tampering. */
        makeState({ sessionStartUnixMs: NOW + HOUR }),
      ];

      for (const state of corruptStates) {
        const decision: ReturnType<typeof SessionIdentity.shouldRotateSession> =
          SessionIdentity.shouldRotateSession(state, NOW);

        expect(decision.shouldRotate).toBe(true);
        expect(decision.reason).toBe(SessionRotationReason.Corrupt);
      }
    });

    it("tolerates small forward skew from a corrected device clock", () => {
      const state: StoredSessionState = makeState({
        sessionStartUnixMs: NOW + 30 * 1000,
        lastActivityUnixMs: NOW + 30 * 1000,
      });

      expect(SessionIdentity.shouldRotateSession(state, NOW).shouldRotate).toBe(
        false,
      );
    });
  });

  /*
   * #4207: activity that comes after the session already went idle is the
   * first thing of the NEXT session. Written through to the old record it
   * revived the expired session, with the whole absence inside it.
   */
  describe("isActivityAfterIdleExpiry", () => {
    it("is true for activity a full idle window after the last", () => {
      expect(
        SessionIdentity.isActivityAfterIdleExpiry(
          makeState({ lastActivityUnixMs: NOW - 30 * MINUTE }),
          NOW,
        ),
      ).toBe(true);
    });

    it("is true for activity after a night away", () => {
      expect(
        SessionIdentity.isActivityAfterIdleExpiry(
          makeState({ lastActivityUnixMs: NOW - 9 * HOUR }),
          NOW,
        ),
      ).toBe(true);
    });

    it("is false one millisecond inside the idle window", () => {
      expect(
        SessionIdentity.isActivityAfterIdleExpiry(
          makeState({ lastActivityUnixMs: NOW - (30 * MINUTE - 1) }),
          NOW,
        ),
      ).toBe(false);
    });

    it("is false for activity while the session is live", () => {
      expect(SessionIdentity.isActivityAfterIdleExpiry(makeState(), NOW)).toBe(
        false,
      );
    });

    it("is false for activity older than the stored activity", () => {
      expect(
        SessionIdentity.isActivityAfterIdleExpiry(
          makeState({ lastActivityUnixMs: NOW }),
          NOW - HOUR,
        ),
      ).toBe(false);
    });

    it("is false with no stored session: nothing has expired", () => {
      expect(SessionIdentity.isActivityAfterIdleExpiry(null, NOW)).toBe(false);
    });

    it("is false for timestamps that are not numbers", () => {
      expect(
        SessionIdentity.isActivityAfterIdleExpiry(makeState(), Number.NaN),
      ).toBe(false);
      expect(
        SessionIdentity.isActivityAfterIdleExpiry(
          makeState({ lastActivityUnixMs: Number.NaN }),
          NOW,
        ),
      ).toBe(false);
    });

    it("agrees with shouldRotateSession on where the idle window ends", () => {
      for (const awayMs of [
        29 * MINUTE,
        30 * MINUTE - 1,
        30 * MINUTE,
        30 * MINUTE + 1,
        2 * HOUR,
      ]) {
        const state: StoredSessionState = makeState({
          sessionStartUnixMs: NOW - awayMs - MINUTE,
          lastActivityUnixMs: NOW - awayMs,
        });

        expect(SessionIdentity.isActivityAfterIdleExpiry(state, NOW)).toBe(
          SessionIdentity.shouldRotateSession(state, NOW).reason ===
            SessionRotationReason.Idle,
        );
      }
    });

    it("honours a custom idle window", () => {
      const state: StoredSessionState = makeState({
        lastActivityUnixMs: NOW - 10 * MINUTE,
      });

      expect(
        SessionIdentity.isActivityAfterIdleExpiry(state, NOW, 5 * MINUTE),
      ).toBe(true);
      expect(
        SessionIdentity.isActivityAfterIdleExpiry(state, NOW, 15 * MINUTE),
      ).toBe(false);
    });
  });

  describe("clampSessionStart", () => {
    it("passes through a sane client timestamp", () => {
      expect(
        SessionReplayIngestBounds.clampSessionStart(NOW - MINUTE, NOW),
      ).toBe(NOW - MINUTE);
    });

    it("clamps a future client clock to the server clock", () => {
      /*
       * The clamped value lands in the partition key and the TTL
       * expression. A device clock set to 2035 would otherwise create a
       * partition that never expires.
       */
      const yearAhead: number = NOW + 365 * 24 * HOUR;

      expect(SessionReplayIngestBounds.clampSessionStart(yearAhead, NOW)).toBe(
        NOW,
      );
    });

    it("clamps an ancient client clock forward to the acceptance window", () => {
      /*
       * A device clock set to 2015 would otherwise produce a row whose
       * retentionDate is already past, deleting it on arrival.
       */
      const decadeAgo: number = NOW - 10 * 365 * 24 * HOUR;

      expect(SessionReplayIngestBounds.clampSessionStart(decadeAgo, NOW)).toBe(
        NOW - 4 * HOUR,
      );
    });

    it("falls back to the server clock for non-finite input", () => {
      expect(SessionReplayIngestBounds.clampSessionStart(Number.NaN, NOW)).toBe(
        NOW,
      );
    });

    it("always returns a value inside the acceptance window", () => {
      const inputs: Array<number> = [
        0,
        -1,
        NOW,
        NOW - HOUR,
        NOW + HOUR,
        Number.MAX_SAFE_INTEGER,
        Number.MIN_SAFE_INTEGER,
      ];

      for (const input of inputs) {
        const clamped: number = SessionReplayIngestBounds.clampSessionStart(
          input,
          NOW,
        );

        expect(clamped).toBeLessThanOrEqual(NOW);
        expect(clamped).toBeGreaterThanOrEqual(NOW - 4 * HOUR);
      }
    });
  });

  /*
   * Offline mode: how long a chunk sat in the device's queue, which ingest
   * uses to keep a recording uploaded late on its real timeline.
   */
  describe("getClientQueueDelayMs", () => {
    it("is send time minus the chunk's end, on the device clock", () => {
      expect(
        SessionReplayIngestBounds.getClientQueueDelayMs({
          sessionStartUnixMs: NOW,
          chunkEndOffsetMs: 15_000,
          clientSendUnixMs: NOW + 15_000 + 6 * HOUR,
        }),
      ).toBe(6 * HOUR);
    });

    it("is the same however wrong the device clock is", () => {
      for (const clockErrorMs of [-3 * HOUR, 0, 90 * MINUTE, 400 * 24 * HOUR]) {
        expect(
          SessionReplayIngestBounds.getClientQueueDelayMs({
            sessionStartUnixMs: NOW + clockErrorMs,
            chunkEndOffsetMs: 15_000,
            clientSendUnixMs: NOW + clockErrorMs + 15_000 + 2 * HOUR,
          }),
        ).toBe(2 * HOUR);
      }
    });

    it("is zero for a chunk sent as it closed", () => {
      expect(
        SessionReplayIngestBounds.getClientQueueDelayMs({
          sessionStartUnixMs: NOW,
          chunkEndOffsetMs: 15_000,
          clientSendUnixMs: NOW + 15_000,
        }),
      ).toBe(0);
    });

    it("is zero when the send stamp is before the chunk ended", () => {
      /* An older recorder stamped the send time when the chunk closed. */
      expect(
        SessionReplayIngestBounds.getClientQueueDelayMs({
          sessionStartUnixMs: NOW,
          chunkEndOffsetMs: 4 * HOUR,
          clientSendUnixMs: NOW + 15_000,
        }),
      ).toBe(0);
    });

    it("never believes more than a recorder may hold a chunk", () => {
      expect(
        SessionReplayIngestBounds.getClientQueueDelayMs({
          sessionStartUnixMs: NOW,
          chunkEndOffsetMs: 0,
          clientSendUnixMs: NOW + 90 * 24 * HOUR,
        }),
      ).toBe(SESSION_REPLAY_MAX_OFFLINE_DELAY_MS);
    });

    it("is zero for missing or non-finite stamps", () => {
      const cases: Array<{
        sessionStartUnixMs: number;
        chunkEndOffsetMs: number;
        clientSendUnixMs: number;
      }> = [
        { sessionStartUnixMs: 0, chunkEndOffsetMs: 0, clientSendUnixMs: NOW },
        {
          sessionStartUnixMs: NOW,
          chunkEndOffsetMs: 0,
          clientSendUnixMs: Number.NaN,
        },
        {
          sessionStartUnixMs: Number.NaN,
          chunkEndOffsetMs: 0,
          clientSendUnixMs: NOW,
        },
        {
          sessionStartUnixMs: NOW,
          chunkEndOffsetMs: Number.POSITIVE_INFINITY,
          clientSendUnixMs: NOW,
        },
        {
          sessionStartUnixMs: NOW,
          chunkEndOffsetMs: 0,
          clientSendUnixMs: Number.POSITIVE_INFINITY,
        },
      ];

      for (const input of cases) {
        expect(SessionReplayIngestBounds.getClientQueueDelayMs(input)).toBe(0);
      }
    });
  });

  describe("getClockSkewMs", () => {
    it("is positive when the client clock runs ahead", () => {
      expect(SessionReplayIngestBounds.getClockSkewMs(NOW + 5000, NOW)).toBe(
        5000,
      );
    });

    it("is negative when the client clock lags", () => {
      expect(SessionReplayIngestBounds.getClockSkewMs(NOW - 5000, NOW)).toBe(
        -5000,
      );
    });

    it("returns zero rather than NaN for unusable input", () => {
      expect(SessionReplayIngestBounds.getClockSkewMs(Number.NaN, NOW)).toBe(0);
      expect(SessionReplayIngestBounds.getClockSkewMs(NOW, Number.NaN)).toBe(0);
    });

    /*
     * #12594: the header writes the skew as digits into an Int64, and a
     * send stamp of 1e300 wrote "1e+300", which ClickHouse refused to read,
     * failing the header's insert.
     */
    it("is held within Number.MAX_SAFE_INTEGER either way, so it is always written as digits", () => {
      const cases: Array<[number, number]> = [
        [1e300, Number.MAX_SAFE_INTEGER],
        [1e21, Number.MAX_SAFE_INTEGER],
        [-1e300, -Number.MAX_SAFE_INTEGER],
        [Number.MAX_SAFE_INTEGER + NOW, Number.MAX_SAFE_INTEGER],
      ];

      for (const [clientSendUnixMs, expected] of cases) {
        const skew: number = SessionReplayIngestBounds.getClockSkewMs(
          clientSendUnixMs,
          NOW,
        );

        expect(skew).toBe(expected);
        expect(String(Math.trunc(skew))).toMatch(/^-?\d+$/);
      }
    });

    it("leaves a skew of decades untouched", () => {
      const fiftyYears: number = 50 * 365 * 24 * HOUR;

      expect(
        SessionReplayIngestBounds.getClockSkewMs(NOW + fiftyYears, NOW),
      ).toBe(fiftyYears);
      expect(SessionReplayIngestBounds.getClockSkewMs(0, NOW)).toBe(-NOW);
    });
  });

  /*
   * #12594: the header keeps the start a device reported, unclamped, so a
   * skewed recording is diagnosable. A reading past what DateTime64(9)
   * holds was a header ClickHouse refused (DECIMAL_OVERFLOW).
   */
  describe("clampToStorableUnixMs", () => {
    it("spans 1900-01-01 to the last whole second DateTime64(9) holds", () => {
      expect(STORABLE_DATE_TIME64_MIN_UNIX_MS).toBe(
        new Date("1900-01-01T00:00:00.000Z").getTime(),
      );
      expect(STORABLE_DATE_TIME64_MAX_UNIX_MS).toBe(
        new Date("2262-04-11T23:47:16.000Z").getTime(),
      );

      // 2^63 - 1 nanoseconds, the most an Int64 holds, in whole seconds.
      expect(STORABLE_DATE_TIME64_MAX_UNIX_MS / 1000).toBe(
        Number(BigInt("9223372036854775807") / BigInt(1_000_000_000)),
      );
    });

    it("leaves every reading inside the range as it is", () => {
      for (const unixMs of [
        NOW,
        0,
        -1,
        STORABLE_DATE_TIME64_MIN_UNIX_MS,
        STORABLE_DATE_TIME64_MAX_UNIX_MS,
        new Date("1969-07-20T20:17:40.000Z").getTime(),
      ]) {
        expect(SessionReplayIngestBounds.clampToStorableUnixMs(unixMs)).toBe(
          unixMs,
        );
      }
    });

    it("holds a reading past either end at that end", () => {
      const cases: Array<[number, number]> = [
        [1e13, STORABLE_DATE_TIME64_MAX_UNIX_MS],
        [
          STORABLE_DATE_TIME64_MAX_UNIX_MS + 1,
          STORABLE_DATE_TIME64_MAX_UNIX_MS,
        ],
        [8.64e15, STORABLE_DATE_TIME64_MAX_UNIX_MS],
        [Number.MAX_VALUE, STORABLE_DATE_TIME64_MAX_UNIX_MS],
        [Number.POSITIVE_INFINITY, STORABLE_DATE_TIME64_MAX_UNIX_MS],
        [-1e13, STORABLE_DATE_TIME64_MIN_UNIX_MS],
        [
          STORABLE_DATE_TIME64_MIN_UNIX_MS - 1,
          STORABLE_DATE_TIME64_MIN_UNIX_MS,
        ],
        [Number.NEGATIVE_INFINITY, STORABLE_DATE_TIME64_MIN_UNIX_MS],
      ];

      for (const [unixMs, expected] of cases) {
        expect(SessionReplayIngestBounds.clampToStorableUnixMs(unixMs)).toBe(
          expected,
        );
      }
    });

    it("holds NaN at the minimum", () => {
      expect(SessionReplayIngestBounds.clampToStorableUnixMs(Number.NaN)).toBe(
        STORABLE_DATE_TIME64_MIN_UNIX_MS,
      );
    });

    it("writes the ends as ClickHouse reads them", () => {
      expect(
        OneUptimeDate.toClickhouseDateTime64(
          new Date(STORABLE_DATE_TIME64_MAX_UNIX_MS),
        ),
      ).toBe("2262-04-11 23:47:16.000000000");
      expect(
        OneUptimeDate.toClickhouseDateTime64(
          new Date(STORABLE_DATE_TIME64_MIN_UNIX_MS),
        ),
      ).toBe("1900-01-01 00:00:00.000000000");
    });
  });

  describe("clampRetentionDays", () => {
    const allowed: Array<number> = [1, 7, 14, 30, 90];

    it("passes through an exact allowed value", () => {
      for (const days of allowed) {
        expect(
          SessionReplayIngestBounds.clampRetentionDays(days, allowed, 7),
        ).toBe(days);
      }
    });

    it("rounds UP to the next allowed value", () => {
      /*
       * Rounding up is deliberate: silently shortening a customer's
       * configured retention destroys evidence they expected to keep,
       * whereas keeping it a little longer only costs disk.
       */
      expect(SessionReplayIngestBounds.clampRetentionDays(2, allowed, 7)).toBe(
        7,
      );
      expect(SessionReplayIngestBounds.clampRetentionDays(8, allowed, 7)).toBe(
        14,
      );
      expect(SessionReplayIngestBounds.clampRetentionDays(31, allowed, 7)).toBe(
        90,
      );
    });

    it("caps at the largest allowed value", () => {
      expect(
        SessionReplayIngestBounds.clampRetentionDays(365, allowed, 7),
      ).toBe(90);
    });

    it("falls back for non-positive or non-finite input", () => {
      expect(SessionReplayIngestBounds.clampRetentionDays(0, allowed, 7)).toBe(
        7,
      );
      expect(SessionReplayIngestBounds.clampRetentionDays(-5, allowed, 7)).toBe(
        7,
      );
      expect(
        SessionReplayIngestBounds.clampRetentionDays(Number.NaN, allowed, 7),
      ).toBe(7);
    });

    it("falls back when the allowed set is empty", () => {
      expect(SessionReplayIngestBounds.clampRetentionDays(30, [], 7)).toBe(7);
    });

    it("handles an unsorted allowed set", () => {
      expect(
        SessionReplayIngestBounds.clampRetentionDays(8, [90, 1, 30, 7, 14], 7),
      ).toBe(14);
    });

    it("only ever returns a member of the allowed set", () => {
      /*
       * This is the load-bearing property: each distinct retention value
       * creates its own ClickHouse partition per ingest day, so an
       * unclamped value is a partition-count problem, not just a policy one.
       */
      for (let days: number = -5; days <= 400; days++) {
        expect(allowed).toContain(
          SessionReplayIngestBounds.clampRetentionDays(days, allowed, 7),
        );
      }
    });
  });

  describe("isVisitorId", () => {
    /*
     * Shared by the recorder (which only stores what passes) and the ingest
     * parser (which drops what does not). Strict on purpose: the id is
     * random and ours, so there is no legitimate "almost" shape to be
     * lenient towards, and leniency here is what would let a hand-crafted
     * POST file a recording under an arbitrary string.
     */
    const VALID: string = "3f1a9c7e5b2d4801f6a3c9e7b1d5028f";

    it("accepts exactly 32 lowercase hex characters", () => {
      expect(SessionIdentity.isVisitorId(VALID)).toBe(true);
      expect(SessionIdentity.isVisitorId("0".repeat(32))).toBe(true);
      expect(SessionIdentity.isVisitorId("f".repeat(32))).toBe(true);
    });

    it("rejects uppercase hex, which the recorder never mints", () => {
      expect(SessionIdentity.isVisitorId(VALID.toUpperCase())).toBe(false);
      expect(SessionIdentity.isVisitorId(`${VALID.slice(0, 31)}F`)).toBe(false);
    });

    it("rejects 31 and 33 characters", () => {
      expect(VALID.slice(0, 31)).toHaveLength(31);
      expect(SessionIdentity.isVisitorId(VALID.slice(0, 31))).toBe(false);
      expect(`${VALID}0`).toHaveLength(33);
      expect(SessionIdentity.isVisitorId(`${VALID}0`)).toBe(false);
      expect(SessionIdentity.isVisitorId("")).toBe(false);
    });

    it("rejects non-hex characters and surrounding whitespace", () => {
      expect(SessionIdentity.isVisitorId(`${VALID.slice(0, 31)}g`)).toBe(false);
      expect(SessionIdentity.isVisitorId(`${VALID.slice(0, 31)}-`)).toBe(false);
      expect(SessionIdentity.isVisitorId(` ${VALID}`)).toBe(false);
      expect(SessionIdentity.isVisitorId(`${VALID} `)).toBe(false);
      /* `$` must not be lenient about a trailing newline. */
      expect(SessionIdentity.isVisitorId(`${VALID}\n`)).toBe(false);
    });

    it("rejects anything that is not a string", () => {
      const notStrings: Array<unknown> = [
        undefined,
        null,
        42,
        0,
        true,
        false,
        {},
        { id: VALID },
        [],
        [VALID],
        new String(VALID),
      ];

      for (const value of notStrings) {
        expect(SessionIdentity.isVisitorId(value)).toBe(false);
      }
    });

    it("narrows an unknown to string on success", () => {
      const value: unknown = VALID;

      if (!SessionIdentity.isVisitorId(value)) {
        throw new Error("expected the fixture to pass");
      }

      /* Compiles only because the guard narrowed `value` to string. */
      const narrowed: string = value;

      expect(narrowed).toBe(VALID);
    });
  });
});
