import { describe, expect, test } from "@jest/globals";
import { createHash } from "crypto";
import { DeviceHealthGroup } from "../../../../Server/Utils/NetworkDevice/DeviceHealthAggregation";
import {
  NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS,
  isOnFreshnessFallback,
  nextRollupDueAt,
  nextSafetyNetAt,
  safetyNetPhaseInMs,
} from "../../../../Server/Utils/NetworkSite/NetworkSiteRollupDue";
import NetworkDeviceMonitoringMethod from "../../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ObjectID from "../../../../Types/ObjectID";

/*
 * WHEN A NETWORK SITE'S ROLLUP IS NEXT DUE WITH NOTHING TO MARK IT (#12374).
 *
 * The stale-rollup sweep used to roll every site up again ten minutes after
 * its last rollup. A rollup now notes when its answer can next change with
 * no event: when the first of its devices on the freshness fallback goes
 * stale (DeviceHealthGroup.freshUntil), or the site's safety net. Pinned
 * here:
 *
 *   - only a bucket the passing of time changes holds the next rollup back:
 *     probe-polled, no poll outcome recorded, seen, not stale yet;
 *   - the earliest such moment wins, and the safety net caps them all;
 *   - never a moment before the rollup that set it;
 *   - each site's safety net comes round at a moment of its own, the same
 *     every period, so an estate's quiet sites come due a few at a time -
 *     even right after an upgrade made them all due together.
 */

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const MINUTE: number = 60 * 1000;
const PERIOD: number = NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS * 60 * MINUTE;
const SWEEP: number = 5 * MINUTE;
const SITE_ID: ObjectID = new ObjectID("12374aaa-0000-4000-8000-000000000001");
const SAFETY_NET: Date = nextSafetyNetAt({ siteId: SITE_ID, now: NOW });

// A probe-polled bucket on the freshness fallback, fresh until `freshUntil`.
function fallback(
  overrides: Partial<DeviceHealthGroup> = {},
): DeviceHealthGroup {
  return {
    siteId: null,
    monitorStatusId: null,
    monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
    isReachable: null,
    hasBeenPolled: false,
    hasBeenSeen: true,
    isStale: false,
    hasDownInterfaces: false,
    deviceCount: 1,
    interfacesDownTotal: 0,
    freshUntil: new Date(NOW.getTime() + 10 * MINUTE),
    ...overrides,
  };
}

/*
 * `count` site ids, the same every run: random-looking (v4), or
 * time-ordered ones made in the same millisecond (v7), whose leading
 * characters are all alike.
 */
function siteIds(count: number, kind: "random" | "timeOrdered"): Array<string> {
  const ids: Array<string> = [];

  for (let index: number = 0; index < count; index++) {
    const hex: string = createHash("sha256")
      .update(`site-${kind}-${index}`)
      .digest("hex");

    ids.push(
      kind === "random"
        ? `${hex.slice(0, 8)}-${hex.slice(8, 12)}-4${hex.slice(13, 16)}-8${hex.slice(17, 20)}-${hex.slice(20, 32)}`
        : `019ae4b8-2a00-7${hex.slice(0, 3)}-8${hex.slice(3, 6)}-${hex.slice(6, 18)}`,
    );
  }

  return ids;
}

// How many of `moments` fall in each five-minute sweep of the period from `from`.
function perSweep(moments: Array<Date>, from: Date): Array<number> {
  const counts: Array<number> = new Array(PERIOD / SWEEP).fill(0);

  for (const moment of moments) {
    const sweep: number = Math.floor(
      (moment.getTime() - from.getTime()) / SWEEP,
    );

    expect(sweep).toBeGreaterThanOrEqual(0);
    expect(sweep).toBeLessThan(counts.length);
    counts[sweep]!++;
  }

  return counts;
}

describe("isOnFreshnessFallback", () => {
  test("a probe-polled device with no poll outcome, seen, not stale yet", () => {
    expect(isOnFreshnessFallback(fallback())).toBe(true);
  });

  // NULL and the legacy "SNMP" read as Probe (NetworkDeviceMonitoringMethodUtil).
  test("whatever the method's spelling, as long as it reads as Probe", () => {
    for (const method of [null, "SNMP", "Probe", "something new"]) {
      expect(
        isOnFreshnessFallback(fallback({ monitoringMethod: method })),
      ).toBe(true);
    }
  });

  test("not a monitor-backed device: its monitor's status is its health", () => {
    expect(
      isOnFreshnessFallback(
        fallback({ monitoringMethod: NetworkDeviceMonitoringMethod.Monitor }),
      ),
    ).toBe(false);
  });

  test("not a device with a recorded poll outcome: it holds however old it is", () => {
    expect(isOnFreshnessFallback(fallback({ isReachable: true }))).toBe(false);
    expect(isOnFreshnessFallback(fallback({ isReachable: false }))).toBe(false);
  });

  test("not a device never seen: it reads as pending until something is written", () => {
    expect(isOnFreshnessFallback(fallback({ hasBeenSeen: false }))).toBe(false);
  });

  test("not a device stale already: it reads as down until something is written", () => {
    expect(isOnFreshnessFallback(fallback({ isStale: true }))).toBe(false);
  });
});

describe("nextSafetyNetAt", () => {
  test("is after the rollup and at most one period on, for any site at any moment", () => {
    for (const siteId of siteIds(50, "random")) {
      for (const offset of [0, 1, 7 * MINUTE, PERIOD - 1, 3 * PERIOD + 11]) {
        const now: Date = new Date(NOW.getTime() + offset);
        const safetyNet: number = nextSafetyNetAt({ siteId, now }).getTime();

        expect(safetyNet).toBeGreaterThan(now.getTime());
        expect(safetyNet).toBeLessThanOrEqual(now.getTime() + PERIOD);
      }
    }
  });

  test("comes round at the same moment of every period for a site", () => {
    const first: Date = nextSafetyNetAt({ siteId: SITE_ID, now: NOW });

    // Asked again from that very moment: the next one, a whole period on.
    expect(nextSafetyNetAt({ siteId: SITE_ID, now: first }).getTime()).toBe(
      first.getTime() + PERIOD,
    );
    // Asked a moment before it: that one.
    expect(
      nextSafetyNetAt({
        siteId: SITE_ID,
        now: new Date(first.getTime() - 1),
      }).getTime(),
    ).toBe(first.getTime());
    // Asked periods later: the same moment of that period.
    expect(
      nextSafetyNetAt({
        siteId: SITE_ID,
        now: new Date(NOW.getTime() + 5 * PERIOD),
      }).getTime(),
    ).toBe(first.getTime() + 5 * PERIOD);
  });

  test("is the site's own: the same for its id however it is held, and somewhere in the period", () => {
    const phase: number = safetyNetPhaseInMs(SITE_ID);

    expect(safetyNetPhaseInMs(SITE_ID.toString())).toBe(phase);
    expect(safetyNetPhaseInMs(new ObjectID(SITE_ID.toString()))).toBe(phase);
    expect(phase).toBeGreaterThanOrEqual(0);
    expect(phase).toBeLessThan(PERIOD);
    expect(Number.isInteger(phase)).toBe(true);
    expect(safetyNetPhaseInMs("12374aaa-0000-4000-8000-000000000002")).not.toBe(
      phase,
    );
  });

  /*
   * 5,000 quiet sites, each due once a period: 5,000 x 5 / 720, about 35
   * a five-minute sweep. The same delay for every site would make them all
   * due in the same sweep.
   */
  test("spreads an estate's sites over the period, a few to a sweep, whatever kind of id they have", () => {
    for (const kind of ["random", "timeOrdered"] as const) {
      const counts: Array<number> = perSweep(
        siteIds(5000, kind).map((siteId: string): Date => {
          return nextSafetyNetAt({ siteId, now: NOW });
        }),
        NOW,
      );

      const busiest: number = Math.max(...counts);
      const quietest: number = Math.min(...counts);

      expect(
        counts.reduce((a: number, b: number) => {
          return a + b;
        }, 0),
      ).toBe(5000);
      expect(busiest).toBeLessThan(70);
      expect(quietest).toBeGreaterThan(10);
    }
  });

  /*
   * An upgrade makes every site due at once; the sweep takes them 500 a run
   * over the next 50 minutes. Their next safety nets are not 50 minutes of
   * 500 a sweep one period later, and every period after: each comes due at
   * its own moment.
   */
  test("does not bring an upgrade's burst of rollups back as a burst", () => {
    const ids: Array<string> = siteIds(5000, "random");
    const dueAts: Array<Date> = ids.map(
      (siteId: string, index: number): Date => {
        const rolledUpAt: Date = new Date(
          NOW.getTime() + Math.floor(index / 500) * SWEEP,
        );

        return nextRollupDueAt({ siteId, groups: [], now: rolledUpAt });
      },
    );

    // One period on from the last of the burst, every one of them has come due once.
    const lastRolledUpAt: number = NOW.getTime() + 9 * SWEEP;
    for (const dueAt of dueAts) {
      expect(dueAt.getTime()).toBeLessThanOrEqual(lastRolledUpAt + PERIOD);
    }

    const counts: Array<number> = perSweep(
      dueAts.map((dueAt: Date): Date => {
        // Folded onto one period from NOW, as the sweeps that take them see them.
        return new Date(
          NOW.getTime() +
            ((((dueAt.getTime() - NOW.getTime()) % PERIOD) + PERIOD) % PERIOD),
        );
      }),
      NOW,
    );

    expect(Math.max(...counts)).toBeLessThan(70);
  });
});

describe("nextRollupDueAt", () => {
  test("is the site's safety net for a site with no devices", () => {
    expect(nextRollupDueAt({ siteId: SITE_ID, groups: [], now: NOW })).toEqual(
      SAFETY_NET,
    );
  });

  test("is the safety net when nothing the site reads changes with time", () => {
    expect(
      nextRollupDueAt({
        siteId: SITE_ID,
        groups: [
          fallback({ isReachable: true }),
          fallback({ monitoringMethod: NetworkDeviceMonitoringMethod.Monitor }),
          fallback({ isStale: true }),
          fallback({ hasBeenSeen: false }),
        ],
        now: NOW,
      }),
    ).toEqual(SAFETY_NET);
  });

  test("is when the first device on the freshness fallback goes stale", () => {
    expect(
      nextRollupDueAt({
        siteId: SITE_ID,
        groups: [
          fallback({ freshUntil: new Date(NOW.getTime() + 40 * MINUTE) }),
          fallback({ freshUntil: new Date(NOW.getTime() + 12 * MINUTE) }),
          fallback({ isReachable: false }),
          fallback({ freshUntil: new Date(NOW.getTime() + 25 * MINUTE) }),
        ],
        now: NOW,
      }),
    ).toEqual(new Date(NOW.getTime() + 12 * MINUTE));
  });

  /*
   * The SQL names a moment for any device on that branch, monitor-backed
   * ones included (it groups by the method rather than reading it); only
   * the buckets the reachability rule lets staleness decide count.
   */
  test("a moment on a bucket staleness does not decide holds nothing back", () => {
    expect(
      nextRollupDueAt({
        siteId: SITE_ID,
        groups: [
          fallback({
            monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
            freshUntil: new Date(NOW.getTime() + 5 * MINUTE),
          }),
        ],
        now: NOW,
      }),
    ).toEqual(SAFETY_NET);
  });

  test("the safety net caps a moment further off", () => {
    expect(
      nextRollupDueAt({
        siteId: SITE_ID,
        groups: [
          fallback({
            freshUntil: new Date(SAFETY_NET.getTime() + 1),
          }),
          fallback({
            freshUntil: new Date(NOW.getTime() + 3 * PERIOD),
          }),
        ],
        now: NOW,
      }),
    ).toEqual(SAFETY_NET);
  });

  test("a bucket that did not say when it goes stale holds nothing back", () => {
    expect(
      nextRollupDueAt({
        siteId: SITE_ID,
        groups: [
          fallback({ freshUntil: null }),
          fallback({ freshUntil: undefined }),
        ],
        now: NOW,
      }),
    ).toEqual(SAFETY_NET);
  });

  test("never a moment before the rollup that sets it", () => {
    expect(
      nextRollupDueAt({
        siteId: SITE_ID,
        groups: [fallback({ freshUntil: new Date(NOW.getTime() - MINUTE) })],
        now: NOW,
      }),
    ).toEqual(NOW);
  });

  test("hands back a date of its own, not one of its inputs", () => {
    const freshUntil: Date = new Date(NOW.getTime() + 3 * MINUTE);
    const dueAt: Date = nextRollupDueAt({
      siteId: SITE_ID,
      groups: [fallback({ freshUntil: freshUntil })],
      now: NOW,
    });

    expect(dueAt).toEqual(freshUntil);
    expect(dueAt).not.toBe(freshUntil);
    expect(nextRollupDueAt({ siteId: SITE_ID, groups: [], now: NOW })).not.toBe(
      NOW,
    );
  });

  test("the safety net is a few hours: a backstop, never how a site is kept current", () => {
    expect(NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS).toBeGreaterThanOrEqual(1);
    expect(NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS).toBeLessThanOrEqual(24);
  });
});
