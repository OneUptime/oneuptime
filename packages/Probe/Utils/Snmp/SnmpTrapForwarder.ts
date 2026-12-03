import SnmpTrap from "Common/Types/Monitor/SnmpMonitor/SnmpTrap";
import logger from "Common/Server/Utils/Logger";

/*
 * THE TRAPS A PROBE HAS TAKEN, ON THEIR WAY TO ONEUPTIME IN BATCHES
 * (OneUptime issue #12315).
 *
 * Each trap used to be a request of its own: up to the receiver's rate
 * limit, 300 a minute, from every probe that hears a trap storm (a flapping
 * link, a stack rebooting), and each cost OneUptime the probe's
 * authentication, a push onto its sender's list and a deduplicated job. Now
 * traps go to /probe/snmp-trap/batch together. A batch goes once it holds
 * SNMP_TRAP_BATCH_MAX_TRAPS, or once its oldest trap has waited
 * SNMP_TRAP_BATCH_MAX_WAIT_MS. One that is not full takes every trap
 * waiting, so the next one's oldest came after it went, and goes a second
 * later at the earliest: a steady storm at the rate limit goes in sixty
 * requests a minute at most, not 300. OneUptime pushes each sender's traps
 * of a batch onto its list at once, and adds its job once.
 *
 *   - In order. One batch is out at a time, and the next goes only once it
 *     is answered, so a sender's traps reach OneUptime in the order they
 *     reached the probe: a linkDown before the linkUp after it. (Sent one
 *     request each, as they came, one trap could overtake another.)
 *   - A second at most added to a trap's way, while OneUptime answers in
 *     less: a trap taken while a batch is out waits for it, and a batch may
 *     take its request's 30 seconds.
 *   - Bounded. At most maxWaiting traps wait; past that the oldest are let
 *     go, and counted in the log. A batch that still fails after its tries
 *     is not kept to send again, as a trap was not before: under a storm,
 *     memory would grow for as long as OneUptime is away.
 *   - A OneUptime without the batch route (one older than the probe, while
 *     it is upgraded) answers 404. The batch's traps then go one at a time,
 *     in order, to the route every OneUptime has, and so does every batch
 *     for the next SNMP_TRAP_BATCH_ROUTE_RETRY_AFTER_MS.
 */

// The most traps one request carries.
export const SNMP_TRAP_BATCH_MAX_TRAPS: number = 50;

// The longest a trap waits for others before its batch goes.
export const SNMP_TRAP_BATCH_MAX_WAIT_MS: number = 1000;

/*
 * The fewest traps that may wait while OneUptime is slow, past which the
 * oldest are let go: a probe's receiver raises it to a minute of its rate
 * limit.
 */
export const MAX_SNMP_TRAPS_WAITING_TO_FORWARD: number = 2000;

// How long traps go one at a time after OneUptime had no batch route.
export const SNMP_TRAP_BATCH_ROUTE_RETRY_AFTER_MS: number = 5 * 60 * 1000;

// What OneUptime did with a batch: took it, or has no route for it.
export enum SnmpTrapBatchAnswer {
  Taken = "Taken",
  NoBatchRoute = "NoBatchRoute",
}

export interface SnmpTrapForwarderOptions {
  // Sends a batch. Throws when OneUptime did not take it.
  sendBatch: (traps: Array<SnmpTrap>) => Promise<SnmpTrapBatchAnswer>;
  // Sends one trap to the route every OneUptime has. Throws likewise.
  sendOne: (trap: SnmpTrap) => Promise<void>;
  maxTraps?: number | undefined;
  maxWaitMs?: number | undefined;
  maxWaiting?: number | undefined;
  batchRouteRetryAfterMs?: number | undefined;
  // Milliseconds on a clock that only moves forward; by default the process's.
  now?: (() => number) | undefined;
}

interface WaitingTrap {
  trap: SnmpTrap;
  takenAtMs: number;
}

export default class SnmpTrapForwarder {
  private readonly sendBatch: (
    traps: Array<SnmpTrap>,
  ) => Promise<SnmpTrapBatchAnswer>;
  private readonly sendOne: (trap: SnmpTrap) => Promise<void>;
  private readonly maxTraps: number;
  private readonly maxWaitMs: number;
  private readonly maxWaiting: number;
  private readonly batchRouteRetryAfterMs: number;
  private readonly now: () => number;

  private waiting: Array<WaitingTrap> = [];
  private droppedWhileWaiting: number = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  // The batches being sent, one after another, while one is due.
  private sending: Promise<void> | null = null;
  // While above 0, every waiting trap is due (flush).
  private flushes: number = 0;
  // Until when traps go one at a time: OneUptime had no batch route.
  private noBatchRouteUntilMs: number = 0;

  public constructor(options: SnmpTrapForwarderOptions) {
    this.sendBatch = options.sendBatch;
    this.sendOne = options.sendOne;
    this.maxTraps = Math.max(
      1,
      Math.floor(options.maxTraps ?? SNMP_TRAP_BATCH_MAX_TRAPS),
    );
    this.maxWaitMs = Math.max(
      0,
      options.maxWaitMs ?? SNMP_TRAP_BATCH_MAX_WAIT_MS,
    );
    this.maxWaiting = Math.max(
      this.maxTraps,
      Math.floor(options.maxWaiting ?? MAX_SNMP_TRAPS_WAITING_TO_FORWARD),
    );
    this.batchRouteRetryAfterMs =
      options.batchRouteRetryAfterMs ?? SNMP_TRAP_BATCH_ROUTE_RETRY_AFTER_MS;
    /*
     * Not the wall clock: one set back an hour would hold a trap back for
     * that hour. The global performance, read when asked, so a test can
     * stand in for it.
     */
    this.now =
      options.now ||
      ((): number => {
        return performance.now();
      });
  }

  /*
   * Takes a trap. It goes in a batch once one is full, or once the oldest
   * trap waiting has waited maxWaitMs, and after the batch out, if any.
   */
  public add(trap: SnmpTrap): void {
    this.waiting.push({ trap: trap, takenAtMs: this.now() });

    if (this.waiting.length > this.maxWaiting) {
      const dropped: number = this.waiting.length - this.maxWaiting;
      this.waiting.splice(0, dropped);
      this.droppedWhileWaiting += dropped;
    }

    // While a batch is out, what is due goes when it is answered.
    if (!this.sending) {
      this.sendOrWait();
    }
  }

  /*
   * Sends every trap waiting now, and those taken meanwhile, without
   * waiting for more. Resolves once none is left to send.
   */
  public async flush(): Promise<void> {
    this.flushes++;

    try {
      while (this.sending || this.waiting.length > 0) {
        await this.startSending();
      }
    } finally {
      this.flushes--;
    }
  }

  public getWaitingCount(): number {
    return this.waiting.length;
  }

  // Sends what is due, or waits until the oldest trap is.
  private sendOrWait(): void {
    if (this.isDue()) {
      void this.startSending();
      return;
    }

    this.startTimer();
  }

  private isDue(): boolean {
    const oldest: WaitingTrap | undefined = this.waiting[0];

    if (!oldest) {
      return false;
    }

    return (
      this.flushes > 0 ||
      this.waiting.length >= this.maxTraps ||
      this.now() - oldest.takenAtMs >= this.maxWaitMs
    );
  }

  private startSending(): Promise<void> {
    this.stopTimer();

    if (!this.sending) {
      this.sending = this.sendWhileDue().finally(() => {
        this.sending = null;
        // Due later, or taken after the last look: sent in time all the same.
        this.sendOrWait();
      });
    }

    return this.sending;
  }

  private async sendWhileDue(): Promise<void> {
    while (this.isDue()) {
      if (this.droppedWhileWaiting > 0) {
        logger.warn(
          `SNMP trap receiver: more than ${this.maxWaiting} traps were waiting for OneUptime, so the oldest ${this.droppedWhileWaiting} were not forwarded.`,
        );
        this.droppedWhileWaiting = 0;
      }

      const batch: Array<SnmpTrap> = this.waiting
        .splice(0, this.maxTraps)
        .map((waiting: WaitingTrap): SnmpTrap => {
          return waiting.trap;
        });

      await this.send(batch);
    }
  }

  private startTimer(): void {
    const oldest: WaitingTrap | undefined = this.waiting[0];

    if (this.timer || !oldest) {
      return;
    }

    this.timer = setTimeout(
      () => {
        this.timer = null;
        this.sendOrWait();
      },
      Math.max(0, oldest.takenAtMs + this.maxWaitMs - this.now()),
    );
    this.timer.unref?.();
  }

  private stopTimer(): void {
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  // Never throws: what OneUptime did not take is logged, and let go.
  private async send(batch: Array<SnmpTrap>): Promise<void> {
    if (this.now() >= this.noBatchRouteUntilMs) {
      try {
        if ((await this.sendBatch(batch)) === SnmpTrapBatchAnswer.Taken) {
          return;
        }
      } catch (err) {
        logger.error(`SNMP trap forward failed: ${err}`);
        return;
      }

      this.noBatchRouteUntilMs = this.now() + this.batchRouteRetryAfterMs;

      logger.warn(
        `SNMP trap receiver: OneUptime has no route for a batch of traps: it is older than this probe. Traps are sent one at a time for the next ${Math.round(
          this.batchRouteRetryAfterMs / 60000,
        )} minutes. Update OneUptime to have them sent together.`,
      );
    }

    for (const trap of batch) {
      try {
        await this.sendOne(trap);
      } catch (err) {
        logger.error(`SNMP trap forward failed: ${err}`);
      }
    }
  }
}
