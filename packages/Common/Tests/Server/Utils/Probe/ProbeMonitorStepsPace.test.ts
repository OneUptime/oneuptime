import ProbeMonitorStepsPace, {
  PROBE_STEPS_KEPT_AT_ONCE,
  PROBE_STEPS_KEPT_PER_SECOND,
} from "../../../../Server/Utils/Probe/ProbeMonitorStepsPace";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW MANY MONITORS' PROBE STEPS ONE PROCESS KEEPS A SECOND (#12302).
 *
 * Every monitor's first keep, once the release is out, is a write of its
 * row. The pace lets a process keep a small install's every monitor at once,
 * then a fixed number a second, so a large install's first round is spread
 * over minutes. Here, with a clock of the test's own.
 */

function clock(): { now: () => number; advance: (ms: number) => void } {
  let at: number = 1_800_000_000_000;

  return {
    now: (): number => {
      return at;
    },
    advance: (ms: number): void => {
      at += ms;
    },
  };
}

describe("ProbeMonitorStepsPace", () => {
  test("keeps a small install's every monitor at once, then no more until time has passed", () => {
    const time: ReturnType<typeof clock> = clock();
    const pace: ProbeMonitorStepsPace = new ProbeMonitorStepsPace({
      now: time.now,
    });

    expect(pace.take(PROBE_STEPS_KEPT_AT_ONCE - 1)).toBe(
      PROBE_STEPS_KEPT_AT_ONCE - 1,
    );
    expect(pace.take(5)).toBe(1);
    expect(pace.take(5)).toBe(0);
  });

  test("then keeps so many a second, building up while nobody asks, never past what it keeps at once", () => {
    const time: ReturnType<typeof clock> = clock();
    const pace: ProbeMonitorStepsPace = new ProbeMonitorStepsPace({
      now: time.now,
    });

    pace.take(PROBE_STEPS_KEPT_AT_ONCE);

    time.advance(1000);
    expect(pace.take(10_000)).toBe(PROBE_STEPS_KEPT_PER_SECOND);

    // A tenth of a second: a tenth of that.
    time.advance(100);
    expect(pace.take(10_000)).toBe(PROBE_STEPS_KEPT_PER_SECOND / 10);

    // An hour unasked builds up no more than it keeps at once.
    time.advance(60 * 60 * 1000);
    expect(pace.take(10_000)).toBe(PROBE_STEPS_KEPT_AT_ONCE);
  });

  test("a part of one builds up until it is a whole one", () => {
    const time: ReturnType<typeof clock> = clock();
    const pace: ProbeMonitorStepsPace = new ProbeMonitorStepsPace({
      perSecond: 2,
      atOnce: 2,
      now: time.now,
    });

    pace.take(2);

    time.advance(250);
    expect(pace.take(1)).toBe(0);

    time.advance(250);
    expect(pace.take(1)).toBe(1);
    expect(pace.take(1)).toBe(0);
  });

  test("never hands out more than asked, nor a part of one, nor anything for nothing or less", () => {
    const pace: ProbeMonitorStepsPace = new ProbeMonitorStepsPace({
      now: clock().now,
    });

    expect(pace.take(3)).toBe(3);
    expect(pace.take(2.7)).toBe(2);
    expect(pace.take(0)).toBe(0);
    expect(pace.take(-4)).toBe(0);
    // What it did not hand out is still there.
    expect(pace.take(PROBE_STEPS_KEPT_AT_ONCE)).toBe(
      PROBE_STEPS_KEPT_AT_ONCE - 5,
    );
  });

  test("a clock set back builds up nothing, and takes nothing away", () => {
    const time: ReturnType<typeof clock> = clock();
    const pace: ProbeMonitorStepsPace = new ProbeMonitorStepsPace({
      perSecond: 10,
      atOnce: 10,
      now: time.now,
    });

    pace.take(4);
    time.advance(-60_000);
    expect(pace.take(100)).toBe(6);

    time.advance(1000);
    expect(pace.take(100)).toBe(10);
  });
});
