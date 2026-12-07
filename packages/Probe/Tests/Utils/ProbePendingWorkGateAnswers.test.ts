process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import ProbePendingWorkGate, {
  DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS,
  PENDING_WORK_FALLBACK_TOLERANCE_MS,
  PENDING_WORK_HINT_STALE_AFTER_MS,
} from "../../Utils/ProbePendingWorkGate";
import {
  PROBE_PENDING_WORK_FIELD,
  PROBE_PENDING_WORK_REFRESH_FIELD,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import { JSONObject } from "Common/Types/JSON";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A FEATURE WHOSE OWN ANSWERS SAY WHAT THEY LEFT: THE PROBE'S MONITORS
 * (OneUptime issue #12311).
 *
 * The answer to an ask for monitors says, when the claim handed out every
 * monitor that was due, when the next one comes due; the gate keeps it,
 * and while the hint says no monitor is waiting the probe's workers ask
 * then, not at every moment of every minute. What must hold:
 *
 *   - nothing is skipped without hints that say "no monitor waiting": an
 *     older server, Valkey down, hints gone stale, all ask at every moment;
 *   - an answer that does not say - a full batch, a failed ask - keeps
 *     every worker asking;
 *   - a due time is polled for at the first moment on or after it, once;
 *   - of the due times answers give, the soonest no poll has come at or
 *     after yet is kept: two asks at once can each miss the monitors the
 *     other's claim was moving;
 *   - work marked pending since (the hint turning true) is polled for at
 *     once, and the fallback poll still comes.
 */

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const MONITORS: ProbePendingWorkFeature = ProbePendingWorkFeature.Monitors;

function hints(monitorsWaiting: boolean | undefined): JSONObject {
  const flags: JSONObject = {
    [ProbePendingWorkFeature.MonitorTests]: false,
  };

  if (monitorsWaiting !== undefined) {
    flags[MONITORS] = monitorsWaiting;
  }

  return {
    [PROBE_PENDING_WORK_FIELD]: flags,
    [PROBE_PENDING_WORK_REFRESH_FIELD]: 10 * SECOND,
  };
}

function shouldAsk(nowMs: number): boolean {
  return ProbePendingWorkGate.shouldPoll(MONITORS, { nowMs });
}

// One ask at `askedAtMs`, as the fetch loop makes it, answered `dueInMs`.
function ask(askedAtMs: number, dueInMs: number | null | undefined): void {
  ProbePendingWorkGate.markPolled(MONITORS, askedAtMs);
  ProbePendingWorkGate.noteAnswer(MONITORS, { askedAtMs, dueInMs });
}

describe("ProbePendingWorkGate: a feature's own answers (#12311)", () => {
  const t0: number = 50_000_000;

  beforeEach(() => {
    ProbePendingWorkGate.reset();
  });

  afterEach(() => {
    ProbePendingWorkGate.reset();
  });

  test("no monitor due for ten minutes: the probe asks when it comes, and not before", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 10 * MINUTE);

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 10 * MINUTE,
    );

    // Every worker moment of every minute until then - but the fallback's.
    for (
      let at: number = t0 + 5 * SECOND;
      at < t0 + 10 * MINUTE;
      at += 5 * SECOND
    ) {
      ProbePendingWorkGate.updateFromAliveResponse(hints(false), at);

      const isFallback: boolean =
        at - t0 >=
        DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS -
          PENDING_WORK_FALLBACK_TOLERANCE_MS;

      if (isFallback) {
        break;
      }

      expect(shouldAsk(at)).toBe(false);
    }

    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false),
      t0 + 10 * MINUTE,
    );
    expect(shouldAsk(t0 + 10 * MINUTE)).toBe(true);
  });

  test("the due time is polled for once: the poll at it consumes it, and its own answer says what comes next", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 60 * SECOND);

    expect(shouldAsk(t0 + 59 * SECOND)).toBe(false);
    expect(shouldAsk(t0 + 61 * SECOND)).toBe(true);

    // A worker asks; until its answer comes, the next worker does not.
    ProbePendingWorkGate.markPolled(MONITORS, t0 + 61 * SECOND);
    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBeUndefined();
    expect(shouldAsk(t0 + 65 * SECOND)).toBe(false);

    ProbePendingWorkGate.noteAnswer(MONITORS, {
      askedAtMs: t0 + 61 * SECOND,
      dueInMs: 59 * SECOND,
    });
    expect(shouldAsk(t0 + 70 * SECOND)).toBe(false);
    expect(shouldAsk(t0 + 120 * SECOND)).toBe(true);
  });

  test("a due time is counted from when the ask was sent, so it is never later than the server meant", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ProbePendingWorkGate.markPolled(MONITORS, t0);
    // The answer took 800 ms to come: the next monitor is due 60 s after the server answered.
    ProbePendingWorkGate.noteAnswer(MONITORS, {
      askedAtMs: t0,
      dueInMs: 60 * SECOND,
    });

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 60 * SECOND,
    );
    // A worker whose moment falls just after the due time, as the server reckons it, asks.
    expect(shouldAsk(t0 + 60 * SECOND + 100)).toBe(true);
  });

  test("a monitor due at once - made due while the claim ran - is asked for at the next moment", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 0);

    expect(shouldAsk(t0 + 1)).toBe(true);
  });

  test("of two asks made at once, the sooner due time is kept, whichever answer comes last", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);

    // Worker A and worker C ask at once; A's claim missed what C's moved.
    ProbePendingWorkGate.markPolled(MONITORS, t0);
    ProbePendingWorkGate.markPolled(MONITORS, t0 + 20);
    ProbePendingWorkGate.noteAnswer(MONITORS, {
      askedAtMs: t0 + 20,
      dueInMs: 60 * SECOND,
    });
    ProbePendingWorkGate.noteAnswer(MONITORS, {
      askedAtMs: t0,
      dueInMs: 10 * MINUTE,
    });

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 20 + 60 * SECOND,
    );

    ProbePendingWorkGate.reset();
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ProbePendingWorkGate.markPolled(MONITORS, t0);
    ProbePendingWorkGate.markPolled(MONITORS, t0 + 20);
    ProbePendingWorkGate.noteAnswer(MONITORS, {
      askedAtMs: t0,
      dueInMs: 10 * MINUTE,
    });
    ProbePendingWorkGate.noteAnswer(MONITORS, {
      askedAtMs: t0 + 20,
      dueInMs: 60 * SECOND,
    });

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 20 + 60 * SECOND,
    );

    // And "none due" from one of them takes back nothing the other said.
    ProbePendingWorkGate.noteAnswer(MONITORS, {
      askedAtMs: t0 + 30,
      dueInMs: null,
    });
    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 20 + 60 * SECOND,
    );
  });

  test("a due time a poll has come at or after is replaced by that poll's answer, not kept", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 60 * SECOND);
    ask(t0 + 61 * SECOND, 10 * MINUTE);

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 61 * SECOND + 10 * MINUTE,
    );
  });

  test("an answer that does not say - a full batch, a failed or busy ask, an older server - keeps every worker asking", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 10 * MINUTE);
    expect(shouldAsk(t0 + 5 * SECOND)).toBe(false);

    ask(t0 + 6 * SECOND, undefined);

    for (const at of [7, 10, 30, 59]) {
      expect(shouldAsk(t0 + at * SECOND)).toBe(true);
    }

    // The round's last, short batch says again: the workers stop asking.
    ask(t0 + 8 * SECOND, 10 * MINUTE);
    expect(shouldAsk(t0 + 20 * SECOND)).toBe(false);
  });

  test("'none due' leaves the probe asking only at its fallback", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, null);

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBeUndefined();
    expect(shouldAsk(t0 + MINUTE)).toBe(false);
    // Hints kept fresh, as the probe's refresh keeps them.
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0 + 4 * MINUTE);
    expect(shouldAsk(t0 + 4 * MINUTE)).toBe(false);

    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0 + 5 * MINUTE);
    expect(shouldAsk(t0 + 5 * MINUTE)).toBe(true);
  });

  test("the fallback ask comes five minutes after the last ask, whatever the due time", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 30 * MINUTE);

    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false),
      t0 + 4 * MINUTE + 50 * SECOND,
    );
    expect(shouldAsk(t0 + 4 * MINUTE + 50 * SECOND)).toBe(false);
    expect(shouldAsk(t0 + 5 * MINUTE)).toBe(true);

    // Its answer keeps the due time it gave: it has not come yet.
    ask(t0 + 5 * MINUTE, 25 * MINUTE);
    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 30 * MINUTE,
    );
  });

  test("monitors marked pending since - one added, switched back on - are asked for at the next moment", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 10 * MINUTE);
    expect(shouldAsk(t0 + 10 * SECOND)).toBe(false);

    ProbePendingWorkGate.updateFromAliveResponse(hints(true), t0 + 20 * SECOND);
    expect(shouldAsk(t0 + 25 * SECOND)).toBe(true);
  });

  test("nothing is skipped without hints saying no monitor waits: an older server, Valkey down, stale hints", () => {
    // No hints at all.
    ask(t0, 10 * MINUTE);
    expect(shouldAsk(t0 + 5 * SECOND)).toBe(true);

    // Hints, but none for the monitors: a server from before #12311.
    ProbePendingWorkGate.updateFromAliveResponse(hints(undefined), t0);
    expect(shouldAsk(t0 + 5 * SECOND)).toBe(true);

    // Hints that went away: Valkey down.
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    expect(shouldAsk(t0 + 5 * SECOND)).toBe(false);
    ProbePendingWorkGate.updateFromAliveResponse({}, t0 + 10 * SECOND);
    expect(shouldAsk(t0 + 15 * SECOND)).toBe(true);

    // Hints gone stale: the server cannot be reached.
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    expect(shouldAsk(t0 + PENDING_WORK_HINT_STALE_AFTER_MS)).toBe(true);
  });

  test("a probe that has not asked yet asks, and so does one whose clock went back", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    expect(shouldAsk(t0)).toBe(true);

    ask(t0, 10 * MINUTE);
    expect(shouldAsk(t0 - 30 * SECOND)).toBe(true);
  });

  test("other features keep their own due times: what the monitors' answers say is theirs alone", () => {
    ProbePendingWorkGate.updateFromAliveResponse(
      {
        [PROBE_PENDING_WORK_FIELD]: {
          [MONITORS]: false,
          [ProbePendingWorkFeature.VMware]: false,
        },
      },
      t0,
    );
    ask(t0, 0);
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.VMware, t0);

    expect(shouldAsk(t0 + SECOND)).toBe(true);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + SECOND,
      }),
    ).toBe(false);
    expect(
      ProbePendingWorkGate.getAnswerDueAtMs(ProbePendingWorkFeature.VMware),
    ).toBeUndefined();
  });

  test("a refresh of the hints keeps the due time an answer gave", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 2 * MINUTE);

    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false),
      t0 + 10 * SECOND,
    );

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBe(
      t0 + 2 * MINUTE,
    );
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0 + 2 * MINUTE);
    expect(shouldAsk(t0 + 2 * MINUTE)).toBe(true);
  });

  test("reset forgets every answer", () => {
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ask(t0, 2 * MINUTE);
    ask(t0 + SECOND, undefined);

    ProbePendingWorkGate.reset();

    expect(ProbePendingWorkGate.getAnswerDueAtMs(MONITORS)).toBeUndefined();
    ProbePendingWorkGate.updateFromAliveResponse(hints(false), t0);
    ProbePendingWorkGate.markPolled(MONITORS, t0);
    expect(shouldAsk(t0 + SECOND)).toBe(false);
  });
});
