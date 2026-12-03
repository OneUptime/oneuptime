import { describe, expect, test } from "@jest/globals";
import SnmpEntityInfo from "Common/Types/Monitor/SnmpMonitor/SnmpEntityInfo";
import SnmpSystemInfo from "Common/Types/Monitor/SnmpMonitor/SnmpSystemInfo";
import SnmpInventoryCache, {
  SNMP_INVENTORY_REFRESH_MS,
  SnmpInventoryPart,
  SnmpInventoryPlan,
} from "../../../Utils/Snmp/SnmpInventoryCache";

/*
 * What a device is, kept between its polls (#12307): which parts of its
 * inventory - ENTITY-MIB and vendor identity, LLDP, CDP - each poll reads,
 * and the chassis identity a poll that reads none sends. Pure: the clock
 * and the device's system group are the test's. That a poll reads only
 * what the plan says, over SNMP, is shown against a recorded agent
 * (SnmpInventoryEndToEnd.test.ts).
 */

const KEY: string = "device-1@10.0.0.5:161";
const CHASSIS: SnmpEntityInfo = {
  manufacturer: "Cisco Systems, Inc.",
  model: "DS-C9396S-K9",
  serialNumber: "JAF1234ABCD",
};
const EVERY_PART: Array<SnmpInventoryPart> = [
  SnmpInventoryPart.Entity,
  SnmpInventoryPart.Lldp,
  SnmpInventoryPart.Cdp,
];

function system(
  sysUpTimeSeconds: number | undefined,
  changes: Partial<SnmpSystemInfo> = {},
): SnmpSystemInfo {
  return {
    sysUpTimeSeconds: sysUpTimeSeconds,
    sysObjectId: "1.3.6.1.4.1.9.12.3.1.3.1784",
    sysName: "mds-a",
    sysDescr:
      "Cisco NX-OS(tm) m9300, Software (m9300-s1ek9-mz), Version 9.4(1)",
    ...changes,
  };
}

function readOf(plan: SnmpInventoryPlan): Array<SnmpInventoryPart> {
  return EVERY_PART.filter((part: SnmpInventoryPart): boolean => {
    return plan.read.has(part);
  });
}

// A poll at nowMs that read every part it was told to, but those that failed.
function poll(
  cache: SnmpInventoryCache,
  nowMs: number,
  systemInfo: SnmpSystemInfo,
  failed: Array<SnmpInventoryPart> = [],
): SnmpInventoryPlan {
  const plan: SnmpInventoryPlan = cache.plan({
    key: KEY,
    systemInfo: systemInfo,
    nowMs: nowMs,
  });

  const read: Set<SnmpInventoryPart> = new Set<SnmpInventoryPart>(
    readOf(plan).filter((part: SnmpInventoryPart): boolean => {
      return !failed.includes(part);
    }),
  );

  cache.record({
    key: KEY,
    systemInfo: systemInfo,
    nowMs: nowMs,
    read: read,
    entityInfo: read.has(SnmpInventoryPart.Entity) ? CHASSIS : undefined,
  });

  return plan;
}

describe("SnmpInventoryCache", () => {
  test("a device polled for the first time reads every part", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();

    const plan: SnmpInventoryPlan = cache.plan({
      key: KEY,
      systemInfo: system(1000),
      nowMs: 0,
    });

    expect(readOf(plan)).toEqual(EVERY_PART);
    expect(plan.entityInfo).toBeUndefined();
  });

  test("the polls after it read none, and reuse the chassis identity, until the hour is up", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(1000));

    // Every five minutes, for the rest of the hour.
    for (
      let nowMs: number = 5 * 60 * 1000;
      nowMs < SNMP_INVENTORY_REFRESH_MS;
      nowMs += 5 * 60 * 1000
    ) {
      const plan: SnmpInventoryPlan = poll(
        cache,
        nowMs,
        system(1000 + nowMs / 1000),
      );

      expect(readOf(plan)).toEqual([]);
      expect(plan.entityInfo).toEqual(CHASSIS);
    }

    const hourLater: SnmpInventoryPlan = poll(
      cache,
      SNMP_INVENTORY_REFRESH_MS,
      system(1000 + SNMP_INVENTORY_REFRESH_MS / 1000),
    );

    expect(readOf(hourLater)).toEqual(EVERY_PART);
    expect(hourLater.entityInfo).toBeUndefined();
  });

  test("a device that restarted (sysUpTime went back) reads every part at once", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(500_000));
    expect(readOf(poll(cache, 300_000, system(500_300)))).toEqual([]);

    // Up 40 seconds: it restarted since the last poll.
    expect(readOf(poll(cache, 600_000, system(40)))).toEqual(EVERY_PART);

    // And is trusted again from that read.
    expect(readOf(poll(cache, 900_000, system(340)))).toEqual([]);
  });

  test.each([
    [
      "another device answers at the address (sysObjectID changed)",
      { sysObjectId: "1.3.6.1.4.1.2636.1.1.1.2.29" },
    ],
    ["the device was renamed (sysName changed)", { sysName: "mds-b" }],
    [
      "the device was upgraded in place (sysDescr changed)",
      {
        sysDescr:
          "Cisco NX-OS(tm) m9300, Software (m9300-s1ek9-mz), Version 9.4(2)",
      },
    ],
  ])(
    "%s: every part is read",
    (_label: string, changes: Partial<SnmpSystemInfo>) => {
      const cache: SnmpInventoryCache = new SnmpInventoryCache();
      poll(cache, 0, system(1000));

      expect(readOf(poll(cache, 300_000, system(1300, changes)))).toEqual(
        EVERY_PART,
      );
      expect(readOf(poll(cache, 600_000, system(1600, changes)))).toEqual([]);
    },
  );

  test("a part that could not be read is tried again at the next poll, the others not", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(1000), [SnmpInventoryPart.Lldp]);

    expect(readOf(poll(cache, 300_000, system(1300)))).toEqual([
      SnmpInventoryPart.Lldp,
    ]);
    expect(readOf(poll(cache, 600_000, system(1600)))).toEqual([]);
  });

  test("a chassis identity that could not be read is not sent from the cache", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(1000), [SnmpInventoryPart.Entity]);

    const plan: SnmpInventoryPlan = poll(cache, 300_000, system(1300));

    expect(readOf(plan)).toEqual([SnmpInventoryPart.Entity]);
    expect(plan.entityInfo).toBeUndefined();
  });

  test("a chassis read that found no identity is kept as that, not read again", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    cache.record({
      key: KEY,
      systemInfo: system(1000),
      nowMs: 0,
      read: new Set<SnmpInventoryPart>(EVERY_PART),
      entityInfo: undefined,
    });

    const plan: SnmpInventoryPlan = cache.plan({
      key: KEY,
      systemInfo: system(1300),
      nowMs: 300_000,
    });

    expect(readOf(plan)).toEqual([]);
    expect(plan.entityInfo).toBeUndefined();
  });

  test("without sysUpTime nothing is kept: a restart could not be told", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(1000));

    expect(readOf(poll(cache, 300_000, system(undefined)))).toEqual(EVERY_PART);
    expect(cache.size).toBe(0);
    expect(readOf(poll(cache, 600_000, system(1600)))).toEqual(EVERY_PART);
  });

  test("a poll whose system group could not be read reads every part", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(1000));

    expect(
      readOf(cache.plan({ key: KEY, systemInfo: undefined, nowMs: 300_000 })),
    ).toEqual(EVERY_PART);
  });

  test("a probe clock that went back trusts nothing it kept", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 600_000, system(1000));

    expect(readOf(poll(cache, 300_000, system(1300)))).toEqual(EVERY_PART);
  });

  test("no key, no keeping: every poll reads every part", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    cache.record({
      key: undefined,
      systemInfo: system(1000),
      nowMs: 0,
      read: new Set<SnmpInventoryPart>(EVERY_PART),
      entityInfo: CHASSIS,
    });

    expect(cache.size).toBe(0);
    expect(
      readOf(
        cache.plan({ key: undefined, systemInfo: system(1300), nowMs: 1 }),
      ),
    ).toEqual(EVERY_PART);
  });

  test("keeps at most its bound of devices, the least recently polled let go first", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache(2);

    for (const key of ["a", "b", "c"]) {
      cache.record({
        key: key,
        systemInfo: system(1000),
        nowMs: 0,
        read: new Set<SnmpInventoryPart>(EVERY_PART),
        entityInfo: CHASSIS,
      });
    }

    expect(cache.size).toBe(2);
    expect(
      readOf(cache.plan({ key: "a", systemInfo: system(1300), nowMs: 1 })),
    ).toEqual(EVERY_PART);
    expect(
      readOf(cache.plan({ key: "c", systemInfo: system(1300), nowMs: 1 })),
    ).toEqual([]);
  });

  test("polling a device again moves it to the back of the line", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache(2);
    const everything: Set<SnmpInventoryPart> = new Set<SnmpInventoryPart>(
      EVERY_PART,
    );

    for (const key of ["a", "b", "a", "c"]) {
      cache.record({
        key: key,
        systemInfo: system(1000),
        nowMs: 0,
        read: everything,
        entityInfo: CHASSIS,
      });
    }

    expect(
      readOf(cache.plan({ key: "a", systemInfo: system(1300), nowMs: 1 })),
    ).toEqual([]);
    expect(
      readOf(cache.plan({ key: "b", systemInfo: system(1300), nowMs: 1 })),
    ).toEqual(EVERY_PART);
  });

  test("a device let go of - its poll never reached OneUptime - reads every part at its next poll", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(1000));

    cache.forget(KEY);
    cache.forget(undefined);

    expect(readOf(poll(cache, 300_000, system(1300)))).toEqual(EVERY_PART);
    expect(readOf(poll(cache, 600_000, system(1600)))).toEqual([]);
  });

  test("devices are kept apart", () => {
    const cache: SnmpInventoryCache = new SnmpInventoryCache();
    poll(cache, 0, system(1000));

    expect(
      readOf(
        cache.plan({
          key: "device-2@10.0.0.6:161",
          systemInfo: system(1300),
          nowMs: 300_000,
        }),
      ),
    ).toEqual(EVERY_PART);
  });
});
