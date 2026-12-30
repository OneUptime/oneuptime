import SessionIdentity, {
  SessionIdentifyDecision,
  SessionRotationReason,
  StoredSessionState,
} from "../../../Utils/Rum/SessionIdentity";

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
