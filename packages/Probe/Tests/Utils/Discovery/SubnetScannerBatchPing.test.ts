import "../../TestingUtils/DiscoveryEnvironment";

import SubnetScanner, {
  type SubnetScanSnmpConfig,
  DiscoveredHost,
  SubnetScanProgress,
  SubnetScanResult,
} from "../../../Utils/Discovery/SubnetScanner";
import SnmpMonitor from "../../../Utils/Monitors/MonitorTypes/SnmpMonitor";
import { stubReverseDnsAsResolvingNothing } from "../../TestingUtils/StubReverseDns";
import MonitorStepSnmpMonitor from "Common/Types/Monitor/MonitorStepSnmpMonitor";
import SnmpVersion from "Common/Types/Monitor/SnmpMonitor/SnmpVersion";
import ScanTargetUtil from "Common/Utils/NetworkDiscovery/ScanTargetUtil";
import logger from "Common/Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

/*
 * THE ICMP PASS PINGS WITH fping (OneUptime issue #12314).
 *
 * The pass used to fork the OS ping once per address: 32,768 processes for
 * the largest sweep. It now asks fping (SubnetScanner.pingHostsInBatch) for
 * a batch at a time: the segment whose turn it is and the whole segments
 * after it that fit in 4,096 addresses. Each segment still takes its answers
 * when its own turn comes. These hold the pass to that, and hold its results
 * to what pinging each address gives on the same network. With no fping, or
 * an fping that fails, the pass pings each address as it always has.
 *
 * Both network seams are stood in for: pingHostsInBatch answers for a
 * fixture's live addresses as fping would, and isHostAliveByPing as ping
 * would. No test here sends a packet.
 */

const SNMP_CONFIGS: Array<SubnetScanSnmpConfig> = [
  {
    id: "default",
    label: "SNMP config 1 (V2c)",
    snmpVersion: SnmpVersion.V2c,
    communityString: "public",
    port: 161,
  },
];

// The largest sweep a scan may run: every address of 10.0.0.0 to 10.0.127.255.
const LARGEST_SWEEP: string = "10.0.0-127.0-255";

interface BatchCall {
  hosts: Array<string>;
  intervalInMs: number;
}

// fping, answering for the addresses in `alive`. Answers the calls it took.
function fpingAnswers(alive: Array<string>): Array<BatchCall> {
  const calls: Array<BatchCall> = [];
  const live: Set<string> = new Set<string>(alive);

  jest
    .spyOn(SubnetScanner, "pingHostsInBatch")
    .mockImplementation(
      async (data: {
        hosts: Array<string>;
        intervalInMs: number;
      }): Promise<Set<string> | null> => {
        calls.push({ hosts: data.hosts, intervalInMs: data.intervalInMs });
        return new Set<string>(
          data.hosts.filter((host: string): boolean => {
            return live.has(host);
          }),
        );
      },
    );

  return calls;
}

// A probe without fping.
function noFping(): Array<BatchCall> {
  const calls: Array<BatchCall> = [];

  jest
    .spyOn(SubnetScanner, "pingHostsInBatch")
    .mockImplementation(
      async (data: {
        hosts: Array<string>;
        intervalInMs: number;
      }): Promise<Set<string> | null> => {
        calls.push({ hosts: data.hosts, intervalInMs: data.intervalInMs });
        return null;
      },
    );

  return calls;
}

// ping, answering for the addresses in `alive`. Answers the addresses it pinged.
function pingAnswers(alive: Array<string>): Array<string> {
  const pinged: Array<string> = [];
  const live: Set<string> = new Set<string>(alive);

  jest
    .spyOn(SubnetScanner, "isHostAliveByPing")
    .mockImplementation(async (host: string): Promise<boolean> => {
      pinged.push(host);
      return live.has(host);
    });

  return pinged;
}

// SNMP answering for the addresses in `speakers`. Answers the addresses asked.
function snmpAnswers(speakers: Array<string>): Array<string> {
  const asked: Array<string> = [];
  const speaking: Set<string> = new Set<string>(speakers);

  jest
    .spyOn(SnmpMonitor, "probeSystemInfo")
    .mockImplementation(async (config: MonitorStepSnmpMonitor) => {
      asked.push(config.hostname || "");
      return speaking.has(config.hostname || "")
        ? { sysName: `device-${config.hostname}` }
        : null;
    });

  return asked;
}

// Every `step`th address of `hosts`, starting at index `first`.
function everyNth(
  hosts: Array<string>,
  first: number,
  step: number,
): Array<string> {
  return hosts.filter((_host: string, index: number): boolean => {
    return index >= first && (index - first) % step === 0;
  });
}

function addresses(target: string): Array<string> {
  return SubnetScanner.expandTarget(target);
}

function discovered(result: SubnetScanResult): Array<string> {
  return result.discoveredHosts.map((host: DiscoveredHost): string => {
    return host.ipAddress;
  });
}

/*
 * The swept-address counts a sweep reported, each once: a segment's end
 * reports it, and the once-a-second timer may report it again.
 */
function sweptCounts(progress: Array<SubnetScanProgress>): Array<number> {
  const counts: Array<number> = [];

  for (const snapshot of progress) {
    if (counts[counts.length - 1] !== snapshot.sweptHostCount) {
      counts.push(snapshot.sweptHostCount);
    }
  }

  return counts;
}

// eslint-disable-next-line @typescript-eslint/typedef
let warnSpy = jest.spyOn(logger, "warn");

beforeEach(() => {
  warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
    // Keep the test output readable.
  });
  jest.spyOn(logger, "debug").mockImplementation(() => {
    // Keep the test output readable.
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

/*
 * Nothing here is about naming: reverse DNS, NetBIOS and the hardware read
 * stay off the wire (ReverseDnsStubIntegrity). The hook also says this probe
 * has no fping; each test below says otherwise for itself.
 */
stubReverseDnsAsResolvingNothing();

describe("SubnetScanner's ICMP pass pings a batch of addresses with fping", () => {
  it("pings the largest sweep, 32,768 addresses, in 8 fping batches, and forks no ping", async () => {
    const hosts: Array<string> = addresses(LARGEST_SWEEP);
    expect(hosts.length).toBe(ScanTargetUtil.MAX_SCAN_HOSTS);
    const alive: Array<string> = everyNth(hosts, 7, 1000);
    const batches: Array<BatchCall> = fpingAnswers(alive);
    const pinged: Array<string> = pingAnswers(alive);

    const result: SubnetScanResult = await SubnetScanner.scan({
      cidr: LARGEST_SWEEP,
      isSnmpEnabled: false,
    });

    expect(batches.length).toBe(8);
    expect(pinged).toEqual([]);
    // Every address once, in order, 4,096 to a batch, 8 ms apart.
    expect(
      batches.flatMap((batch: BatchCall): Array<string> => {
        return batch.hosts;
      }),
    ).toEqual(hosts);
    expect(
      batches.map((batch: BatchCall): [number, number] => {
        return [batch.hosts.length, batch.intervalInMs];
      }),
    ).toEqual(Array(8).fill([4096, 8]));
    expect(discovered(result)).toEqual(alive);
    expect(result.respondedToPingCount).toBe(alive.length);
  });

  it("pings a /24 in one batch, 10 ms apart", async () => {
    const hosts: Array<string> = addresses("192.0.2.0/24");
    const batches: Array<BatchCall> = fpingAnswers(["192.0.2.10"]);
    pingAnswers([]);

    await SubnetScanner.scan({ cidr: "192.0.2.0/24", isSnmpEnabled: false });

    expect(batches).toEqual([{ hosts: hosts, intervalInMs: 10 }]);
  });

  it("ends each batch on a segment's end, so no segment is split between two", async () => {
    /*
     * 5,000 addresses sweep in segments of 672 (84 workers, eight waves
     * each). Six segments fit in 4,096 addresses: 4,032 to the first batch,
     * the other 968 to the second.
     */
    const target: string = "10.1.0-19.0-249";
    const hosts: Array<string> = addresses(target);
    expect(hosts.length).toBe(5000);
    expect(
      SubnetScanner.getSegmentSize(
        SubnetScanner.getSweepConcurrency({
          hostCount: 5000,
          maxConcurrency: 256,
        }),
      ),
    ).toBe(672);
    const batches: Array<BatchCall> = fpingAnswers([]);
    pingAnswers([]);

    await SubnetScanner.scan({ cidr: target, isSnmpEnabled: false });

    expect(
      batches.map((batch: BatchCall): number => {
        return batch.hosts.length;
      }),
    ).toEqual([4032, 968]);
    expect(batches[1]!.hosts[0]).toBe(hosts[4032]);
  });
});

/*
 * The same network, swept with fping and swept pinging each address, gives
 * the same result: the issue's "results match the per-host implementation".
 */
describe("a sweep's results with fping match pinging each address", () => {
  // 10.2.0.0 to 10.2.11.255: 3,072 addresses, six segments, one batch.
  const TARGET: string = "10.2.0-11.0-255";
  const HOSTS: Array<string> = addresses(TARGET);
  const ALIVE: Array<string> = everyNth(HOSTS, 3, 37);
  const SPEAKERS: Array<string> = everyNth(ALIVE, 0, 4);
  // Each 512-address segment's end reports every address it swept.
  const SWEPT_AT_EACH_SEGMENT_END: Array<number> = [
    512, 1024, 1536, 2048, 2560, 3072,
  ];

  async function sweep(data: {
    withFping: boolean;
    isSnmpEnabled: boolean;
    alive: Array<string>;
    speakers: Array<string>;
  }): Promise<{
    result: SubnetScanResult;
    snmpAsked: Array<string>;
    swept: Array<number>;
    batches: Array<BatchCall>;
    pinged: Array<string>;
  }> {
    /*
     * A second sweep in the same test spies again on the same methods, which
     * replaces their answers and leaves the hooks' stubs as they were.
     */
    const batches: Array<BatchCall> = data.withFping
      ? fpingAnswers(data.alive)
      : noFping();
    const pinged: Array<string> = pingAnswers(data.alive);
    const snmpAsked: Array<string> = snmpAnswers(data.speakers);
    const progress: Array<SubnetScanProgress> = [];

    const result: SubnetScanResult = await SubnetScanner.scan({
      cidr: TARGET,
      isSnmpEnabled: data.isSnmpEnabled,
      ...(data.isSnmpEnabled ? { snmpConfigs: SNMP_CONFIGS } : {}),
      onProgress: (snapshot: SubnetScanProgress): void => {
        progress.push(snapshot);
      },
    });

    return {
      result: result,
      snmpAsked: [...snmpAsked].sort(),
      swept: sweptCounts(progress),
      batches: batches,
      pinged: pinged,
    };
  }

  it("on an SNMP sweep: the same hosts, the same counts, the same SNMP asked", async () => {
    const withFping: Awaited<ReturnType<typeof sweep>> = await sweep({
      withFping: true,
      isSnmpEnabled: true,
      alive: ALIVE,
      speakers: SPEAKERS,
    });
    const pingingEach: Awaited<ReturnType<typeof sweep>> = await sweep({
      withFping: false,
      isSnmpEnabled: true,
      alive: ALIVE,
      speakers: SPEAKERS,
    });

    expect(withFping.batches.length).toBe(1);
    expect(withFping.pinged).toEqual([]);
    expect(pingingEach.pinged.length).toBe(HOSTS.length);
    expect(withFping.result).toEqual(pingingEach.result);
    expect(withFping.snmpAsked).toEqual(pingingEach.snmpAsked);
    expect(withFping.swept).toEqual(pingingEach.swept);
    expect(withFping.swept).toEqual(SWEPT_AT_EACH_SEGMENT_END);
    // Not vacuous: hosts were found, by both probes.
    expect(withFping.result.respondedToPingCount).toBe(ALIVE.length);
    expect(withFping.result.discoveredHosts.length).toBe(ALIVE.length);
  });

  it("on an ICMP-only sweep", async () => {
    const withFping: Awaited<ReturnType<typeof sweep>> = await sweep({
      withFping: true,
      isSnmpEnabled: false,
      alive: ALIVE,
      speakers: [],
    });
    const pingingEach: Awaited<ReturnType<typeof sweep>> = await sweep({
      withFping: false,
      isSnmpEnabled: false,
      alive: ALIVE,
      speakers: [],
    });

    expect(withFping.result).toEqual(pingingEach.result);
    expect(withFping.swept).toEqual(pingingEach.swept);
    expect(withFping.swept).toEqual(SWEPT_AT_EACH_SEGMENT_END);
    expect(discovered(withFping.result)).toEqual(ALIVE);
    expect(withFping.snmpAsked).toEqual([]);
  });

  it("on a range that drops ping, where SNMP asks the silent addresses after all", async () => {
    const withFping: Awaited<ReturnType<typeof sweep>> = await sweep({
      withFping: true,
      isSnmpEnabled: true,
      alive: [],
      speakers: SPEAKERS,
    });
    const pingingEach: Awaited<ReturnType<typeof sweep>> = await sweep({
      withFping: false,
      isSnmpEnabled: true,
      alive: [],
      speakers: SPEAKERS,
    });

    expect(withFping.result).toEqual(pingingEach.result);
    expect(withFping.result.icmpFilteredFallbackHostCount).toBe(HOSTS.length);
    expect(withFping.swept).toEqual(pingingEach.swept);
    expect(withFping.swept).toEqual(SWEPT_AT_EACH_SEGMENT_END);
    expect(discovered(withFping.result)).toEqual(SPEAKERS);
  });
});

describe("when fping cannot answer, the pass pings each address as before", () => {
  const TARGET: string = "10.3.0-11.0-255";
  const HOSTS: Array<string> = addresses(TARGET);
  const ALIVE: Array<string> = everyNth(HOSTS, 5, 41);

  it("on a probe without fping: one try, then every address pinged, and nothing warned", async () => {
    const batches: Array<BatchCall> = noFping();
    const pinged: Array<string> = pingAnswers(ALIVE);

    const result: SubnetScanResult = await SubnetScanner.scan({
      cidr: TARGET,
      isSnmpEnabled: false,
    });

    expect(batches.length).toBe(1);
    expect([...pinged].sort()).toEqual([...HOSTS].sort());
    expect(discovered(result)).toEqual(ALIVE);
    expect(warnSpy).not.toHaveBeenCalled();
  });

  it("when fping fails: it says why once, and every address is pinged", async () => {
    jest
      .spyOn(SubnetScanner, "pingHostsInBatch")
      .mockRejectedValue(
        new Error(
          "fping stopped with 4. It said: fping: can't create socket (must run as root?)",
        ),
      );
    const pinged: Array<string> = pingAnswers(ALIVE);

    const result: SubnetScanResult = await SubnetScanner.scan({
      cidr: TARGET,
      isSnmpEnabled: false,
    });

    expect(SubnetScanner.pingHostsInBatch).toHaveBeenCalledTimes(1);
    expect([...pinged].sort()).toEqual([...HOSTS].sort());
    expect(discovered(result)).toEqual(ALIVE);
    expect(result.isIcmpSweepIncomplete).toBe(false);
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(String(warnSpy.mock.calls[0]![0])).toContain(
      "fping could not ping this scan's addresses (Error: fping stopped with 4.",
    );
  });

  it("when fping fails on a later batch: the earlier segments keep its answers, and no address is counted twice", async () => {
    // The largest sweep's second batch fails: 4,096 answered by fping, the rest by ping.
    const hosts: Array<string> = addresses(LARGEST_SWEEP);
    const alive: Array<string> = everyNth(hosts, 11, 997);
    const live: Set<string> = new Set<string>(alive);
    let batchCount: number = 0;
    jest
      .spyOn(SubnetScanner, "pingHostsInBatch")
      .mockImplementation(
        async (data: { hosts: Array<string> }): Promise<Set<string> | null> => {
          batchCount++;
          if (batchCount > 1) {
            throw new Error("fping did not finish in time, so it was stopped.");
          }
          return new Set<string>(
            data.hosts.filter((host: string): boolean => {
              return live.has(host);
            }),
          );
        },
      );
    const pinged: Array<string> = pingAnswers(alive);

    const result: SubnetScanResult = await SubnetScanner.scan({
      cidr: LARGEST_SWEEP,
      isSnmpEnabled: false,
    });

    expect(batchCount).toBe(2);
    expect([...pinged].sort()).toEqual([...hosts.slice(4096)].sort());
    expect(discovered(result)).toEqual(alive);
    expect(new Set<string>(discovered(result)).size).toBe(alive.length);
    expect(result.respondedToPingCount).toBe(alive.length);
  });

  it("when neither fping nor ping can send: the ICMP-only sweep fails with ping's own reason", async () => {
    jest
      .spyOn(SubnetScanner, "pingHostsInBatch")
      .mockRejectedValue(
        new Error("fping stopped with 4. It said: Operation not permitted"),
      );
    jest
      .spyOn(SubnetScanner, "isHostAliveByPing")
      .mockRejectedValue(
        new Error(
          "ICMP ping is not usable: ping: socket: Operation not permitted",
        ),
      );

    await expect(
      SubnetScanner.scan({ cidr: TARGET, isSnmpEnabled: false }),
    ).rejects.toThrow(
      "Ping reported: Error: ICMP ping is not usable: ping: socket: Operation not permitted",
    );
  });
});

describe("an aborted sweep stops in fping", () => {
  it("rejects with the scan's reason and pings nothing else", async () => {
    const controller: AbortController = new AbortController();
    jest
      .spyOn(SubnetScanner, "pingHostsInBatch")
      .mockImplementation(async (): Promise<Set<string> | null> => {
        controller.abort(new Error("scan deadline"));
        throw controller.signal.reason;
      });
    const pinged: Array<string> = pingAnswers([]);

    await expect(
      SubnetScanner.scan({
        cidr: "192.0.2.0/24",
        isSnmpEnabled: false,
        signal: controller.signal,
      }),
    ).rejects.toThrow("scan deadline");
    expect(pinged).toEqual([]);
    expect(warnSpy).not.toHaveBeenCalled();
  });
});

describe("SubnetScanner.getIcmpBatchIntervalInMs", () => {
  it("sends one echo per worker a second, and no slower than fping's own 10 ms", () => {
    expect(SubnetScanner.getIcmpBatchIntervalInMs(32)).toBe(10);
    expect(SubnetScanner.getIcmpBatchIntervalInMs(100)).toBe(10);
    expect(SubnetScanner.getIcmpBatchIntervalInMs(101)).toBe(10);
    expect(SubnetScanner.getIcmpBatchIntervalInMs(126)).toBe(8);
    // The 128 workers of a large sweep.
    expect(SubnetScanner.getIcmpBatchIntervalInMs(128)).toBe(8);
    // An operator's 1,024 workers.
    expect(SubnetScanner.getIcmpBatchIntervalInMs(1024)).toBe(1);
  });

  it("never asks for less than a millisecond, nor divides by no workers", () => {
    expect(SubnetScanner.getIcmpBatchIntervalInMs(5000)).toBe(1);
    expect(SubnetScanner.getIcmpBatchIntervalInMs(0)).toBe(10);
    expect(SubnetScanner.getIcmpBatchIntervalInMs(-3)).toBe(10);
  });

  it("keeps the largest sweep's pass about as long as pinging each address took", () => {
    /*
     * 128 workers each spent ping's two seconds on a silent address: 32
     * seconds a 2,048-address segment. fping sends the segment's 4,096
     * echoes, two to each silent address, 8 ms apart.
     */
    const segment: number = 2048;
    const echoesPerSilentAddress: number = 2;
    const fpingSendingInMs: number =
      segment *
      echoesPerSilentAddress *
      SubnetScanner.getIcmpBatchIntervalInMs(128);
    const pingingEachInMs: number = (segment / 128) * 2000;

    expect(fpingSendingInMs).toBeGreaterThanOrEqual(pingingEachInMs);
    expect(fpingSendingInMs).toBeLessThanOrEqual(pingingEachInMs * 1.1);
  });
});
