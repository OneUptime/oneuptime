/*
 * WHEN A PROBE'S WORKERS ASK FOR THEIR MONITORS (OneUptime issue #11333).
 *
 * Every minute, each worker of a probe asks the server for the monitors
 * that are due (Probe/Jobs/Monitor/FetchList), and the server hands each
 * one out stamped with its next whole minute. Each worker used to wait a
 * new random 0 to 45 seconds first, every minute, so a monitor checked every
 * minute was checked at one random second one minute and another the next:
 * 15 to 105 seconds apart.
 *
 * Now each worker asks at its own moment of the minute, the same moment
 * every minute, so what it is handed is checked a minute after it last was.
 * A probe's workers are spread evenly over the first `spreadMs` of the
 * minute: its first worker at a moment drawn once, as the probe starts, in
 * the first `spreadMs / workers`, and each next one `spreadMs / workers`
 * after the one before. So a probe's own workers never ask at once, and the
 * probes of a server - and the replicas of one probe, which share its id -
 * each ask at their own moments, spread over the minute as they were.
 *
 * Each worker's moment is counted from the start of the minute its tick
 * fired in: a tick fires at the minute's start (node-cron), and a little
 * late now and then, which its wait absorbs. A worker whose moment of the
 * minute has passed - a probe that has just started - asks at once.
 */
export default class ProbeFetchMoments {
  /*
   * Each worker's moment of the minute, in ms from its start: worker 1
   * first. `random` is a draw in [0, 1), made once for the probe.
   */
  public static getWorkerOffsetsMs(data: {
    workers: number;
    spreadMs: number;
    random: number;
  }): Array<number> {
    const workers: number = Math.max(1, Math.floor(data.workers) || 1);
    const spreadMs: number = Math.max(0, data.spreadMs) || 0;
    const random: number =
      Number.isFinite(data.random) && data.random >= 0 && data.random < 1
        ? data.random
        : 0;

    const stepMs: number = spreadMs / workers;
    const firstMs: number = random * stepMs;
    const offsets: Array<number> = [];

    for (let worker: number = 0; worker < workers; worker++) {
      offsets.push(Math.floor(firstMs + worker * stepMs));
    }

    return offsets;
  }

  /*
   * How long a worker whose moment is `offsetMs` waits, at `nowMs`, for its
   * moment of the minute it is in; none once that moment has passed.
   */
  public static getWaitMs(data: { offsetMs: number; nowMs: number }): number {
    const minuteStartMs: number = Math.floor(data.nowMs / 60000) * 60000;

    return Math.max(0, minuteStartMs + data.offsetMs - data.nowMs);
  }
}

/*
 * A ROUND THAT RUNS PAST THE NEXT MINUTE BRINGS THE PROBE'S MOMENTS EARLIER
 * (OneUptime issue #11508).
 *
 * A worker's round - from its first ask of a minute to the short batch that
 * ends it - should end before the next minute begins. One that runs past it:
 *
 *   - hands out, after the minute, the monitors it reaches then, each
 *     stamped with its schedule's next run after now, two minutes on: they
 *     miss a minute;
 *   - asks again, after the minute, for the ones it handed out before it,
 *     stamped for that minute and so due: they are checked a second time, a
 *     round after the first;
 *   - is still fetching when the cron's next tick fires, so it skips that
 *     tick (FetchList's workerRunsInProgress) and asks every other minute.
 *
 * Two probes of 300 one-minute monitors, a worker of 10 check slots each
 * and its moment at 47 s, missed 710 minutes in nine and asked every other
 * minute (#11482's measurement).
 *
 * So once a round runs too long, the probe's workers ask earlier. A round
 * that, asked at its worker's moment, would end later than ROUND_ENDS_BY_MS
 * into the minute moves every worker of the probe earlier by as much: its
 * overrun and a margin of NEXT_MINUTE_MS - ROUND_ENDS_BY_MS, so the next
 * round of that length ends in time. They move together, so they stay as
 * far apart as getWorkerOffsetsMs spread them, and the first goes no
 * earlier than the start of the minute. While rounds end with room to
 * spare, they move back towards the moments drawn, at most RETURN_STEP_MS
 * a minute and never so far that the round that allowed it would have run
 * past ROUND_ENDS_BY_MS: the probes of a server stay spread over the minute.
 *
 * A round that handed out nothing says nothing of how long a round takes,
 * and neither does one cut short - the server busy, a fetch that failed -
 * so neither moves anything. A probe whose round is longer than
 * ROUND_ENDS_BY_MS cannot keep up however early it asks: its moments go to
 * the start of the minute, and it is behind (Types/Probe/ProbeBehind).
 */

export const NEXT_MINUTE_MS: number = 60 * 1000;

// A round should end by this far into the minute: 5 s before the next.
export const ROUND_ENDS_BY_MS: number = 55 * 1000;

// Back towards the moments drawn by at most this much a minute.
export const RETURN_STEP_MS: number = 1000;

// One worker's round, as it ended.
export interface ProbeFetchRound {
  // Which worker, from 1.
  workerNumber: number;
  // The start of the minute whose tick began it, in ms since the epoch.
  minuteStartMs: number;
  // The moment of the minute it was asked at, in ms from the minute's start.
  offsetMs: number;
  // From its first ask to the answer that ended it.
  roundMs: number;
  // The monitors it was handed.
  handedOut: number;
}

export class ProbeFetchMomentKeeper {
  private readonly drawnOffsetsMs: Array<number>;
  private earlierByMs: number = 0;
  // The minute a round with room to spare last moved the moments back in.
  private lastReturnMinuteMs: number | null = null;

  // The workers' moments as drawn (getWorkerOffsetsMs), worker 1 first.
  public constructor(drawnOffsetsMs: Array<number>) {
    this.drawnOffsetsMs =
      drawnOffsetsMs.length > 0
        ? drawnOffsetsMs.map((offset: number): number => {
            return Math.max(0, Math.floor(offset) || 0);
          })
        : [0];
  }

  public getDrawnOffsetsMs(): Array<number> {
    return [...this.drawnOffsetsMs];
  }

  // How much earlier than drawn every worker asks now.
  public getEarlierByMs(): number {
    return this.earlierByMs;
  }

  // Worker `workerNumber`'s moment now (the first's, for any other).
  public getOffsetMs(workerNumber: number): number {
    return Math.max(0, this.getDrawnOffsetMs(workerNumber) - this.earlierByMs);
  }

  // Every worker's moment now, worker 1 first.
  public getOffsetsMs(): Array<number> {
    return this.drawnOffsetsMs.map((_offset: number, index: number): number => {
      return this.getOffsetMs(index + 1);
    });
  }

  /*
   * A worker's round has ended with the short batch that ends a round:
   * moves the moments, as the comment above says. Says how much earlier
   * than drawn the workers ask now, and whether that grew.
   */
  public noteRound(round: ProbeFetchRound): {
    earlierByMs: number;
    hasMovedEarlier: boolean;
  } {
    const before: number = this.earlierByMs;

    if (round.handedOut > 0 && Number.isFinite(round.roundMs)) {
      const drawnMs: number = this.getDrawnOffsetMs(round.workerNumber);
      const earlierByThenMs: number = Math.max(0, drawnMs - round.offsetMs);
      const overMs: number =
        round.offsetMs + Math.max(0, round.roundMs) - ROUND_ENDS_BY_MS;
      // The first worker never asks before the start of the minute.
      const mostEarlierByMs: number = this.drawnOffsetsMs[0]!;

      if (overMs > 0) {
        this.earlierByMs = Math.min(
          mostEarlierByMs,
          Math.max(this.earlierByMs, earlierByThenMs + overMs),
        );
      } else if (
        this.earlierByMs > 0 &&
        this.lastReturnMinuteMs !== round.minuteStartMs
      ) {
        // As little earlier as lets this round still end in time.
        const enoughMs: number = Math.max(0, earlierByThenMs + overMs);
        const backMs: number = Math.max(
          enoughMs,
          this.earlierByMs - RETURN_STEP_MS,
        );

        if (backMs < this.earlierByMs) {
          this.earlierByMs = backMs;
          this.lastReturnMinuteMs = round.minuteStartMs;
        }
      }
    }

    return {
      earlierByMs: this.earlierByMs,
      hasMovedEarlier: this.earlierByMs > before,
    };
  }

  // Back to the moments drawn: a probe that has just started.
  public reset(): void {
    this.earlierByMs = 0;
    this.lastReturnMinuteMs = null;
  }

  private getDrawnOffsetMs(workerNumber: number): number {
    return (
      this.drawnOffsetsMs[workerNumber - 1] ?? this.drawnOffsetsMs[0] ?? 0
    );
  }
}
