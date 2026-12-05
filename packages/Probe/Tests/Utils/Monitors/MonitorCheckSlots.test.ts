import { describe, expect, test } from "@jest/globals";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorCheckSlots, {
  MonitorCheckLane,
  SplitMonitorCheckSlots,
} from "../../../Utils/Monitors/MonitorCheckSlots";

/*
 * The slots that bound how many monitor checks a probe runs at once
 * (OneUptime issue #9488). A worker reserves room before it asks the server
 * for monitors and each check gives its slot back when it settles, so the
 * probe can keep asking while monitors are due without ever running more
 * checks than PROBE_MONITORING_WORKERS x PROBE_MONITOR_FETCH_LIMIT.
 */

async function flushMicrotasks(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
}

// A reservation, and whether it has been answered yet.
function watch(reservation: Promise<number>): {
  taken: () => number | undefined;
} {
  let taken: number | undefined = undefined;

  void reservation.then((value: number) => {
    taken = value;
  });

  return {
    taken: (): number | undefined => {
      return taken;
    },
  };
}

describe("MonitorCheckSlots", () => {
  test("holds at least one slot, whatever it is given", () => {
    expect(new MonitorCheckSlots(0).getCapacity()).toBe(1);
    expect(new MonitorCheckSlots(-5).getCapacity()).toBe(1);
    expect(new MonitorCheckSlots(Number.NaN).getCapacity()).toBe(1);
    expect(new MonitorCheckSlots(7.9).getCapacity()).toBe(7);
    expect(new MonitorCheckSlots(50).getCapacity()).toBe(50);
  });

  test("a reservation with room is answered at once, with what was asked for", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(50);

    await expect(slots.reserve(10, 5)).resolves.toBe(10);
    expect(slots.getInUse()).toBe(10);
    expect(slots.getFree()).toBe(40);
  });

  test("with less room than a batch but enough to ask, it takes what is free", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    await slots.reserve(10, 5);
    slots.release(6);

    // Six free of the ten wanted: enough to ask, so six are taken.
    await expect(slots.reserve(10, 5)).resolves.toBe(6);
    expect(slots.getFree()).toBe(0);
  });

  test("with too little room it waits, and is answered once enough comes free", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    await slots.reserve(10, 5);

    const waiting: { taken: () => number | undefined } = watch(
      slots.reserve(10, 5),
    );

    await flushMicrotasks();
    expect(waiting.taken()).toBeUndefined();
    expect(slots.getWaiting()).toBe(1);

    // Checks settle one at a time: four free is not yet enough to ask.
    for (let settled: number = 0; settled < 4; settled++) {
      slots.release(1);
    }

    await flushMicrotasks();
    expect(waiting.taken()).toBeUndefined();

    slots.release(1);
    await flushMicrotasks();

    // Five free: the waiting worker asks for those five, not the ten.
    expect(waiting.taken()).toBe(5);
    expect(slots.getWaiting()).toBe(0);
    expect(slots.getInUse()).toBe(10);
  });

  test("one slow check out of a batch does not hold the next request back", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    await slots.reserve(10, 5);

    const next: { taken: () => number | undefined } = watch(
      slots.reserve(10, 5),
    );

    // Nine of the batch's ten checks settle; the tenth is still running.
    for (let settled: number = 0; settled < 9; settled++) {
      slots.release(1);
    }

    await flushMicrotasks();

    // The next request went out with room for five; four more are free.
    expect(next.taken()).toBe(5);
    expect(slots.getFree()).toBe(4);
  });

  test("waiting workers are answered in the order they asked; a later one never jumps ahead", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    await slots.reserve(10, 10);

    const first: { taken: () => number | undefined } = watch(
      slots.reserve(10, 8),
    );
    // Would fit in less room, but asked second.
    const second: { taken: () => number | undefined } = watch(
      slots.reserve(2, 2),
    );

    slots.release(3);
    await flushMicrotasks();

    expect(first.taken()).toBeUndefined();
    expect(second.taken()).toBeUndefined();

    slots.release(5);
    await flushMicrotasks();

    expect(first.taken()).toBe(8);
    expect(second.taken()).toBeUndefined();

    slots.release(2);
    await flushMicrotasks();

    expect(second.taken()).toBe(2);
  });

  test("a reservation that does not wait never jumps ahead of workers already waiting", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    await slots.reserve(10, 10);

    const waiting: { taken: () => number | undefined } = watch(
      slots.reserve(10, 10),
    );

    slots.release(4);

    // Four free would answer this one, but the worker before it waits for ten.
    const later: { taken: () => number | undefined } = watch(
      slots.reserve(4, 4),
    );

    await flushMicrotasks();
    expect(waiting.taken()).toBeUndefined();
    expect(later.taken()).toBeUndefined();

    slots.release(6);
    await flushMicrotasks();
    expect(waiting.taken()).toBe(10);
  });

  test("one release lets in every waiting worker there is room for", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(20);

    await slots.reserve(20, 20);

    const a: { taken: () => number | undefined } = watch(slots.reserve(5, 5));
    const b: { taken: () => number | undefined } = watch(slots.reserve(5, 5));
    const c: { taken: () => number | undefined } = watch(slots.reserve(5, 5));

    slots.release(12);
    await flushMicrotasks();

    expect(a.taken()).toBe(5);
    expect(b.taken()).toBe(5);
    // Two left: not enough for the third.
    expect(c.taken()).toBeUndefined();
    expect(slots.getFree()).toBe(2);
  });

  test("a batch wanted bigger than every slot is answered with every slot", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(5);

    await expect(slots.reserve(10, 10)).resolves.toBe(5);
    expect(slots.getFree()).toBe(0);
  });

  test("more checks than slots, when the server hands out more than it was asked for, are counted and come back", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    await slots.reserve(10, 5);
    slots.take(5);

    expect(slots.getInUse()).toBe(15);
    expect(slots.getFree()).toBe(0);

    const waiting: { taken: () => number | undefined } = watch(
      slots.reserve(10, 5),
    );

    // Ten settle: five in use, five free - enough to ask again.
    slots.release(10);
    await flushMicrotasks();

    expect(waiting.taken()).toBe(5);
    expect(slots.getInUse()).toBe(10);
  });

  test("counts it cannot use are ignored, and nothing goes below zero", () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    slots.release(3);
    slots.release(-2);
    slots.release(Number.NaN);
    slots.take(-4);
    slots.take(Number.NaN);

    expect(slots.getInUse()).toBe(0);
    expect(slots.getFree()).toBe(10);
  });

  test("reset frees every slot and answers every waiting worker with no room", async () => {
    const slots: MonitorCheckSlots = new MonitorCheckSlots(10);

    await slots.reserve(10, 10);

    const waiting: Promise<number> = slots.reserve(10, 5);

    slots.reset();

    await expect(waiting).resolves.toBe(0);
    expect(slots.getInUse()).toBe(0);
    expect(slots.getWaiting()).toBe(0);
  });

  describe("bounded waiter queue backpressure (#12027)", () => {
    test("tryReserve rejects with null once maxWaiters is reached and tracks rejected count", async () => {
      const slots: MonitorCheckSlots = new MonitorCheckSlots(2, {
        maxWaiters: 2,
      });

      expect(slots.getMaxWaiters()).toBe(2);
      expect(slots.isWaiterQueueFull()).toBe(false);
      expect(slots.hasReserveCapacity(1)).toBe(true);

      // Fill the 2 running slots.
      await expect(slots.tryReserve(1, 1)).resolves.toBe(1);
      await expect(slots.tryReserve(1, 1)).resolves.toBe(1);
      expect(slots.getFree()).toBe(0);
      expect(slots.hasReserveCapacity(1)).toBe(true);

      // Fill the 2 bounded waiter slots.
      const w1: Promise<number> | null = slots.tryReserve(1, 1);
      const w2: Promise<number> | null = slots.tryReserve(1, 1);
      expect(w1).not.toBeNull();
      expect(w2).not.toBeNull();
      expect(slots.getWaiting()).toBe(2);
      expect(slots.isWaiterQueueFull()).toBe(true);
      expect(slots.hasReserveCapacity(1)).toBe(false);

      // Additional reservations are rejected without growing waiters.
      expect(slots.tryReserve(1, 1)).toBeNull();
      expect(slots.getWaiting()).toBe(2);
      expect(slots.getRejectedCount()).toBe(1);

      // reserve() delegates to tryReserve() and resolves 0 on rejection.
      await expect(slots.reserve(1, 1)).resolves.toBe(0);
      expect(slots.getWaiting()).toBe(2);
      expect(slots.getRejectedCount()).toBe(2);

      // Releasing one slot wakes the first waiter and frees waiter capacity.
      slots.release(1);
      await expect(w1!).resolves.toBe(1);
      expect(slots.getWaiting()).toBe(1);
      expect(slots.isWaiterQueueFull()).toBe(false);
      expect(slots.hasReserveCapacity(1)).toBe(true);

      const w3: Promise<number> | null = slots.tryReserve(1, 1);
      expect(w3).not.toBeNull();
      expect(slots.getWaiting()).toBe(2);

      // reset() resolves remaining waiters with 0 and clears rejectedWaiters.
      slots.reset();
      await expect(w2!).resolves.toBe(0);
      await expect(w3!).resolves.toBe(0);
      expect(slots.getRejectedCount()).toBe(0);
      expect(slots.getWaiting()).toBe(0);
    });

    test("maxWaiters: 0 still allows immediate reservations while slots are free and rejects once full", async () => {
      const slots: MonitorCheckSlots = new MonitorCheckSlots(2, {
        maxWaiters: 0,
      });

      expect(slots.hasReserveCapacity(1)).toBe(true);
      await expect(slots.tryReserve(1, 1)).resolves.toBe(1);
      expect(slots.hasReserveCapacity(1)).toBe(true);
      await expect(slots.tryReserve(1, 1)).resolves.toBe(1);

      // Now all running slots are full and no waiters are allowed.
      expect(slots.hasReserveCapacity(1)).toBe(false);
      expect(slots.tryReserve(1, 1)).toBeNull();
      expect(slots.getRejectedCount()).toBe(1);

      // Releasing one slot restores capacity immediately.
      slots.release(1);
      expect(slots.hasReserveCapacity(1)).toBe(true);
      await expect(slots.tryReserve(1, 1)).resolves.toBe(1);
    });

    test("SplitMonitorCheckSlots bounds the synthetic waiter queue without affecting the lightweight lane", async () => {
      const split: SplitMonitorCheckSlots = new SplitMonitorCheckSlots({
        lightweightCapacity: 10,
        syntheticCapacity: 2,
        syntheticMaxWaiters: 3,
      });

      expect(split.lightweight.getMaxWaiters()).toBeNull();
      expect(split.synthetic.getMaxWaiters()).toBe(3);
      expect(split.getLaneSlots(MonitorCheckLane.Synthetic)).toBe(
        split.synthetic,
      );
      expect(
        SplitMonitorCheckSlots.laneForMonitorType(MonitorType.SyntheticMonitor),
      ).toBe(MonitorCheckLane.Synthetic);
      expect(split.isSyntheticSaturated()).toBe(false);

      // 2 running + 3 waiting fills synthetic lane.
      await expect(split.synthetic.tryReserve(1, 1)).resolves.toBe(1);
      await expect(split.synthetic.tryReserve(1, 1)).resolves.toBe(1);
      const waiters: Array<Promise<number>> = [
        split.synthetic.tryReserve(1, 1)!,
        split.synthetic.tryReserve(1, 1)!,
        split.synthetic.tryReserve(1, 1)!,
      ];
      expect(split.getSyntheticWaiterCount()).toBe(3);
      expect(split.isSyntheticSaturated()).toBe(true);

      // Next synthetic check is rejected.
      expect(split.synthetic.tryReserve(1, 1)).toBeNull();
      expect(split.getSyntheticRejectedCount()).toBe(1);

      // Lightweight lane stays completely unaffected.
      expect(split.lightweight.hasReserveCapacity(10)).toBe(true);
      await expect(split.lightweight.reserve(10, 10)).resolves.toBe(10);

      split.reset();
      await Promise.all(waiters);
      expect(split.getSyntheticWaiterCount()).toBe(0);
      expect(split.getSyntheticRejectedCount()).toBe(0);
      expect(split.isSyntheticSaturated()).toBe(false);
    });
  });

  describe("room in the synthetic lane (#12299)", () => {
    function makeSplit(): SplitMonitorCheckSlots {
      return new SplitMonitorCheckSlots({
        lightweightCapacity: 10,
        syntheticCapacity: 2,
        syntheticMaxWaiters: 3,
      });
    }

    test("the lane holds its slots and its queue: that is its room, before anything is held", () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      expect(split.getSyntheticLaneSize()).toBe(5);
      expect(split.getSyntheticRoom()).toBe(5);
      expect(split.getSyntheticHeld()).toBe(0);
    });

    test("holding takes what is asked for while there is room, and no more than there is", () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      expect(split.holdSyntheticRoom(3)).toBe(3);
      expect(split.getSyntheticRoom()).toBe(2);
      expect(split.holdSyntheticRoom(10)).toBe(2);
      expect(split.getSyntheticRoom()).toBe(0);
      expect(split.holdSyntheticRoom(4)).toBe(0);
      expect(split.getSyntheticHeld()).toBe(5);
    });

    test("two holds at once never add up to more than the lane", () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      const first: number = split.holdSyntheticRoom(4);
      const second: number = split.holdSyntheticRoom(4);

      expect(first + second).toBe(5);
      expect(split.getSyntheticHeld()).toBe(5);
    });

    test("room given back is room again, and nothing goes below zero", () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      split.holdSyntheticRoom(5);
      split.releaseSyntheticRoom(2);
      expect(split.getSyntheticRoom()).toBe(2);

      split.releaseSyntheticRoom(99);
      expect(split.getSyntheticHeld()).toBe(0);
      expect(split.getSyntheticRoom()).toBe(5);

      split.releaseSyntheticRoom(-3);
      split.releaseSyntheticRoom(Number.NaN);
      expect(split.getSyntheticHeld()).toBe(0);
      expect(split.holdSyntheticRoom(-2)).toBe(0);
      expect(split.holdSyntheticRoom(Number.NaN)).toBe(0);
      expect(split.getSyntheticHeld()).toBe(0);
    });

    test("every held place a check takes fits the lane: none is turned away", async () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      const held: number = split.holdSyntheticRoom(5);
      const checks: Array<Promise<number> | null> = [];
      for (let i: number = 0; i < held; i++) {
        checks.push(split.synthetic.tryReserve(1, 1));
      }

      expect(
        checks.every((check: Promise<number> | null) => {
          return check !== null;
        }),
      ).toBe(true);
      expect(split.synthetic.getInUse()).toBe(2);
      expect(split.getSyntheticWaiterCount()).toBe(3);
      expect(split.getSyntheticRejectedCount()).toBe(0);
      expect(split.isSyntheticSaturated()).toBe(true);

      // A check settles: its slot goes to the first waiting one, its place back to the lane.
      split.synthetic.release(1);
      split.releaseSyntheticRoom(1);
      expect(split.getSyntheticWaiterCount()).toBe(2);
      expect(split.getSyntheticRoom()).toBe(1);
      expect(split.isSyntheticSaturated()).toBe(false);

      split.reset();
      await Promise.all(
        checks.map((check: Promise<number> | null): Promise<number> => {
          return check || Promise.resolve(0);
        }),
      );
    });

    test("room is never more than the lane's free slots and queue places, should a check have taken one without holding it", () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      split.synthetic.tryReserve(1, 1);
      split.synthetic.tryReserve(1, 1);
      split.synthetic.tryReserve(1, 1);

      expect(split.getSyntheticHeld()).toBe(0);
      expect(split.getSyntheticRoom()).toBe(2);
      expect(split.holdSyntheticRoom(5)).toBe(2);
    });

    test("room held for a fetch still out is not the lane being full: an older server's monitors still take its free places", () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      split.holdSyntheticRoom(5);
      expect(split.getSyntheticRoom()).toBe(0);
      expect(split.isSyntheticSaturated()).toBe(false);

      // An older server handed out one past the room: it takes a place the lane has.
      split.takeSyntheticRoom(1);
      expect(split.getSyntheticHeld()).toBe(6);
      expect(split.synthetic.tryReserve(1, 1)).not.toBeNull();
      expect(split.getSyntheticRoom()).toBe(0);

      split.releaseSyntheticRoom(6);
      expect(split.getSyntheticRoom()).toBe(4);
    });

    test("reset forgets every place held", () => {
      const split: SplitMonitorCheckSlots = makeSplit();

      split.holdSyntheticRoom(4);
      split.takeSyntheticRoom(3);
      split.reset();

      expect(split.getSyntheticHeld()).toBe(0);
      expect(split.getSyntheticRoom()).toBe(5);
    });
  });
});
