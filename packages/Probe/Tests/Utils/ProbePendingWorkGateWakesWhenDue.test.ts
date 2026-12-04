process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import ProbePendingWorkGate, {
  DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS,
  DUE_WAKE_MARGIN_MS,
} from "../../Utils/ProbePendingWorkGate";
import {
  PROBE_PENDING_WORK_DUE_IN_FIELD,
  PROBE_PENDING_WORK_FIELD,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import { JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * A JOB WOKEN WHEN ITS WORK COMES DUE (OneUptime issue #12511).
 *
 * The gate polls a due time at the first tick on or after it, and Data
 * Security's scans and Data Observability's collections tick every five
 * minutes, as they polled before hints: a scan due a minute after a tick
 * waited four more, as it did with no due time at all. A job that sets its
 * waker `whenDue` is woken at the due time the latest hints give, while
 * they say nothing is waiting - and its tick, run then, polls.
 */

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const FEATURE: ProbePendingWorkFeature = ProbePendingWorkFeature.DataSecurity;

function hints(
  hasWork: boolean,
  dueInMs?: number | undefined,
  feature: ProbePendingWorkFeature = FEATURE,
): JSONObject {
  const response: JSONObject = {
    [PROBE_PENDING_WORK_FIELD]: { [feature]: hasWork },
  };

  if (dueInMs !== undefined) {
    response[PROBE_PENDING_WORK_DUE_IN_FIELD] = { [feature]: dueInMs };
  }

  return response;
}

describe("ProbePendingWorkGate wakes a job when its work comes due (#12511)", () => {
  let wake: Mock<() => void>;

  beforeEach(() => {
    jest.useFakeTimers({ doNotFake: ["performance"] });
    ProbePendingWorkGate.reset();
    wake = jest.fn<() => void>();
  });

  afterEach(() => {
    ProbePendingWorkGate.reset();
    jest.restoreAllMocks();
    jest.useRealTimers();
  });

  test("wakes the job once, at the due time the hints give, and its tick polls then", () => {
    const t0: number = Date.now();
    ProbePendingWorkGate.setWaker(FEATURE, wake, { whenDue: true });
    ProbePendingWorkGate.markPolled(FEATURE, t0);
    ProbePendingWorkGate.updateFromAliveResponse(hints(false, 90 * SECOND), t0);

    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(true);

    // A tick before the due time does not poll.
    jest.advanceTimersByTime(60 * SECOND);
    expect(wake).not.toHaveBeenCalled();
    expect(
      ProbePendingWorkGate.shouldPoll(FEATURE, { nowMs: Date.now() }),
    ).toBe(false);

    jest.advanceTimersByTime(30 * SECOND + DUE_WAKE_MARGIN_MS - 1);
    expect(wake).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1);
    expect(wake).toHaveBeenCalledTimes(1);
    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);

    // The tick the wake runs finds the due time come, and polls.
    expect(
      ProbePendingWorkGate.shouldPoll(FEATURE, { nowMs: Date.now() }),
    ).toBe(true);
    ProbePendingWorkGate.markPolled(FEATURE, Date.now());
    expect(
      ProbePendingWorkGate.shouldPoll(FEATURE, { nowMs: Date.now() + SECOND }),
    ).toBe(false);

    // Once only: nothing more until an answer gives another due time.
    jest.advanceTimersByTime(10 * MINUTE);
    expect(wake).toHaveBeenCalledTimes(1);
  });

  test("each answer sets the wake again: a later due time moves it, and one already come wakes the job at once", () => {
    const t0: number = Date.now();
    ProbePendingWorkGate.setWaker(FEATURE, wake, { whenDue: true });
    ProbePendingWorkGate.updateFromAliveResponse(hints(false, 60 * SECOND), t0);

    // Ten seconds on, the next store comes due a minute later than it said.
    jest.advanceTimersByTime(10 * SECOND);
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, 110 * SECOND),
      Date.now(),
    );

    jest.advanceTimersByTime(50 * SECOND + DUE_WAKE_MARGIN_MS);
    expect(wake).not.toHaveBeenCalled();

    jest.advanceTimersByTime(60 * SECOND);
    expect(wake).toHaveBeenCalledTimes(1);

    // Due already when the answer comes: woken once its margin has passed.
    ProbePendingWorkGate.updateFromAliveResponse(hints(false, 0), Date.now());
    expect(wake).toHaveBeenCalledTimes(1);
    jest.advanceTimersByTime(DUE_WAKE_MARGIN_MS);
    expect(wake).toHaveBeenCalledTimes(2);
  });

  test.each([
    {
      label: "work waiting: the job polls at every tick",
      response: hints(true, 60 * SECOND),
    },
    { label: "no due time", response: hints(false) },
    {
      label: "no hints at all: an older server, or Redis unavailable",
      response: {},
    },
    {
      label: "a due time for another feature only",
      response: hints(false, 60 * SECOND, ProbePendingWorkFeature.VMware),
    },
  ])(
    "a later answer with $label takes the wake away",
    ({ response }: { label: string; response: JSONObject }) => {
      ProbePendingWorkGate.setWaker(FEATURE, wake, { whenDue: true });
      ProbePendingWorkGate.updateFromAliveResponse(
        hints(false, 60 * SECOND),
        Date.now(),
      );
      expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(true);

      ProbePendingWorkGate.updateFromAliveResponse(response, Date.now());
      // Work turning up wakes the job at once (#12300), and only then.
      const wokenByTheAnswer: number = wake.mock.calls.length;

      expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);
      jest.advanceTimersByTime(10 * MINUTE);
      expect(wake).toHaveBeenCalledTimes(wokenByTheAnswer);
    },
  );

  test("a due time past the fallback poll is left to a later answer, which comes before it", () => {
    ProbePendingWorkGate.setWaker(FEATURE, wake, { whenDue: true });
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS),
      Date.now(),
    );

    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);

    // A minute on, an answer gives the same moment, now within reach.
    jest.advanceTimersByTime(MINUTE);
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS - MINUTE),
      Date.now(),
    );
    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(true);

    jest.advanceTimersByTime(
      DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS - MINUTE + DUE_WAKE_MARGIN_MS,
    );
    expect(wake).toHaveBeenCalledTimes(1);
  });

  test("a job that did not ask to be woken when due is not: its ticks find the due time", () => {
    ProbePendingWorkGate.setWaker(ProbePendingWorkFeature.VMware, wake);
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, 30 * SECOND, ProbePendingWorkFeature.VMware),
      Date.now(),
    );

    expect(
      ProbePendingWorkGate.isDueWakeArmed(ProbePendingWorkFeature.VMware),
    ).toBe(false);
    jest.advanceTimersByTime(10 * MINUTE);
    expect(wake).not.toHaveBeenCalled();
  });

  test("setting the waker again without whenDue takes the wake away", () => {
    ProbePendingWorkGate.setWaker(FEATURE, wake, { whenDue: true });
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, 30 * SECOND),
      Date.now(),
    );
    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(true);

    ProbePendingWorkGate.setWaker(FEATURE, wake);

    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);
    jest.advanceTimersByTime(10 * MINUTE);
    expect(wake).not.toHaveBeenCalled();

    // Nor does a later answer set one.
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, 30 * SECOND),
      Date.now(),
    );
    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);
  });

  test("reset takes every wake away, and what asked for them", () => {
    ProbePendingWorkGate.setWaker(FEATURE, wake, { whenDue: true });
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, 30 * SECOND),
      Date.now(),
    );
    expect(jest.getTimerCount()).toBe(1);

    ProbePendingWorkGate.reset();

    expect(jest.getTimerCount()).toBe(0);
    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, 30 * SECOND),
      Date.now(),
    );
    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);
    jest.advanceTimersByTime(10 * MINUTE);
    expect(wake).not.toHaveBeenCalled();
  });

  test("one timer per feature however many answers come, and none holds the probe open", () => {
    const fakeSetTimeout: typeof setTimeout = global.setTimeout;
    const unrefs: Array<boolean> = [];
    jest.spyOn(global, "setTimeout").mockImplementation(((
      callback: () => void,
      delayMs?: number,
    ): ReturnType<typeof setTimeout> => {
      const timer: ReturnType<typeof setTimeout> = fakeSetTimeout(
        callback,
        delayMs,
      );
      const index: number = unrefs.push(false) - 1;
      timer.unref = (): ReturnType<typeof setTimeout> => {
        unrefs[index] = true;
        return timer;
      };
      return timer;
    }) as never);

    ProbePendingWorkGate.setWaker(FEATURE, wake, { whenDue: true });
    ProbePendingWorkGate.setWaker(
      ProbePendingWorkFeature.DataObservability,
      wake,
      { whenDue: true },
    );

    for (let answer: number = 0; answer < 6; answer++) {
      ProbePendingWorkGate.updateFromAliveResponse(
        {
          [PROBE_PENDING_WORK_FIELD]: {
            [FEATURE]: false,
            [ProbePendingWorkFeature.DataObservability]: false,
          },
          [PROBE_PENDING_WORK_DUE_IN_FIELD]: {
            [FEATURE]: 2 * MINUTE,
            [ProbePendingWorkFeature.DataObservability]: 3 * MINUTE,
          },
        },
        Date.now(),
      );
      jest.advanceTimersByTime(10 * SECOND);
    }

    expect(jest.getTimerCount()).toBe(2);
    expect(unrefs).toHaveLength(12);
    expect(unrefs.every(Boolean)).toBe(true);
  });

  test("a waker that throws is left to the job's next tick, and nothing is thrown", () => {
    ProbePendingWorkGate.setWaker(
      FEATURE,
      () => {
        throw new Error("could not run");
      },
      { whenDue: true },
    );
    ProbePendingWorkGate.updateFromAliveResponse(
      hints(false, 30 * SECOND),
      Date.now(),
    );

    expect(() => {
      jest.advanceTimersByTime(30 * SECOND + DUE_WAKE_MARGIN_MS);
    }).not.toThrow();
    expect(ProbePendingWorkGate.isDueWakeArmed(FEATURE)).toBe(false);
  });
});
