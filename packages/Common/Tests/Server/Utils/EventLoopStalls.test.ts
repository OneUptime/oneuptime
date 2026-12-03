import EventLoopStalls, {
  EVENT_LOOP_STALL_MS,
  EVENT_LOOP_TICK_MS,
  EventLoopStall,
  EventLoopTime,
  JUST_ENDED_IDLE_MS,
  readEventLoopTime,
} from "../../../Server/Utils/EventLoopStalls";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { performance } from "perf_hooks";

/*
 * WHEN THE EVENT LOOP WAS BLOCKED (issue #10108): what a statement timed
 * from send to read can have waited for this process rather than for its
 * database. The ticks are driven by hand at chosen times, each with the
 * loop's account of its own time as it would stand then, then for real with
 * a loop that is really blocked.
 */

const T0: number = 1_700_000_000_000;

const TICK: number = EVENT_LOOP_TICK_MS;

/*
 * The loop's account of its time, kept by hand: what
 * performance.eventLoopUtilization would say at a chosen moment.
 */
interface LoopAccount {
  // The loop ran something for ms.
  busy: (ms: number) => LoopAccount;
  // The loop waited for a socket or a timer for ms.
  idle: (ms: number) => LoopAccount;
  now: () => EventLoopTime;
}

function loopAccount(): LoopAccount {
  const time: EventLoopTime = { activeMs: 0, idleMs: 0 };
  const account: LoopAccount = {
    busy: (ms: number): LoopAccount => {
      time.activeMs += ms;
      return account;
    },
    idle: (ms: number): LoopAccount => {
      time.idleMs += ms;
      return account;
    },
    now: (): EventLoopTime => {
      return { ...time };
    },
  };

  return account;
}

function wait(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

function holdTheLoop(ms: number): void {
  const from: number = Date.now();

  while (Date.now() - from < ms) {
    // Holding the loop, as an evaluation did.
  }
}

afterEach(() => {
  EventLoopStalls.stop();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("EventLoopStalls", () => {
  test("says nothing before it is started", () => {
    expect(EventLoopStalls.isStarted()).toBe(false);
    expect(EventLoopStalls.getBlockedStretchBefore(T0)).toBe(0);
  });

  test("starts once, however often it is asked", () => {
    const timerOf: () => unknown = (): unknown => {
      return (EventLoopStalls as unknown as { timer: unknown }).timer;
    };

    EventLoopStalls.start();
    const first: unknown = timerOf();

    EventLoopStalls.start();
    EventLoopStalls.start();

    expect(first).not.toBeNull();
    expect(timerOf()).toBe(first);
    expect(EventLoopStalls.isStarted()).toBe(true);
  });

  // It is asked before every Postgres statement.
  test("asked to start while it runs, reads neither the clock nor the loop's account (#12178)", () => {
    EventLoopStalls.start();

    const loopReads: SpyInstance<typeof performance.eventLoopUtilization> =
      jest.spyOn(performance, "eventLoopUtilization");
    const clockReads: SpyInstance<typeof Date.now> = jest.spyOn(Date, "now");

    for (let statement: number = 0; statement < 1_000; statement++) {
      EventLoopStalls.start();
    }

    expect(loopReads).not.toHaveBeenCalled();
    expect(clockReads).not.toHaveBeenCalled();
  });

  /*
   * It ticked every 10 ms: a hundred wake-ups a second in every app, worker
   * and telemetry-writer process, idle or not, for a log whose threshold is
   * a second.
   */
  test("ticks ten times a second, not a hundred (#12178)", () => {
    jest.useFakeTimers();
    const tick: SpyInstance<typeof EventLoopStalls.tick> = jest.spyOn(
      EventLoopStalls,
      "tick",
    );

    EventLoopStalls.start();
    jest.advanceTimersByTime(1000);

    expect(tick).toHaveBeenCalledTimes(10);
    expect(EventLoopStalls.getStalls()).toEqual([]);
  });

  test("ticks on time are no stall", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());

    for (let tick: number = 1; tick <= 100; tick++) {
      // Waiting for sockets and timers most of the time, running a little.
      loop.idle(TICK - 2).busy(2);
      EventLoopStalls.tick(T0 + tick * TICK + 3, loop.now());
    }

    expect(EventLoopStalls.getStalls()).toEqual([]);
    expect(
      EventLoopStalls.getBlockedStretchBefore(
        T0 + 100 * TICK + 5,
        loop.idle(2).now(),
      ),
    ).toBe(0);
  });

  test("a late tick keeps the stretch the loop was busy, not only how late the tick ran (#12178)", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    EventLoopStalls.tick(
      T0 + TICK,
      loop
        .idle(TICK - 1)
        .busy(1)
        .now(),
    );

    // Free for 30 ms, then blocked for 2.5 s: the next tick runs that late.
    EventLoopStalls.tick(
      T0 + TICK + 30 + 2_500,
      loop.idle(30).busy(2_500).now(),
    );

    /*
     * Blocked from 30 ms after the tick that ran: by how late the next tick
     * ran, it would have been from when that one was due, 70 ms later.
     */
    expect(EventLoopStalls.getStalls()).toEqual([
      { startMs: T0 + TICK + 30, endMs: T0 + TICK + 2_530 },
    ]);
  });

  /*
   * The account says how long the loop was busy since the tick before, not
   * in how many pieces: work it did before it last waited counts with the
   * stall. Never less than the stall, never more than a tick over.
   */
  test("a stall the loop came to from other work counts that work too, never more than a tick over (#12178)", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    EventLoopStalls.tick(T0 + TICK, loop.idle(TICK).now());

    // Busy for 60 ms, waiting for 10, then blocked for 2.5 s.
    EventLoopStalls.tick(
      T0 + TICK + 2_570,
      loop.busy(60).idle(10).busy(2_500).now(),
    );

    const stalls: Array<EventLoopStall> = EventLoopStalls.getStalls();
    expect(stalls).toEqual([
      { startMs: T0 + TICK + 10, endMs: T0 + TICK + 2_570 },
    ]);

    const measuredMs: number = stalls[0]!.endMs - stalls[0]!.startMs;
    expect(measuredMs).toBeGreaterThanOrEqual(2_500);
    expect(measuredMs).toBeLessThanOrEqual(2_500 + TICK);
  });

  test("without the loop's account, a stall is as long as its tick was late", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    EventLoopStalls.tick(T0 + TICK, loop.now());
    EventLoopStalls.tick(T0 + TICK + 2_530, loop.now());

    expect(EventLoopStalls.getStalls()).toEqual([
      { startMs: T0 + 2 * TICK, endMs: T0 + TICK + 2_530 },
    ]);
  });

  test("an answer read while the loop is still blocked waited for as long as the loop has been busy", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    EventLoopStalls.tick(
      T0 + TICK,
      loop
        .idle(TICK - 1)
        .busy(1)
        .now(),
    );

    // Free for 10 ms, then blocked: the next tick has not run by the read.
    expect(
      EventLoopStalls.getBlockedStretchBefore(
        T0 + TICK + 10 + 2_600,
        loop.idle(10).busy(2_600).now(),
      ),
    ).toBe(2_600);
  });

  test("a stall a tick has only just noticed is measured whole (#12178)", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    EventLoopStalls.tick(T0 + TICK, loop.idle(TICK).now());

    /*
     * Blocked for 150 ms from the tick on: the next is 50 ms overdue, and
     * the loop has been busy for all 150.
     */
    expect(
      EventLoopStalls.getBlockedStretchBefore(
        T0 + TICK + 150,
        loop.busy(150).now(),
      ),
    ).toBe(150);
  });

  test("an answer read just after a stall ended, the loop having waited for nothing since, waited through all of it", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    EventLoopStalls.tick(T0 + TICK, loop.idle(TICK).now());
    EventLoopStalls.tick(
      T0 + TICK + 30 + 2_500,
      loop.idle(30).busy(2_500).now(),
    );

    const endedAt: number = T0 + TICK + 2_530;

    // Read at the loop's next look at its sockets, which returns at once.
    expect(
      EventLoopStalls.getBlockedStretchBefore(
        endedAt + 1,
        loop.idle(0.01).busy(1).now(),
      ),
    ).toBe(2_501);

    // Busy with other work since, and waiting for nothing: the same stretch.
    expect(
      EventLoopStalls.getBlockedStretchBefore(
        endedAt + 40,
        loop.busy(39).now(),
      ),
    ).toBe(2_540);
  });

  test("an answer read once the loop had waited for a socket or a timer again did not wait for that stall", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    EventLoopStalls.tick(T0 + TICK, loop.idle(TICK).now());
    EventLoopStalls.tick(
      T0 + TICK + 30 + 2_500,
      loop.idle(30).busy(2_500).now(),
    );

    const endedAt: number = T0 + TICK + 2_530;

    // It waited a few ms: an answer that was there would have been read.
    expect(
      EventLoopStalls.getBlockedStretchBefore(
        endedAt + 5,
        loop
          .idle(JUST_ENDED_IDLE_MS + 3)
          .busy(1)
          .now(),
      ),
    ).toBe(0);

    // Ticks on time since: the loop was free, the answer would have been read.
    let nowMs: number = endedAt + 5;

    for (let tick: number = 0; tick < 10; tick++) {
      nowMs += TICK;
      EventLoopStalls.tick(
        nowMs,
        loop
          .idle(TICK - 1)
          .busy(1)
          .now(),
      );
    }

    expect(
      EventLoopStalls.getBlockedStretchBefore(nowMs + 2, loop.idle(2).now()),
    ).toBe(0);
  });

  test("keeps the stalls of the last few minutes, and a bounded number of them", () => {
    const loop: LoopAccount = loopAccount();
    EventLoopStalls.start(T0, loop.now());
    let nowMs: number = T0;

    for (let stall: number = 0; stall < 3_000; stall++) {
      nowMs += TICK + EVENT_LOOP_STALL_MS + 15;
      loop.idle(TICK).busy(EVENT_LOOP_STALL_MS + 15);
      EventLoopStalls.tick(nowMs, loop.now());
    }

    const stalls: Array<EventLoopStall> = EventLoopStalls.getStalls();

    expect(stalls.length).toBeGreaterThan(0);
    expect(stalls.length).toBeLessThanOrEqual(1_024);
    expect(stalls[stalls.length - 1]!.endMs).toBe(nowMs);

    // Ten minutes later, the old ones are gone.
    EventLoopStalls.tick(nowMs + 10 * 60 * 1000, loop.busy(1).now());
    expect(EventLoopStalls.getStalls()).toHaveLength(1);
  });

  test("reads the loop's own account of its time", () => {
    const before: EventLoopTime = readEventLoopTime();

    holdTheLoop(50);

    const after: EventLoopTime = readEventLoopTime();

    expect(after.activeMs - before.activeMs).toBeGreaterThanOrEqual(45);
    expect(after.idleMs).toBeGreaterThanOrEqual(before.idleMs);
  });

  test("measures a loop that is really blocked, to the millisecond, however coarse the tick", async () => {
    EventLoopStalls.start();

    // Let it tick on time first.
    await wait(TICK + 50);

    holdTheLoop(300);

    /*
     * Read right after, as an answer that waited would be. A reading of how
     * late the tick is would say 200 to 300 ms, by where in its 100 ms the
     * hold began.
     */
    const blockedMs: number = EventLoopStalls.getBlockedStretchBefore();

    expect(blockedMs).toBeGreaterThanOrEqual(295);
    expect(blockedMs).toBeLessThan(300 + TICK + EVENT_LOOP_STALL_MS);

    // And once the loop has been free a while, nothing.
    await wait(TICK + 20);
    expect(EventLoopStalls.getBlockedStretchBefore()).toBe(0);
  });
});
