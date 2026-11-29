import ProbeFetchMoments, {
  NEXT_MINUTE_MS,
  ProbeFetchMomentKeeper,
  RETURN_STEP_MS,
  ROUND_ENDS_BY_MS,
} from "../../../Utils/Probe/ProbeFetchMoments";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { describe, expect, test } from "@jest/globals";

/*
 * A PROBE WHOSE ROUND RUNS PAST THE NEXT MINUTE BRINGS ITS MOMENTS EARLIER
 * (OneUptime issue #11508).
 *
 * The rule alone: a round that, asked at its worker's moment, would end
 * later than 55 s into the minute moves every worker of the probe earlier by
 * its overrun and the margin; they move together, the first no earlier than
 * the start of the minute; rounds with room to spare move them back towards
 * the moments drawn, a second a minute at most, never so far that the round
 * would have ended late; rounds that handed out nothing move nothing. And
 * over many minutes of rounds that would run past the minute, the moment
 * settles where every round ends in its minute.
 */

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const START: number = Date.UTC(2026, 10, 27, 10, 0, 0);

function round(data: {
  keeper: ProbeFetchMomentKeeper;
  minute: number;
  roundMs: number;
  workerNumber?: number;
  handedOut?: number;
}): { earlierByMs: number; hasMovedEarlier: boolean } {
  const workerNumber: number = data.workerNumber ?? 1;

  return data.keeper.noteRound({
    workerNumber: workerNumber,
    minuteStartMs: START + data.minute * MINUTE,
    offsetMs: data.keeper.getOffsetMs(workerNumber),
    roundMs: data.roundMs,
    handedOut: data.handedOut ?? 300,
  });
}

describe("ProbeFetchMomentKeeper", () => {
  test("the rules: a round ends 5 s before the next minute, and the moments come back a second a minute", () => {
    expect(NEXT_MINUTE_MS).toBe(60 * SECOND);
    expect(ROUND_ENDS_BY_MS).toBe(55 * SECOND);
    expect(RETURN_STEP_MS).toBe(SECOND);
  });

  test("a probe whose rounds end in time asks at the moments it drew", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([
      3000, 18000, 33000,
    ]);

    for (let minute: number = 0; minute < 30; minute++) {
      expect(round({ keeper, minute, roundMs: 5 * SECOND })).toEqual({
        earlierByMs: 0,
        hasMovedEarlier: false,
      });
    }

    expect(keeper.getOffsetsMs()).toEqual([3000, 18000, 33000]);
    expect(keeper.getDrawnOffsetsMs()).toEqual([3000, 18000, 33000]);
  });

  test("a round that runs past the next minute moves the moment earlier by its overrun and the margin", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([47000]);

    // Asked at 47 s, 20 s long: ends at 67 s, 12 s past 55 s.
    expect(round({ keeper, minute: 0, roundMs: 20 * SECOND })).toEqual({
      earlierByMs: 12 * SECOND,
      hasMovedEarlier: true,
    });
    expect(keeper.getOffsetMs(1)).toBe(35 * SECOND);

    // The next round of that length ends at 55 s: the moment holds.
    expect(round({ keeper, minute: 2, roundMs: 20 * SECOND })).toEqual({
      earlierByMs: 12 * SECOND,
      hasMovedEarlier: false,
    });
  });

  test("a round that ends within the margin, before the minute, moves it too: the next one longer would not", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([44000]);

    round({ keeper, minute: 0, roundMs: 14 * SECOND });

    expect(keeper.getOffsetMs(1)).toBe(41 * SECOND);
  });

  test("the first worker goes no earlier than the start of the minute, and a probe that cannot keep up stays there", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([9000]);

    round({ keeper, minute: 0, roundMs: 75 * SECOND });

    expect(keeper.getOffsetMs(1)).toBe(0);
    expect(keeper.getEarlierByMs()).toBe(9000);

    // Every round still runs past: it stays at the start of the minute.
    for (let minute: number = 2; minute < 20; minute += 2) {
      round({ keeper, minute, roundMs: 75 * SECOND });
      expect(keeper.getOffsetMs(1)).toBe(0);
    }
  });

  test("the workers move together, as far apart as they were drawn, the first no earlier than the start of the minute", () => {
    const drawn: Array<number> = ProbeFetchMoments.getWorkerOffsetsMs({
      workers: 3,
      spreadMs: 45 * SECOND,
      random: 0.6,
    });
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper(drawn);

    expect(drawn).toEqual([9000, 24000, 39000]);

    // The third worker's round, from 39 s, ends at 61 s.
    round({ keeper, minute: 0, roundMs: 22 * SECOND, workerNumber: 3 });

    expect(keeper.getOffsetsMs()).toEqual([3000, 18000, 33000]);

    // Further still: the first reaches the start of the minute, the rest keep their distance.
    round({ keeper, minute: 1, roundMs: 30 * SECOND, workerNumber: 3 });

    expect(keeper.getOffsetsMs()).toEqual([0, 15000, 30000]);
  });

  test("a round that handed out nothing moves nothing, either way", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([47000]);

    round({ keeper, minute: 0, roundMs: 40 * SECOND, handedOut: 0 });
    expect(keeper.getEarlierByMs()).toBe(0);

    round({ keeper, minute: 1, roundMs: 20 * SECOND });
    expect(keeper.getEarlierByMs()).toBe(12 * SECOND);

    for (let minute: number = 2; minute < 10; minute++) {
      round({ keeper, minute, roundMs: 0, handedOut: 0 });
    }

    expect(keeper.getEarlierByMs()).toBe(12 * SECOND);
  });

  test("rounds with room to spare bring it back a second a minute, once a minute however many workers report, and no further than the drawn moment", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([
      10000, 25000,
    ]);

    round({ keeper, minute: 0, roundMs: 50 * SECOND });
    expect(keeper.getEarlierByMs()).toBe(5 * SECOND);

    // Short rounds of both workers in one minute: one second back.
    round({ keeper, minute: 2, roundMs: 5 * SECOND, workerNumber: 1 });
    round({ keeper, minute: 2, roundMs: 5 * SECOND, workerNumber: 2 });
    expect(keeper.getEarlierByMs()).toBe(4 * SECOND);

    for (let minute: number = 3; minute < 20; minute++) {
      round({ keeper, minute, roundMs: 5 * SECOND });
    }

    expect(keeper.getEarlierByMs()).toBe(0);
    expect(keeper.getOffsetsMs()).toEqual([10000, 25000]);
  });

  test("it comes back only as far as the rounds still end in time", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([47000]);

    // A long first round: 36 s, past the minute and the round after it.
    round({ keeper, minute: 0, roundMs: 36 * SECOND });
    expect(keeper.getOffsetMs(1)).toBe(19 * SECOND);

    // Then rounds of 20 s: back a second a minute, up to 35 s, and no later.
    for (let minute: number = 2; minute < 40; minute++) {
      round({ keeper, minute, roundMs: 20 * SECOND });
      expect(keeper.getOffsetMs(1) + 20 * SECOND).toBeLessThanOrEqual(
        ROUND_ENDS_BY_MS,
      );
    }

    expect(keeper.getOffsetMs(1)).toBe(35 * SECOND);
  });

  test("a probe that has just started asks at the moments drawn again", () => {
    const keeper: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper([47000]);

    round({ keeper, minute: 0, roundMs: 20 * SECOND });
    keeper.reset();

    expect(keeper.getOffsetsMs()).toEqual([47000]);
  });

  test("odd moments and a worker it does not know are read as the first's", () => {
    expect(new ProbeFetchMomentKeeper([]).getOffsetsMs()).toEqual([0]);
    expect(new ProbeFetchMomentKeeper([-5, 1200.7]).getOffsetsMs()).toEqual([
      0, 1200,
    ]);
    expect(new ProbeFetchMomentKeeper([4000]).getOffsetMs(7)).toBe(4000);
  });
});

/*
 * The rule over an hour of a busy probe of one worker: rounds of 16 to 24 s
 * (300 monitors, 10 check slots, checks of 100 to 900 ms), and from the
 * twentieth minute, 60 monitors more (26 to 30 s), asked at its moment of
 * 47 s. The minute its round would end past the next one is a minute some
 * monitors miss and the worker asks every other minute: a round of that
 * minute skips the next tick. Without the rule, every round would; with it,
 * none does after the first of each length.
 */
describe("an hour of rounds that would run past the minute", () => {
  const simulate: (keeper: ProbeFetchMomentKeeper | null) => {
    roundsPastTheMinute: number;
    ticksSkipped: number;
  } = (
    keeper: ProbeFetchMomentKeeper | null,
  ): { roundsPastTheMinute: number; ticksSkipped: number } => {
    const random: SeededRandom = seededRandom(11508);
    let roundsPastTheMinute: number = 0;
    let ticksSkipped: number = 0;

    for (let minute: number = 0; minute < 60; minute++) {
      const offsetMs: number = keeper ? keeper.getOffsetMs(1) : 47 * SECOND;
      const roundMs: number =
        (minute < 20 ? 16 * SECOND : 26 * SECOND) + random(4 * SECOND);

      if (offsetMs + roundMs > NEXT_MINUTE_MS) {
        roundsPastTheMinute++;
        // The next minute's tick finds it still fetching.
        ticksSkipped++;
        minute++;
      }

      keeper?.noteRound({
        workerNumber: 1,
        minuteStartMs: START + minute * MINUTE,
        offsetMs: offsetMs,
        roundMs: roundMs,
        handedOut: 300,
      });
    }

    return { roundsPastTheMinute, ticksSkipped };
  };

  test("asked at the moment drawn, every round runs past the minute, and every other tick is skipped", () => {
    const before: { roundsPastTheMinute: number; ticksSkipped: number } =
      simulate(null);

    expect(before.roundsPastTheMinute).toBe(30);
    expect(before.ticksSkipped).toBe(30);
  });

  test("with the moment brought earlier, only the first round of each length does", () => {
    const after: { roundsPastTheMinute: number; ticksSkipped: number } =
      simulate(new ProbeFetchMomentKeeper([47000]));

    expect(after.roundsPastTheMinute).toBeLessThanOrEqual(2);
    expect(after.ticksSkipped).toBeLessThanOrEqual(2);
  });
});
