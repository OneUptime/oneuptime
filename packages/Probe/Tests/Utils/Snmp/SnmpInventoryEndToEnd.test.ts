// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import MonitorStepSnmpMonitor from "Common/Types/Monitor/MonitorStepSnmpMonitor";
import LldpNeighbor from "Common/Types/Monitor/SnmpMonitor/LldpNeighbor";
import SnmpMonitorResponse from "Common/Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import SnmpOid from "Common/Types/Monitor/SnmpMonitor/SnmpOid";
import SnmpTableListUtil from "Common/Types/Monitor/SnmpMonitor/SnmpTableListUtil";
import { SnmpTransceiverResult } from "Common/Types/Monitor/SnmpMonitor/SnmpTransceiver";
import SnmpVendorTemplateUtil, {
  SnmpVendorTemplate,
} from "Common/Types/Monitor/SnmpMonitor/SnmpVendorTemplate";
import SnmpVersion from "Common/Types/Monitor/SnmpMonitor/SnmpVersion";
import SnmpMonitor from "../../../Utils/Monitors/MonitorTypes/SnmpMonitor";
import { SNMP_INVENTORY_REFRESH_MS } from "../../../Utils/Snmp/SnmpInventoryCache";
import TransceiverWalker from "../../../Utils/Snmp/TransceiverWalker";
import RecordedSnmpAgent, {
  simulatorRecording,
} from "../../TestingUtils/RecordedSnmpAgent";

/*
 * A device's inventory kept between its polls (#12307), end to end: the
 * probe polls the simulator's recordings the way it polls a device, over a
 * real UDP socket, and every request the agent is sent is counted and told
 * apart by the objects it asks for.
 *
 * What it pins is the issue's "done when": against a chassis, a poll after
 * the first costs fewer requests by exactly what reading the inventory
 * cost; the inventory and the neighbours are read again once an hour and
 * at once after a restart; and what a poll reports of the device is what
 * the first poll read. That the server keeps the neighbours of a poll that
 * sends none is NetworkInventoryUtil's, and its own test's.
 */

const COMMUNITY: string = "public";

// entPhysicalEntry, and the columns of it the poll reads.
const ENT_PHYSICAL_ENTRY: string = "1.3.6.1.2.1.47.1.1.1.1";
const ENT_PHYSICAL_CLASS: number = 5;
const ENT_PHYSICAL_SERIAL_NUM: number = 11;
const ENT_PHYSICAL_MODEL_NAME: number = 13;
// Read for the chassis's identity only, never for an optic's.
const ENT_PHYSICAL_FIRMWARE_REV: number = 9;
const ENT_PHYSICAL_IDENTITY_COLUMNS: Array<number> = [8, 9, 10, 12, 13];
// LLDP-MIB's neighbours and their addresses, and CISCO-CDP-MIB's cache table.
const LLDP_REMOTE_SYSTEMS: string = "1.0.8802.1.1.2.1.4";
const CDP_CACHE_TABLE: string = "1.3.6.1.4.1.9.9.23.1.2.1";
const SYS_UP_TIME: string = "1.3.6.1.2.1.1.3.0";
const IF_TABLE: string = "1.3.6.1.2.1.2.2";

// fc1/3's optic in the MDS recording: its entPhysicalIndex.
const FC1_3_OPTIC: number = 21030;
const FC1_3: number = 0x1000000 + 2 * 0x1000;

// The content octets of an OID, as BER encodes it in a request.
function berOid(oid: string): Buffer {
  const arcs: Array<number> = oid.split(".").map(Number);
  const bytes: Array<number> = [arcs[0]! * 40 + arcs[1]!];

  for (const arc of arcs.slice(2)) {
    const groups: Array<number> = [arc & 0x7f];
    let rest: number = Math.floor(arc / 128);

    while (rest > 0) {
      groups.unshift((rest & 0x7f) | 0x80);
      rest = Math.floor(rest / 128);
    }

    bytes.push(...groups);
  }

  return Buffer.from(bytes);
}

// What one poll sent the agent.
class PollRequests {
  private readonly datagrams: Array<Buffer>;

  public constructor(datagrams: Array<Buffer>) {
    this.datagrams = datagrams;
  }

  public get total(): number {
    return this.datagrams.length;
  }

  // Requests that ask for anything under the OID.
  public under(oid: string): number {
    const needle: Buffer = berOid(oid);

    return this.datagrams.filter((datagram: Buffer): boolean => {
      return datagram.includes(needle);
    }).length;
  }

  public entityColumn(column: number): number {
    return this.under(`${ENT_PHYSICAL_ENTRY}.${column}`);
  }

  // Requests for what the device is and what it is cabled to.
  public get inventory(): number {
    return this.datagrams.filter((datagram: Buffer): boolean => {
      return [ENT_PHYSICAL_ENTRY, LLDP_REMOTE_SYSTEMS, CDP_CACHE_TABLE].some(
        (oid: string): boolean => {
          return datagram.includes(berOid(oid));
        },
      );
    }).length;
  }
}

function devicePollConfig(
  port: number,
  template?: SnmpVendorTemplate | undefined,
): MonitorStepSnmpMonitor {
  return {
    snmpVersion: SnmpVersion.V2c,
    hostname: "127.0.0.1",
    port: port,
    communityString: COMMUNITY,
    oids: (template?.oids || []).map((oid: SnmpOid): SnmpOid => {
      return { oid: oid.oid, name: oid.name };
    }),
    timeout: 4000,
    retries: 0,
    monitorInterfaces: true,
    ...(template?.tables
      ? { tables: SnmpTableListUtil.toWalkRequests(template.tables) }
      : {}),
  };
}

// One poll, as a probe polls a device (FetchList), and what it sent.
async function poll(data: {
  agent: RecordedSnmpAgent;
  config: MonitorStepSnmpMonitor;
  device: string;
  keepsInventory: boolean;
  collectEndpoints?: boolean | undefined;
}): Promise<{ response: SnmpMonitorResponse; requests: PollRequests }> {
  const before: number = data.agent.requests.length;

  const response: SnmpMonitorResponse | null = await SnmpMonitor.query(
    data.config,
    {
      timeout: 4000,
      collectEndpoints: data.collectEndpoints === true,
      collectTransceivers: true,
      transceiverCacheKey: data.device,
      ...(data.keepsInventory ? { inventoryCacheKey: data.device } : {}),
      readEngineId: true,
    },
  );

  expect(response).not.toBeNull();
  expect(response!.isOnline).toBe(true);
  expect(response!.interfaceWalkFailure).toBeUndefined();

  return {
    response: response!,
    requests: new PollRequests(
      data.agent.requests
        .slice(before)
        .map((request: { datagram: Buffer }): Buffer => {
          return request.datagram;
        }),
    ),
  };
}

function opticAt(
  response: SnmpMonitorResponse,
  interfaceIndex: number,
): SnmpTransceiverResult {
  const found: SnmpTransceiverResult | undefined =
    response.transceiverResults?.find(
      (optic: SnmpTransceiverResult): boolean => {
        return optic.interfaceIndex === interfaceIndex;
      },
    );

  expect(found).toBeDefined();
  return found!;
}

// The probe's clock, moved on without waiting (UDP timers keep real time).
let clockOffsetMs: number = 0;

beforeEach(() => {
  SnmpMonitor.inventoryCache.clear();
  TransceiverWalker.cache.clear();
  clockOffsetMs = 0;

  const realNow: () => number = Date.now.bind(Date);
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return realNow() + clockOffsetMs;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  SnmpMonitor.inventoryCache.clear();
  TransceiverWalker.cache.clear();
});

describe("a SAN director polled every five minutes (Cisco MDS 9396S, 56 entity rows, an optic per port)", () => {
  const template: SnmpVendorTemplate =
    SnmpVendorTemplateUtil.getById("cisco-mds")!;
  let mds: RecordedSnmpAgent | undefined = undefined;

  beforeAll(async () => {
    mds = await RecordedSnmpAgent.start({
      recording: simulatorRecording("cisco-mds", "public.snmprec"),
      community: COMMUNITY,
    });
  });

  afterAll(() => {
    mds?.close();
  });

  function pollMds(
    device: string,
    keepsInventory: boolean,
  ): Promise<{ response: SnmpMonitorResponse; requests: PollRequests }> {
    return poll({
      agent: mds!,
      config: devicePollConfig(mds!.port, template),
      device: device,
      keepsInventory: keepsInventory,
    });
  }

  test("a poll after the first costs fewer requests by what the inventory cost, and nothing else", async () => {
    // As every poll was before: the inventory read each time.
    await pollMds("mds-as-before", false);
    const asBefore: PollRequests = (await pollMds("mds-as-before", false))
      .requests;

    // The inventory kept between polls.
    const first: PollRequests = (await pollMds("mds-kept", true)).requests;
    const steady: PollRequests = (await pollMds("mds-kept", true)).requests;

    // The first poll of a device still reads all of it.
    expect(first.entityColumn(ENT_PHYSICAL_MODEL_NAME)).toBeGreaterThan(0);
    expect(first.under(LLDP_REMOTE_SYSTEMS)).toBeGreaterThan(0);
    expect(first.under(CDP_CACHE_TABLE)).toBeGreaterThan(0);

    /*
     * The polls after it read none of it but the optics' class and serial
     * - what tells a swapped optic - and no neighbours.
     */
    for (const column of ENT_PHYSICAL_IDENTITY_COLUMNS) {
      expect(steady.entityColumn(column)).toBe(0);
    }
    expect(steady.entityColumn(ENT_PHYSICAL_CLASS)).toBeGreaterThan(0);
    expect(steady.entityColumn(ENT_PHYSICAL_SERIAL_NUM)).toBeGreaterThan(0);
    expect(steady.under(LLDP_REMOTE_SYSTEMS)).toBe(0);
    expect(steady.under(CDP_CACHE_TABLE)).toBe(0);

    // Fewer requests, by exactly the inventory's share.
    expect(steady.total).toBeLessThan(asBefore.total);
    expect(asBefore.total - steady.total).toBe(
      asBefore.inventory - steady.inventory,
    );
    expect(asBefore.inventory - steady.inventory).toBeGreaterThanOrEqual(15);
  });

  test("what a poll after the first reports of the device is what the first read", async () => {
    const first: SnmpMonitorResponse = (await pollMds("mds", true)).response;
    const steady: SnmpMonitorResponse = (await pollMds("mds", true)).response;

    // The first poll read the neighbours: none, on this director.
    expect(first.lldpNeighbors).toEqual([]);
    expect(first.cdpNeighbors).toEqual([]);

    // The chassis identity, from the cache.
    expect(first.entityInfo).toMatchObject({
      model: "DS-C9396S-K9",
      serialNumber: "JAF2147AAAB",
    });
    expect(steady.entityInfo).toEqual(first.entityInfo);

    // No neighbours sent: the server keeps the ones it has.
    expect(steady.lldpNeighbors).toBeUndefined();
    expect(steady.cdpNeighbors).toBeUndefined();

    // Every optic as the first poll read it, identity and readings.
    expect(steady.transceiverResults).toEqual(first.transceiverResults);
    expect(opticAt(steady, FC1_3)).toMatchObject({
      serialNumber: "FNS22100003",
      partNumber: "DS-SFP-FC16G-SW",
    });
  });

  test("an optic swapped between two polls is read in full by the next one", async () => {
    await pollMds("mds-swap", true);

    mds!.setValue(
      `${ENT_PHYSICAL_ENTRY}.${ENT_PHYSICAL_SERIAL_NUM}.${FC1_3_OPTIC}`,
      Buffer.from("FNS000NEW01"),
    );
    mds!.setValue(
      `${ENT_PHYSICAL_ENTRY}.${ENT_PHYSICAL_MODEL_NAME}.${FC1_3_OPTIC}`,
      Buffer.from("DS-SFP-FC32G-SW"),
    );

    try {
      const swapped: { response: SnmpMonitorResponse; requests: PollRequests } =
        await pollMds("mds-swap", true);

      expect(opticAt(swapped.response, FC1_3)).toMatchObject({
        serialNumber: "FNS000NEW01",
        partNumber: "DS-SFP-FC32G-SW",
      });
      // The optics' identity was read again; the chassis's and the neighbours were not.
      expect(
        swapped.requests.entityColumn(ENT_PHYSICAL_MODEL_NAME),
      ).toBeGreaterThan(0);
      expect(swapped.requests.entityColumn(ENT_PHYSICAL_FIRMWARE_REV)).toBe(0);
      expect(swapped.requests.under(LLDP_REMOTE_SYSTEMS)).toBe(0);
    } finally {
      mds!.setValue(
        `${ENT_PHYSICAL_ENTRY}.${ENT_PHYSICAL_SERIAL_NUM}.${FC1_3_OPTIC}`,
        Buffer.from("FNS22100003"),
      );
      mds!.setValue(
        `${ENT_PHYSICAL_ENTRY}.${ENT_PHYSICAL_MODEL_NAME}.${FC1_3_OPTIC}`,
        Buffer.from("DS-SFP-FC16G-SW"),
      );
    }
  });

  test("a director that restarted (sysUpTime went back) has its inventory read at once", async () => {
    await pollMds("mds-restart", true);

    // 987654 seconds up, then 40: it restarted between the two polls.
    mds!.setValue(SYS_UP_TIME, 4000);

    try {
      const afterRestart: {
        response: SnmpMonitorResponse;
        requests: PollRequests;
      } = await pollMds("mds-restart", true);

      expect(
        afterRestart.requests.entityColumn(ENT_PHYSICAL_MODEL_NAME),
      ).toBeGreaterThan(0);
      expect(afterRestart.requests.under(LLDP_REMOTE_SYSTEMS)).toBeGreaterThan(
        0,
      );
      expect(afterRestart.requests.under(CDP_CACHE_TABLE)).toBeGreaterThan(0);
      expect(afterRestart.response.lldpNeighbors).toEqual([]);

      // And kept again from there.
      const next: PollRequests = (await pollMds("mds-restart", true)).requests;
      expect(next.entityColumn(ENT_PHYSICAL_MODEL_NAME)).toBe(0);
      expect(next.under(LLDP_REMOTE_SYSTEMS)).toBe(0);
    } finally {
      mds!.setValue(SYS_UP_TIME, 98765400);
    }
  });

  test("a walk that failed keeps nothing: OneUptime got none of it, so the next poll reads it all", async () => {
    const reads: {
      getTableColumns: (...args: Array<unknown>) => Promise<unknown>;
    } = SnmpMonitor as unknown as {
      getTableColumns: (...args: Array<unknown>) => Promise<unknown>;
    };
    const getTableColumns: (...args: Array<unknown>) => Promise<unknown> =
      reads.getTableColumns;

    // ifTable times out: the walk fails, after the inventory was read.
    const timingOut: { mockRestore: () => void } = jest
      .spyOn(reads, "getTableColumns")
      .mockImplementation((...args: Array<unknown>): Promise<unknown> => {
        if (args[1] === IF_TABLE) {
          return Promise.reject(new Error("Request timed out"));
        }
        return getTableColumns.apply(SnmpMonitor, args);
      });

    const failed: SnmpMonitorResponse | null = await SnmpMonitor.query(
      devicePollConfig(mds!.port, template),
      {
        timeout: 4000,
        collectTransceivers: true,
        transceiverCacheKey: "mds-failed",
        inventoryCacheKey: "mds-failed",
        readEngineId: true,
      },
    );

    expect(failed!.interfaceWalkFailure).toContain("timed out");
    expect(SnmpMonitor.inventoryCache.size).toBe(0);

    timingOut.mockRestore();

    const next: PollRequests = (await pollMds("mds-failed", true)).requests;
    expect(next.entityColumn(ENT_PHYSICAL_MODEL_NAME)).toBeGreaterThan(0);
    expect(next.under(LLDP_REMOTE_SYSTEMS)).toBeGreaterThan(0);
  });

  test("an hour after it was read, the inventory is read again", async () => {
    await pollMds("mds-hourly", true);

    clockOffsetMs = SNMP_INVENTORY_REFRESH_MS - 60 * 1000;
    const withinTheHour: PollRequests = (await pollMds("mds-hourly", true))
      .requests;
    expect(withinTheHour.entityColumn(ENT_PHYSICAL_MODEL_NAME)).toBe(0);
    expect(withinTheHour.under(LLDP_REMOTE_SYSTEMS)).toBe(0);

    clockOffsetMs = SNMP_INVENTORY_REFRESH_MS;
    const anHourLater: PollRequests = (await pollMds("mds-hourly", true))
      .requests;
    expect(anHourLater.entityColumn(ENT_PHYSICAL_MODEL_NAME)).toBeGreaterThan(
      0,
    );
    expect(anHourLater.under(LLDP_REMOTE_SYSTEMS)).toBeGreaterThan(0);
    expect(anHourLater.under(CDP_CACHE_TABLE)).toBeGreaterThan(0);
  });
});

describe("an access switch with LLDP and CDP neighbours (switch-a)", () => {
  let switchA: RecordedSnmpAgent | undefined = undefined;

  beforeAll(async () => {
    switchA = await RecordedSnmpAgent.start({
      recording: simulatorRecording("switch-a", "public.snmprec"),
      community: COMMUNITY,
    });
  });

  afterAll(() => {
    switchA?.close();
  });

  function pollSwitch(
    collectEndpoints: boolean = false,
  ): Promise<{ response: SnmpMonitorResponse; requests: PollRequests }> {
    return poll({
      agent: switchA!,
      config: devicePollConfig(switchA!.port),
      device: "switch-a",
      keepsInventory: true,
      collectEndpoints: collectEndpoints,
    });
  }

  test("its first poll reads the neighbours, and the polls after it send none", async () => {
    const first: SnmpMonitorResponse = (await pollSwitch()).response;

    expect(
      (first.lldpNeighbors || []).map(
        (neighbor: LldpNeighbor): string | undefined => {
          return neighbor.remoteSysName;
        },
      ),
    ).toEqual(["core-router", "switch-b"]);
    expect(first.cdpNeighbors).toHaveLength(1);

    const next: { response: SnmpMonitorResponse; requests: PollRequests } =
      await pollSwitch();

    expect(next.response.lldpNeighbors).toBeUndefined();
    expect(next.response.cdpNeighbors).toBeUndefined();
    expect(next.requests.under(LLDP_REMOTE_SYSTEMS)).toBe(0);
    expect(next.requests.under(CDP_CACHE_TABLE)).toBe(0);
    // Its interfaces, every poll.
    expect(next.response.interfaces).toEqual(first.interfaces);
  });

  test("a switch that collects connected endpoints reads its neighbours on every poll: they tell its uplinks", async () => {
    await pollSwitch(true);

    const next: { response: SnmpMonitorResponse; requests: PollRequests } =
      await pollSwitch(true);

    expect(next.requests.under(LLDP_REMOTE_SYSTEMS)).toBeGreaterThan(0);
    expect(next.requests.under(CDP_CACHE_TABLE)).toBeGreaterThan(0);
    expect(next.response.lldpNeighbors).toHaveLength(2);
    expect(next.response.cdpNeighbors).toHaveLength(1);
  });

  test("another device answering at the address (sysObjectID changed) has its neighbours read at once", async () => {
    await pollSwitch();

    switchA!.setValue("1.3.6.1.2.1.1.2.0", "1.3.6.1.4.1.9.1.2494");

    try {
      const next: { response: SnmpMonitorResponse; requests: PollRequests } =
        await pollSwitch();

      expect(next.requests.under(LLDP_REMOTE_SYSTEMS)).toBeGreaterThan(0);
      expect(next.response.lldpNeighbors).toHaveLength(2);
    } finally {
      switchA!.setValue("1.3.6.1.2.1.1.2.0", "1.3.6.1.4.1.8072.3.2.10");
    }
  });
});
