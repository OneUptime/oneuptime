import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import NetworkInventoryUtil, {
  INVENTORY_COMPARED_COLUMNS,
} from "../../../../Server/Utils/Monitor/NetworkInventoryUtil";
import NetworkDeviceMacLearningUtil from "../../../../Server/Utils/Monitor/NetworkDeviceMacLearningUtil";
import NetworkDeviceService from "../../../../Server/Services/NetworkDeviceService";
import NetworkEndpointService from "../../../../Server/Services/NetworkEndpointService";
import NetworkInterfaceService, {
  InterfaceWalkUpsertResult,
} from "../../../../Server/Services/NetworkInterfaceService";
import NetworkDevice from "../../../../Models/DatabaseModels/NetworkDevice";
import NetworkInterface from "../../../../Models/DatabaseModels/NetworkInterface";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeDate from "../../../../Types/Date";
import SnmpInterface from "../../../../Types/Monitor/SnmpMonitor/SnmpInterface";
import SnmpMonitorResponse from "../../../../Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import LldpNeighbor from "../../../../Types/Monitor/SnmpMonitor/LldpNeighbor";
import CdpNeighbor from "../../../../Types/Monitor/SnmpMonitor/CdpNeighbor";
import SnmpOid from "../../../../Types/Monitor/SnmpMonitor/SnmpOid";
import SnmpVendorTemplateUtil, {
  SnmpVendorTemplate,
} from "../../../../Types/Monitor/SnmpMonitor/SnmpVendorTemplate";
import NetworkDeviceMonitoringMethod from "../../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import { NetworkDevicePollMode } from "../../../../Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import {
  NetworkDeviceTransceiver,
  TransceiverHealth,
} from "../../../../Types/Monitor/SnmpMonitor/SnmpTransceiver";
import { FindOperator } from "typeorm";
import {
  PollVerdictWrite,
  pollVerdictColumns,
} from "../../TestingUtils/NetworkDevicePollVerdict";

/*
 * NetworkInventoryUtil.updateFromWalk is the single writer that keeps the
 * NetworkDevice / NetworkInterface inventory in sync with each SNMP
 * interface walk. Under device-owned polling it is called straight from the
 * device polling pipeline with the device's own identity — no Monitor in
 * between. These tests mock the services it writes through and pin the
 * enrichment contract: which walked fields land on the device row (and at
 * what column-limit truncation), how uptime becomes lastRebootedAt, how the
 * vendor is chosen, the LLDP/CDP snapshot semantics (store-even-when-empty,
 * capped), what flows into the interface upsert on both the update and
 * create paths, and when endpoint discovery runs.
 */

const PROJECT_ID: string = "1c9d4a7b-0000-4000-8000-000000000011";
const DEVICE_ID: string = "8f2c1f0e-0000-4000-8000-0000000000aa";
const NOW: Date = new Date("2026-07-16T12:00:00.000Z");

const CISCO_SYS_OBJECT_ID: string = "1.3.6.1.4.1.9.1.1208";

type DeviceUpdatePayload = Record<string, unknown>;

let deviceFindSpy: jest.SpyInstance;
let deviceUpdateSpy: jest.SpyInstance;
let pollVerdictSpy: jest.SpyInstance;
let interfaceFindSpy: jest.SpyInstance;
let interfaceUpsertSpy: jest.SpyInstance;
let endpointUpsertSpy: jest.SpyInstance;
let deviceLookupSpy: jest.SpyInstance;
let macWriteSpy: jest.SpyInstance;

function mockServices(
  existingInterfaces: Array<NetworkInterface> = [],
  deviceOverrides: Partial<NetworkDevice> = {},
): void {
  /*
   * The project-membership guard resolves the device (scoped to the given
   * project) before any write; return a matching device so the write path
   * runs. The cross-project-refusal case overrides this to null.
   * deviceOverrides seeds the columns the vendor-template auto-apply reads
   * (autoApplyVendorHealthTemplate, snmpOids) — absent by default, exactly
   * like a device that never opted in.
   */
  const ownedDevice: NetworkDevice = new NetworkDevice();
  ownedDevice.id = new ObjectID(DEVICE_ID);
  Object.assign(ownedDevice, deviceOverrides);
  deviceFindSpy = jest
    .spyOn(NetworkDeviceService, "findOneBy")
    .mockResolvedValue(ownedDevice);
  deviceUpdateSpy = jest
    .spyOn(NetworkDeviceService, "updateOneById")
    .mockResolvedValue(1);
  /*
   * The poll's verdict goes first, through its own guarded statement
   * (issue #7389). true: the device held no verdict from a later poll.
   */
  pollVerdictSpy = jest
    .spyOn(NetworkDeviceService, "writePollVerdict")
    .mockResolvedValue(true);
  /*
   * The inventory read now happens INSIDE the batched service call, so this
   * stub only exists to keep a stray direct read from reaching a database.
   */
  interfaceFindSpy = jest
    .spyOn(NetworkInterfaceService, "findBy")
    .mockResolvedValue(existingInterfaces);
  /*
   * Interfaces are written by one batched service call now (one SELECT plus
   * one INSERT/UPDATE per 500 rows) instead of a create()/updateOneById() per
   * port. The column-by-column contract is pinned in
   * Tests/Utils/Monitor/InterfaceInventoryUtil.test.ts and the SQL in
   * Tests/Server/Services/NetworkInterfaceServiceUpsert.test.ts; this stub
   * reproduces the one part of the contract this util depends on — which
   * walked indexes come back reported as muted — so the response-pruning
   * tests below still exercise the whole seam.
   */
  interfaceUpsertSpy = jest
    .spyOn(NetworkInterfaceService, "upsertWalkedInterfaces")
    .mockImplementation(
      async (input: {
        projectId: ObjectID;
        deviceId: ObjectID;
        walkedInterfaces: Array<SnmpInterface>;
        now: Date;
      }): Promise<InterfaceWalkUpsertResult> => {
        const mutedIndexes: Set<number> = new Set(
          existingInterfaces
            .filter((row: NetworkInterface) => {
              return row.isMonitored === false;
            })
            .map((row: NetworkInterface) => {
              return row.interfaceIndex!;
            }),
        );

        return {
          unmonitoredInterfaceIndexes: input.walkedInterfaces
            .map((walked: SnmpInterface) => {
              return walked.interfaceIndex;
            })
            .filter((interfaceIndex: number) => {
              return mutedIndexes.has(interfaceIndex);
            }),
        };
      },
    );
  endpointUpsertSpy = jest
    .spyOn(NetworkEndpointService, "upsertDiscoveredEndpoints")
    .mockResolvedValue(undefined as never);
  /*
   * Device MAC learning follows the endpoint upsert on any walk that
   * carried ARP bindings: one findBy for the devices registered at the
   * bound addresses, then a hook-free compare-and-set write per device the
   * planner picked - one that skips a device another writer holds instead
   * of waiting for it (issue #7194). Stubbed here so the ARP cases never
   * reach a database; the learning block seeds findBy with real rows where
   * it matters.
   */
  deviceLookupSpy = jest
    .spyOn(NetworkDeviceService, "findBy")
    .mockResolvedValue([]);
  macWriteSpy = jest
    .spyOn(NetworkDeviceService, "updateColumnsByIdIfUnlockedWithoutHooks")
    .mockResolvedValue(true);
}

// The poll's verdict, as the device row ends up with it.
function verdictColumns(): DeviceUpdatePayload {
  if (pollVerdictSpy.mock.calls.length === 0) {
    return {};
  }

  expect(pollVerdictSpy).toHaveBeenCalledTimes(1);

  return pollVerdictColumns(
    pollVerdictSpy.mock.calls[0][0] as PollVerdictWrite,
  );
}

/*
 * Everything the poll wrote to the device row: its verdict, and what the
 * walk read about the device through the hooked write, when there was any.
 */
function deviceUpdatePayload(): DeviceUpdatePayload {
  expect(deviceUpdateSpy.mock.calls.length).toBeLessThanOrEqual(1);

  const enrichment: DeviceUpdatePayload =
    deviceUpdateSpy.mock.calls.length > 0
      ? (deviceUpdateSpy.mock.calls[0][0].data as DeviceUpdatePayload)
      : {};

  return { ...verdictColumns(), ...enrichment };
}

function buildSnmpResponse(
  snmpFields?: Partial<SnmpMonitorResponse>,
): SnmpMonitorResponse {
  return {
    isOnline: true,
    responseTimeInMs: 12,
    failureCause: "",
    oidResponses: [],
    ...snmpFields,
  };
}

function walkedInterface(overrides?: Partial<SnmpInterface>): SnmpInterface {
  return {
    interfaceIndex: 1,
    name: "GigabitEthernet0/1",
    isOperationallyUp: true,
    isAdministrativelyUp: true,
    ...overrides,
  };
}

function existingInterface(interfaceIndex: number): NetworkInterface {
  const row: NetworkInterface = new NetworkInterface();
  row._id = "9a1b2c3d-0000-4000-8000-0000000000bb";
  row.interfaceIndex = interfaceIndex;
  row.isMonitored = true;
  return row;
}

/*
 * A poll that ran a walk. With no pollMode this is what an old probe's walk
 * looks like to the util (the processor stamps "snmp" for it); pass
 * pollMode "snmp" for a ping-first probe's walk.
 */
async function runWalk(
  snmpFields?: Partial<SnmpMonitorResponse>,
  options?: {
    isOnline?: boolean | undefined;
    pollMode?: NetworkDevicePollMode | undefined;
  },
): Promise<SnmpMonitorResponse> {
  const snmpResponse: SnmpMonitorResponse = buildSnmpResponse(snmpFields);

  await NetworkInventoryUtil.updateFromWalk({
    projectId: new ObjectID(PROJECT_ID),
    deviceId: new ObjectID(DEVICE_ID),
    snmpResponse: snmpResponse,
    isOnline: options && "isOnline" in options ? options.isOnline : true,
    pollMode: options?.pollMode,
  });

  return snmpResponse;
}

// A ping-only poll: the device has no usable credentials, so no walk ran.
async function runPingOnlyPoll(options: { isOnline: boolean }): Promise<void> {
  await NetworkInventoryUtil.updateFromWalk({
    projectId: new ObjectID(PROJECT_ID),
    deviceId: new ObjectID(DEVICE_ID),
    snmpResponse: undefined,
    isOnline: options.isOnline,
    pollMode: "ping",
  });
}

beforeEach(() => {
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("NetworkInventoryUtil.updateFromWalk — system group enrichment", () => {
  test("system fields are persisted with their column-limit truncation", async () => {
    mockServices();

    const longDescr: string = "d".repeat(600);
    const longField: string = "x".repeat(150);

    await runWalk({
      systemInfo: {
        sysDescr: longDescr,
        sysName: longField,
        sysObjectId: longField,
        sysLocation: longField,
        sysContact: longField,
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["sysDescr"]).toBe(longDescr.substring(0, 500));
    expect((update["sysDescr"] as string).length).toBe(500);
    for (const field of [
      "sysName",
      "sysObjectId",
      "sysLocation",
      "sysContact",
    ]) {
      expect(update[field]).toBe(longField.substring(0, 100));
      expect((update[field] as string).length).toBe(100);
    }
  });

  test("short system fields are persisted verbatim", async () => {
    mockServices();

    await runWalk({
      systemInfo: {
        sysDescr: "Cisco IOS Software, C2960X",
        sysName: "core-sw-01",
        sysObjectId: CISCO_SYS_OBJECT_ID,
        sysLocation: "rack 12",
        sysContact: "netops@example.com",
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["sysDescr"]).toBe("Cisco IOS Software, C2960X");
    expect(update["sysName"]).toBe("core-sw-01");
    expect(update["sysObjectId"]).toBe(CISCO_SYS_OBJECT_ID);
    expect(update["sysLocation"]).toBe("rack 12");
    expect(update["sysContact"]).toBe("netops@example.com");
  });

  test("fields the walk did not return are left off the update entirely", async () => {
    mockServices();

    await runWalk({
      systemInfo: {
        sysName: "core-sw-01",
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["sysName"]).toBe("core-sw-01");
    expect(update).not.toHaveProperty("sysDescr");
    expect(update).not.toHaveProperty("sysObjectId");
    expect(update).not.toHaveProperty("sysLocation");
    expect(update).not.toHaveProperty("sysContact");
  });

  test("lastSeenAt is stamped with the walk time on a reachable poll", async () => {
    mockServices();

    await runWalk();

    expect(deviceUpdatePayload()["lastSeenAt"]).toEqual(NOW);
  });

  /*
   * The engine ID the device's agent answered its SNMPv3 poll as (#11172):
   * what its SNMPv3 traps are sent as, which tells it apart from devices
   * that send from the same address.
   */
  test("the agent's SNMPv3 engine ID is kept, as hex in capitals", async () => {
    mockServices();

    await runWalk({
      systemInfo: {
        sysName: "core-sw-01",
        snmpEngineId: "80000009030000c0ffee01",
      },
    });

    expect(deviceUpdatePayload()["snmpEngineId"]).toBe(
      "80000009030000C0FFEE01",
    );
  });

  /*
   * A device polled over v1 or v2c reads its agent's engine ID too
   * (#11405): over its own community, or by SNMPv3 discovery at its polling
   * address. The walk says it the same way, and it is kept the same way.
   */
  test("the engine ID a v1 or v2c poll read is kept as an SNMPv3 poll's is", async () => {
    mockServices();

    await runWalk({
      systemInfo: {
        sysName: "branch-sw-01",
        snmpEngineId: "800000090300aabbcc000003",
      },
    });

    expect(deviceUpdatePayload()["snmpEngineId"]).toBe(
      "800000090300AABBCC000003",
    );
  });

  test("a poll that read no engine ID (an agent that says none, an older probe) leaves the last one as it was", async () => {
    mockServices();

    await runWalk({ systemInfo: { sysName: "core-sw-01" } });

    expect(deviceUpdatePayload()).not.toHaveProperty("snmpEngineId");
  });

  test("what is not an engine ID is never written", async () => {
    for (const snmpEngineId of ["", "8000", "zz".repeat(8), "AB".repeat(33)]) {
      jest.restoreAllMocks();
      jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
      mockServices();

      await runWalk({
        systemInfo: { sysName: "core-sw-01", snmpEngineId: snmpEngineId },
      });

      expect(deviceUpdatePayload()).not.toHaveProperty("snmpEngineId");
    }
  });
});

describe("NetworkInventoryUtil.withoutUnchangedInventory — the SNMP engine ID", () => {
  test("is written only when it changed", () => {
    const stored: NetworkDevice = new NetworkDevice();
    stored.snmpEngineId = "80000009030000C0FFEE01";

    expect(
      NetworkInventoryUtil.withoutUnchangedInventory({
        update: { snmpEngineId: "80000009030000C0FFEE01" },
        stored: stored,
      }),
    ).toEqual({});

    expect(
      NetworkInventoryUtil.withoutUnchangedInventory({
        update: { snmpEngineId: "80000009030000C0FFEE02" },
        stored: stored,
      }),
    ).toEqual({ snmpEngineId: "80000009030000C0FFEE02" });
  });

  test("is one of the columns compared before a write", () => {
    expect(INVENTORY_COMPARED_COLUMNS).toContain("snmpEngineId");
  });
});

describe("NetworkInventoryUtil.updateFromWalk — project-membership guard", () => {
  test("refuses to write when the device is not in the given project", async () => {
    mockServices();
    // The scoped lookup finds no device → the id belongs to another project.
    deviceFindSpy.mockResolvedValue(null);

    await runWalk({
      systemInfo: { sysName: "victim-device" },
      interfaces: [walkedInterface()],
    });

    expect(deviceUpdateSpy).not.toHaveBeenCalled();
    expect(interfaceUpsertSpy).not.toHaveBeenCalled();
  });

  test("the ownership lookup is scoped to both the device id and the project id", async () => {
    mockServices();

    await runWalk();

    const query: Record<string, unknown> = deviceFindSpy.mock.calls[0][0].query;

    expect(query["_id"]?.toString()).toBe(DEVICE_ID);
    expect(query["projectId"]?.toString()).toBe(PROJECT_ID);
  });
});

/*
 * The three columns this util writes on every walk are what the whole
 * up/down story rests on, so they get their own block:
 *
 *   lastPolledAt - when we ASKED    (always)
 *   isReachable  - what we got back (always)
 *   lastSeenAt   - when it ANSWERED (successful walks only)
 *
 * The bug this pins (issue #3220) was that only lastSeenAt existed, so a
 * device that answered its last poll 21 minutes ago was indistinguishable
 * from one that had failed its last poll — and the UI, having to guess,
 * called both of them Down.
 */
describe("NetworkInventoryUtil.updateFromWalk — reachability recording", () => {
  test("a reachable poll stamps all three columns - and, for a walk, the SNMP pair", async () => {
    mockServices();

    await runWalk();

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["lastPolledAt"]).toEqual(NOW);
    expect(update["isReachable"]).toBe(true);
    expect(update["lastSeenAt"]).toEqual(NOW);
    expect(update["isSnmpReachable"]).toBe(true);
    expect(update["lastSnmpSeenAt"]).toEqual(NOW);
  });

  test("an unreachable poll with no walk data still records the attempt", async () => {
    mockServices();

    await runWalk(
      {
        isOnline: false,
        responseTimeInMs: 0,
        failureCause: "Device did not respond",
      },
      { isOnline: false },
    );

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    /*
     * This write used to be skipped entirely ("nothing worth writing"),
     * which is exactly what left the reader unable to tell a failing device
     * from one nothing had got round to polling.
     */
    expect(update["lastPolledAt"]).toEqual(NOW);
    expect(update["isReachable"]).toBe(false);
    // The device did not answer, so its last contact must not move.
    expect(update).not.toHaveProperty("lastSeenAt");
    // The walk was attempted and failed: false, not NULL.
    expect(update["isSnmpReachable"]).toBe(false);
    expect(update).not.toHaveProperty("lastSnmpSeenAt");
  });

  /*
   * Inventory comes only from a successful walk. A failed walk carries no
   * system group in practice, and reading whatever a malformed failure did
   * carry would let a session that never opened rewrite sysName (and so
   * re-run site-assignment rules) or clear the LLDP snapshot.
   */
  test("a failed walk records the attempt but never enriches inventory", async () => {
    mockServices();

    await runWalk(
      {
        isOnline: false,
        systemInfo: { sysName: "core-sw-01" },
        lldpNeighbors: [],
      },
      { isOnline: false },
    );

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update).not.toHaveProperty("sysName");
    expect(update).not.toHaveProperty("lldpNeighbors");
    expect(update["isReachable"]).toBe(false);
    expect(update["isSnmpReachable"]).toBe(false);
    expect(update["lastPolledAt"]).toEqual(NOW);
    expect(update).not.toHaveProperty("lastSeenAt");
  });

  test("a walk that reports no reachability at all is treated as answered", async () => {
    mockServices();

    await runWalk(undefined, { isOnline: undefined });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["isReachable"]).toBe(true);
    expect(update["lastPolledAt"]).toEqual(NOW);
    expect(update["lastSeenAt"]).toEqual(NOW);
  });

  test("lastPolledAt and lastSeenAt are the SAME instant on a good walk", async () => {
    mockServices();

    await runWalk();

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    /*
     * The reader treats "polled later than seen" as evidence of a failed
     * attempt, so a successful walk must not leave even a millisecond of
     * skew between the two.
     */
    expect((update["lastPolledAt"] as Date).getTime()).toBe(
      (update["lastSeenAt"] as Date).getTime(),
    );
  });

  test("a failed poll after a successful one leaves lastSeenAt behind lastPolledAt", async () => {
    mockServices();

    await runWalk();
    const good: DeviceUpdatePayload = deviceUpdatePayload();

    deviceUpdateSpy.mockClear();
    pollVerdictSpy.mockClear();
    await runWalk({ isOnline: false }, { isOnline: false });
    const bad: DeviceUpdatePayload = deviceUpdatePayload();

    expect(bad["isReachable"]).toBe(false);
    expect(bad).not.toHaveProperty("lastSeenAt");
    // The previous success stays the device's last contact.
    expect(good["lastSeenAt"]).toEqual(NOW);
  });
});

describe("NetworkInventoryUtil.updateFromWalk — lastRebootedAt", () => {
  test("uptime is converted to the absolute reboot instant", async () => {
    mockServices();

    const uptimeSeconds: number = 3600;
    await runWalk({
      systemInfo: { sysUpTimeSeconds: uptimeSeconds },
    });

    expect(deviceUpdatePayload()["lastRebootedAt"]).toEqual(
      new Date(NOW.getTime() - uptimeSeconds * 1000),
    );
  });

  test("an uptime of zero (device just rebooted) still records the reboot", async () => {
    mockServices();

    await runWalk({
      systemInfo: { sysUpTimeSeconds: 0 },
    });

    expect(deviceUpdatePayload()["lastRebootedAt"]).toEqual(NOW);
  });

  test("no uptime in the walk leaves lastRebootedAt untouched", async () => {
    mockServices();

    await runWalk({
      systemInfo: { sysName: "core-sw-01" },
    });

    expect(deviceUpdatePayload()).not.toHaveProperty("lastRebootedAt");
  });
});

describe("NetworkInventoryUtil.updateFromWalk — vendor resolution", () => {
  test("ENTITY-MIB manufacturer wins over the sysObjectID fingerprint", async () => {
    mockServices();

    await runWalk({
      systemInfo: { sysObjectId: CISCO_SYS_OBJECT_ID },
      entityInfo: { manufacturer: "Custom Networks Inc" },
    });

    expect(deviceUpdatePayload()["vendor"]).toBe("Custom Networks Inc");
  });

  test("a device without ENTITY-MIB is fingerprinted from sysObjectID", async () => {
    mockServices();

    await runWalk({
      systemInfo: { sysObjectId: CISCO_SYS_OBJECT_ID },
    });

    expect(deviceUpdatePayload()["vendor"]).toBe("Cisco");
  });

  test("no manufacturer and an unknown sysObjectID leaves the vendor absent", async () => {
    mockServices();

    await runWalk({
      systemInfo: { sysObjectId: "1.3.6.1.2.1.1" },
    });

    expect(deviceUpdatePayload()).not.toHaveProperty("vendor");
  });

  test("an over-long manufacturer is truncated to the column limit", async () => {
    mockServices();

    const longVendor: string = "v".repeat(150);
    await runWalk({
      entityInfo: { manufacturer: longVendor },
    });

    expect(deviceUpdatePayload()["vendor"]).toBe(longVendor.substring(0, 100));
  });
});

describe("NetworkInventoryUtil.updateFromWalk — ENTITY-MIB hardware identity", () => {
  test("model, serial, firmware and software are persisted", async () => {
    mockServices();

    await runWalk({
      entityInfo: {
        model: "WS-C2960X-48TS-L",
        serialNumber: "FOC1234X0YZ",
        firmwareVersion: "15.2(7)E",
        softwareVersion: "15.2(7)E3",
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["deviceModel"]).toBe("WS-C2960X-48TS-L");
    expect(update["serialNumber"]).toBe("FOC1234X0YZ");
    expect(update["firmwareVersion"]).toBe("15.2(7)E");
    expect(update["softwareVersion"]).toBe("15.2(7)E3");
  });

  test("over-long entity fields are truncated to 100 characters", async () => {
    mockServices();

    const long: string = "e".repeat(150);
    await runWalk({
      entityInfo: {
        model: long,
        serialNumber: long,
        firmwareVersion: long,
        softwareVersion: long,
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    for (const field of [
      "deviceModel",
      "serialNumber",
      "firmwareVersion",
      "softwareVersion",
    ]) {
      expect(update[field]).toBe(long.substring(0, 100));
    }
  });

  test("absent entity fields never appear on the update", async () => {
    mockServices();

    await runWalk({
      entityInfo: { model: "WS-C2960X-48TS-L" },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["deviceModel"]).toBe("WS-C2960X-48TS-L");
    expect(update).not.toHaveProperty("serialNumber");
    expect(update).not.toHaveProperty("firmwareVersion");
    expect(update).not.toHaveProperty("softwareVersion");
  });
});

describe("NetworkInventoryUtil.updateFromWalk — LLDP/CDP neighbor snapshots", () => {
  function lldpNeighbor(index: number): LldpNeighbor {
    return {
      localInterfaceIndex: index,
      remoteSysName: `neighbor-${index}`,
      remotePortId: `port-${index}`,
    };
  }

  function cdpNeighbor(index: number): CdpNeighbor {
    return {
      localInterfaceIndex: index,
      remoteDeviceId: `cdp-neighbor-${index}`,
      remotePortId: `port-${index}`,
    };
  }

  test("both neighbor snapshots are capped at 256 entries", async () => {
    mockServices();

    const manyLldp: Array<LldpNeighbor> = Array.from(
      { length: 300 },
      (_: unknown, index: number) => {
        return lldpNeighbor(index);
      },
    );
    const manyCdp: Array<CdpNeighbor> = Array.from(
      { length: 300 },
      (_: unknown, index: number) => {
        return cdpNeighbor(index);
      },
    );

    await runWalk({ lldpNeighbors: manyLldp, cdpNeighbors: manyCdp });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["lldpNeighbors"]).toHaveLength(256);
    expect(update["cdpNeighbors"]).toHaveLength(256);
    expect((update["lldpNeighbors"] as Array<LldpNeighbor>)[0]).toEqual(
      lldpNeighbor(0),
    );
    expect((update["cdpNeighbors"] as Array<CdpNeighbor>)[255]).toEqual(
      cdpNeighbor(255),
    );
  });

  /*
   * A walk that ran and found nothing must still store the empty snapshot —
   * clearing stale neighbors is what keeps the topology honest after a
   * cable move.
   */
  test("an empty walk result clears the stored snapshot rather than skipping it", async () => {
    mockServices();

    await runWalk({ lldpNeighbors: [], cdpNeighbors: [] });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["lldpNeighbors"]).toEqual([]);
    expect(update["cdpNeighbors"]).toEqual([]);
  });

  /*
   * What a probe relies on to keep a device's neighbors between its polls
   * (#12307): the polls between two reads of them carry none, and the
   * snapshot the last read stored must survive them.
   */
  test("a walk that did not read neighbors (an older probe, or a poll between two reads of them) leaves the snapshot alone", async () => {
    mockServices();

    await runWalk();

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update).not.toHaveProperty("lldpNeighbors");
    expect(update).not.toHaveProperty("cdpNeighbors");
  });

  test("LLDP and CDP are stored independently of each other", async () => {
    mockServices();

    await runWalk({ lldpNeighbors: [lldpNeighbor(1)] });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["lldpNeighbors"]).toEqual([lldpNeighbor(1)]);
    expect(update).not.toHaveProperty("cdpNeighbors");
  });
});

describe("NetworkInventoryUtil.updateFromWalk — cached interface counts", () => {
  test("counts follow the admin-up convention", async () => {
    mockServices();

    await runWalk({
      interfaces: [
        walkedInterface({
          interfaceIndex: 1,
          isAdministrativelyUp: true,
          isOperationallyUp: true,
        }),
        walkedInterface({
          interfaceIndex: 2,
          isAdministrativelyUp: true,
          isOperationallyUp: false,
        }),
        // Administratively disabled: intentionally down, never a failure.
        walkedInterface({
          interfaceIndex: 3,
          isAdministrativelyUp: false,
          isOperationallyUp: false,
        }),
      ],
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["interfacesTotal"]).toBe(3);
    expect(update["interfacesUp"]).toBe(1);
    expect(update["interfacesDown"]).toBe(1);
  });
});

describe("NetworkInventoryUtil.updateFromWalk — interface upsert", () => {
  /*
   * The util used to loop over the walk writing each interface with its own
   * create() / updateOneById(); because DatabaseService._updateBy SELECTs
   * before every UPDATE, a 50-port switch cost 101 statements. It now hands
   * the whole walk to one batched service call. What is left to pin HERE is
   * the hand-off and the response pruning that depends on its answer — the
   * column-by-column contract lives in
   * Tests/Utils/Monitor/InterfaceInventoryUtil.test.ts and the SQL in
   * Tests/Server/Services/NetworkInterfaceServiceUpsert.test.ts.
   */
  test("the whole walk is handed to the batched upsert in one call", async () => {
    mockServices([existingInterface(1)]);

    await runWalk({
      interfaces: [
        walkedInterface({
          interfaceIndex: 1,
          macAddress: "aa:bb:cc:dd:ee:ff",
          interfaceType: 6,
        }),
        walkedInterface({ interfaceIndex: 2, name: "GigabitEthernet0/2" }),
      ],
    });

    expect(interfaceUpsertSpy).toHaveBeenCalledTimes(1);

    const call: Record<string, any> = interfaceUpsertSpy.mock.calls[0][0];
    expect(call["projectId"].toString()).toBe(PROJECT_ID);
    expect(call["deviceId"].toString()).toBe(DEVICE_ID);
    expect(call["walkedInterfaces"]).toHaveLength(2);
    expect(call["walkedInterfaces"][0].interfaceIndex).toBe(1);
    expect(call["walkedInterfaces"][0].macAddress).toBe("aa:bb:cc:dd:ee:ff");
    expect(call["walkedInterfaces"][1].interfaceIndex).toBe(2);
  });

  /*
   * One timestamp for the whole walk, shared with the device row's
   * lastSeenAt. Per-row clock reads would make "which ports answered on this
   * walk" unanswerable, because no two rows would share a value to group on.
   */
  test("the upsert is stamped with the same `now` as the device row", async () => {
    mockServices([existingInterface(1)]);

    await runWalk({ interfaces: [walkedInterface({ interfaceIndex: 1 })] });

    expect(interfaceUpsertSpy.mock.calls[0][0].now).toEqual(NOW);
    expect(deviceUpdatePayload()["lastSeenAt"]).toEqual(NOW);
  });

  /*
   * A user muting an interface (isMonitored=false) keeps it in inventory but
   * prunes it from the in-flight response so criteria and metrics ignore it.
   * If the pruning is lost, a muted port starts raising incidents again the
   * moment it goes down — which is exactly what the user muted it to stop.
   */
  test("an unmonitored interface is still written to inventory but pruned from the response", async () => {
    const muted: NetworkInterface = existingInterface(1);
    muted.isMonitored = false;
    mockServices([muted]);

    const snmpResponse: SnmpMonitorResponse = await runWalk({
      interfaces: [
        walkedInterface({ interfaceIndex: 1 }),
        walkedInterface({ interfaceIndex: 2, name: "GigabitEthernet0/2" }),
      ],
    });

    // Inventory keeps the full picture: both ports went into the upsert.
    expect(interfaceUpsertSpy).toHaveBeenCalledTimes(1);
    expect(interfaceUpsertSpy.mock.calls[0][0].walkedInterfaces).toHaveLength(
      2,
    );

    // The in-flight response only keeps the monitored interface.
    expect(snmpResponse.interfaces).toHaveLength(1);
    expect(snmpResponse.interfaces?.[0]?.interfaceIndex).toBe(2);
  });

  test("a walk with nothing muted leaves the response untouched", async () => {
    mockServices([existingInterface(1)]);

    const snmpResponse: SnmpMonitorResponse = await runWalk({
      interfaces: [
        walkedInterface({ interfaceIndex: 1 }),
        walkedInterface({ interfaceIndex: 2, name: "GigabitEthernet0/2" }),
      ],
    });

    expect(snmpResponse.interfaces).toHaveLength(2);
  });

  /*
   * Inventory bookkeeping must never fail the walk PIPELINE: an upsert that
   * throws is logged and swallowed by updateFromWalk's own catch, so nothing
   * escapes into the probe-ingest handler and the device row keeps the
   * enrichment that was already written.
   *
   * Be precise about what it does NOT survive, because the obvious reading is
   * wrong: the upsert call and the ARP/FDB endpoint block sit inside the SAME
   * try, so a throw jumps past endpoint discovery and past the response
   * pruning for that cycle. That is unchanged from the row-at-a-time loop, and
   * it is why NetworkInterfaceService retries a failed chunk row by row —
   * a single unwritable interface should never get as far as this catch.
   */
  test("a failing interface upsert does not abort the rest of the walk", async () => {
    mockServices();
    interfaceUpsertSpy.mockRejectedValue(new Error("deadlock detected"));

    const snmpResponse: SnmpMonitorResponse = await runWalk({
      interfaces: [walkedInterface({ interfaceIndex: 1 })],
    });

    // The poll's verdict was still written, and nothing threw out of the util.
    expect(pollVerdictSpy).toHaveBeenCalledTimes(1);
    expect(snmpResponse.interfaces).toHaveLength(1);
  });
});

describe("NetworkInventoryUtil.updateFromWalk — walks without interfaces", () => {
  test("a zero-interface walk still enriches the device but skips the interface upsert", async () => {
    mockServices();

    await runWalk({
      interfaces: [],
      systemInfo: { sysName: "core-sw-01" },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["sysName"]).toBe("core-sw-01");
    expect(update).not.toHaveProperty("interfacesTotal");
    expect(update).not.toHaveProperty("interfacesUp");
    expect(update).not.toHaveProperty("interfacesDown");

    expect(interfaceFindSpy).not.toHaveBeenCalled();
    expect(interfaceUpsertSpy).not.toHaveBeenCalled();
  });

  test("a walk with no snmpResponse at all still records the poll", async () => {
    mockServices();

    await NetworkInventoryUtil.updateFromWalk({
      projectId: new ObjectID(PROJECT_ID),
      deviceId: new ObjectID(DEVICE_ID),
      snmpResponse: undefined,
      isOnline: true,
    });

    /*
     * Exactly the reachability columns and nothing else — no walk, no
     * data. isSnmpReachable is NULL, not false: nothing was walked. (No
     * pollMode reads as "snmp", so the interface counts are left alone as
     * they are across any failed walk.)
     */
    expect(deviceUpdatePayload()).toEqual({
      lastPollReceivedAt: NOW,
      lastPolledAt: NOW,
      isReachable: true,
      lastSeenAt: NOW,
      isSnmpReachable: null,
    });
    expect(interfaceFindSpy).not.toHaveBeenCalled();
    expect(interfaceUpsertSpy).not.toHaveBeenCalled();
  });
});

/*
 * Ping-first polling. The three device columns answer "did the device
 * answer ping or SNMP"; the SNMP pair answers "did the WALK", and NULL there
 * means "no walk ran" - which is what a credential-less device looks like
 * on every poll and must never read as "SNMP down".
 */
describe("NetworkInventoryUtil.updateFromWalk — ping-first column matrix", () => {
  test("a reachable ping-only poll: device columns stamped, walk columns NULL, interface counts NULL, no inventory", async () => {
    mockServices();

    await runPingOnlyPoll({ isOnline: true });

    expect(deviceUpdatePayload()).toEqual({
      lastPollReceivedAt: NOW,
      lastPolledAt: NOW,
      isReachable: true,
      lastSeenAt: NOW,
      isSnmpReachable: null,
      interfacesTotal: null,
      interfacesUp: null,
      interfacesDown: null,
    });
    expect(interfaceUpsertSpy).not.toHaveBeenCalled();
    expect(endpointUpsertSpy).not.toHaveBeenCalled();
  });

  test("an unreachable ping-only poll: the attempt is recorded, nothing was seen, walk columns NULL", async () => {
    mockServices();

    await runPingOnlyPoll({ isOnline: false });

    expect(deviceUpdatePayload()).toEqual({
      lastPollReceivedAt: NOW,
      lastPolledAt: NOW,
      isReachable: false,
      isSnmpReachable: null,
      interfacesTotal: null,
      interfacesUp: null,
      interfacesDown: null,
    });
  });

  test("an snmp-mode poll whose walk succeeded stamps the SNMP pair and the counts beside the device columns", async () => {
    mockServices();

    await runWalk(
      {
        interfaces: [
          walkedInterface({ interfaceIndex: 1, isOperationallyUp: true }),
          walkedInterface({ interfaceIndex: 2, isOperationallyUp: false }),
        ],
      },
      { isOnline: true, pollMode: "snmp" },
    );

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["isReachable"]).toBe(true);
    expect(update["lastSeenAt"]).toEqual(NOW);
    expect(update["isSnmpReachable"]).toBe(true);
    expect(update["lastSnmpSeenAt"]).toEqual(NOW);
    expect(update["interfacesTotal"]).toBe(2);
    expect(update["interfacesUp"]).toBe(1);
    expect(update["interfacesDown"]).toBe(1);
  });

  /*
   * The credentials are wrong, the agent is off, or an ACL blocks 161 - but
   * the device answers ping. It is Up; its walk is down; the last good
   * interface counts stay (the best estimate until the next good walk);
   * and nothing the failed session "found" is written as inventory.
   */
  test("an snmp-mode poll where ping answered but the walk failed: device up, walk down, counts and inventory untouched", async () => {
    mockServices();

    await runWalk(
      {
        isOnline: false,
        responseTimeInMs: 0,
        failureCause: "SNMP timed out after 3 attempts",
        systemInfo: { sysName: "should-not-land" },
      },
      { isOnline: true, pollMode: "snmp" },
    );

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["lastPolledAt"]).toEqual(NOW);
    expect(update["isReachable"]).toBe(true);
    expect(update["lastSeenAt"]).toEqual(NOW);
    expect(update["isSnmpReachable"]).toBe(false);
    expect(update).not.toHaveProperty("lastSnmpSeenAt");
    expect(update).not.toHaveProperty("interfacesTotal");
    expect(update).not.toHaveProperty("interfacesUp");
    expect(update).not.toHaveProperty("interfacesDown");
    expect(update).not.toHaveProperty("sysName");
  });

  test("an snmp-mode poll that failed both ways: device down, walk down, nothing seen", async () => {
    mockServices();

    await runWalk(
      {
        isOnline: false,
        responseTimeInMs: 0,
        failureCause: "SNMP timed out after 3 attempts",
      },
      { isOnline: false, pollMode: "snmp" },
    );

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["isReachable"]).toBe(false);
    expect(update).not.toHaveProperty("lastSeenAt");
    expect(update["isSnmpReachable"]).toBe(false);
    expect(update).not.toHaveProperty("lastSnmpSeenAt");
  });

  /*
   * A probe that predates ping-first polling only ever walked, so its walk
   * verdict is the device verdict and both columns carry it - a credentialed
   * device is never left with a NULL walk column by an old probe.
   */
  test("an old probe's walk (no pollMode) keeps the walk verdict for BOTH the device and the SNMP columns", async () => {
    mockServices();

    await runWalk({ isOnline: false }, { isOnline: false });
    const failed: DeviceUpdatePayload = deviceUpdatePayload();

    expect(failed["isReachable"]).toBe(false);
    expect(failed["isSnmpReachable"]).toBe(false);

    deviceUpdateSpy.mockClear();
    pollVerdictSpy.mockClear();
    await runWalk();
    const good: DeviceUpdatePayload = deviceUpdatePayload();

    expect(good["isReachable"]).toBe(true);
    expect(good["isSnmpReachable"]).toBe(true);
    expect(good["lastSeenAt"]).toEqual(NOW);
    expect(good["lastSnmpSeenAt"]).toEqual(NOW);
  });

  test("a walk with no verdict at all counts as succeeded, matching the device convention", async () => {
    mockServices();

    await runWalk({ isOnline: undefined as unknown as boolean });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["isSnmpReachable"]).toBe(true);
    expect(update["lastSnmpSeenAt"]).toEqual(NOW);
  });
});

describe("NetworkInventoryUtil.updateFromWalk — endpoint discovery", () => {
  test("a walk without ARP/FDB arrays (collection off) never touches endpoints", async () => {
    mockServices();

    await runWalk({
      interfaces: [walkedInterface()],
    });

    expect(endpointUpsertSpy).not.toHaveBeenCalled();
  });

  test("ARP/FDB arrays that yield no endpoints skip the upsert", async () => {
    mockServices();

    // Arrays present (collection ran) but nothing qualified as an endpoint.
    await runWalk({
      arpEntries: [],
      fdbEntries: [],
    });

    expect(endpointUpsertSpy).not.toHaveBeenCalled();
  });

  test("a learned FDB entry is upserted as an attachment for the device's project", async () => {
    mockServices();

    await runWalk({
      interfaces: [walkedInterface({ interfaceIndex: 5, name: "Gi0/5" })],
      fdbEntries: [
        {
          macAddress: "AA-BB-CC-00-11-22",
          bridgePort: 5,
          interfaceIndex: 5,
          status: "learned",
        },
      ],
    });

    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);

    const upsert: Record<string, unknown> = endpointUpsertSpy.mock.calls[0][0];

    expect((upsert["projectId"] as ObjectID).toString()).toBe(PROJECT_ID);
    expect((upsert["deviceId"] as ObjectID).toString()).toBe(DEVICE_ID);
    expect(upsert["now"]).toEqual(NOW);
    expect(upsert["attachments"]).toEqual([
      {
        macAddress: "aa:bb:cc:00:11:22",
        attachedInterfaceIndex: 5,
        attachedPortName: "Gi0/5",
        vlanId: undefined,
      },
    ]);
    expect(upsert["ipBindings"]).toEqual([]);
  });

  test("an ARP entry is upserted as an IP binding", async () => {
    mockServices();

    await runWalk({
      arpEntries: [
        {
          ipAddress: "10.0.0.5",
          macAddress: "aa:bb:cc:00:11:22",
          interfaceIndex: 3,
          entryType: "dynamic",
        },
      ],
    });

    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);

    const upsert: Record<string, unknown> = endpointUpsertSpy.mock.calls[0][0];

    expect(upsert["attachments"]).toEqual([]);
    expect(upsert["ipBindings"]).toEqual([
      {
        macAddress: "aa:bb:cc:00:11:22",
        ipAddress: "10.0.0.5",
        routerInterfaceIndex: 3,
      },
    ]);
  });

  /*
   * An endpoint the walk finds unchanged is written again once its own
   * 15-minute window turns (EndpointAttachmentUtil.endpointRefreshSlot),
   * whatever the device's polling interval, so the endpoint write is told
   * no interval and the device is not read for one.
   */
  test("hands the endpoint write what the walk saw, and no polling interval", async () => {
    mockServices([], { pollingIntervalInMinutes: 10 });

    await runWalk({
      arpEntries: [
        {
          ipAddress: "10.0.0.5",
          macAddress: "aa:bb:cc:00:11:22",
          interfaceIndex: 3,
          entryType: "dynamic",
        },
      ],
    });

    expect(Object.keys(endpointUpsertSpy.mock.calls[0][0]).sort()).toEqual(
      [
        "attachments",
        "deviceId",
        "deviceSiteId",
        "ipBindings",
        "now",
        "projectId",
      ].sort(),
    );
    expect(deviceFindSpy.mock.calls[0][0]["select"]).not.toHaveProperty(
      "pollingIntervalInMinutes",
    );
  });
});

/*
 * A port an LLDP or CDP neighbour sits on is an uplink, and a MAC the switch
 * learned there is passing through it, not plugged into it
 * (EndpointAttachmentUtil). A switch that reads its forwarding table reads
 * its neighbours on the same poll, but each neighbour walk can fail on its
 * own, and the poll then carries no neighbours for that protocol. Before
 * issue #12621 such a poll read as a switch with no uplinks, and attached
 * every MAC learned on its uplink to it. The device's stored snapshot, which
 * that poll leaves as it was, now says where the uplinks are.
 *
 * The switch below has a phone on port 5, its core switch on port 24 (an
 * LLDP neighbour) and a second core on port 23 (a CDP neighbour), and has
 * learned one MAC on each.
 */
describe("NetworkInventoryUtil.updateFromWalk — uplinks when a neighbour walk failed (issue #12621)", () => {
  const PHONE_MAC: string = "aa:bb:cc:00:00:05";
  const MAC_ON_PORT_23: string = "aa:bb:cc:00:00:23";
  const MAC_ON_PORT_24: string = "aa:bb:cc:00:00:24";

  const LLDP_NEIGHBOR_ON_PORT_24: LldpNeighbor = {
    localInterfaceIndex: 24,
    remoteSysName: "core-1",
    remotePortId: "Te1/0/1",
  };

  const CDP_NEIGHBOR_ON_PORT_23: CdpNeighbor = {
    localInterfaceIndex: 23,
    remoteDeviceId: "core-2",
    remotePortId: "Te1/0/2",
  };

  // A poll of the switch that read its forwarding table, and these neighbours.
  function switchPoll(neighbors: {
    lldpNeighbors: Array<LldpNeighbor> | undefined;
    cdpNeighbors: Array<CdpNeighbor> | undefined;
  }): Partial<SnmpMonitorResponse> {
    return {
      interfaces: [
        walkedInterface({ interfaceIndex: 5, name: "Gi1/0/5" }),
        walkedInterface({ interfaceIndex: 23, name: "Gi1/0/23" }),
        walkedInterface({ interfaceIndex: 24, name: "Gi1/0/24" }),
      ],
      fdbEntries: [
        {
          macAddress: PHONE_MAC,
          bridgePort: 5,
          interfaceIndex: 5,
          status: "learned",
        },
        {
          macAddress: MAC_ON_PORT_23,
          bridgePort: 23,
          interfaceIndex: 23,
          status: "learned",
        },
        {
          macAddress: MAC_ON_PORT_24,
          bridgePort: 24,
          interfaceIndex: 24,
          status: "learned",
        },
      ],
      lldpNeighbors: neighbors.lldpNeighbors,
      cdpNeighbors: neighbors.cdpNeighbors,
    };
  }

  // The MACs the poll attached to the switch, in the order they were written.
  function attachedMacs(): Array<string> {
    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);

    return (
      endpointUpsertSpy.mock.calls[0][0]["attachments"] as Array<{
        macAddress: string;
      }>
    ).map((attachment: { macAddress: string }) => {
      return attachment.macAddress;
    });
  }

  test("a poll whose LLDP walk failed attaches no MAC learned on the uplink the last walk that read LLDP found", async () => {
    mockServices([], { lldpNeighbors: [LLDP_NEIGHBOR_ON_PORT_24] });

    await runWalk(switchPoll({ lldpNeighbors: undefined, cdpNeighbors: [] }));

    expect(attachedMacs()).toEqual([PHONE_MAC, MAC_ON_PORT_23]);
  });

  test("the stored neighbours come with the device the poll already reads: no read of their own", async () => {
    mockServices([], { lldpNeighbors: [LLDP_NEIGHBOR_ON_PORT_24] });

    await runWalk(switchPoll({ lldpNeighbors: undefined, cdpNeighbors: [] }));

    expect(deviceFindSpy).toHaveBeenCalledTimes(1);
    expect(deviceFindSpy.mock.calls[0][0]["select"]).toMatchObject({
      lldpNeighbors: true,
      cdpNeighbors: true,
    });
  });

  test("a poll whose CDP walk failed attaches no MAC learned on the uplink the stored CDP neighbours sit on", async () => {
    mockServices([], { cdpNeighbors: [CDP_NEIGHBOR_ON_PORT_23] });

    await runWalk(switchPoll({ lldpNeighbors: [], cdpNeighbors: undefined }));

    expect(attachedMacs()).toEqual([PHONE_MAC, MAC_ON_PORT_24]);
  });

  test("a poll whose LLDP and CDP walks both failed attaches only what is learned off both stored uplinks, and writes no snapshot", async () => {
    mockServices([], {
      lldpNeighbors: [LLDP_NEIGHBOR_ON_PORT_24],
      cdpNeighbors: [CDP_NEIGHBOR_ON_PORT_23],
    });

    await runWalk(
      switchPoll({ lldpNeighbors: undefined, cdpNeighbors: undefined }),
    );

    expect(attachedMacs()).toEqual([PHONE_MAC]);
    // The stored snapshot only stands in for the uplinks; it is not written back.
    expect(deviceUpdateSpy).not.toHaveBeenCalled();
  });

  /*
   * Each protocol falls back on its own: a CDP table read this poll is what
   * the switch's CDP neighbours are now, even when LLDP's read failed.
   */
  test("a poll's own empty CDP table stands beside the stored LLDP neighbours of a failed LLDP walk", async () => {
    mockServices([], {
      lldpNeighbors: [LLDP_NEIGHBOR_ON_PORT_24],
      cdpNeighbors: [CDP_NEIGHBOR_ON_PORT_23],
    });

    await runWalk(switchPoll({ lldpNeighbors: undefined, cdpNeighbors: [] }));

    expect(attachedMacs()).toEqual([PHONE_MAC, MAC_ON_PORT_23]);
  });

  test("a poll's own neighbours outrank the stored ones: an uplink moved to another port is followed", async () => {
    mockServices([], { lldpNeighbors: [LLDP_NEIGHBOR_ON_PORT_24] });

    await runWalk(
      switchPoll({
        lldpNeighbors: [
          { ...LLDP_NEIGHBOR_ON_PORT_24, localInterfaceIndex: 23 },
        ],
        cdpNeighbors: [],
      }),
    );

    expect(attachedMacs()).toEqual([PHONE_MAC, MAC_ON_PORT_24]);
  });

  test("a poll that read empty neighbour tables treats the switch as having no uplinks, whatever was stored", async () => {
    mockServices([], {
      lldpNeighbors: [LLDP_NEIGHBOR_ON_PORT_24],
      cdpNeighbors: [CDP_NEIGHBOR_ON_PORT_23],
    });

    await runWalk(switchPoll({ lldpNeighbors: [], cdpNeighbors: [] }));

    expect(attachedMacs()).toEqual([PHONE_MAC, MAC_ON_PORT_23, MAC_ON_PORT_24]);
  });

  /*
   * A device whose neighbours were never read holds NULL in both columns:
   * there is nothing to tell an uplink by, and the poll attaches what it
   * learned, as it did before.
   */
  test("with no neighbours stored either, a poll whose neighbour walks failed has no uplinks to go by", async () => {
    mockServices([], {
      lldpNeighbors: null as unknown as Array<LldpNeighbor>,
      cdpNeighbors: null as unknown as Array<CdpNeighbor>,
    });

    await runWalk(
      switchPoll({ lldpNeighbors: undefined, cdpNeighbors: undefined }),
    );

    expect(attachedMacs()).toEqual([PHONE_MAC, MAC_ON_PORT_23, MAC_ON_PORT_24]);
  });
});

/*
 * The neighbours a forwarding table is read against
 * (NetworkInventoryUtil.neighborsForUplinks): the poll's own when it read
 * them, else the device's stored snapshot.
 */
describe("NetworkInventoryUtil.neighborsForUplinks", () => {
  const STORED: Array<LldpNeighbor> = [
    { localInterfaceIndex: 24, remoteSysName: "core-1" },
  ];

  test("the poll's own neighbours, when it read them", () => {
    const polled: Array<LldpNeighbor> = [
      { localInterfaceIndex: 23, remoteSysName: "core-1" },
    ];

    expect(
      NetworkInventoryUtil.neighborsForUplinks({ polled, stored: STORED }),
    ).toBe(polled);
  });

  test("an empty table read this poll stands: no neighbours", () => {
    expect(
      NetworkInventoryUtil.neighborsForUplinks({ polled: [], stored: STORED }),
    ).toEqual([]);
  });

  test("the stored snapshot, when the poll has none", () => {
    expect(
      NetworkInventoryUtil.neighborsForUplinks({
        polled: undefined,
        stored: STORED,
      }),
    ).toBe(STORED);
  });

  test("nothing, when neither has any", () => {
    expect(
      NetworkInventoryUtil.neighborsForUplinks({
        polled: undefined,
        stored: undefined,
      }),
    ).toBeUndefined();
    expect(
      NetworkInventoryUtil.neighborsForUplinks({
        polled: undefined,
        stored: null,
      }),
    ).toBeUndefined();
  });

  test("a stored value that is not a list is no snapshot", () => {
    expect(
      NetworkInventoryUtil.neighborsForUplinks({
        polled: undefined,
        stored: { localInterfaceIndex: 24 } as unknown as Array<LldpNeighbor>,
      }),
    ).toBeUndefined();
  });
});

/*
 * A walked router's ARP table binds the address a managed device is
 * registered at to the MAC the switches learned - the one fact a ping-only
 * register or handset never reports about itself. After the endpoint
 * inventory is written, the walk hands those bindings to
 * NetworkDeviceMacLearningUtil, which stamps the MAC on the device row while
 * its column is still empty. The planner's rules are pinned in
 * Tests/Utils/Monitor/DeviceMacLearningUtil.test.ts and the database contract
 * in Tests/Server/Utils/Monitor/NetworkDeviceMacLearningUtil.test.ts; what is
 * pinned HERE is the hand-off from the walk: when learning runs, what it is
 * scoped by, and that a failure in it stays in it.
 */
describe("NetworkInventoryUtil.updateFromWalk — device MAC learning", () => {
  const SITE_ID: ObjectID = new ObjectID(
    "5a5a5a5a-0000-4000-8000-00000000000a",
  );
  const OTHER_SITE_ID: ObjectID = new ObjectID(
    "5b5b5b5b-0000-4000-8000-00000000000b",
  );
  const REGISTER_ID: string = "8f2c1f0e-0000-4000-8000-0000000000bb";
  const HANDSET_ID: string = "8f2c1f0e-0000-4000-8000-0000000000cc";
  const REGISTER_IP: string = "10.0.0.5";
  const REGISTER_MAC: string = "aa:bb:cc:00:11:22";

  // A managed, ping-only device registered at the address the router bound.
  function registeredDevice(
    id: string,
    overrides?: { siteId?: ObjectID; macAddress?: string },
  ): NetworkDevice {
    const row: NetworkDevice = new NetworkDevice();
    row.id = new ObjectID(id);
    row.hostname = REGISTER_IP;
    if (overrides?.siteId) {
      row.siteId = overrides.siteId;
    }
    if (overrides?.macAddress !== undefined) {
      row.macAddress = overrides.macAddress;
    }
    return row;
  }

  // The ARP table spelling differs from the column's: learning normalizes.
  function arpWalk(): Partial<SnmpMonitorResponse> {
    return {
      arpEntries: [
        {
          ipAddress: REGISTER_IP,
          macAddress: "AA-BB-CC-00-11-22",
          interfaceIndex: 3,
          entryType: "dynamic",
        },
      ],
    };
  }

  /*
   * The addresses the device lookup asked about. QueryHelper.any renders
   * them into a TypeORM Raw operator with a RANDOM parameter name, so the
   * list is recovered from the operator's parameters.
   */
  function addressesLookedUp(): Array<string> {
    const query: JSONObject = (deviceLookupSpy.mock.calls[0]![0] as JSONObject)[
      "query"
    ] as JSONObject;
    const operator: FindOperator<string> = query[
      "hostname"
    ] as unknown as FindOperator<string>;
    const parameters: Record<string, unknown> =
      (operator.objectLiteralParameters || {}) as Record<string, unknown>;
    const values: Array<unknown> =
      (Object.values(parameters)[0] as Array<unknown>) || [];
    return values.map((value: unknown): string => {
      return String(value);
    });
  }

  function spyError(): jest.SpyInstance {
    return jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  }

  test("a walk carrying an ARP entry looks up the devices at the bound address, in the walked device's project", async () => {
    mockServices([], { siteId: SITE_ID });
    deviceLookupSpy.mockResolvedValue([
      registeredDevice(REGISTER_ID, { siteId: SITE_ID }),
    ]);

    await runWalk(arpWalk());

    expect(deviceLookupSpy).toHaveBeenCalledTimes(1);

    const query: JSONObject = (deviceLookupSpy.mock.calls[0]![0] as JSONObject)[
      "query"
    ] as JSONObject;

    expect((query["projectId"] as ObjectID).toString()).toBe(PROJECT_ID);
    expect(addressesLookedUp()).toEqual([REGISTER_IP]);
  });

  test("a device with an empty MAC in the router's site is stamped through the hook-free compare-and-set write", async () => {
    mockServices([], { siteId: SITE_ID });
    deviceLookupSpy.mockResolvedValue([
      registeredDevice(REGISTER_ID, { siteId: SITE_ID }),
    ]);

    await runWalk(arpWalk());

    expect(macWriteSpy).toHaveBeenCalledTimes(1);

    const write: JSONObject = macWriteSpy.mock.calls[0]![0] as JSONObject;

    expect((write["id"] as ObjectID).toString()).toBe(REGISTER_ID);
    expect(write["data"]).toEqual({
      macAddress: REGISTER_MAC,
      isMacAddressLearned: true,
    });
    expect(write["expectedData"]).toEqual({
      macAddress: null,
      deletedAt: null,
    });
    // The walked router's own row is untouched by learning: only its verdict.
    expect(pollVerdictSpy).toHaveBeenCalledTimes(1);
    expect(deviceUpdatePayload()).not.toHaveProperty("macAddress");
  });

  test("learning runs after the endpoint inventory has been written", async () => {
    mockServices([], { siteId: SITE_ID });

    await runWalk(arpWalk());

    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);
    expect(deviceLookupSpy).toHaveBeenCalledTimes(1);
    expect(endpointUpsertSpy.mock.invocationCallOrder[0]!).toBeLessThan(
      deviceLookupSpy.mock.invocationCallOrder[0]!,
    );
  });

  test("a walk with FDB entries only never looks devices up", async () => {
    mockServices([], { siteId: SITE_ID });

    await runWalk({
      interfaces: [walkedInterface({ interfaceIndex: 5, name: "Gi0/5" })],
      fdbEntries: [
        {
          macAddress: REGISTER_MAC,
          bridgePort: 5,
          interfaceIndex: 5,
          status: "learned",
        },
      ],
    });

    // The attachment was still written; only the ARP half was absent.
    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);
    expect(deviceLookupSpy).not.toHaveBeenCalled();
    expect(macWriteSpy).not.toHaveBeenCalled();
  });

  test("a walk without endpoint arrays at all never looks devices up", async () => {
    mockServices([], { siteId: SITE_ID });

    await runWalk({ interfaces: [walkedInterface()] });

    expect(deviceLookupSpy).not.toHaveBeenCalled();
    expect(macWriteSpy).not.toHaveBeenCalled();
  });

  /*
   * Learning keys off the bindings the attachment pass KEPT, not the raw
   * ARP rows: an entry for the router's own interface MAC is dropped there
   * and must not come back as a lookup here.
   */
  test("an ARP entry the attachment pass discards never reaches learning", async () => {
    mockServices([], { siteId: SITE_ID });

    await runWalk({
      interfaces: [
        walkedInterface({ interfaceIndex: 3, macAddress: REGISTER_MAC }),
      ],
      ...arpWalk(),
    });

    expect(endpointUpsertSpy).not.toHaveBeenCalled();
    expect(deviceLookupSpy).not.toHaveBeenCalled();
    expect(macWriteSpy).not.toHaveBeenCalled();
  });

  test("a failure in the learning step is logged and does not prevent the walk from completing", async () => {
    mockServices([], { siteId: SITE_ID });
    deviceLookupSpy.mockRejectedValue(new Error("connection reset"));
    const error: jest.SpyInstance = spyError();

    const snmpResponse: SnmpMonitorResponse = await runWalk(arpWalk());

    // Nothing escaped, and everything before the learning step landed.
    expect(snmpResponse).toBeDefined();
    expect(pollVerdictSpy).toHaveBeenCalledTimes(1);
    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);
    expect(macWriteSpy).not.toHaveBeenCalled();

    const messages: Array<string> = error.mock.calls.map(
      (call: Array<unknown>) => {
        return String(call[0]);
      },
    );

    /*
     * Its OWN catch, naming the device - never the outer "failed to update
     * network inventory" line, which would read as the endpoint upsert
     * having failed too.
     */
    expect(
      messages.some((message: string) => {
        return message.includes("MAC") && message.includes(DEVICE_ID);
      }),
    ).toBe(true);
    expect(
      messages.some((message: string) => {
        return message.includes("Failed to update network inventory");
      }),
    ).toBe(false);
  });

  test("a failing MAC write is contained the same way", async () => {
    mockServices([], { siteId: SITE_ID });
    deviceLookupSpy.mockResolvedValue([
      registeredDevice(REGISTER_ID, { siteId: SITE_ID }),
    ]);
    macWriteSpy.mockRejectedValue(new Error("deadlock detected"));
    const error: jest.SpyInstance = spyError();

    await expect(runWalk(arpWalk())).resolves.toBeDefined();

    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);
    expect(error).toHaveBeenCalled();
  });

  /*
   * The other way round (OneUptime issue #7388): the endpoint inventory has
   * its own catch too, so a write of it that fails no longer takes the ARP
   * table's MAC learning with it.
   */
  test("a failing endpoint write is logged on its own, and the ARP table's MAC learning still runs", async () => {
    mockServices([], { siteId: SITE_ID });
    deviceLookupSpy.mockResolvedValue([
      registeredDevice(REGISTER_ID, { siteId: SITE_ID }),
    ]);
    endpointUpsertSpy.mockRejectedValue(new Error("connection reset"));
    const error: jest.SpyInstance = spyError();

    await expect(runWalk(arpWalk())).resolves.toBeDefined();

    expect(endpointUpsertSpy).toHaveBeenCalledTimes(1);
    expect(macWriteSpy).toHaveBeenCalledTimes(1);

    const messages: Array<string> = error.mock.calls.map(
      (call: Array<unknown>) => {
        return String(call[0]);
      },
    );

    expect(
      messages.some((message: string) => {
        return (
          message.includes("endpoint inventory") && message.includes(DEVICE_ID)
        );
      }),
    ).toBe(true);
    expect(
      messages.some((message: string) => {
        return message.includes("Failed to update network inventory");
      }),
    ).toBe(false);
  });

  test("the observing device's site scopes the match: a device in another site is not stamped", async () => {
    mockServices([], { siteId: SITE_ID });
    deviceLookupSpy.mockResolvedValue([
      registeredDevice(REGISTER_ID, { siteId: OTHER_SITE_ID }),
    ]);

    await runWalk(arpWalk());

    // Looked up - the read is project-wide by design - but refused.
    expect(deviceLookupSpy).toHaveBeenCalledTimes(1);
    expect(macWriteSpy).not.toHaveBeenCalled();
  });

  test("an observing device with no site stamps only a device with no site", async () => {
    // The default device carries no siteId: a project without sites.
    mockServices();
    const siteless: NetworkDevice = registeredDevice(HANDSET_ID);
    deviceLookupSpy.mockResolvedValue([
      registeredDevice(REGISTER_ID, { siteId: SITE_ID }),
    ]);

    await runWalk(arpWalk());
    expect(macWriteSpy).not.toHaveBeenCalled();

    deviceLookupSpy.mockResolvedValue([siteless]);

    await runWalk(arpWalk());
    expect(macWriteSpy).toHaveBeenCalledTimes(1);
    expect(
      (
        (macWriteSpy.mock.calls[0]![0] as JSONObject)["id"] as ObjectID
      ).toString(),
    ).toBe(HANDSET_ID);
  });

  test("a device that already carries a MAC is left alone", async () => {
    mockServices([], { siteId: SITE_ID });
    deviceLookupSpy.mockResolvedValue([
      registeredDevice(REGISTER_ID, {
        siteId: SITE_ID,
        macAddress: "00:11:22:33:44:55",
      }),
    ]);

    await runWalk(arpWalk());

    expect(deviceLookupSpy).toHaveBeenCalledTimes(1);
    expect(macWriteSpy).not.toHaveBeenCalled();
  });

  test("selects siteId on the device read, or learning could never scope by site", async () => {
    mockServices();

    await runWalk();

    const findArgs: { select?: Record<string, boolean> } = deviceFindSpy.mock
      .calls[0]![0] as unknown as { select?: Record<string, boolean> };

    expect(findArgs.select?.["siteId"]).toBe(true);
  });
});

describe("NetworkInventoryUtil.updateFromWalk — vendor health template auto-apply", () => {
  /*
   * The automatic counterpart of the dashboard's vendor-template banner:
   * a device that opted in (auto-imported devices do) gets its EMPTY Health
   * OID list seeded from the vendor template its sysObjectID fingerprints,
   * on the first poll that learns the vendor. An existing list — however it
   * got there — is the operator's and is never touched.
   */
  test("an opted-in device with no health OIDs is seeded from the fingerprinted vendor template", async () => {
    mockServices([], { autoApplyVendorHealthTemplate: true });

    await runWalk({
      systemInfo: {
        sysObjectId: CISCO_SYS_OBJECT_ID,
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();
    const seeded: Array<SnmpOid> = update["snmpOids"] as Array<SnmpOid>;

    const ciscoTemplate: SnmpVendorTemplate | undefined =
      SnmpVendorTemplateUtil.matchBySysObjectId(CISCO_SYS_OBJECT_ID);

    expect(ciscoTemplate).toBeDefined();
    expect(seeded).toEqual(ciscoTemplate!.oids);
    expect(seeded.length).toBeGreaterThan(0);
  });

  test("a device that never opted in is not seeded", async () => {
    mockServices();

    await runWalk({
      systemInfo: {
        sysObjectId: CISCO_SYS_OBJECT_ID,
      },
    });

    expect(deviceUpdatePayload()).not.toHaveProperty("snmpOids");
  });

  test("an existing health OID list is never touched, even with the toggle on", async () => {
    const handPickedOids: Array<SnmpOid> = [
      { oid: "1.3.6.1.4.1.9.9.109.1.1.1.1.7.1", name: "CPU 5min" },
    ];

    mockServices([], {
      autoApplyVendorHealthTemplate: true,
      snmpOids: handPickedOids,
    });

    await runWalk({
      systemInfo: {
        sysObjectId: CISCO_SYS_OBJECT_ID,
      },
    });

    expect(deviceUpdatePayload()).not.toHaveProperty("snmpOids");
  });

  test("a walk that learned no sysObjectID seeds nothing", async () => {
    mockServices([], { autoApplyVendorHealthTemplate: true });

    await runWalk({
      systemInfo: {
        sysName: "core-sw-01",
      },
    });

    expect(deviceUpdatePayload()).not.toHaveProperty("snmpOids");
  });

  test("an enterprise with no vendor template seeds nothing", async () => {
    mockServices([], { autoApplyVendorHealthTemplate: true });

    // Enterprise 99999 has no entry in ENTERPRISE_TEMPLATE_IDS.
    await runWalk({
      systemInfo: {
        sysObjectId: "1.3.6.1.4.1.99999.1.1",
      },
    });

    expect(deviceUpdatePayload()).not.toHaveProperty("snmpOids");
  });

  /*
   * A device linked to an OID Collection Template is exempt outright, even
   * though it satisfies every other condition: opted in, empty local list,
   * vendor fingerprinted.
   *
   * Its effective OID list already comes from the template, resolved fresh on
   * every poll, and its own snmpOids column is by design the small set of
   * device-specific ADDITIONS — usually empty, which is exactly the condition
   * this auto-apply keys off. Without the guard, the first poll after linking
   * writes a vendor copy on top of the template and the device silently
   * collects the union of two sources, only one of which the operator can see
   * or edit. Auto-imported devices are all opted in, so this would have been
   * the common case rather than an edge one.
   */
  test("a device linked to an OID Collection Template is never seeded", async () => {
    mockServices([], {
      autoApplyVendorHealthTemplate: true,
      oidTemplateId: new ObjectID("33333333-3333-4333-8333-333333333333"),
    });

    await runWalk({
      systemInfo: {
        sysObjectId: CISCO_SYS_OBJECT_ID,
      },
    });

    expect(deviceUpdatePayload()).not.toHaveProperty("snmpOids");
  });

  test("selects oidTemplateId, or the guard above can never see the link", async () => {
    mockServices([], { autoApplyVendorHealthTemplate: true });

    await runWalk({
      systemInfo: {
        sysObjectId: CISCO_SYS_OBJECT_ID,
      },
    });

    const findArgs: { select?: Record<string, boolean> } = deviceFindSpy.mock
      .calls[0]![0] as unknown as { select?: Record<string, boolean> };

    expect(findArgs.select?.["oidTemplateId"]).toBe(true);
  });
});

/*
 * A monitor-backed device (monitoringMethod "Monitor") is never meant to be
 * walked - its bound Monitor owns reachability. But claimDevicesForPolling
 * only excludes such rows at CLAIM time, so a device claimed as SNMP and
 * switched to Monitor before its walk result arrived still reaches this
 * writer. The poll verdict must not overwrite the monitor's: these cases
 * pin that the health columns (lastPolledAt / isReachable / lastSeenAt and
 * the cached interface counts) are withheld for such a row, that the rest
 * of the walk's inventory still lands, and that an SNMP walk is untouched.
 */
describe("NetworkInventoryUtil.updateFromWalk — monitor-backed device guard", () => {
  const POLL_AND_INTERFACE_COLUMNS: Array<string> = [
    "lastPolledAt",
    "isReachable",
    "lastSeenAt",
    "isSnmpReachable",
    "lastSnmpSeenAt",
    "interfacesTotal",
    "interfacesUp",
    "interfacesDown",
  ];

  function spyWarn(): jest.SpyInstance {
    return jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
  }

  test("a walk for a monitor-backed device leaves the poll and interface-count columns out and warns once", async () => {
    mockServices([], {
      monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    });
    const warn: jest.SpyInstance = spyWarn();

    await runWalk({
      systemInfo: { sysName: "ap-01" },
      interfaces: [
        walkedInterface({ interfaceIndex: 1, isOperationallyUp: true }),
        walkedInterface({ interfaceIndex: 2, isOperationallyUp: false }),
      ],
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    // Inventory still lands...
    expect(update["sysName"]).toBe("ap-01");
    // ...but nothing that decides the device's health does.
    expect(pollVerdictSpy).not.toHaveBeenCalled();
    for (const column of POLL_AND_INTERFACE_COLUMNS) {
      expect(update).not.toHaveProperty(column);
    }

    // The interface inventory itself is still recorded - it is not health.
    expect(interfaceUpsertSpy).toHaveBeenCalledTimes(1);

    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain(DEVICE_ID);
  });

  test("an unreachable walk of a monitor-backed device with nothing else to record writes nothing", async () => {
    mockServices([], {
      monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    });
    const warn: jest.SpyInstance = spyWarn();

    await runWalk(
      {
        isOnline: false,
        responseTimeInMs: 0,
        failureCause: "Device did not respond",
      },
      { isOnline: false },
    );

    /*
     * For a probe-polled device this exact walk MUST write (the attempt has
     * to be recorded); for a monitor-backed one the attempt is meaningless
     * and an empty payload is correctly skipped.
     */
    expect(deviceUpdateSpy).not.toHaveBeenCalled();
    expect(warn).toHaveBeenCalledTimes(1);
  });

  /*
   * The ping-mode NULLs are health writes too: a monitor-backed device's
   * interface counts belong to whatever last wrote them, not to a poll that
   * should never have reached it.
   */
  test("a ping-only poll of a monitor-backed device writes nothing - not even the NULLs - and warns once", async () => {
    mockServices([], {
      monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    });
    const warn: jest.SpyInstance = spyWarn();

    await runPingOnlyPoll({ isOnline: true });

    expect(deviceUpdateSpy).not.toHaveBeenCalled();
    expect(pollVerdictSpy).not.toHaveBeenCalled();
    expect(warn).toHaveBeenCalledTimes(1);
  });

  test("selects monitoringMethod on the device read, or the guard can never fire", async () => {
    mockServices();

    await runWalk();

    const findArgs: { select?: Record<string, boolean> } = deviceFindSpy.mock
      .calls[0]![0] as unknown as { select?: Record<string, boolean> };

    expect(findArgs.select?.["monitoringMethod"]).toBe(true);
  });

  test("an SNMP walk is unchanged: every poll and interface column is written and nothing warns", async () => {
    mockServices([], {
      monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
    });
    const warn: jest.SpyInstance = spyWarn();

    await runWalk({
      interfaces: [
        walkedInterface({ interfaceIndex: 1, isOperationallyUp: true }),
        walkedInterface({ interfaceIndex: 2, isOperationallyUp: false }),
      ],
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["lastPolledAt"]).toEqual(NOW);
    expect(update["isReachable"]).toBe(true);
    expect(update["lastSeenAt"]).toEqual(NOW);
    expect(update["isSnmpReachable"]).toBe(true);
    expect(update["lastSnmpSeenAt"]).toEqual(NOW);
    expect(update["interfacesTotal"]).toBe(2);
    expect(update["interfacesUp"]).toBe(1);
    expect(update["interfacesDown"]).toBe(1);
    expect(warn).not.toHaveBeenCalled();
  });

  test("a row with no monitoringMethod at all (written before the column existed) is walked as SNMP", async () => {
    // The default device carries no monitoringMethod, exactly like a legacy row.
    mockServices();
    const warn: jest.SpyInstance = spyWarn();

    await runWalk();

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["isReachable"]).toBe(true);
    expect(update["lastPolledAt"]).toEqual(NOW);
    expect(warn).not.toHaveBeenCalled();
  });
});

/*
 * The transceiver snapshot arrives already merged with the stored one
 * (NetworkDeviceWalkUtil.applyTransceivers). Inventory stores it - which
 * optic sits in which port is inventory, like the SNMP tables - and keeps a
 * muted port's optic out of what the criteria judge.
 */
describe("NetworkInventoryUtil.updateFromWalk — transceiver snapshot", () => {
  function optic(interfaceIndex: number): NetworkDeviceTransceiver {
    return {
      interfaceIndex: interfaceIndex,
      interfaceName: `GigabitEthernet0/${interfaceIndex}`,
      isPresent: true,
      measurements: {},
      health: TransceiverHealth.NotJudged,
    };
  }

  async function runWalkWithOptics(input: {
    snapshot: Array<NetworkDeviceTransceiver> | undefined;
    snmpFields?: Partial<SnmpMonitorResponse> | undefined;
  }): Promise<SnmpMonitorResponse> {
    const snmpResponse: SnmpMonitorResponse = buildSnmpResponse(
      input.snmpFields,
    );

    await NetworkInventoryUtil.updateFromWalk({
      projectId: new ObjectID(PROJECT_ID),
      deviceId: new ObjectID(DEVICE_ID),
      snmpResponse: snmpResponse,
      isOnline: true,
      transceiverSnapshot: input.snapshot,
    });

    return snmpResponse;
  }

  test("the merged snapshot is stored on the device", async () => {
    mockServices();
    const snapshot: Array<NetworkDeviceTransceiver> = [optic(1), optic(2)];

    await runWalkWithOptics({ snapshot: snapshot });

    expect(deviceUpdatePayload()["transceiverSnapshot"]).toBe(snapshot);
  });

  test("no snapshot leaves the stored one alone; an empty one is stored as empty", async () => {
    mockServices();
    await runWalkWithOptics({ snapshot: undefined });
    expect(deviceUpdatePayload()).not.toHaveProperty("transceiverSnapshot");

    jest.restoreAllMocks();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    mockServices();
    await runWalkWithOptics({ snapshot: [] });
    expect(deviceUpdatePayload()["transceiverSnapshot"]).toEqual([]);
  });

  test("a monitor-backed device stores it too - it is inventory, not health", async () => {
    mockServices([], {
      monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });

    await runWalkWithOptics({ snapshot: [optic(1)] });

    expect(deviceUpdatePayload()["transceiverSnapshot"]).toEqual([optic(1)]);
  });

  test("a muted port's optic is stored but never judged", async () => {
    const muted: NetworkInterface = existingInterface(1);
    muted.isMonitored = false;
    mockServices([muted, existingInterface(2)]);
    const snapshot: Array<NetworkDeviceTransceiver> = [optic(1), optic(2)];

    const snmpResponse: SnmpMonitorResponse = await runWalkWithOptics({
      snapshot: snapshot,
      snmpFields: {
        interfaces: [
          walkedInterface({ interfaceIndex: 1 }),
          walkedInterface({
            interfaceIndex: 2,
            name: "GigabitEthernet0/2",
          }),
        ],
        transceivers: [optic(1), optic(2)],
      },
    });

    expect(deviceUpdatePayload()["transceiverSnapshot"]).toHaveLength(2);
    expect(
      snmpResponse.transceivers!.map((entry: NetworkDeviceTransceiver) => {
        return entry.interfaceIndex;
      }),
    ).toEqual([2]);
  });

  test("with nothing muted the judged optics are left as they are", async () => {
    mockServices([existingInterface(1)]);

    const snmpResponse: SnmpMonitorResponse = await runWalkWithOptics({
      snapshot: [optic(1)],
      snmpFields: {
        interfaces: [walkedInterface({ interfaceIndex: 1 })],
        transceivers: [optic(1)],
      },
    });

    expect(snmpResponse.transceivers).toHaveLength(1);
  });
});

/*
 * The Wi-Fi vendors (UniFi, Aruba, Extreme, TP-Link): the poll that
 * fingerprints an access point or a wireless controller names its maker and
 * - for a device that opted in - seeds the Wi-Fi template's OIDs and tables,
 * exactly as it does for any other vendor.
 */
describe("NetworkInventoryUtil.updateFromWalk — Wi-Fi vendors", () => {
  const UNIFI_ON_NET_SNMP: Partial<SnmpMonitorResponse> = {
    systemInfo: {
      sysObjectId: "1.3.6.1.4.1.8072.3.2.10",
      sysDescr: "UAP-AC-HD 4.3.28.11361",
    },
  };

  function tableKeys(update: DeviceUpdatePayload): Array<string> {
    return ((update["snmpTables"] || []) as Array<{ key: string }>).map(
      (table: { key: string }) => {
        return table.key;
      },
    );
  }

  test("an older UniFi access point answering with Net-SNMP's arc is recorded as Ubiquiti's", async () => {
    mockServices();

    await runWalk(UNIFI_ON_NET_SNMP);

    expect(deviceUpdatePayload()["vendor"]).toBe("Ubiquiti");
  });

  test("any other host on Net-SNMP's arc is still Net-SNMP's", async () => {
    mockServices();

    await runWalk({
      systemInfo: {
        sysObjectId: "1.3.6.1.4.1.8072.3.2.10",
        sysDescr: "Linux gw01 5.15.0-91-generic",
      },
    });

    expect(deviceUpdatePayload()["vendor"]).toBe("Net-SNMP");
  });

  test("an Extreme wireless controller on Siemens' arc is recorded as Extreme's", async () => {
    mockServices();

    await runWalk({
      systemInfo: {
        sysObjectId: "1.3.6.1.4.1.4329.15.1.1.13",
        sysDescr:
          "Extreme Networks Wireless Controller - V2110 Large,  System Version 10.41.03.0012",
      },
    });

    expect(deviceUpdatePayload()["vendor"]).toBe("Extreme Networks");
  });

  test("an opted-in UniFi access point is seeded with the UniFi template's OIDs and its radio and SSID tables", async () => {
    mockServices([], { autoApplyVendorHealthTemplate: true });

    await runWalk(UNIFI_ON_NET_SNMP);

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update["snmpOids"]).toEqual(
      SnmpVendorTemplateUtil.getById("ubiquiti-unifi-ap")!.oids,
    );
    expect(tableKeys(update)).toEqual([
      "wifi_radios",
      "wifi_ssids",
      "cpu_cores",
    ]);
  });

  test("a UniFi access point that already has health OIDs and no tables gets the Wi-Fi tables on its next poll, and keeps its OIDs", async () => {
    // What an access point auto-applied with the EdgeOS template before this template existed holds.
    const earlierOids: Array<SnmpOid> =
      SnmpVendorTemplateUtil.getById("ubiquiti-edgeos")!.oids;

    mockServices([], {
      autoApplyVendorHealthTemplate: true,
      snmpOids: earlierOids,
    });

    await runWalk({
      systemInfo: {
        sysObjectId: "1.3.6.1.4.1.41112",
        sysDescr: "U6-Pro 6.6.50.15098",
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update).not.toHaveProperty("snmpOids");
    expect(tableKeys(update)).toEqual([
      "wifi_radios",
      "wifi_ssids",
      "cpu_cores",
    ]);
  });

  test("an Aruba Instant cluster's virtual controller is seeded with its access points, radios and SSIDs", async () => {
    mockServices([], { autoApplyVendorHealthTemplate: true });

    await runWalk({
      systemInfo: {
        sysObjectId: "1.3.6.1.4.1.14823.1.2.59",
        sysDescr: "ArubaOS (MODEL: 225), Version 8.6.0.4-8.6.0.4",
      },
    });

    expect(tableKeys(deviceUpdatePayload())).toEqual([
      "wifi_access_points",
      "wifi_radios",
      "wifi_ssids",
    ]);
  });

  test("an Aerohive switch, on the same arc as IQ Engine access points, is given no access point tables", async () => {
    mockServices([], { autoApplyVendorHealthTemplate: true });

    await runWalk({
      systemInfo: {
        sysObjectId: "1.3.6.1.4.1.26928.1",
        sysDescr: "SR2024P, HiveOS 6.5r5 Honolulu build-133702",
      },
    });

    const update: DeviceUpdatePayload = deviceUpdatePayload();

    expect(update).not.toHaveProperty("snmpTables");
    expect(update).not.toHaveProperty("snmpOids");
  });
});

/*
 * OneUptime issue #7389. A poll is timed by when OneUptime's ingest API
 * received it, not by when a worker got round to it: during a queue backlog
 * the two are many minutes apart, and two polls of one device are not always
 * processed in the order they were received (a retried job goes back behind
 * the backlog; one job can wait longer than the poll after it).
 *
 *   - Everything the poll SAW is stamped with its receipt time: the device's
 *     and its interfaces' and endpoints' last-seen times, the readings of its
 *     own MAC and address and of its ARP table, its last reboot.
 *   - Only lastPolledAt keeps the time it was processed: the stale-poll check
 *     reads it as "polls are still arriving", and a backlog does not stop
 *     them arriving.
 *   - The verdict is written by its own guarded statement first. A poll older
 *     than the device's verdict writes neither it nor the device's details;
 *     its interfaces and endpoints are other tables, written where newer.
 */
describe("NetworkInventoryUtil.updateFromWalk — a poll received before it was processed (issue #7389)", () => {
  // Ten minutes in the queue: NOW is when the worker processes it.
  const RECEIVED_AT: Date = new Date(NOW.getTime() - 10 * 60 * 1000);
  const UPTIME_SECONDS: number = 3600;

  let learnSpy: jest.SpyInstance;
  let resolvedAddressSpy: jest.SpyInstance;
  let ownMacSpy: jest.SpyInstance;

  // A walk that reaches every write a poll makes.
  function fullWalk(): SnmpMonitorResponse {
    return buildSnmpResponse({
      systemInfo: { sysName: "core-sw-01", sysUpTimeSeconds: UPTIME_SECONDS },
      interfaces: [walkedInterface({ interfaceIndex: 5, name: "Gi0/5" })],
      fdbEntries: [
        {
          macAddress: "AA-BB-CC-00-11-22",
          bridgePort: 5,
          interfaceIndex: 5,
          status: "learned",
        },
      ],
      arpEntries: [
        {
          ipAddress: "10.0.0.5",
          macAddress: "aa:bb:cc:00:11:33",
          interfaceIndex: 3,
          entryType: "dynamic",
        },
      ],
    });
  }

  function mockPoll(): void {
    mockServices();
    learnSpy = jest
      .spyOn(NetworkDeviceMacLearningUtil, "learnFromArpBindings")
      .mockResolvedValue({
        candidateDeviceCount: 0,
        plannedCount: 0,
        learnedCount: 0,
        observationCount: 0,
      });
    resolvedAddressSpy = jest
      .spyOn(NetworkInventoryUtil, "recordResolvedAddress")
      .mockResolvedValue(false);
    ownMacSpy = jest
      .spyOn(NetworkInventoryUtil, "recordOwnMacAddress")
      .mockResolvedValue(false);
  }

  async function poll(receivedAt: Date | undefined): Promise<void> {
    await NetworkInventoryUtil.updateFromWalk({
      projectId: new ObjectID(PROJECT_ID),
      deviceId: new ObjectID(DEVICE_ID),
      snmpResponse: fullWalk(),
      isOnline: true,
      pollMode: "snmp",
      receivedAt: receivedAt,
    });
  }

  function verdictWrite(): PollVerdictWrite {
    expect(pollVerdictSpy).toHaveBeenCalledTimes(1);
    return pollVerdictSpy.mock.calls[0][0] as PollVerdictWrite;
  }

  // The `now` each of the poll's other writes was handed.
  function stampsOfTheRest(): Record<string, unknown> {
    return {
      interfaces: interfaceUpsertSpy.mock.calls[0]?.[0]?.now,
      endpoints: endpointUpsertSpy.mock.calls[0]?.[0]?.now,
      arpTable: learnSpy.mock.calls[0]?.[0]?.now,
      resolvedAddress: resolvedAddressSpy.mock.calls[0]?.[0]?.now,
      ownMac: ownMacSpy.mock.calls[0]?.[0]?.now,
    };
  }

  function stamped(at: Date): Record<string, unknown> {
    return {
      interfaces: at,
      endpoints: at,
      arpTable: at,
      resolvedAddress: at,
      ownMac: at,
    };
  }

  function silence(level: "warn" | "error" | "debug"): jest.SpyInstance {
    return jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  function lockError(code: string, message: string): Error {
    return Object.assign(new Error(message), { driverError: { code } });
  }

  test("everything the poll saw is stamped with when it was received", async () => {
    mockPoll();

    await poll(RECEIVED_AT);

    expect(verdictWrite().receivedAt).toEqual(RECEIVED_AT);
    expect(stampsOfTheRest()).toEqual(stamped(RECEIVED_AT));

    const device: DeviceUpdatePayload = deviceUpdatePayload();
    expect(device["lastSeenAt"]).toEqual(RECEIVED_AT);
    expect(device["lastSnmpSeenAt"]).toEqual(RECEIVED_AT);
    expect(device["lastPollReceivedAt"]).toEqual(RECEIVED_AT);
    // The uptime was read when the poll was.
    expect(device["lastRebootedAt"]).toEqual(
      new Date(RECEIVED_AT.getTime() - UPTIME_SECONDS * 1000),
    );
  });

  test("only lastPolledAt keeps the time it was processed", async () => {
    mockPoll();

    await poll(RECEIVED_AT);

    expect(verdictWrite().processedAt).toEqual(NOW);
    expect(deviceUpdatePayload()["lastPolledAt"]).toEqual(NOW);
  });

  test.each([
    ["no receipt time (queued before the stamp existed)", undefined],
    ["an unreadable receipt time", new Date("not a date")],
  ])(
    "a poll with %s is timed when it is processed",
    async (_label: string, receivedAt: Date | undefined) => {
      mockPoll();

      await poll(receivedAt);

      expect(verdictWrite().receivedAt).toEqual(NOW);
      expect(verdictWrite().processedAt).toEqual(NOW);
      expect(stampsOfTheRest()).toEqual(stamped(NOW));
      expect(deviceUpdatePayload()["lastRebootedAt"]).toEqual(
        new Date(NOW.getTime() - UPTIME_SECONDS * 1000),
      );
    },
  );

  test("the verdict is written before anything else the poll writes", async () => {
    mockPoll();

    await poll(RECEIVED_AT);

    const verdictOrder: number = pollVerdictSpy.mock.invocationCallOrder[0]!;
    for (const later of [
      deviceUpdateSpy,
      interfaceUpsertSpy,
      endpointUpsertSpy,
      learnSpy,
      resolvedAddressSpy,
      ownMacSpy,
    ]) {
      expect(later.mock.invocationCallOrder[0]).toBeGreaterThan(verdictOrder);
    }
  });

  /*
   * The device holds the verdict of a poll received after this one. This
   * poll's reachability and its read of the device - system group,
   * neighbours, vendor - are older than what is stored.
   */
  test("an older poll than the device's verdict writes neither the verdict nor the device's details", async () => {
    mockPoll();
    pollVerdictSpy.mockResolvedValue(false);
    const debug: jest.SpyInstance = silence("debug");

    await poll(RECEIVED_AT);

    expect(pollVerdictSpy).toHaveBeenCalledTimes(1);
    expect(deviceUpdateSpy).not.toHaveBeenCalled();
    expect(
      debug.mock.calls.some((call: Array<unknown>) => {
        return String(call[0]).includes(
          "did not write the device's reachability or details",
        );
      }),
    ).toBe(true);
  });

  /*
   * Interfaces and endpoints are other tables: their own statements write
   * only rows this poll is newer for, so they are handed the poll as usual.
   */
  test("an older poll still hands its interfaces, endpoints and readings on, with its receipt time", async () => {
    mockPoll();
    pollVerdictSpy.mockResolvedValue(false);

    await poll(RECEIVED_AT);

    expect(stampsOfTheRest()).toEqual(stamped(RECEIVED_AT));
    for (const write of [
      interfaceUpsertSpy,
      endpointUpsertSpy,
      learnSpy,
      resolvedAddressSpy,
      ownMacSpy,
    ]) {
      expect(write).toHaveBeenCalledTimes(1);
    }
  });

  test.each([
    [
      "waits out the lock timeout",
      "55P03",
      "canceling statement due to lock timeout",
    ],
    ["deadlocks", "40P01", "deadlock detected"],
  ])(
    "a verdict that %s is left for the next poll, and the rest of the poll is written",
    async (_label: string, code: string, message: string) => {
      mockPoll();
      pollVerdictSpy.mockRejectedValue(lockError(code, message));
      const warn: jest.SpyInstance = silence("warn");
      const error: jest.SpyInstance = silence("error");

      await poll(RECEIVED_AT);

      const leftForNextPoll: Array<string> = warn.mock.calls
        .map((call: Array<unknown>) => {
          return String(call[0]);
        })
        .filter((text: string) => {
          return text.includes("was left for its next poll");
        });
      expect(leftForNextPoll).toHaveLength(1);
      expect(leftForNextPoll[0]).toContain(DEVICE_ID);
      expect(leftForNextPoll[0]).toContain(message);

      // Whether this poll is the newest is unknown: its details wait too.
      expect(deviceUpdateSpy).not.toHaveBeenCalled();
      expect(stampsOfTheRest()).toEqual(stamped(RECEIVED_AT));
      expect(error).not.toHaveBeenCalled();
    },
  );

  test("any other failure of the verdict is the inventory's own: logged, never thrown", async () => {
    mockPoll();
    pollVerdictSpy.mockRejectedValue(
      new Error("Connection terminated unexpectedly"),
    );
    const warn: jest.SpyInstance = silence("warn");
    const error: jest.SpyInstance = silence("error");

    await expect(poll(RECEIVED_AT)).resolves.toBeUndefined();

    expect(
      warn.mock.calls.some((call: Array<unknown>) => {
        return String(call[0]).includes("was left for its next poll");
      }),
    ).toBe(false);
    expect(String(error.mock.calls[0]![0])).toContain(
      "Failed to update network inventory",
    );
    expect(deviceUpdateSpy).not.toHaveBeenCalled();
  });

  // Its bound monitor owns its health: no verdict, but its inventory lands.
  test("a monitor-backed device gets no verdict, and its details are still written", async () => {
    mockServices([], {
      monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    });
    silence("warn");

    await NetworkInventoryUtil.updateFromWalk({
      projectId: new ObjectID(PROJECT_ID),
      deviceId: new ObjectID(DEVICE_ID),
      snmpResponse: buildSnmpResponse({
        systemInfo: { sysName: "ap-01" },
        interfaces: [walkedInterface()],
      }),
      isOnline: true,
      receivedAt: RECEIVED_AT,
    });

    expect(pollVerdictSpy).not.toHaveBeenCalled();
    expect(deviceUpdateSpy).toHaveBeenCalledTimes(1);
    expect(deviceUpdateSpy.mock.calls[0][0].data["sysName"]).toBe("ap-01");
    expect(interfaceUpsertSpy.mock.calls[0][0].now).toEqual(RECEIVED_AT);
  });
});

/*
 * A walk reads the same system group, model, serial, firmware and
 * neighbours poll after poll, and every one of those polls used to write
 * them all back through the full hooked update of the device: a read, the
 * UPDATE, the hooks and a new row version of the most-written table in the
 * product, one more writer queueing for the device's row lock beside the
 * claim and the poll verdict. Only what changed is written now
 * (withoutUnchangedInventory); the poll verdict is written as before.
 */
describe("NetworkInventoryUtil.updateFromWalk — only what changed is written", () => {
  const STORED_LLDP: Array<LldpNeighbor> = [
    {
      localInterfaceIndex: 1,
      remoteChassisId: "aa:bb:cc:00:00:01",
      remotePortId: "Gi0/1",
      remoteSysName: "dist-sw-01",
    },
  ];

  const STORED: Partial<NetworkDevice> = {
    sysDescr: "Cisco IOS Software, C2960X",
    sysName: "core-sw-01",
    sysObjectId: CISCO_SYS_OBJECT_ID,
    sysLocation: "rack 12",
    sysContact: "netops@example.com",
    vendor: "Cisco",
    lldpNeighbors: STORED_LLDP,
    // NOW is 12:00; an uptime of an hour puts the reboot at 11:00.
    lastRebootedAt: new Date("2026-07-16T11:00:00.000Z"),
  };

  function sameWalk(
    overrides: Partial<SnmpMonitorResponse> = {},
  ): Partial<SnmpMonitorResponse> {
    return {
      systemInfo: {
        sysDescr: "Cisco IOS Software, C2960X",
        sysName: "core-sw-01",
        sysObjectId: CISCO_SYS_OBJECT_ID,
        sysLocation: "rack 12",
        sysContact: "netops@example.com",
        sysUpTimeSeconds: 3600,
      },
      lldpNeighbors: STORED_LLDP.map((neighbor: LldpNeighbor) => {
        return { ...neighbor };
      }),
      ...overrides,
    };
  }

  test("reads what it compares with the device it already resolves", async () => {
    mockServices();

    await runWalk(sameWalk());

    const select: Record<string, unknown> = deviceFindSpy.mock.calls[0][0]
      .select as Record<string, unknown>;

    for (const column of [
      "sysDescr",
      "sysName",
      "sysObjectId",
      "sysLocation",
      "sysContact",
      "lastRebootedAt",
      "vendor",
      "deviceModel",
      "serialNumber",
      "firmwareVersion",
      "softwareVersion",
      "lldpNeighbors",
      "cdpNeighbors",
    ]) {
      expect(select[column]).toBe(true);
    }
  });

  test("a walk that read nothing new writes no device details, only its verdict", async () => {
    mockServices([], STORED);

    await runWalk(sameWalk());

    expect(deviceUpdateSpy).not.toHaveBeenCalled();
    expect(pollVerdictSpy).toHaveBeenCalledTimes(1);
  });

  test("writes the one field that changed, and none of the rest", async () => {
    mockServices([], STORED);

    await runWalk(
      sameWalk({
        systemInfo: {
          sysDescr: "Cisco IOS Software, C2960X",
          sysName: "core-sw-01-renamed",
          sysObjectId: CISCO_SYS_OBJECT_ID,
          sysLocation: "rack 12",
          sysContact: "netops@example.com",
          sysUpTimeSeconds: 3600,
        },
      }),
    );

    expect(deviceUpdateSpy).toHaveBeenCalledTimes(1);
    expect(deviceUpdateSpy.mock.calls[0][0].data).toEqual({
      sysName: "core-sw-01-renamed",
    });
  });

  /*
   * jsonb hands an object's keys back in its own order; the same neighbour
   * must not read as a new one because of it.
   */
  test("neighbours are compared by what they say, not the order of their keys", async () => {
    mockServices([], {
      ...STORED,
      lldpNeighbors: [
        {
          remoteSysName: "dist-sw-01",
          remotePortId: "Gi0/1",
          remoteChassisId: "aa:bb:cc:00:00:01",
          localInterfaceIndex: 1,
        },
      ],
    });

    await runWalk(sameWalk());

    expect(deviceUpdateSpy).not.toHaveBeenCalled();
  });

  test("a neighbour that came, went or moved is written", async () => {
    mockServices([], STORED);

    await runWalk(
      sameWalk({
        lldpNeighbors: [
          { ...STORED_LLDP[0]!, remotePortId: "Gi0/2" },
          {
            localInterfaceIndex: 2,
            remoteChassisId: "aa:bb:cc:00:00:02",
            remoteSysName: "dist-sw-02",
          },
        ],
      }),
    );

    expect(deviceUpdateSpy).toHaveBeenCalledTimes(1);
    expect(deviceUpdateSpy.mock.calls[0][0].data["lldpNeighbors"]).toHaveLength(
      2,
    );
    expect(deviceUpdateSpy.mock.calls[0][0].data).not.toHaveProperty("sysName");
  });

  test("neighbours all gone is a change, written as an empty list", async () => {
    mockServices([], STORED);

    await runWalk(sameWalk({ lldpNeighbors: [] }));

    expect(deviceUpdateSpy).toHaveBeenCalledTimes(1);
    expect(deviceUpdateSpy.mock.calls[0][0].data["lldpNeighbors"]).toEqual([]);
  });

  /*
   * The reboot time is counted back from when the poll was received by an
   * uptime read during the walk, so it moves by however long each walk took.
   */
  test("a last reboot within five minutes of the stored one is the same reboot", async () => {
    mockServices([], {
      ...STORED,
      lastRebootedAt: new Date("2026-07-16T11:03:00.000Z"),
    });

    await runWalk(sameWalk());

    expect(deviceUpdateSpy).not.toHaveBeenCalled();
  });

  test("a reboot since the last poll is written", async () => {
    mockServices([], STORED);

    // Up for ten minutes: it rebooted at 11:50, not 11:00.
    await runWalk(
      sameWalk({
        systemInfo: {
          sysDescr: "Cisco IOS Software, C2960X",
          sysName: "core-sw-01",
          sysObjectId: CISCO_SYS_OBJECT_ID,
          sysLocation: "rack 12",
          sysContact: "netops@example.com",
          sysUpTimeSeconds: 600,
        },
      }),
    );

    expect(deviceUpdateSpy).toHaveBeenCalledTimes(1);
    expect(deviceUpdateSpy.mock.calls[0][0].data).toEqual({
      lastRebootedAt: new Date("2026-07-16T11:50:00.000Z"),
    });
  });

  test("a field the device never had is written", async () => {
    // The stored device, with no sysContact at all.
    const neverHadContact: Partial<NetworkDevice> = { ...STORED };
    delete neverHadContact.sysContact;
    mockServices([], neverHadContact);

    await runWalk(sameWalk());

    expect(deviceUpdateSpy.mock.calls[0][0].data).toEqual({
      sysContact: "netops@example.com",
    });
  });

  /*
   * Per-poll readings, written as they come - in the verdict's statement,
   * not the hooked write (issue #7393): a device that changed nothing but
   * them makes no hooked write at all.
   */
  test("the SNMP table and transceiver snapshots, per-poll readings, are written as they come, with the verdict", async () => {
    mockServices([], STORED);

    await NetworkInventoryUtil.updateFromWalk({
      projectId: new ObjectID(PROJECT_ID),
      deviceId: new ObjectID(DEVICE_ID),
      snmpResponse: buildSnmpResponse(sameWalk()),
      isOnline: true,
      snmpTableSnapshot: [],
      transceiverSnapshot: [],
    });

    expect(deviceUpdateSpy).not.toHaveBeenCalled();
    expect(pollVerdictSpy).toHaveBeenCalledTimes(1);
    expect(pollVerdictSpy.mock.calls[0][0].details).toEqual({
      lastWalkLog: undefined,
      snmpTableSnapshot: [],
      transceiverSnapshot: [],
    });
  });
});

describe("NetworkInventoryUtil.withoutUnchangedInventory", () => {
  function stored(values: Partial<NetworkDevice>): NetworkDevice {
    const device: NetworkDevice = new NetworkDevice();
    Object.assign(device, values);
    return device;
  }

  test("drops the compared columns that hold the same value", () => {
    expect(
      NetworkInventoryUtil.withoutUnchangedInventory({
        update: { sysName: "a", vendor: "Cisco", deviceModel: "C9300" },
        stored: stored({ sysName: "a", vendor: "Cisco", deviceModel: "C9200" }),
      }),
    ).toEqual({ deviceModel: "C9300" });
  });

  test("keeps every column it does not compare, whatever it holds", () => {
    expect(
      NetworkInventoryUtil.withoutUnchangedInventory({
        update: { snmpOids: [], snmpTables: [], snmpTableSnapshot: [] },
        stored: stored({ snmpOids: [], snmpTables: [] }),
      }),
    ).toEqual({ snmpOids: [], snmpTables: [], snmpTableSnapshot: [] });
  });

  test("a value against nothing stored is a change; nothing against nothing is not", () => {
    expect(
      NetworkInventoryUtil.withoutUnchangedInventory({
        update: { serialNumber: "FOC123", firmwareVersion: null },
        stored: stored({}),
      }),
    ).toEqual({ serialNumber: "FOC123" });
  });

  test("an unreadable last reboot is a change", () => {
    expect(
      NetworkInventoryUtil.withoutUnchangedInventory({
        update: { lastRebootedAt: new Date("2026-07-16T11:00:00.000Z") },
        stored: stored({ lastRebootedAt: "not a time" as unknown as Date }),
      }),
    ).toEqual({ lastRebootedAt: new Date("2026-07-16T11:00:00.000Z") });
  });

  test("a stored last reboot handed back as text compares as a time", () => {
    expect(
      NetworkInventoryUtil.withoutUnchangedInventory({
        update: { lastRebootedAt: new Date("2026-07-16T11:00:00.000Z") },
        stored: stored({
          lastRebootedAt: "2026-07-16T11:04:59.000Z" as unknown as Date,
        }),
      }),
    ).toEqual({});
  });
});
