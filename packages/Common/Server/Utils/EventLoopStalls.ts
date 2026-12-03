import { EventLoopUtilization, performance } from "perf_hooks";

/*
 * WHEN THIS PROCESS'S EVENT LOOP WAS BLOCKED, FOR WHAT WAITED ON IT
 * (issue #10108).
 *
 * An answer from a socket - a Postgres row, a ClickHouse result - is only
 * read when the event loop gets to it. While a piece of work holds the loop,
 * the answer waits in the socket, and whoever timed the request counts the
 * wait as the request's: TypeORM's slow-query log named a one-row SELECT by
 * id "slow" at 2.5 seconds, every one of them the time a grouped monitor's
 * evaluation held the loop.
 *
 * A timer ticks every TICK_MS. A tick that runs more than STALL_MS late says
 * the loop was blocked, and the loop's own account of its time
 * (performance.eventLoopUtilization) says for how long: the time it was busy
 * running something, rather than waiting for a socket or a timer, since the
 * tick before - it was free at that tick, or the tick would not have run.
 * The stretch is kept for a while. getBlockedStretchBefore says how long the
 * loop had been blocked right before a moment - the stretch going on now
 * (the tick is overdue), or one that has only just ended (its late tick was
 * the last, and the loop has waited for nothing since) - which is the most
 * an answer read at that moment can have waited for it: had the loop been
 * free before the stretch, the answer would have been read then.
 *
 * The tick only notices a stall; the loop's account measures it, however
 * coarse the tick. It ticked every 10 ms, measuring a stall by how late a
 * tick ran - a hundred wake-ups a second in every app, worker and
 * telemetry-writer process, idle or not, for a log whose threshold is a
 * second (#12178). Ten a second notice every stall longer than TICK_MS and
 * STALL_MS together; a shorter one can go unnoticed, a small part of a
 * statement that took a second. A stall the loop came to from waiting is
 * measured to the millisecond. One it came to from other work since the
 * tick before counts that work too, the account not telling the two apart:
 * never less than the stall, and at most a tick more - so the time Postgres
 * is said to have taken at least, it took.
 *
 * The timer starts on first use, and never keeps the process alive.
 */

export const EVENT_LOOP_TICK_MS: number = 100;

// How much later than due a tick must run to count as a blocked loop.
export const EVENT_LOOP_STALL_MS: number = 20;

/*
 * How long the loop may have waited for a socket or a timer since a stall's
 * late tick, for an answer read now to have waited through that stall. An
 * answer that arrived during the stall is read at the loop's next look at
 * its sockets, which returns at once: no wait to speak of.
 */
export const JUST_ENDED_IDLE_MS: number = 1;

// How long a stall is kept, for a request that started before it.
const KEPT_FOR_MS: number = 5 * 60 * 1000;
const KEPT_AT_MOST: number = 1024;

export interface EventLoopStall {
  startMs: number;
  endMs: number;
}

// The event loop's own account of its time since it started.
export interface EventLoopTime {
  // Running something: a callback, a timer, a promise's continuation.
  activeMs: number;
  // Waiting for a socket or a timer.
  idleMs: number;
}

// Where the loop's account comes from; tests give their own.
export type ReadEventLoopTimeFunction = () => EventLoopTime;

export const readEventLoopTime: ReadEventLoopTimeFunction =
  (): EventLoopTime => {
    if (typeof performance?.eventLoopUtilization !== "function") {
      // No account kept: a stall is then as long as its tick was late.
      return { activeMs: 0, idleMs: 0 };
    }

    const utilization: EventLoopUtilization =
      performance.eventLoopUtilization();

    return { activeMs: utilization.active, idleMs: utilization.idle };
  };

export default class EventLoopStalls {
  private static timer: NodeJS.Timeout | null = null;
  private static lastTickAt: number = 0;
  // The loop's account as it stood at the last tick.
  private static lastTickLoopTime: EventLoopTime = { activeMs: 0, idleMs: 0 };
  private static stalls: Array<EventLoopStall> = [];

  /*
   * Starts the timer, once. Called before every statement, so once it runs
   * it reads nothing - not the clock, not the loop's account.
   */
  public static start(nowMs?: number, loopTime?: EventLoopTime): void {
    if (EventLoopStalls.timer) {
      return;
    }

    EventLoopStalls.lastTickAt = nowMs ?? Date.now();
    EventLoopStalls.lastTickLoopTime = loopTime ?? readEventLoopTime();
    EventLoopStalls.timer = setInterval((): void => {
      EventLoopStalls.tick(Date.now());
    }, EVENT_LOOP_TICK_MS);

    // Never what keeps the process from exiting.
    if (typeof EventLoopStalls.timer.unref === "function") {
      EventLoopStalls.timer.unref();
    }
  }

  // Stops the timer and forgets every stall (for tests).
  public static stop(): void {
    if (EventLoopStalls.timer) {
      clearInterval(EventLoopStalls.timer);
    }

    EventLoopStalls.timer = null;
    EventLoopStalls.stalls = [];
    EventLoopStalls.lastTickAt = 0;
    EventLoopStalls.lastTickLoopTime = { activeMs: 0, idleMs: 0 };
  }

  public static isStarted(): boolean {
    return EventLoopStalls.timer !== null;
  }

  // A tick, at nowMs: a late one keeps the stretch the loop was blocked.
  public static tick(
    nowMs: number,
    loopTime: EventLoopTime = readEventLoopTime(),
  ): void {
    const sinceLastTickMs: number = nowMs - EventLoopStalls.lastTickAt;
    const lateMs: number = sinceLastTickMs - EVENT_LOOP_TICK_MS;

    if (lateMs > EVENT_LOOP_STALL_MS) {
      const blockedMs: number = EventLoopStalls.blockedSinceLastTick({
        sinceLastTickMs: sinceLastTickMs,
        lateMs: lateMs,
        loopTime: loopTime,
      });

      EventLoopStalls.stalls.push({ startMs: nowMs - blockedMs, endMs: nowMs });

      // Old stalls, and more than enough of them, go.
      const keptFrom: number = nowMs - KEPT_FOR_MS;
      let firstKept: number = 0;

      while (
        firstKept < EventLoopStalls.stalls.length &&
        (EventLoopStalls.stalls[firstKept]!.endMs < keptFrom ||
          EventLoopStalls.stalls.length - firstKept > KEPT_AT_MOST)
      ) {
        firstKept++;
      }

      if (firstKept > 0) {
        EventLoopStalls.stalls = EventLoopStalls.stalls.slice(firstKept);
      }
    }

    EventLoopStalls.lastTickAt = nowMs;
    EventLoopStalls.lastTickLoopTime = loopTime;
  }

  /*
   * How long the event loop had been blocked right before atMs: the most
   * something read at atMs - an answer from a socket - can have waited for
   * it. 0 when the loop was free just before, and when the timer has not
   * started.
   */
  public static getBlockedStretchBefore(
    atMs: number = Date.now(),
    loopTime: EventLoopTime = readEventLoopTime(),
  ): number {
    if (!EventLoopStalls.timer) {
      return 0;
    }

    /*
     * A stall that has only just ended: its late tick was the last one, and
     * the loop has waited for no socket and no timer since - so an answer
     * that came in during the stall has not been read before now. Blocked
     * again since, with no wait between, it is still the same stretch.
     */
    const last: EventLoopStall | undefined =
      EventLoopStalls.stalls[EventLoopStalls.stalls.length - 1];
    const idleSinceLastTickMs: number =
      loopTime.idleMs - EventLoopStalls.lastTickLoopTime.idleMs;

    if (
      last &&
      last.endMs === EventLoopStalls.lastTickAt &&
      atMs >= last.endMs &&
      idleSinceLastTickMs <= JUST_ENDED_IDLE_MS
    ) {
      return atMs - last.startMs;
    }

    const sinceLastTickMs: number = atMs - EventLoopStalls.lastTickAt;
    const overdueMs: number = sinceLastTickMs - EVENT_LOOP_TICK_MS;

    // Still blocked: the tick that was due has not run.
    if (overdueMs > EVENT_LOOP_STALL_MS) {
      return EventLoopStalls.blockedSinceLastTick({
        sinceLastTickMs: sinceLastTickMs,
        lateMs: overdueMs,
        loopTime: loopTime,
      });
    }

    return 0;
  }

  // The stalls kept, oldest first (for tests and diagnostics).
  public static getStalls(): Array<EventLoopStall> {
    return [...EventLoopStalls.stalls];
  }

  /*
   * How long the loop has been blocked, since a tick that ran, up to a
   * moment the next tick is lateMs late for: as long as the loop was busy
   * since that tick, and at least as late as the next one is - never longer
   * than the time since that tick.
   */
  private static blockedSinceLastTick(data: {
    sinceLastTickMs: number;
    lateMs: number;
    loopTime: EventLoopTime;
  }): number {
    const busyMs: number =
      data.loopTime.activeMs - EventLoopStalls.lastTickLoopTime.activeMs;

    return Math.max(
      0,
      Math.min(data.sinceLastTickMs, Math.max(data.lateMs, busyMs)),
    );
  }
}
