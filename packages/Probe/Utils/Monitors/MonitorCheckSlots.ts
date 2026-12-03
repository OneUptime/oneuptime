import MonitorType from "Common/Types/Monitor/MonitorType";

/*
 * HOW MANY MONITOR CHECKS THIS PROBE RUNS AT ONCE (OneUptime issue #9488).
 *
 * The probe used to check a batch of monitors and then wait for its next
 * minute: PROBE_MONITORING_WORKERS workers fetched PROBE_MONITOR_FETCH_LIMIT
 * monitors each, once a minute. That was also the most it could check in a
 * minute - 50 with Docker Compose's defaults, 10 with a custom probe's - and
 * a probe with more one-minute monitors than that checked each of them
 * every two minutes or more while every page said they were checked every
 * minute.
 *
 * Now a worker fetches again while it is handed full batches, so the probe
 * checks every monitor that is due, and these slots are what keep that
 * bounded: the probe runs at most `capacity` checks at once, the
 * PROBE_MONITORING_WORKERS batches of PROBE_MONITOR_FETCH_LIMIT it always
 * ran at its busiest. A worker reserves room before it asks for monitors,
 * and each check gives its slot back when it settles, so a worker can ask
 * again while one slow check is still running - one slow monitor holds its
 * own slot, never the whole batch it came in.
 *
 * Waiting workers are served in the order they asked, and a worker that
 * wants a whole batch takes what has come free once there is room for
 * `atLeast` of it: a batch of ten does not wait for the last of ten slow
 * checks before it asks for five more monitors.
 */

interface SlotWaiter {
  want: number;
  atLeast: number;
  resolve: (taken: number) => void;
}

export interface MonitorCheckSlotsOptions {
  /*
   * Optional upper bound on queued waiters (#12027). When reached, additional
   * reservations that cannot be satisfied immediately are rejected instead of
   * growing memory without bound.
   */
  maxWaiters?: number | undefined;
}

export default class MonitorCheckSlots {
  private readonly capacity: number;
  private readonly maxWaiters: number | null;
  private inUse: number = 0;
  private rejectedWaiters: number = 0;
  private readonly waiters: Array<SlotWaiter> = [];

  public constructor(
    capacity: number,
    options?: MonitorCheckSlotsOptions | undefined,
  ) {
    this.capacity = Math.max(1, Math.floor(capacity) || 1);
    this.maxWaiters =
      options?.maxWaiters !== undefined && Number.isFinite(options.maxWaiters)
        ? Math.max(0, Math.floor(options.maxWaiters))
        : null;
  }

  // The most checks that run at once.
  public getCapacity(): number {
    return this.capacity;
  }

  public getMaxWaiters(): number | null {
    return this.maxWaiters;
  }

  // The checks running now, and the room reserved for monitors being fetched.
  public getInUse(): number {
    return this.inUse;
  }

  public getFree(): number {
    return Math.max(0, this.capacity - this.inUse);
  }

  // Workers waiting for room.
  public getWaiting(): number {
    return this.waiters.length;
  }

  // Reservations refused because the bounded waiter queue was already full.
  public getRejectedCount(): number {
    return this.rejectedWaiters;
  }

  public isWaiterQueueFull(): boolean {
    return this.maxWaiters !== null && this.waiters.length >= this.maxWaiters;
  }

  public hasReserveCapacity(atLeast: number = 1): boolean {
    const enough: number = Math.min(
      this.capacity,
      Math.max(1, Math.floor(atLeast) || 1),
    );

    if (this.waiters.length === 0 && this.getFree() >= enough) {
      return true;
    }

    return !this.isWaiterQueueFull();
  }

  /*
   * Non-throwing bounded reservation: returns a Promise<number> when room is
   * free or the waiter queue still has capacity, or null immediately when the
   * bounded waiter queue is full (incrementing getRejectedCount()).
   */
  public tryReserve(
    want: number,
    atLeast: number = want,
  ): Promise<number> | null {
    const wanted: number = Math.max(1, Math.floor(want) || 1);
    const enough: number = Math.min(
      wanted,
      this.capacity,
      Math.max(1, Math.floor(atLeast) || 1),
    );

    if (this.waiters.length === 0 && this.getFree() >= enough) {
      const taken: number = Math.min(wanted, this.getFree());
      this.inUse += taken;
      return Promise.resolve(taken);
    }

    if (this.isWaiterQueueFull()) {
      this.rejectedWaiters++;
      return null;
    }

    return new Promise<number>((resolve: (taken: number) => void) => {
      this.waiters.push({ want: wanted, atLeast: enough, resolve: resolve });
    });
  }

  /*
   * Waits for room, then takes up to `want` slots - at least `atLeast` of
   * them, and never more than are free - and says how many it took. Resolves
   * at once when that much is free and nobody asked first, or resolves 0 when
   * `maxWaiters` is set and the waiter queue is full.
   */
  public reserve(want: number, atLeast: number = want): Promise<number> {
    const reservation: Promise<number> | null = this.tryReserve(want, atLeast);

    if (reservation === null) {
      return Promise.resolve(0);
    }

    return reservation;
  }

  /*
   * Takes `count` slots now, room or not: the server handed out more
   * monitors than were asked for, and every one of them is already claimed,
   * so it is checked. The count comes back down as those checks settle.
   */
  public take(count: number): void {
    const taken: number = Math.max(0, Math.floor(count) || 0);

    this.inUse += taken;
  }

  // Gives `count` slots back, and lets the waiting workers in, first come first.
  public release(count: number): void {
    const released: number = Math.max(0, Math.floor(count) || 0);

    if (released === 0) {
      return;
    }

    this.inUse = Math.max(0, this.inUse - released);

    while (this.waiters.length > 0) {
      const first: SlotWaiter = this.waiters[0]!;

      if (this.getFree() < first.atLeast) {
        return;
      }

      this.waiters.shift();

      const taken: number = Math.min(first.want, this.getFree());
      this.inUse += taken;
      first.resolve(taken);
    }
  }

  /*
   * Test seam: forget every check, and answer every waiting worker with no
   * room, which asks for nothing.
   */
  public reset(): void {
    this.inUse = 0;
    this.rejectedWaiters = 0;

    for (const waiter of this.waiters.splice(0)) {
      waiter.resolve(0);
    }
  }
}

export enum MonitorCheckLane {
  Lightweight = "lightweight",
  Synthetic = "synthetic",
}

/*
 * Splits probe check concurrency into a lightweight lane (HTTP/API/Ping/Port/DNS/etc.)
 * and a dedicated synthetic lane (Playwright browser checks) so slow browser
 * scripts can never starve fast lightweight checks (#11745). The synthetic lane
 * enforces a bounded waiter queue cap (#12027) so synthetic backlogs never pile
 * up unboundedly in probe memory.
 *
 * ROOM IN THE SYNTHETIC LANE (#12299). The lane holds as many synthetic
 * checks as it has slots and places in its queue. A worker holds room for
 * the synthetic monitors it may be handed before it asks for monitors, and
 * sends that room with its request, so the server hands out no more than
 * that; each synthetic check keeps its place until it settles, and the room
 * the answer did not use goes back. Workers asking at once each hold their
 * own room, so together they never take more than the lane has, and a
 * synthetic monitor the server hands out always has a place.
 */
export class SplitMonitorCheckSlots {
  public readonly lightweight: MonitorCheckSlots;
  public readonly synthetic: MonitorCheckSlots;
  /*
   * The synthetic checks the lane has taken in: room held for a fetch, and
   * checks waiting for a slot or running.
   */
  private syntheticHeld: number = 0;

  public constructor(data: {
    lightweightCapacity: number;
    syntheticCapacity: number;
    syntheticMaxWaiters?: number | undefined;
  }) {
    const syntheticCapacity: number = Math.max(
      1,
      Math.floor(data.syntheticCapacity) || 1,
    );
    const syntheticMaxWaiters: number =
      data.syntheticMaxWaiters !== undefined
        ? Math.max(0, Math.floor(data.syntheticMaxWaiters))
        : Math.max(4, syntheticCapacity * 4);

    this.lightweight = new MonitorCheckSlots(data.lightweightCapacity);
    this.synthetic = new MonitorCheckSlots(syntheticCapacity, {
      maxWaiters: syntheticMaxWaiters,
    });
  }

  public static laneForMonitorType(
    monitorType: MonitorType | undefined,
  ): MonitorCheckLane {
    return monitorType === MonitorType.SyntheticMonitor
      ? MonitorCheckLane.Synthetic
      : MonitorCheckLane.Lightweight;
  }

  public getLaneSlots(lane: MonitorCheckLane): MonitorCheckSlots {
    return lane === MonitorCheckLane.Synthetic
      ? this.synthetic
      : this.lightweight;
  }

  public getSyntheticWaiterCount(): number {
    return this.synthetic.getWaiting();
  }

  public getSyntheticRejectedCount(): number {
    return this.synthetic.getRejectedCount();
  }

  // How many synthetic checks the lane holds at most: its slots and its queue.
  public getSyntheticLaneSize(): number {
    return this.synthetic.getCapacity() + (this.synthetic.getMaxWaiters() || 0);
  }

  // The synthetic checks the lane has taken in (getSyntheticRoom).
  public getSyntheticHeld(): number {
    return this.syntheticHeld;
  }

  /*
   * Room for more synthetic checks: what the lane holds, less what it has
   * taken in - and never more than its free slots and free places in its
   * queue, should a check have taken a slot without holding room.
   */
  public getSyntheticRoom(): number {
    const placesLeft: number =
      this.synthetic.getFree() +
      Math.max(
        0,
        (this.synthetic.getMaxWaiters() || 0) - this.synthetic.getWaiting(),
      );

    return Math.max(
      0,
      Math.min(this.getSyntheticLaneSize() - this.syntheticHeld, placesLeft),
    );
  }

  // Holds up to `want` of the lane's room, and says how much it held.
  public holdSyntheticRoom(want: number): number {
    const held: number = Math.min(
      Math.max(0, Math.floor(want) || 0),
      this.getSyntheticRoom(),
    );

    this.syntheticHeld += held;

    return held;
  }

  /*
   * Takes `count` of the lane's room, room or not: a server from before
   * #12299 handed out more synthetic monitors than the room it was sent.
   * Each still takes a place in the lane if it has one, as before #12299;
   * the count comes back down as they settle.
   */
  public takeSyntheticRoom(count: number): void {
    this.syntheticHeld += Math.max(0, Math.floor(count) || 0);
  }

  // Gives back `count` of the room held.
  public releaseSyntheticRoom(count: number): void {
    const released: number = Math.max(0, Math.floor(count) || 0);

    this.syntheticHeld = Math.max(0, this.syntheticHeld - released);
  }

  /*
   * The lane itself is full: no free slot, and no place in its queue, so a
   * synthetic check handed out now is skipped (#12027). Room held for a
   * fetch still out is not counted: a server from before #12299 hands out
   * synthetic monitors whatever room was held, and each takes a place while
   * the lane has one.
   */
  public isSyntheticSaturated(): boolean {
    return !this.synthetic.hasReserveCapacity(1);
  }

  public reset(): void {
    this.lightweight.reset();
    this.synthetic.reset();
    this.syntheticHeld = 0;
  }
}
