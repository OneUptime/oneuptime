import NetworkDevice from "../../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceService from "../../../../Server/Services/NetworkDeviceService";
import DnsResolutionCache from "../../../../Server/Utils/Monitor/DnsResolutionCache";
import NetworkDeviceHydrationUtil, {
  HOSTNAME_RESOLVE_CONCURRENCY,
  INCOMPLETE_SOURCE_MATCH_CACHE_TTL_MS,
  SOURCE_MATCH_CACHE_TTL_MS,
  SOURCE_MATCH_DNS_BUDGET_MS,
  SOURCE_MATCH_DNS_FAILURE_TTL_MS,
  SOURCE_MATCH_DNS_STALE_TTL_MS,
  SOURCE_MATCH_DNS_TTL_MS,
} from "../../../../Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import NetworkFlowDeviceMatcher, {
  CACHE_TTL_MS as FLOW_CACHE_TTL_MS,
  FlowDeviceMatch,
} from "../../../../Server/Utils/NetworkFlow/NetworkFlowDeviceMatcher";
import { SnmpTrapSourceTiers } from "../../../../Server/Utils/Monitor/SnmpTrapDeviceSelection";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A DATAGRAM WAITS FOR ITS PROBE'S DNS NAMES ONLY SO LONG (OneUptime issue
 * #11558).
 *
 * A trap, a syslog message or a flow from an address no device has by its
 * hostname or Other Addresses is matched against what each DNS-named device
 * of its probe resolves to. The names resolve a few at a time, so a probe
 * with many of them and a slow nameserver cannot answer every name at once:
 * the datagram waits at most SOURCE_MATCH_DNS_BUDGET_MS, is matched against
 * the names answered by then, and its answer says it is incomplete. The
 * names left keep resolving behind it, and the caches keep an incomplete
 * answer a few seconds only, so the next datagram finds them - where a
 * whole answer is kept a minute, as before.
 */

const PROJECT: ObjectID = new ObjectID("11558000-0000-4000-8000-0000000000a1");
const PROBE: ObjectID = new ObjectID("11558000-0000-4000-8000-0000000000b1");

// Each lookup takes just under the cache's two seconds: none times out.
const LOOKUP_MS: number = 1900;
const NAME_COUNT: number = 10;
const LOOKUPS_AT_ONCE: number = 2;

interface NamedDevice {
  id: string;
  hostname: string;
  address: string;
}

const DEVICES: Array<NamedDevice> = Array.from(
  { length: NAME_COUNT },
  (_: unknown, index: number): NamedDevice => {
    return {
      id: `11558000-0000-4000-8000-0000000001${String(index).padStart(2, "0")}`,
      hostname: `dev-${index}.acme.example`,
      address: `10.0.0.${index + 1}`,
    };
  },
);

// The last name, which the workers reach last.
const LAST: NamedDevice = DEVICES[NAME_COUNT - 1]!;

type HydrationInternals = { dnsCache: DnsResolutionCache };

const internals: HydrationInternals =
  NetworkDeviceHydrationUtil as unknown as HydrationInternals;
const productionCache: DnsResolutionCache = internals.dnsCache;

let asked: Array<string>;
let reads: number;

/*
 * Moves fake time on in steps, letting the promises each step settles run
 * before the next (Jest 28 has no advanceTimersByTimeAsync).
 */
async function advanceTimers(ms: number, stepMs: number = 50): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));

    for (let tick: number = 0; tick < 20; tick++) {
      await Promise.resolve();
    }
  }
}

function toModel(device: NamedDevice): NetworkDevice {
  const model: NetworkDevice = new NetworkDevice(new ObjectID(device.id));
  model.projectId = PROJECT;
  model.probeId = PROBE;
  model.name = device.hostname;
  model.hostname = device.hostname;
  return model;
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(new Date("2026-11-29T09:00:00.000Z"));
  NetworkDeviceHydrationUtil.clearSourceMatchCache();
  NetworkFlowDeviceMatcher.clearCaches();
  asked = [];
  reads = 0;

  // Trap matching's cache as production builds it, over a slow nameserver.
  internals.dnsCache = NetworkDeviceHydrationUtil.createDnsCache({
    maxLookupsAtOnce: LOOKUPS_AT_ONCE,
    resolver: (hostname: string): Promise<Array<string>> => {
      asked.push(hostname);

      return new Promise<Array<string>>(
        (resolve: (addresses: Array<string>) => void): void => {
          setTimeout((): void => {
            const device: NamedDevice | undefined = DEVICES.find(
              (candidate: NamedDevice): boolean => {
                return candidate.hostname === hostname;
              },
            );
            resolve(device ? [device.address] : []);
          }, LOOKUP_MS);
        },
      );
    },
  });

  jest.spyOn(NetworkDeviceService, "findBy").mockImplementation((async (data: {
    query: Record<string, unknown>;
  }): Promise<Array<NetworkDevice>> => {
    // By hostname or by Other Addresses: no device has the address so.
    if ("hostname" in data.query || "otherAddresses" in data.query) {
      return [];
    }

    reads++;
    return DEVICES.map(toModel);
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllTimers();
  jest.useRealTimers();
  internals.dnsCache = productionCache;
  NetworkDeviceHydrationUtil.clearSourceMatchCache();
  NetworkFlowDeviceMatcher.clearCaches();
});

function idsOf(devices: Array<NetworkDevice>): Array<string> {
  return devices.map((device: NetworkDevice): string => {
    return device.id!.toString();
  });
}

describe("trap matching's DNS cache", () => {
  test("keeps an answer five minutes and five more while it is looked up again, a lookup that got no answer thirty seconds, and runs half the threadpool at most", () => {
    expect(SOURCE_MATCH_DNS_TTL_MS).toBe(5 * 60 * 1000);
    expect(SOURCE_MATCH_DNS_STALE_TTL_MS).toBe(5 * 60 * 1000);
    expect(SOURCE_MATCH_DNS_FAILURE_TTL_MS).toBe(30 * 1000);
    // A datagram waits long enough for a lookup to time out twice.
    expect(SOURCE_MATCH_DNS_BUDGET_MS).toBeGreaterThanOrEqual(2 * 2000);
    expect(INCOMPLETE_SOURCE_MATCH_CACHE_TTL_MS).toBeLessThan(
      SOURCE_MATCH_CACHE_TTL_MS,
    );
  });
});

describe("a datagram from an address no device has, while its probe's names resolve", () => {
  test(`waits at most ${SOURCE_MATCH_DNS_BUDGET_MS} ms, is matched against the names answered by then, and says it is incomplete`, async () => {
    let answer: Array<NetworkDevice> | undefined = undefined;

    NetworkDeviceHydrationUtil.lookupDevicesByProbeAndSource({
      probeId: PROBE,
      sourceIpAddress: LAST.address,
    })
      .then((devices: Array<NetworkDevice>): void => {
        answer = devices;
      })
      .catch((): void => {});

    await advanceTimers(SOURCE_MATCH_DNS_BUDGET_MS - 50);
    expect(answer).toBeUndefined();

    await advanceTimers(100);
    expect(answer).toEqual([]);
    expect(NetworkDeviceHydrationUtil.isIncompleteAnswer(answer!)).toBe(true);

    // Two at a time, each 1.9 s: the first four were answered in time.
    expect(asked).toEqual(
      DEVICES.slice(0, 6).map((device: NamedDevice): string => {
        return device.hostname;
      }),
    );
  });

  test("the names left keep resolving behind the answer, each once, and the next datagram finds its device", async () => {
    NetworkDeviceHydrationUtil.lookupDevicesByProbeAndSource({
      probeId: PROBE,
      sourceIpAddress: LAST.address,
    }).catch((): void => {});

    // Five rounds of two lookups: every name, though the answer went at 5 s.
    await advanceTimers(5 * LOOKUP_MS + 100);

    expect(asked).toEqual(
      DEVICES.map((device: NamedDevice): string => {
        return device.hostname;
      }),
    );

    let answer: Array<NetworkDevice> | undefined = undefined;

    NetworkDeviceHydrationUtil.lookupDevicesByProbeAndSource({
      probeId: PROBE,
      sourceIpAddress: LAST.address,
    })
      .then((devices: Array<NetworkDevice>): void => {
        answer = devices;
      })
      .catch((): void => {});

    await advanceTimers(50);

    expect(idsOf(answer!)).toEqual([LAST.id]);
    expect(NetworkDeviceHydrationUtil.isIncompleteAnswer(answer!)).toBe(false);
    // Nothing was asked again: every name answered from the cache.
    expect(asked).toHaveLength(NAME_COUNT);
  });

  test("a probe whose names are all answered in time gives a whole answer", async () => {
    let answer: Array<NetworkDevice> | undefined = undefined;

    NetworkDeviceHydrationUtil.lookupDevicesByProbeAndSource({
      probeId: PROBE,
      sourceIpAddress: DEVICES[0]!.address,
    })
      .then((devices: Array<NetworkDevice>): void => {
        answer = devices;
      })
      .catch((): void => {});

    // Prime every name, then ask: all from the cache, at once.
    await advanceTimers(5 * LOOKUP_MS + 100);
    NetworkDeviceHydrationUtil.clearSourceMatchCache();
    answer = undefined;

    NetworkDeviceHydrationUtil.lookupDevicesByProbeAndSource({
      probeId: PROBE,
      sourceIpAddress: DEVICES[0]!.address,
    })
      .then((devices: Array<NetworkDevice>): void => {
        answer = devices;
      })
      .catch((): void => {});

    await advanceTimers(50);

    expect(idsOf(answer!)).toEqual([DEVICES[0]!.id]);
    expect(NetworkDeviceHydrationUtil.isIncompleteAnswer(answer!)).toBe(false);
  });

  test(`never more than ${HOSTNAME_RESOLVE_CONCURRENCY} names asked of the cache at once, of which it runs ${LOOKUPS_AT_ONCE}`, async () => {
    NetworkDeviceHydrationUtil.lookupDevicesByProbeAndSource({
      probeId: PROBE,
      sourceIpAddress: LAST.address,
    }).catch((): void => {});

    await advanceTimers(50);

    expect(asked).toHaveLength(LOOKUPS_AT_ONCE);
    expect(internals.dnsCache.getLookupsInFlight()).toEqual({
      running: LOOKUPS_AT_ONCE,
      waiting: HOSTNAME_RESOLVE_CONCURRENCY - LOOKUPS_AT_ONCE,
    });

    await advanceTimers(5 * LOOKUP_MS + 100);
  });
});

describe("the caches keep an incomplete answer a few seconds, and a whole one a minute", () => {
  // Asks the trap and syslog cache, and lets fake time run until it answers.
  async function askTrapCache(address: string): Promise<Array<NetworkDevice>> {
    let answer: Array<NetworkDevice> | undefined = undefined;

    NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
      probeId: PROBE,
      sourceIpAddress: address,
    })
      .then((devices: Array<NetworkDevice>): void => {
        answer = devices;
      })
      .catch((): void => {});

    for (let step: number = 0; step < 200 && !answer; step++) {
      await advanceTimers(50);
    }

    return answer!;
  }

  test("traps and syslog", async () => {
    // The first datagram's answer is incomplete: its device's name was still resolving.
    expect(await askTrapCache(LAST.address)).toEqual([]);
    expect(reads).toBe(1);

    // Within a few seconds, the answer is the cache's.
    await advanceTimers(INCOMPLETE_SOURCE_MATCH_CACHE_TTL_MS - 1000);
    expect(await askTrapCache(LAST.address)).toEqual([]);
    expect(reads).toBe(1);

    // Then it is asked again, and finds the device whose name came in behind it.
    await advanceTimers(5 * LOOKUP_MS);
    expect(idsOf(await askTrapCache(LAST.address))).toEqual([LAST.id]);
    expect(reads).toBe(2);

    // That whole answer is kept a minute.
    await advanceTimers(SOURCE_MATCH_CACHE_TTL_MS - 10000);
    expect(idsOf(await askTrapCache(LAST.address))).toEqual([LAST.id]);
    expect(reads).toBe(2);
  });

  test("an SNMPv3 trap's devices by how they have the address", async () => {
    async function askTiers(): Promise<SnmpTrapSourceTiers> {
      let tiers: SnmpTrapSourceTiers | undefined = undefined;

      NetworkDeviceHydrationUtil.findDeviceTiersByProbeAndSource({
        probeId: PROBE,
        sourceIpAddress: LAST.address,
      })
        .then((found: SnmpTrapSourceTiers): void => {
          tiers = found;
        })
        .catch((): void => {});

      for (let step: number = 0; step < 200 && !tiers; step++) {
        await advanceTimers(50);
      }

      return tiers!;
    }

    expect((await askTiers()).dns).toEqual([]);
    expect(reads).toBe(1);

    await advanceTimers(INCOMPLETE_SOURCE_MATCH_CACHE_TTL_MS - 1000);
    expect((await askTiers()).dns).toEqual([]);
    expect(reads).toBe(1);

    await advanceTimers(5 * LOOKUP_MS);
    expect(idsOf((await askTiers()).dns)).toEqual([LAST.id]);
    expect(reads).toBe(2);

    await advanceTimers(SOURCE_MATCH_CACHE_TTL_MS - 10000);
    expect(idsOf((await askTiers()).dns)).toEqual([LAST.id]);
    expect(reads).toBe(2);
  });

  test("flows", async () => {
    // A global probe: no project's own index to fall back on.
    async function askFlows(): Promise<Array<FlowDeviceMatch>> {
      let matches: Array<FlowDeviceMatch> | undefined = undefined;

      NetworkFlowDeviceMatcher.findDevices(
        { id: PROBE, projectId: null },
        LAST.address,
      )
        .then((found: Array<FlowDeviceMatch>): void => {
          matches = found;
        })
        .catch((): void => {});

      for (let step: number = 0; step < 200 && !matches; step++) {
        await advanceTimers(50);
      }

      return matches!;
    }

    expect(await askFlows()).toEqual([]);
    expect(reads).toBe(1);

    await advanceTimers(INCOMPLETE_SOURCE_MATCH_CACHE_TTL_MS - 1000);
    expect(await askFlows()).toEqual([]);
    expect(reads).toBe(1);

    await advanceTimers(5 * LOOKUP_MS);
    expect(
      (await askFlows()).map((match: FlowDeviceMatch): string => {
        return match.networkDeviceId.toString();
      }),
    ).toEqual([LAST.id]);
    expect(reads).toBe(2);

    await advanceTimers(FLOW_CACHE_TTL_MS - 10000);
    expect(await askFlows()).toHaveLength(1);
    expect(reads).toBe(2);
  });
});
