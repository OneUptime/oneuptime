import { afterEach, describe, expect, test } from "@jest/globals";
import { performance as realClock } from "perf_hooks";
import EventLoop, {
  EVENT_LOOP_BUDGET_MS,
  EventLoopBudget,
} from "../../../Server/Utils/EventLoop";
import { SlicedWorkSteps } from "../../../Utils/SlicedWork";

/*
 * AN EVENT LOOP BUDGET UNDER A TEST'S FAKE TIMERS (#11583).
 *
 * Sliced work - a grouped monitor's evaluation, say - hands the event loop
 * back once the work since the last time took EVENT_LOOP_BUDGET_MS, through
 * setImmediate (a timer where there is none). Under jest's fake timers those
 * are the test's, and run only when the test moves time on. The budget read
 * perf_hooks' clock, which no fake timer replaces, so on a runner slow
 * enough for one stretch of the work to take the budget in real time the
 * work handed the loop back to a timer nothing would run, and the test
 * waited until it timed out: MonitorResourceAllValuesWindow and
 * CriteriaBandsEveryMonitorType each did, once, on the 18.0.0 release
 * branch. The budget reads the clock the fake timers keep now, so under them
 * it is spent only when the test moves time on.
 */

// Real time, spent as a slow runner spends it: no fake timer stops this clock.
function takeRealTime(ms: number): void {
  const until: number = realClock.now() + ms;

  while (realClock.now() < until) {
    // The work of a slow runner.
  }
}

describe("an event loop budget under a test's fake timers (#11583)", () => {
  afterEach(() => {
    jest.useRealTimers();
  });

  test("is not spent by real time while the test holds time still", () => {
    jest.useFakeTimers();
    const budget: EventLoopBudget = new EventLoopBudget();

    takeRealTime(EVENT_LOOP_BUDGET_MS * 2);

    expect(budget.isSpent()).toBe(false);
  });

  test("is spent once the test moves time on by the budget", () => {
    jest.useFakeTimers();
    const budget: EventLoopBudget = new EventLoopBudget();

    jest.advanceTimersByTime(EVENT_LOOP_BUDGET_MS);

    expect(budget.isSpent()).toBe(true);
  });

  test("sliced work each stretch of which takes the budget in real time runs to its end", async () => {
    jest.useFakeTimers();

    function* work(): SlicedWorkSteps<number> {
      let stretches: number = 0;

      for (let stretch: number = 0; stretch < 3; stretch++) {
        takeRealTime(EVENT_LOOP_BUDGET_MS * 2);
        stretches++;
        yield;
      }

      return stretches;
    }

    await expect(EventLoop.runInSlices(work())).resolves.toBe(3);
  }, 10_000);

  test("without fake timers it keeps real time, as a server does", () => {
    const budget: EventLoopBudget = new EventLoopBudget();

    takeRealTime(EVENT_LOOP_BUDGET_MS * 2);

    expect(budget.isSpent()).toBe(true);
  });
});
