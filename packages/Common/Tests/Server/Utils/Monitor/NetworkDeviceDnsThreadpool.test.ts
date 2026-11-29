import NetworkDevice from "../../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceService from "../../../../Server/Services/NetworkDeviceService";
import DnsResolutionCache, {
  DnsResolution,
  MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE,
  getThreadpoolSize,
} from "../../../../Server/Utils/Monitor/DnsResolutionCache";
import NetworkDeviceHydrationUtil from "../../../../Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import ObjectID from "../../../../Types/ObjectID";
import ThreadpoolDnsResolver from "../../../Helpers/ThreadpoolDnsResolver";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import dns from "dns";
import fs from "fs";

/*
 * A THOUSAND DNS-NAMED DEVICES AND A SLOW NAMESERVER (OneUptime issue
 * #11558).
 *
 * A trap, a syslog message or a flow from an address no device has by its
 * hostname or Other Addresses - a scanner's, a device not added yet - is
 * matched against the address every DNS-named device of its probe resolves
 * to. dns.lookup holds one of libuv's four threads per lookup until the
 * nameserver answers, and the same four run the server's file reads, its
 * zlib and crypto work and its own connections' lookups. Every name at
 * once, as trap matching resolved them, queued a thousand lookups ahead of
 * all of that, and timed most of them out while they waited: a DNS-named
 * device then matched nothing for five minutes.
 *
 * Here the nameserver is ThreadpoolDnsResolver: each lookup holds a real
 * thread of this process's pool, blocked, for 20 ms from when it starts, as
 * getaddrinfo does against a slow nameserver. Trap matching's own cache
 * (createDnsCache) resolves the names two at a time, so the server's own
 * file read and lookup still find a thread at once; no lookup is taken for
 * failed for waiting its turn; and once the names are in, each DNS-named
 * device gets its own traps - on its own probe only.
 */

jest.setTimeout(180000);

const DEVICE_COUNT: number = 1000;
const LATENCY_MS: number = 20;

const ACME: ObjectID = new ObjectID("11558000-0000-4000-8000-00000000ac0e");
const GLOBEX: ObjectID = new ObjectID("11558000-0000-4000-8000-000000060be8");
const ACME_PROBE: ObjectID = new ObjectID(
  "11558000-0000-4000-8000-00000000a001",
);
const GLOBEX_PROBE: ObjectID = new ObjectID(
  "11558000-0000-4000-8000-00000000b001",
);

// An address no device has: a scanner sweeping the probe's port.
const SCANNER: string = "198.51.100.77";

interface NamedDevice {
  id: string;
  projectId: ObjectID;
  probeId: ObjectID;
  hostname: string;
  address: string;
}

function acmeDevice(index: number): NamedDevice {
  return {
    id: `11558000-0000-4000-8000-1${String(index).padStart(11, "0")}`,
    projectId: ACME,
    probeId: ACME_PROBE,
    hostname: `sw-${String(index).padStart(4, "0")}.acme.example`,
    address: `10.115.${Math.floor(index / 250)}.${(index % 250) + 1}`,
  };
}

const ACME_DEVICES: Array<NamedDevice> = Array.from(
  { length: DEVICE_COUNT },
  (_: unknown, index: number): NamedDevice => {
    return acmeDevice(index);
  },
);

const LAST_ACME: NamedDevice = ACME_DEVICES[DEVICE_COUNT - 1]!;

/*
 * Globex's own device, on Globex's own probe, whose name resolves to the
 * address Acme's last device has: both use the same private range.
 */
const GLOBEX_DEVICE: NamedDevice = {
  id: "11558000-0000-4000-8000-200000000001",
  projectId: GLOBEX,
  probeId: GLOBEX_PROBE,
  hostname: "core.globex.example",
  address: LAST_ACME.address,
};

const ALL_DEVICES: Array<NamedDevice> = [...ACME_DEVICES, GLOBEX_DEVICE];

function zone(hostname: string): Array<string> | null {
  const device: NamedDevice | undefined = ALL_DEVICES.find(
    (candidate: NamedDevice): boolean => {
      return candidate.hostname === hostname.toLowerCase();
    },
  );

  return device ? [device.address] : null;
}

function toModel(device: NamedDevice): NetworkDevice {
  const model: NetworkDevice = new NetworkDevice(new ObjectID(device.id));
  model.projectId = device.projectId;
  model.probeId = device.probeId;
  model.name = device.hostname;
  model.hostname = device.hostname;
  return model;
}

type HydrationInternals = { dnsCache: DnsResolutionCache };

const internals: HydrationInternals =
  NetworkDeviceHydrationUtil as unknown as HydrationInternals;
const productionCache: DnsResolutionCache = internals.dnsCache;

let nameserver: ThreadpoolDnsResolver;
let cache: DnsResolutionCache;
let probesRead: Array<string>;

beforeEach(() => {
  NetworkDeviceHydrationUtil.clearSourceMatchCache();
  nameserver = new ThreadpoolDnsResolver({
    latencyInMs: LATENCY_MS,
    zone: zone,
  });
  // Trap matching's cache as production runs it, over the slow nameserver.
  cache = NetworkDeviceHydrationUtil.createDnsCache({
    resolver: nameserver.resolve,
  });
  internals.dnsCache = cache;
  probesRead = [];

  // A probe's devices, as the database holds them: only that probe's.
  jest.spyOn(NetworkDeviceService, "findBy").mockImplementation((async (data: {
    query: Record<string, unknown>;
  }): Promise<Array<NetworkDevice>> => {
    const probeId: string = String(data.query["probeId"]);
    probesRead.push(probeId);

    return ALL_DEVICES.filter((device: NamedDevice): boolean => {
      if (device.probeId.toString() !== probeId) {
        return false;
      }

      // The exact read: hostname == source address. No DNS name is one.
      if ("hostname" in data.query) {
        return device.hostname === data.query["hostname"];
      }

      return true;
    }).map(toModel);
  }) as never);
});

afterEach(async () => {
  jest.restoreAllMocks();
  await nameserver.close();
  internals.dnsCache = productionCache;
  NetworkDeviceHydrationUtil.clearSourceMatchCache();
});

// How long the server's own work on the pool waited.
async function timed(work: () => Promise<unknown>): Promise<number> {
  const startedAt: number = Date.now();
  await work();
  return Date.now() - startedAt;
}

function idsOf(devices: Array<NetworkDevice>): Array<string> {
  return devices.map((device: NetworkDevice): string => {
    return device.id!.toString();
  });
}

describe("a thousand DNS-named devices, a slow nameserver, and a trap from an address none of them has", () => {
  test("trap matching takes at most half of libuv's threads, as the bound says", () => {
    expect(getThreadpoolSize()).toBeGreaterThanOrEqual(1);
    expect(MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE).toBe(
      Math.max(1, Math.floor(getThreadpoolSize() / 2)),
    );
    expect(MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE).toBeLessThan(
      Math.max(2, getThreadpoolSize()),
    );
  });

  test("the server's own file read and lookup never wait; no name is taken for failed for waiting; each device then gets its own traps, on its own probe", async () => {
    const scanner: Promise<Array<NetworkDevice>> =
      NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
        probeId: ACME_PROBE,
        sourceIpAddress: SCANNER,
      });

    // The names are being looked up, as many at once as trap matching may.
    await nameserver.waitForHeld(MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE, 30000);
    expect(nameserver.getHeldNow()).toBe(MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE);

    // Meanwhile the rest of the server works on the same pool, at once.
    const [fileReadInMs, ownLookupInMs]: [number, number] = await Promise.all([
      timed((): Promise<Buffer> => {
        return fs.promises.readFile(__filename);
      }),
      timed((): Promise<dns.LookupAddress> => {
        return dns.promises.lookup("localhost");
      }),
    ]);

    expect(fileReadInMs).toBeLessThan(1000);
    expect(ownLookupInMs).toBeLessThan(1000);

    // No device has the scanner's address.
    expect(await scanner).toEqual([]);

    // Behind the answer, every name: each asked once, never more at once.
    await nameserver.waitForAnswered(DEVICE_COUNT, 150000);

    expect(nameserver.getAnsweredCount()).toBe(DEVICE_COUNT);
    expect(nameserver.asked).toHaveLength(DEVICE_COUNT);
    expect(new Set(nameserver.asked).size).toBe(DEVICE_COUNT);
    expect(nameserver.getMostHeldAtOnce()).toBeLessThanOrEqual(
      MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE,
    );

    // Every one answered as the nameserver said, none for failed: from the cache now.
    const answers: Array<DnsResolution> = await Promise.all(
      ACME_DEVICES.map((device: NamedDevice): Promise<DnsResolution> => {
        return cache.lookup(device.hostname);
      }),
    );

    expect(
      answers.filter((answer: DnsResolution, index: number): boolean => {
        return (
          !answer.isResolved ||
          answer.addresses.join(",") !== ACME_DEVICES[index]!.address
        );
      }),
    ).toEqual([]);
    expect(nameserver.asked).toHaveLength(DEVICE_COUNT);

    // The first, one in the middle and the last each get their own traps.
    for (const device of [
      ACME_DEVICES[0]!,
      ACME_DEVICES[DEVICE_COUNT / 2]!,
      LAST_ACME,
    ]) {
      expect(
        idsOf(
          await NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
            probeId: ACME_PROBE,
            sourceIpAddress: device.address,
          }),
        ),
      ).toEqual([device.id]);
    }

    /*
     * The address Acme's last device and Globex's device both have is each
     * probe's own device's: Globex's never reaches Acme's probe, nor Acme's
     * Globex's. Only each probe's own devices were ever read.
     */
    expect(
      idsOf(
        await NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
          probeId: GLOBEX_PROBE,
          sourceIpAddress: LAST_ACME.address,
        }),
      ),
    ).toEqual([GLOBEX_DEVICE.id]);

    expect(
      idsOf(
        await NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
          probeId: ACME_PROBE,
          sourceIpAddress: LAST_ACME.address,
        }),
      ),
    ).toEqual([LAST_ACME.id]);

    expect(new Set(probesRead)).toEqual(
      new Set([ACME_PROBE.toString(), GLOBEX_PROBE.toString()]),
    );

    // Globex's one name was asked once, for Globex's probe; nothing more.
    expect(nameserver.asked).toHaveLength(DEVICE_COUNT + 1);
    expect(nameserver.getMostHeldAtOnce()).toBeLessThanOrEqual(
      MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE,
    );
  });

  test("a second trap from another such address while the names resolve shares their lookups: no name is asked twice", async () => {
    const first: Promise<Array<NetworkDevice>> =
      NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
        probeId: ACME_PROBE,
        sourceIpAddress: SCANNER,
      });

    await nameserver.waitForHeld(MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE, 30000);

    const second: Promise<Array<NetworkDevice>> =
      NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
        probeId: ACME_PROBE,
        sourceIpAddress: "198.51.100.78",
      });

    expect(await first).toEqual([]);
    expect(await second).toEqual([]);

    await nameserver.waitForAnswered(DEVICE_COUNT, 150000);

    expect(nameserver.asked).toHaveLength(DEVICE_COUNT);
    expect(new Set(nameserver.asked).size).toBe(DEVICE_COUNT);
    expect(nameserver.getMostHeldAtOnce()).toBeLessThanOrEqual(
      MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE,
    );
  });
});
