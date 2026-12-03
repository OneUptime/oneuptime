import { afterEach, describe, expect, jest, test } from "@jest/globals";
import CacheGenerations, {
  UNREACHABLE_GENERATION,
} from "../../../../Server/Infrastructure/CacheGenerations";
import Redis from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import NetworkDeviceHydrationUtil from "../../../../Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import SnmpTrapReceiverUsersGeneration, {
  SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE,
  TRAP_USER_DEVICE_COLUMNS,
} from "../../../../Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import ObjectID from "../../../../Types/ObjectID";

/*
 * The generation a read of a probe's SNMPv3 trap receiver users is kept
 * under (OneUptime issue #12308): the probe's own key and one every probe
 * shares, read through CacheGenerations; nothing to trust while Valkey is
 * unreachable; and which writes start a new one - those of what the users
 * are read from, never a poll's own.
 */

const PROBE: ObjectID = new ObjectID("12308000-0000-4000-8000-0000000000a1");
const OTHER_PROBE: ObjectID = new ObjectID(
  "12308000-0000-4000-8000-0000000000b1",
);

afterEach(() => {
  jest.restoreAllMocks();
  SnmpTrapReceiverUsersGeneration.clear();
});

describe("a probe's generation", () => {
  test("is the one every probe shares and the probe's own, together", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    const get: ReturnType<typeof jest.spyOn> = jest
      .spyOn(CacheGenerations.prototype, "get")
      .mockImplementation(async (key: string): Promise<string> => {
        return `token-of-${key}.0`;
      });

    expect(await SnmpTrapReceiverUsersGeneration.get(PROBE)).toBe(
      `token-of-every-probe.0/token-of-probe:${PROBE.toString()}.0`,
    );
    expect(
      get.mock.calls.map((call: Array<unknown>): unknown => {
        return call[0];
      }),
    ).toEqual(["every-probe", `probe:${PROBE.toString()}`]);
  });

  test("is another for another probe", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(CacheGenerations.prototype, "get")
      .mockImplementation(async (key: string): Promise<string> => {
        return `token-of-${key}.0`;
      });

    expect(await SnmpTrapReceiverUsersGeneration.get(PROBE)).not.toBe(
      await SnmpTrapReceiverUsersGeneration.get(OTHER_PROBE),
    );
  });

  test("is none to trust while Valkey is not connected, and nothing is asked of it", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    const get: ReturnType<typeof jest.spyOn> = jest.spyOn(
      CacheGenerations.prototype,
      "get",
    );

    expect(await SnmpTrapReceiverUsersGeneration.get(PROBE)).toBeNull();
    expect(get).not.toHaveBeenCalled();
  });

  test.each([
    ["the probe's own", `probe:${PROBE.toString()}`],
    ["the one every probe shares", "every-probe"],
  ])(
    "is none to trust when %s stands in for a Valkey that did not answer",
    async (_: string, unreachableKey: string) => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest
        .spyOn(CacheGenerations.prototype, "get")
        .mockImplementation(async (key: string): Promise<string> => {
          return key === unreachableKey
            ? `${UNREACHABLE_GENERATION}.0`
            : `token-of-${key}.0`;
        });

      expect(await SnmpTrapReceiverUsersGeneration.get(PROBE)).toBeNull();
    },
  );

  test("is none to trust when reading it throws, and never throws itself", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined as never;
    });
    jest
      .spyOn(CacheGenerations.prototype, "get")
      .mockRejectedValue(new Error("connection reset") as never);

    expect(await SnmpTrapReceiverUsersGeneration.get(PROBE)).toBeNull();
  });

  test("is kept under its own namespace", () => {
    expect(SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE).toBe(
      "snmp-trap-receiver-users-generation",
    );
  });
});

describe("a new generation", () => {
  test("for probes: each probe's own key once, whatever the ID's case, none for a device with no probe", async () => {
    const bump: ReturnType<typeof jest.spyOn> = jest
      .spyOn(CacheGenerations.prototype, "bump")
      .mockResolvedValue(undefined as never);

    await SnmpTrapReceiverUsersGeneration.bumpProbes([
      PROBE,
      null,
      undefined,
      OTHER_PROBE.toString().toUpperCase(),
    ]);

    expect(bump).toHaveBeenCalledTimes(1);
    expect(bump.mock.calls[0]![0]).toEqual([
      `probe:${PROBE.toString()}`,
      `probe:${OTHER_PROBE.toString()}`,
    ]);
  });

  test("for no probe at all asks nothing of Valkey", async () => {
    const bump: ReturnType<typeof jest.spyOn> = jest.spyOn(
      CacheGenerations.prototype,
      "bump",
    );

    await SnmpTrapReceiverUsersGeneration.bumpProbes([null, undefined]);

    expect(bump).not.toHaveBeenCalled();
  });

  test("for every probe: the key they all share", async () => {
    const bump: ReturnType<typeof jest.spyOn> = jest
      .spyOn(CacheGenerations.prototype, "bump")
      .mockResolvedValue(undefined as never);

    await SnmpTrapReceiverUsersGeneration.bumpEveryProbe();

    expect(bump.mock.calls[0]![0]).toEqual(["every-probe"]);
  });

  test("that fails is logged and never fails the write that asked for it", async () => {
    const error: ReturnType<typeof jest.spyOn> = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined as never;
      });
    jest
      .spyOn(CacheGenerations.prototype, "bump")
      .mockRejectedValue(new Error("connection reset") as never);

    await expect(
      SnmpTrapReceiverUsersGeneration.bumpProbes([PROBE]),
    ).resolves.toBeUndefined();
    await expect(
      SnmpTrapReceiverUsersGeneration.bumpEveryProbe(),
    ).resolves.toBeUndefined();
    expect(error).toHaveBeenCalledTimes(2);
  });
});

describe("which writes start one", () => {
  test("every column of a device its users are read from, so a new one is never missed", () => {
    const readFrom: Array<string> = [
      ...Object.keys(NetworkDeviceHydrationUtil.snmpConfigSelect),
      "otherAddresses",
      "probeId",
      "deletedAt",
    ].filter((column: string): boolean => {
      return column !== "_id";
    });

    for (const column of readFrom) {
      expect(TRAP_USER_DEVICE_COLUMNS).toContain(column);
    }
  });

  test.each([
    [["snmpV3AuthKey"]],
    [["snmpV3Username", "snmpV3PrivKey"]],
    [["snmpVersion"]],
    [["hostname"]],
    [["otherAddresses"]],
    [["siteId"]],
    [["site"]],
    [["snmpCredentialProfileId"]],
    [["probeId"]],
    [["probe"]],
    [["deletedAt"]],
    [["name", "probeId"]],
  ])("a device write of %j does", (keys: Array<string>) => {
    expect(SnmpTrapReceiverUsersGeneration.isDeviceWrite(keys)).toBe(true);
  });

  /*
   * Every poll writes these through the service (NetworkInventoryUtil,
   * the poll result write): none may start a generation, or a probe with
   * devices would read its users every ask again.
   */
  test.each([
    [["sysName", "sysDescr", "sysObjectId", "sysLocation", "sysContact"]],
    [["vendor", "deviceModel", "serialNumber", "firmwareVersion"]],
    [["softwareVersion", "lastRebootedAt", "snmpEngineId"]],
    [["lldpNeighbors", "cdpNeighbors", "snmpOids", "snmpTables"]],
    [["lastPolledAt", "isReachable", "isSnmpReachable", "lastSeenAt"]],
    [["nextPollAt", "discoveredDetails", "manufacturer"]],
    [["name", "description", "labels"]],
  ])("a device write of %j does not", (keys: Array<string>) => {
    expect(SnmpTrapReceiverUsersGeneration.isDeviceWrite(keys)).toBe(false);
  });

  test.each([
    [["probeId"], true],
    [["snmpCredentialProfileId"], true],
    [["deletedAt"], true],
    [["name"], false],
    [["healthRollupPolicy", "offlineThresholdPercent"], false],
    [["materializedPath", "depth", "parentSiteId"], false],
    [["currentMonitorStatusId", "lastRollupAt"], false],
  ])("a site write of %j: %s", (keys: Array<string>, isWrite: boolean) => {
    expect(SnmpTrapReceiverUsersGeneration.isSiteWrite(keys)).toBe(isWrite);
  });

  test.each([
    [["isGlobalProbe"], true],
    [["projectId"], true],
    [["lastAlive", "connectionStatus"], false],
    [["snmpTrapReceiver"], false],
    [["key"], false],
  ])("a probe write of %j: %s", (keys: Array<string>, isWrite: boolean) => {
    expect(SnmpTrapReceiverUsersGeneration.isProbeWrite(keys)).toBe(isWrite);
  });
});
