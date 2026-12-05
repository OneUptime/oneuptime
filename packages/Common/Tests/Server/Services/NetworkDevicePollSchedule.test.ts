import {
  POLL_SCHEDULE_LEAD_MS,
  Service as NetworkDeviceServiceType,
} from "../../../Server/Services/NetworkDeviceService";
import { describe, expect, test } from "@jest/globals";

/*
 * WHEN A DEVICE'S NEXT POLL COMES DUE (OneUptime issues #9499 and #12300).
 *
 * A probe asks for its devices once a minute, at its own moment of the
 * minute - anywhere in the first 45 seconds (ProbeCronJitter) - and each
 * request takes a moment to reach the database. The claim counts a device's
 * next poll from getPollScheduleStart. These tests run a probe's asks
 * against that rule, minute after minute, the way the claim's SQL applies
 * it (nextPollAt = start + interval; handed out once nextPollAt <= now),
 * and hold that a device is polled every interval, at whatever moment of
 * the minute its probe asks.
 *
 * Counted from the whole minute nearest the claim, as it was, a probe that
 * asked 30 seconds or more into the minute polled a 1-minute device every
 * 2 minutes and a 5-minute device every 6.
 */

const MINUTE_MS: number = 60 * 1000;
const START_MS: number = Date.UTC(2026, 11, 3, 10, 0, 0, 0);

// The moments of the minute a probe may ask at, in seconds.
const OFFSETS_IN_SECONDS: Array<number> = [
  0, 1, 10, 20, 29, 29.9, 30, 30.1, 31, 35, 40, 44, 44.999,
];

const INTERVALS_IN_MINUTES: Array<number> = [1, 2, 3, 5, 10, 60];

// A request's time to reach the database: 0 to 2 s, the same every run.
function latencyMs(ask: number): number {
  return ((ask * 7919) % 2000) + ((ask * 31) % 7);
}

interface PollRun {
  polledAtMs: Array<number>;
}

/*
 * A probe asking once a minute at `offsetSeconds`, for `minutes` minutes,
 * with an optional extra ask `catchUpAfterSeconds` after each one (a probe
 * that asks again while it catches up). The device is due at the first ask.
 */
function runProbe(data: {
  offsetSeconds: number;
  intervalInMinutes: number;
  minutes: number;
  catchUpAfterSeconds?: number | undefined;
}): PollRun {
  let nextPollAtMs: number = START_MS - MINUTE_MS;
  const polledAtMs: Array<number> = [];
  let ask: number = 0;

  const askAt: (atMs: number) => void = (atMs: number): void => {
    ask++;
    const claimedAtMs: number = atMs + latencyMs(ask);

    if (nextPollAtMs > claimedAtMs) {
      return;
    }

    polledAtMs.push(claimedAtMs);
    nextPollAtMs =
      NetworkDeviceServiceType.getPollScheduleStart(
        new Date(claimedAtMs),
      ).getTime() +
      data.intervalInMinutes * MINUTE_MS;
  };

  for (let minute: number = 0; minute < data.minutes; minute++) {
    const askMs: number =
      START_MS + minute * MINUTE_MS + data.offsetSeconds * 1000;

    askAt(askMs);

    if (data.catchUpAfterSeconds !== undefined) {
      askAt(askMs + data.catchUpAfterSeconds * 1000);
    }
  }

  return { polledAtMs };
}

function gapsInMinutes(run: PollRun): Array<number> {
  const gaps: Array<number> = [];

  for (let i: number = 1; i < run.polledAtMs.length; i++) {
    gaps.push(
      Math.round((run.polledAtMs[i]! - run.polledAtMs[i - 1]!) / MINUTE_MS),
    );
  }

  return gaps;
}

describe("NetworkDeviceService.getPollScheduleStart", () => {
  test("is half a minute before the claim, to the millisecond", () => {
    const claimedAt: Date = new Date(START_MS + 40 * 1000 + 123);

    expect(POLL_SCHEDULE_LEAD_MS).toBe(30 * 1000);
    expect(
      NetworkDeviceServiceType.getPollScheduleStart(claimedAt).getTime(),
    ).toBe(claimedAt.getTime() - 30 * 1000);
  });

  test("a probe polls a device every interval, at whatever moment of the minute it asks", () => {
    for (const offsetSeconds of OFFSETS_IN_SECONDS) {
      for (const intervalInMinutes of INTERVALS_IN_MINUTES) {
        const run: PollRun = runProbe({
          offsetSeconds,
          intervalInMinutes,
          minutes: intervalInMinutes * 6 + 1,
        });

        expect({
          offsetSeconds,
          intervalInMinutes,
          gaps: gapsInMinutes(run),
        }).toEqual({
          offsetSeconds,
          intervalInMinutes,
          gaps: new Array(6).fill(intervalInMinutes),
        });
      }
    }
  });

  test("a probe asking 40 s into the minute polls a 1-minute device every minute, not every 2", () => {
    const run: PollRun = runProbe({
      offsetSeconds: 40,
      intervalInMinutes: 1,
      minutes: 10,
    });

    expect(run.polledAtMs).toHaveLength(10);
    expect(gapsInMinutes(run)).toEqual(new Array(9).fill(1));
  });

  test("a device handed out at an ask is not handed out again at a catch-up ask that minute", () => {
    for (const catchUpAfterSeconds of [5, 15, 25, 29]) {
      const run: PollRun = runProbe({
        offsetSeconds: 10,
        intervalInMinutes: 1,
        minutes: 8,
        catchUpAfterSeconds,
      });

      expect(gapsInMinutes(run)).toEqual(new Array(7).fill(1));
    }
  });

  test("polls never come closer than half a minute short of the interval, a device handed out while catching up included", () => {
    for (const offsetSeconds of OFFSETS_IN_SECONDS) {
      for (const catchUpAfterSeconds of [10, 20, 35, 50]) {
        for (const intervalInMinutes of [1, 2, 5]) {
          const run: PollRun = runProbe({
            offsetSeconds,
            intervalInMinutes,
            minutes: 12,
            catchUpAfterSeconds,
          });

          for (let i: number = 1; i < run.polledAtMs.length; i++) {
            expect(
              run.polledAtMs[i]! - run.polledAtMs[i - 1]!,
            ).toBeGreaterThanOrEqual(
              intervalInMinutes * MINUTE_MS - POLL_SCHEDULE_LEAD_MS,
            );
          }
        }
      }
    }
  });
});
