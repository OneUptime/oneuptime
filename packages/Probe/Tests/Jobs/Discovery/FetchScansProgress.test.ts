// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import NetworkDeviceDiscoveryScan from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import URL from "Common/Types/API/URL";
import API from "Common/Utils/API";
import SubnetScanner, {
  SubnetScanConfig,
  SubnetScanProgress,
  SubnetScanResult,
} from "../../../Utils/Discovery/SubnetScanner";
import {
  ScanProgressReporter,
  buildScanProgressMessage,
  runScan,
} from "../../../Jobs/Discovery/FetchScans";
import { stubReverseDnsAsResolvingNothing } from "../../TestingUtils/StubReverseDns";

/*
 * The probe's half of incremental discovery results (OneUptime issues #3598
 * and #3599).
 *
 * A sweep used to hold every host it found in memory until the whole range was
 * covered. On the reported 15,360-address scan that meant: "0 of 15360" in the
 * product for as long as the sweep ran; a sweep abandoned at the deadline
 * reporting nothing at all despite having confirmed hundreds of devices; and
 * an auto-import worker with nothing to import from, because the results it
 * reads only exist once a scan has reported.
 *
 * The probe now posts a cumulative partial result as it goes. Two properties
 * make that safe to do from inside a sweep, and both are pinned here:
 *
 *   - it never BLOCKS the sweep (the sweep runs inside a deadline race, so
 *     time spent uploading is time charged against the sweep), and
 *   - it never FAILS the sweep (a partial is a convenience; the final upload
 *     is the one that has to land).
 */

const scanId: ObjectID = ObjectID.generate();

const RESULT_URL: URL = URL.fromString(
  "https://oneuptime.example.com/probe-ingest/probe/discovery-scan/result",
);

function makeScan(overrides?: JSONObject): NetworkDeviceDiscoveryScan {
  return {
    id: scanId,
    cidr: "10.0.0.0/24",
    snmpVersion: "V2c",
    snmpCommunityString: "public",
    snmpPort: 161,
    ...overrides,
  } as unknown as NetworkDeviceDiscoveryScan;
}

function makeProgress(
  overrides: Partial<SubnetScanProgress> = {},
): SubnetScanProgress {
  return {
    sweptHostCount: 512,
    totalHostCount: 15360,
    discoveredHosts: [
      { ipAddress: "10.0.0.5", sysName: "sw1", snmpReachable: true },
      { ipAddress: "10.0.0.9", snmpReachable: false },
    ],
    snmpResponderCount: 1,
    respondedToPingCount: 2,
    isIcmpOnlySweep: false,
    ...overrides,
  };
}

function makeScanResult(
  overrides?: Partial<SubnetScanResult>,
): SubnetScanResult {
  return {
    discoveredHosts: [
      { ipAddress: "10.0.0.5", sysName: "sw1", snmpReachable: true },
    ],
    scannedHostCount: 254,
    scannedPorts: [161],
    responderCountByConfigId: { legacy: 1 },
    respondedToPingCount: 12,
    ...overrides,
  } as SubnetScanResult;
}

/*
 * The bodies of every POST the probe made, in order.
 *
 * Typed structurally rather than as a jest spy: the spy's own generic type is
 * unwieldy here (API.fetch is generic over its response model) and nothing in
 * this file needs more than the recorded calls.
 */
type CallRecorder = { mock: { calls: Array<Array<unknown>> } };

function postedBodies(fetchSpy: unknown): Array<JSONObject> {
  return (fetchSpy as CallRecorder).mock.calls.map(
    (call: Array<unknown>): JSONObject => {
      return (call[0] as { data: JSONObject }).data;
    },
  );
}

function partialBodies(fetchSpy: unknown): Array<JSONObject> {
  return postedBodies(fetchSpy).filter((body: JSONObject) => {
    return body["isPartial"] === true;
  });
}

stubReverseDnsAsResolvingNothing();

describe("buildScanProgressMessage", () => {
  /*
   * The sentence lands in the scan's statusMessage while it is still running,
   * so it is what an operator reads on a scan that will not finish for another
   * twenty minutes. Its one job the final summary does not have: to say that
   * the numbers beside it are a running total.
   */
  test("says the numbers are a running total, and names both ends of it", () => {
    const message: string = buildScanProgressMessage(
      makeProgress({ sweptHostCount: 1024, totalHostCount: 15360 }),
    );

    expect(message).toContain("Scan in progress");
    expect(message).toContain("1,024 of 15,360 addresses swept so far");
    expect(message).toContain("update as the sweep continues");
  });

  test("reports both answer counts on an SNMP sweep", () => {
    const message: string = buildScanProgressMessage(
      makeProgress({ respondedToPingCount: 7, snmpResponderCount: 3 }),
    );

    expect(message).toContain("7 answered ICMP ping");
    expect(message).toContain("3 answered SNMP");
  });

  /*
   * The same rule the final summary follows: an SNMP count on a scan that
   * asked nothing about SNMP is a finding about a question nobody put.
   */
  test("an ICMP-only sweep is never described as having asked for SNMP", () => {
    const message: string = buildScanProgressMessage(
      makeProgress({
        isIcmpOnlySweep: true,
        snmpResponderCount: 0,
        respondedToPingCount: 12,
      }),
    );

    expect(message).toContain("12 answered ICMP ping");
    expect(message).toContain("Scan method is ICMP, so no SNMP");
    expect(message).not.toContain("answered SNMP");
  });

  /*
   * A count over an unknown subset of the range is not a count, so it is
   * omitted rather than shown as zero — which would read as "nothing on this
   * subnet answers ping".
   */
  test("omits the ICMP tally once the pre-sweep has broken", () => {
    const message: string = buildScanProgressMessage(
      makeProgress({ respondedToPingCount: undefined }),
    );

    expect(message).toContain("ICMP pre-sweep is unavailable");
    expect(message).not.toContain("answered ICMP ping");
  });

  // statusMessage is a varchar(500); the probe keeps itself inside it.
  test("fits the statusMessage column", () => {
    const message: string = buildScanProgressMessage(
      makeProgress({
        sweptHostCount: 32768,
        totalHostCount: 32768,
        respondedToPingCount: undefined,
      }),
    );

    expect(message.length).toBeLessThanOrEqual(500);
  });
});

describe("ScanProgressReporter", () => {
  // eslint-disable-next-line @typescript-eslint/typedef
  let fetchSpy = jest.spyOn(API, "fetch");

  beforeEach(() => {
    fetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue({ data: [] } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function makeReporter(intervalInMs: number = 0): ScanProgressReporter {
    return new ScanProgressReporter({
      scanId: scanId.toString(),
      resultUrl: RESULT_URL,
      intervalInMs: intervalInMs,
    });
  }

  test("posts the running result to the same result endpoint, flagged partial", async () => {
    const reporter: ScanProgressReporter = makeReporter();

    reporter.report(makeProgress());
    await reporter.settle();

    expect(fetchSpy).toHaveBeenCalledTimes(1);

    const call: { url: URL; data: JSONObject } = fetchSpy.mock
      .calls[0]![0] as unknown as { url: URL; data: JSONObject };

    expect(call.url.toString()).toBe(RESULT_URL.toString());
    /*
     * The flag is what stops the server reading this as a finished run: it
     * keeps the scan In Progress and leaves completedAt and the recurrence
     * schedule alone.
     */
    expect(call.data["isPartial"]).toBe(true);
    expect(call.data["success"]).toBe(true);
    expect(call.data["scanId"]).toBe(scanId.toString());
  });

  test("uploads the hosts found so far and the addresses swept so far", async () => {
    const reporter: ScanProgressReporter = makeReporter();

    reporter.report(
      makeProgress({ sweptHostCount: 2048, totalHostCount: 15360 }),
    );
    await reporter.settle();

    const body: JSONObject = postedBodies(fetchSpy)[0]!;

    expect(body["discoveredDevices"]).toHaveLength(2);
    /*
     * Swept so far, NOT the size of the range: the message beside it says
     * which of the two the number is, and the scans list renders the two
     * together.
     */
    expect(body["scannedHostCount"]).toBe(2048);
    expect(String(body["statusMessage"])).toContain(
      "2,048 of 15,360 addresses swept so far",
    );
  });

  test("carries the probe's own credentials, like every other ingest call", async () => {
    const reporter: ScanProgressReporter = makeReporter();

    reporter.report(makeProgress());
    await reporter.settle();

    const body: JSONObject = postedBodies(fetchSpy)[0]!;

    expect(body["probeKey"]).toBe("test-probe-key");
    expect(body["probeId"]).toBe("11111111-2222-3333-4444-555555555555");
  });

  describe("throttling", () => {
    test("uploads the first snapshot immediately and throttles following updates", async () => {
      // A one-minute interval, and no time passes inside this test.
      const reporter: ScanProgressReporter = makeReporter(60_000);

      reporter.report(makeProgress());
      reporter.report(makeProgress({ sweptHostCount: 1024 }));
      await reporter.settle();

      expect(fetchSpy).toHaveBeenCalledTimes(1);
    });

    test("uploads again once the interval has passed", async () => {
      // eslint-disable-next-line @typescript-eslint/typedef
      const nowSpy = jest.spyOn(Date, "now");
      nowSpy.mockReturnValue(1_000_000);

      const reporter: ScanProgressReporter = makeReporter(30_000);

      // First snapshot is sent immediately so the operator sees activity.
      reporter.report(makeProgress());
      await reporter.settle();
      expect(fetchSpy).toHaveBeenCalledTimes(1);

      nowSpy.mockReturnValue(1_000_000 + 30_000);
      reporter.report(makeProgress({ sweptHostCount: 1024 }));
      await reporter.settle();
      expect(fetchSpy).toHaveBeenCalledTimes(2);

      // And immediately after, it is throttled again.
      reporter.report(makeProgress({ sweptHostCount: 1536 }));
      await reporter.settle();
      expect(fetchSpy).toHaveBeenCalledTimes(2);
    });

    /*
     * A slow server must not build a backlog of stale uploads: the second
     * report is DROPPED rather than queued, because the next one carries a
     * superset of it anyway.
     */
    test("drops a report that arrives while an upload is still in flight", async () => {
      let releaseUpload: (value: unknown) => void = () => {};

      fetchSpy.mockImplementation((): never => {
        return new Promise((resolve: (value: unknown) => void) => {
          releaseUpload = resolve;
        }) as never;
      });

      const reporter: ScanProgressReporter = makeReporter();

      reporter.report(makeProgress({ sweptHostCount: 512 }));
      reporter.report(makeProgress({ sweptHostCount: 1024 }));
      reporter.report(makeProgress({ sweptHostCount: 1536 }));

      expect(fetchSpy).toHaveBeenCalledTimes(1);
      expect(postedBodies(fetchSpy)[0]!["scannedHostCount"]).toBe(512);

      releaseUpload({ data: [] });
      await reporter.settle();
    });
  });

  describe("it can never break the sweep", () => {
    test("report() returns without waiting for the network", async () => {
      let releaseUpload: (value: unknown) => void = () => {};

      fetchSpy.mockImplementation((): never => {
        return new Promise((resolve: (value: unknown) => void) => {
          releaseUpload = resolve;
        }) as never;
      });

      const reporter: ScanProgressReporter = makeReporter();

      const returnedSynchronously: boolean = ((): boolean => {
        reporter.report(makeProgress());
        return true;
      })();

      /*
       * The upload is still open — report() did not await it. That is the
       * property: the sweep runs inside a deadline race, so an upload that
       * blocked would spend the sweep's own budget.
       */
      expect(returnedSynchronously).toBe(true);
      expect(fetchSpy).toHaveBeenCalledTimes(1);

      releaseUpload({ data: [] });
      await reporter.settle();
    });

    test("a rejected upload is swallowed, not thrown at the sweep", async () => {
      fetchSpy.mockRejectedValue(new Error("connect ECONNREFUSED") as never);

      const reporter: ScanProgressReporter = makeReporter();

      reporter.report(makeProgress());

      await expect(reporter.settle()).resolves.toBeUndefined();
    });

    /*
     * API.fetch RETURNS a 4xx/5xx rather than throwing, so this path is not
     * covered by the rejection case above.
     */
    test("a rejected-by-the-server upload is swallowed too", async () => {
      fetchSpy.mockResolvedValue(
        new HTTPErrorResponse(
          400,
          { message: "Discovery scan not found" },
          {},
        ) as never,
      );

      const reporter: ScanProgressReporter = makeReporter();

      reporter.report(makeProgress());

      await expect(reporter.settle()).resolves.toBeUndefined();
    });

    test("settle() is safe when nothing has ever been reported", async () => {
      const reporter: ScanProgressReporter = makeReporter();

      await expect(reporter.settle()).resolves.toBeUndefined();
      expect(fetchSpy).not.toHaveBeenCalled();
    });
  });

  /*
   * A report carries the hosts only when the server does not have them yet
   * (OneUptime issue #12375).
   *
   * Each report used to carry every host the sweep had found so far, and the
   * server wrote that list over the scan's own and sent the scan back to auto
   * import. A sweep of a sparse range finds its hosts in a few reports and
   * nothing in the rest, so most reports re-sent, re-wrote and re-evaluated
   * a list nothing had changed. A report without the list is progress alone,
   * which the server has always taken as leaving its hosts where they are.
   */
  describe("hosts go only when the server does not have them yet (#12375)", () => {
    async function reportAndSettle(
      reporter: ScanProgressReporter,
      progress: SubnetScanProgress,
    ): Promise<void> {
      reporter.report(progress);
      await reporter.settle();
    }

    function bodyAt(index: number): JSONObject {
      return postedBodies(fetchSpy)[index]!;
    }

    const grownHosts: SubnetScanProgress["discoveredHosts"] = [
      { ipAddress: "10.0.0.5", sysName: "sw1", snmpReachable: true },
      { ipAddress: "10.0.0.7", snmpReachable: false },
      { ipAddress: "10.0.0.9", snmpReachable: false },
    ];

    test("a report that found nothing new since the last list is progress alone", async () => {
      const reporter: ScanProgressReporter = makeReporter();

      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 512 }));
      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 1024 }));

      // Still sent: it is how the scan shows it is moving, and alive.
      expect(fetchSpy).toHaveBeenCalledTimes(2);
      expect(bodyAt(0)["discoveredDevices"]).toHaveLength(2);

      const progressAlone: JSONObject = bodyAt(1);

      /*
       * No key at all, not an empty list: the server stores an empty list
       * over the hosts it holds.
       */
      expect(progressAlone).not.toHaveProperty("discoveredDevices");
      expect(progressAlone["isPartial"]).toBe(true);
      expect(progressAlone["success"]).toBe(true);
      expect(progressAlone["scanId"]).toBe(scanId.toString());
      expect(progressAlone["scannedHostCount"]).toBe(1024);
      expect(String(progressAlone["statusMessage"])).toContain(
        "1,024 of 15,360 addresses swept so far",
      );
    });

    test("a new host sends the whole list, which the server writes over the one it holds", async () => {
      const reporter: ScanProgressReporter = makeReporter();

      await reportAndSettle(reporter, makeProgress());
      await reportAndSettle(
        reporter,
        makeProgress({ sweptHostCount: 1024, discoveredHosts: grownHosts }),
      );

      expect(bodyAt(1)["discoveredDevices"]).toEqual(grownHosts);
    });

    test("a known host the sweep has learned more about sends the list again", async () => {
      const reporter: ScanProgressReporter = makeReporter();
      const learned: SubnetScanProgress["discoveredHosts"] = [
        {
          ipAddress: "10.0.0.5",
          sysName: "sw1",
          snmpReachable: true,
          scannedMacAddress: "00:1b:21:3a:4f:9c",
        },
        { ipAddress: "10.0.0.9", snmpReachable: false },
      ];

      await reportAndSettle(reporter, makeProgress());
      await reportAndSettle(
        reporter,
        makeProgress({ sweptHostCount: 1024, discoveredHosts: learned }),
      );

      expect(bodyAt(1)["discoveredDevices"]).toEqual(learned);
    });

    test("a host gone from the list sends the list again", async () => {
      const reporter: ScanProgressReporter = makeReporter();
      const fewer: SubnetScanProgress["discoveredHosts"] = [
        { ipAddress: "10.0.0.5", sysName: "sw1", snmpReachable: true },
      ];

      await reportAndSettle(reporter, makeProgress());
      await reportAndSettle(
        reporter,
        makeProgress({ sweptHostCount: 1024, discoveredHosts: fewer }),
      );

      expect(bodyAt(1)["discoveredDevices"]).toEqual(fewer);
    });

    // Each snapshot is a copy (SubnetScanProgress), never the last one's array.
    test("the same hosts in a fresh snapshot are the list the server has", async () => {
      const reporter: ScanProgressReporter = makeReporter();

      await reportAndSettle(reporter, makeProgress());
      await reportAndSettle(
        reporter,
        makeProgress({
          sweptHostCount: 1024,
          discoveredHosts: JSON.parse(
            JSON.stringify(makeProgress().discoveredHosts),
          ),
        }),
      );

      expect(bodyAt(1)).not.toHaveProperty("discoveredDevices");
    });

    /*
     * A sweep's first word on hosts, even "none so far", is what replaces
     * the previous run's on the row.
     */
    test("a sweep's first report carries its list even when it has found nothing", async () => {
      const reporter: ScanProgressReporter = makeReporter();
      const nothingYet: Partial<SubnetScanProgress> = {
        discoveredHosts: [],
        snmpResponderCount: 0,
        respondedToPingCount: 0,
      };

      await reportAndSettle(reporter, makeProgress(nothingYet));
      await reportAndSettle(
        reporter,
        makeProgress({ ...nothingYet, sweptHostCount: 1024 }),
      );

      expect(bodyAt(0)["discoveredDevices"]).toEqual([]);
      expect(bodyAt(1)).not.toHaveProperty("discoveredDevices");
    });

    test("each run of a scan starts over, so its first report carries the list", async () => {
      const firstRun: ScanProgressReporter = makeReporter();

      await reportAndSettle(firstRun, makeProgress());
      await firstRun.close();

      const secondRun: ScanProgressReporter = makeReporter();

      await reportAndSettle(secondRun, makeProgress());

      expect(bodyAt(1)["discoveredDevices"]).toHaveLength(2);
    });

    test("a list the server refused goes again with the next report", async () => {
      fetchSpy.mockResolvedValueOnce(
        new HTTPErrorResponse(500, { message: "Server error" }, {}) as never,
      );

      const reporter: ScanProgressReporter = makeReporter();

      await reportAndSettle(reporter, makeProgress());
      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 1024 }));
      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 1536 }));

      expect(bodyAt(0)["discoveredDevices"]).toHaveLength(2);
      expect(bodyAt(1)["discoveredDevices"]).toHaveLength(2);
      expect(bodyAt(2)).not.toHaveProperty("discoveredDevices");
    });

    test("a list that never reached the server goes again with the next report", async () => {
      fetchSpy.mockRejectedValueOnce(new Error("socket hang up") as never);

      const reporter: ScanProgressReporter = makeReporter();

      await reportAndSettle(reporter, makeProgress());
      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 1024 }));
      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 1536 }));

      expect(bodyAt(0)["discoveredDevices"]).toHaveLength(2);
      expect(bodyAt(1)["discoveredDevices"]).toHaveLength(2);
      expect(bodyAt(2)).not.toHaveProperty("discoveredDevices");
    });

    test("a refused report of progress alone leaves the list the server took standing", async () => {
      const reporter: ScanProgressReporter = makeReporter();

      await reportAndSettle(reporter, makeProgress());

      fetchSpy.mockResolvedValueOnce(
        new HTTPErrorResponse(500, { message: "Server error" }, {}) as never,
      );

      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 1024 }));
      await reportAndSettle(reporter, makeProgress({ sweptHostCount: 1536 }));

      expect(bodyAt(1)).not.toHaveProperty("discoveredDevices");
      expect(bodyAt(2)).not.toHaveProperty("discoveredDevices");
      expect(bodyAt(2)["scannedHostCount"]).toBe(1536);
    });

    /*
     * A report that arrives while an upload is in flight waits for it, and
     * is held to what the server answered for when it goes.
     */
    test("a report held behind an upload in flight is compared with what that upload delivered", async () => {
      let releaseUpload: (value: unknown) => void = () => {};

      fetchSpy.mockImplementationOnce((): never => {
        return new Promise((resolve: (value: unknown) => void) => {
          releaseUpload = resolve;
        }) as never;
      });

      const reporter: ScanProgressReporter = makeReporter();

      reporter.report(makeProgress());
      reporter.report(
        makeProgress({ sweptHostCount: 1024, discoveredHosts: grownHosts }),
      );

      releaseUpload({ data: [] });
      await reporter.settle();
      await reporter.close(true);

      expect(fetchSpy).toHaveBeenCalledTimes(2);
      expect(bodyAt(0)["discoveredDevices"]).toHaveLength(2);
      expect(bodyAt(1)["discoveredDevices"]).toEqual(grownHosts);
    });

    /*
     * The case the issue is about: a sweep of a sparse /20 that reports
     * every 30 seconds for 15 minutes and finds hosts in 3 of its 30
     * reports, 40 at a time.
     */
    test("a sparse sweep sends its hosts with the 3 reports that found some, not with all 30", async () => {
      const reporter: ScanProgressReporter = makeReporter();
      const found: SubnetScanProgress["discoveredHosts"] = [];
      const reportsThatFindHosts: Array<number> = [0, 11, 23];
      let hostsBefore: number = 0;
      let bytesBefore: number = 0;

      for (let report: number = 0; report < 30; report++) {
        if (reportsThatFindHosts.includes(report)) {
          // In address order, as the sweep goes: 10.0.0.x, 10.0.5.x, 10.0.11.x.
          const thirdOctet: number = Math.floor(report / 2);

          for (let lastOctet: number = 1; lastOctet <= 40; lastOctet++) {
            found.push(
              lastOctet % 4 === 0
                ? {
                    ipAddress: `10.0.${thirdOctet}.${lastOctet}`,
                    sysName: `edge-sw-${thirdOctet}-${lastOctet}`,
                    sysDescr:
                      "Cisco IOS Software, C2960X Software (C2960X-UNIVERSALK9-M), Version 15.2(7)E8",
                    snmpReachable: true,
                  }
                : {
                    ipAddress: `10.0.${thirdOctet}.${lastOctet}`,
                    snmpReachable: false,
                  },
            );
          }
        }

        const progress: SubnetScanProgress = makeProgress({
          sweptHostCount: Math.min(4096, (report + 1) * 137),
          totalHostCount: 4096,
          discoveredHosts: found.map(
            (host: SubnetScanProgress["discoveredHosts"][number]) => {
              return { ...host };
            },
          ),
        });

        // What the report carried before: every host found so far.
        hostsBefore += progress.discoveredHosts.length;
        bytesBefore += JSON.stringify(progress.discoveredHosts).length;

        await reportAndSettle(reporter, progress);
      }

      const bodies: Array<JSONObject> = postedBodies(fetchSpy);

      // Every report still lands, with how far the sweep has got.
      expect(bodies).toHaveLength(30);
      expect(bodies[29]!["scannedHostCount"]).toBe(4096);

      const lists: Array<Array<JSONObject>> = bodies
        .filter((body: JSONObject) => {
          return body["discoveredDevices"] !== undefined;
        })
        .map((body: JSONObject) => {
          return body["discoveredDevices"] as Array<JSONObject>;
        });

      expect(
        lists.map((list: Array<JSONObject>) => {
          return list.length;
        }),
      ).toEqual([40, 80, 120]);

      const hostsAfter: number = lists.reduce(
        (sum: number, list: Array<JSONObject>) => {
          return sum + list.length;
        },
        0,
      );
      const bytesAfter: number = lists.reduce(
        (sum: number, list: Array<JSONObject>) => {
          return sum + JSON.stringify(list).length;
        },
        0,
      );

      // 11 reports of 40, 12 of 80 and 7 of 120, against 40 + 80 + 120.
      expect(hostsBefore).toBe(2240);
      expect(hostsAfter).toBe(240);
      expect(bytesAfter).toBeLessThan(bytesBefore / 9);
    });
  });
});

describe("runScan — the sweep reports progress and then its result", () => {
  // eslint-disable-next-line @typescript-eslint/typedef
  let fetchSpy = jest.spyOn(API, "fetch");
  // eslint-disable-next-line @typescript-eslint/typedef
  let scanSpy = jest.spyOn(SubnetScanner, "scan");

  beforeEach(() => {
    fetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue({ data: [] } as never);
    scanSpy = jest
      .spyOn(SubnetScanner, "scan")
      .mockResolvedValue(makeScanResult() as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("hands the sweep a progress callback", async () => {
    await runScan(makeScan());

    const config: SubnetScanConfig = scanSpy.mock
      .calls[0]![0] as SubnetScanConfig;

    expect(typeof config.onProgress).toBe("function");
  });

  test("a progress report from the sweep reaches the ingest endpoint", async () => {
    /*
     * Time is moved forward between the reporter's construction and the
     * report, because the reporter starts its clock when the scan is claimed —
     * a partial one segment later would only rewrite the emptiness the claim
     * just wrote.
     */
    // eslint-disable-next-line @typescript-eslint/typedef
    const nowSpy = jest.spyOn(Date, "now");
    let currentTime: number = 1_000_000;
    nowSpy.mockImplementation((): number => {
      return currentTime;
    });

    scanSpy.mockImplementation(
      async (config: SubnetScanConfig): Promise<SubnetScanResult> => {
        currentTime += 10 * 60 * 1000;
        await config.onProgress?.(
          makeProgress({ sweptHostCount: 4096, totalHostCount: 15360 }),
        );
        return makeScanResult();
      },
    );

    await runScan(makeScan());

    const partials: Array<JSONObject> = partialBodies(fetchSpy);

    expect(partials).toHaveLength(1);
    expect(partials[0]!["scanId"]).toBe(scanId.toString());
    expect(partials[0]!["scannedHostCount"]).toBe(4096);
    expect(partials[0]!["discoveredDevices"]).toHaveLength(2);
  });

  /*
   * Ordering matters more than it looks: a partial that landed AFTER the
   * final upload would replace a finished scan's results — reverse-DNS names
   * and all — with the snapshot that preceded them.
   */
  test("the final result is uploaded after any in-flight partial has settled", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const nowSpy = jest.spyOn(Date, "now");
    let currentTime: number = 1_000_000;
    nowSpy.mockImplementation((): number => {
      return currentTime;
    });

    const completedUploads: Array<string> = [];
    let releasePartial: (value: unknown) => void = () => {};

    fetchSpy.mockImplementation((request: unknown): never => {
      const body: JSONObject = (request as { data: JSONObject }).data;

      if (body["isPartial"] === true) {
        return new Promise((resolve: (value: unknown) => void) => {
          releasePartial = (value: unknown): void => {
            completedUploads.push("partial");
            resolve(value);
          };
        }) as never;
      }

      completedUploads.push("final");
      return Promise.resolve({ data: [] }) as never;
    });

    scanSpy.mockImplementation(
      async (config: SubnetScanConfig): Promise<SubnetScanResult> => {
        currentTime += 10 * 60 * 1000;
        await config.onProgress?.(makeProgress());
        return makeScanResult();
      },
    );

    const run: Promise<void> = runScan(makeScan());

    // The final upload cannot have happened while the partial is open.
    await Promise.resolve();
    expect(completedUploads).toEqual([]);

    releasePartial({ data: [] });
    await run;

    expect(completedUploads).toEqual(["partial", "final"]);
  });

  test("a failure report is sent after any in-flight partial has settled too", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const nowSpy = jest.spyOn(Date, "now");
    let currentTime: number = 1_000_000;
    nowSpy.mockImplementation((): number => {
      return currentTime;
    });

    const completedUploads: Array<string> = [];
    let releasePartial: (value: unknown) => void = () => {};

    fetchSpy.mockImplementation((request: unknown): never => {
      const body: JSONObject = (request as { data: JSONObject }).data;

      if (body["isPartial"] === true) {
        return new Promise((resolve: (value: unknown) => void) => {
          releasePartial = (value: unknown): void => {
            completedUploads.push("partial");
            resolve(value);
          };
        }) as never;
      }

      completedUploads.push("failure");
      return Promise.resolve({ data: [] }) as never;
    });

    scanSpy.mockImplementation(
      async (config: SubnetScanConfig): Promise<SubnetScanResult> => {
        currentTime += 10 * 60 * 1000;
        await config.onProgress?.(makeProgress());
        throw new Error("The sweep of 10.0.0.0/24 did not finish in time");
      },
    );

    const run: Promise<void> = runScan(makeScan());

    await Promise.resolve();
    expect(completedUploads).toEqual([]);

    releasePartial({ data: [] });
    await run;

    expect(completedUploads).toEqual(["partial", "failure"]);

    const failureBody: JSONObject = postedBodies(fetchSpy).filter(
      (body: JSONObject) => {
        return body["success"] === false;
      },
    )[0]!;

    expect(failureBody["isPartial"]).toBeUndefined();
  });

  test("a sweep shorter than the progress interval posts only its final result", async () => {
    await runScan(makeScan());

    /*
     * The reporter's clock starts when the scan is claimed, so a sweep that
     * finishes inside the interval never sends a partial — the final upload
     * says everything there is to say.
     */
    expect(partialBodies(fetchSpy)).toHaveLength(0);
    expect(postedBodies(fetchSpy)).toHaveLength(1);
    expect(postedBodies(fetchSpy)[0]!["success"]).toBe(true);
  });
});
