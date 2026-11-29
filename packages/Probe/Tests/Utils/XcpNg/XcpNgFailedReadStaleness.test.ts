import {
  FAKE_XAPI_PASSWORD,
  FAKE_XAPI_USERNAME,
  FakeXapiHostServer,
  FakeXapiPool,
  startFakeXapiPool,
} from "./Helpers/FakeXapiPool";
import {
  FAKE_XO_SECRET,
  FakeXenOrchestra,
  FakeXoSettings,
  READ_ONLY_TOKEN,
  startFakeXenOrchestra,
} from "./Helpers/FakeXenOrchestraServer";
import { buildXapiLab } from "./Helpers/XapiLab";
import {
  TestCertificate,
  makeTestCertificate,
} from "./Helpers/XcpNgCertificates";
import {
  POOL_PRODUCTION,
  POOL_UNNAMED,
  SCRAPE_SECONDS,
} from "./Helpers/XcpNgFixtures";
import XapiCollector, {
  XapiCollectorDependencies,
  resetXapiCollectorState,
} from "../../../Utils/XcpNg/XapiCollector";
import XenOrchestraCollector, {
  XenOrchestraCollectorDependencies,
  resetXenOrchestraCollectorState,
} from "../../../Utils/XcpNg/XenOrchestraCollector";
import { toUnixNanoText } from "../../../Utils/XcpNg/XcpNgOtlpBuilder";
import {
  XcpNgEndpoint,
  XcpNgTransportHandle,
  createXcpNgTransport,
} from "../../../Utils/XcpNg/XcpNgHttp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import XcpNgCollectionErrorCode from "Common/Types/XcpNg/XcpNgCollectionError";
import XcpNgConnectionType from "Common/Types/XcpNg/XcpNgConnectionType";
import {
  XcpNgCollectionJob,
  XcpNgCollectionReport,
} from "Common/Types/XcpNg/XcpNgProbeCollection";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";

/*
 * A FAILED READ MARKS THE CONNECTION'S SERIES STALE (#11318), against the
 * stand-ins: a Xen Orchestra over real HTTPS (Helpers/FakeXenOrchestraServer)
 * and a three-host pool's XAPI (Helpers/FakeXapiPool), each failing the way
 * a read fails in the field.
 *
 * The XCP-ng Agent's prometheus receiver takes a scrape that fails for an
 * empty one: every series it tracks for staleness - those served without a
 * timestamp of their own (honor_timestamps) - is gone, and it sends a stale
 * marker for each (flags 1, no value), once. The probe sent nothing for a
 * failed read, so the last good values stood: the pool's xcp_pool_connected
 * read 1 for a pool nobody could read. Now a failed read sends those markers,
 * for the very series its last good read sent - same resource, same labels -
 * at the moment it began; a read that fails again sends nothing more; and the
 * next good read sends them with their values again.
 */

/*
 * When the reads are made. Xen Orchestra's samples carry the RRD minute they
 * belong to (SCRAPE_SECONDS[1]); its good read is made half a minute after
 * it, so a series stamped with the read's own moment is one served without
 * a timestamp. The XAPI stand-in answers for the lab's second, as its own
 * suite reads it.
 */
const XO_GOOD_READ_MS: number = SCRAPE_SECONDS[1] * 1000 + 30_000;
const XAPI_GOOD_READ_MS: number = SCRAPE_SECONDS[1] * 1000;

// A failed read a minute after the good one, and the read after that.
const AFTER_GOOD_READ_MS: number = 60_000;
const AFTER_FAILED_READ_MS: number = 120_000;

// The series Xen Orchestra and the XAPI mapping serve without a timestamp.
const UNTIMED_SERIES: string = "xcp_pool_connected";

interface Datapoint {
  resource: Array<JSONObject>;
  metric: string;
  kind: "gauge" | "sum";
  datapoint: JSONObject;
}

// Every datapoint of a read, with its resource's attributes and its metric.
function datapointsOf(
  resourceMetrics: JSONArray | undefined,
): Array<Datapoint> {
  const found: Array<Datapoint> = [];

  for (const entry of (resourceMetrics || []) as Array<JSONObject>) {
    const resource: Array<JSONObject> = (entry["resource"] as JSONObject)[
      "attributes"
    ] as Array<JSONObject>;

    for (const scope of entry["scopeMetrics"] as Array<JSONObject>) {
      for (const metric of scope["metrics"] as Array<JSONObject>) {
        for (const kind of ["gauge", "sum"] as const) {
          const body: JSONObject | undefined = metric[kind] as
            | JSONObject
            | undefined;

          for (const datapoint of (body?.["dataPoints"] ||
            []) as Array<JSONObject>) {
            found.push({
              resource: resource,
              metric: String(metric["name"]),
              kind: kind,
              datapoint: datapoint,
            });
          }
        }
      }
    }
  }

  return found;
}

function poolIdOf(resource: Array<JSONObject>): string {
  return String(
    (
      resource.find((attribute: JSONObject): boolean => {
        return attribute["key"] === "xcp_ng.pool.id";
      })?.["value"] as JSONObject | undefined
    )?.["stringValue"],
  );
}

/*
 * The markers a failed read must send after `good`: for every series `good`
 * served without a timestamp - xcp_pool_connected, of each pool - the same
 * resource and labels, flags 1, no value, at the failed read's moment.
 */
function expectedMarkersAfter(
  good: XcpNgCollectionReport,
  failedReadMs: number,
): Array<Datapoint> {
  return datapointsOf(good.resourceMetrics)
    .filter((point: Datapoint): boolean => {
      return point.metric === UNTIMED_SERIES;
    })
    .map((point: Datapoint): Datapoint => {
      const marker: JSONObject = {};

      if (point.datapoint["attributes"]) {
        marker["attributes"] = point.datapoint["attributes"];
      }

      marker["timeUnixNano"] = toUnixNanoText(failedReadMs);
      marker["flags"] = 1;

      return { ...point, datapoint: marker };
    });
}

function byPool(left: Datapoint, right: Datapoint): number {
  return poolIdOf(left.resource) < poolIdOf(right.resource) ? -1 : 1;
}

// A failed read's report: every datapoint a marker, of what `good` sent untimed.
function expectMarkersOf(data: {
  failed: XcpNgCollectionReport;
  failedReadMs: number;
  good: XcpNgCollectionReport;
  pools: Array<string>;
}): void {
  const markers: Array<Datapoint> = datapointsOf(data.failed.resourceMetrics);
  const expected: Array<Datapoint> = expectedMarkersAfter(
    data.good,
    data.failedReadMs,
  );

  // What the receiver tracks for staleness: xcp_pool_connected, of each pool.
  expect(
    expected
      .map((point: Datapoint): string => {
        return `${point.metric} ${poolIdOf(point.resource)}`;
      })
      .sort(),
  ).toEqual(
    data.pools
      .map((poolId: string): string => {
        return `${UNTIMED_SERIES} ${poolId}`;
      })
      .sort(),
  );

  expect([...markers].sort(byPool)).toEqual([...expected].sort(byPool));

  // No value at all: a failed read reads nothing.
  for (const point of markers) {
    expect(point.datapoint["asDouble"]).toBeUndefined();
    expect(point.datapoint["asInt"]).toBeUndefined();
  }
}

/*
 * ---------------------------------------------------------------------
 * Through a Xen Orchestra (#10996).
 * ---------------------------------------------------------------------
 */

const XO_CERTIFICATE: TestCertificate = makeTestCertificate("xo-server");
const ANOTHER_CERTIFICATE: TestCertificate = makeTestCertificate("xo-server");
const XO_HOST: string = "xo.example.test";

let xo: FakeXenOrchestra;
const XO_DEFAULTS: FakeXoSettings = {} as FakeXoSettings;

function xoDependencies(
  nowMs: number,
  overrides?: Partial<XenOrchestraCollectorDependencies> | undefined,
): XenOrchestraCollectorDependencies {
  return {
    resolve: async (): Promise<Array<string>> => {
      return ["127.0.0.1"];
    },
    createTransport: (data: {
      endpoint: XcpNgEndpoint;
      pinnedAddresses: Array<string>;
      trustedFingerprint: string | null;
    }): XcpNgTransportHandle => {
      return createXcpNgTransport({ ...data, requestTimeoutInMs: 5000 });
    },
    now: (): Date => {
      return new Date(nowMs);
    },
    scopeVersion: "test",
    ...(overrides || {}),
  };
}

function xoJob(overrides?: Partial<XcpNgCollectionJob>): XcpNgCollectionJob {
  return {
    xcpNgConnectionId: "11318000-0000-4000-8000-0000000000a1",
    connectionName: "Paris Xen Orchestra",
    connectionType: XcpNgConnectionType.XenOrchestra,
    address: `https://${XO_HOST}:${xo.port}`,
    trustedCertificateFingerprint: XO_CERTIFICATE.fingerprint256,
    collectionIntervalInMinutes: 1,
    settingsVersion: 1,
    openMetricsSecret: FAKE_XO_SECRET,
    apiToken: READ_ONLY_TOKEN.id,
    ...(overrides || {}),
  };
}

// A good read of the Xen Orchestra, at the good read's moment.
async function goodXoRead(): Promise<XcpNgCollectionReport> {
  const good: XcpNgCollectionReport = await XenOrchestraCollector.collect(
    xoJob(),
    xoDependencies(XO_GOOD_READ_MS),
  );

  expect(good.status).toBe("Succeeded");

  return good;
}

interface XoFailure {
  name: string;
  codes: Array<XcpNgCollectionErrorCode>;
  // Makes the read fail: the job it reads with, the stand-in as it answers.
  job?: Partial<XcpNgCollectionJob> | undefined;
  settings?: Partial<FakeXoSettings> | undefined;
  dependencies?: Partial<XenOrchestraCollectorDependencies> | undefined;
}

const XO_FAILURES: Array<XoFailure> = [
  {
    name: "Xen Orchestra unreachable: nothing answers at its address",
    codes: [
      XcpNgCollectionErrorCode.ConnectionRefused,
      XcpNgCollectionErrorCode.ConnectionFailed,
    ],
    job: { address: `https://${XO_HOST}:1` },
  },
  {
    name: "the OpenMetrics secret refused",
    codes: [XcpNgCollectionErrorCode.WrongSecret],
    job: { openMetricsSecret: "not-the-secret" },
  },
  {
    name: "no OpenMetrics secret saved",
    codes: [XcpNgCollectionErrorCode.WrongSecret],
    job: { openMetricsSecret: undefined },
  },
  {
    name: "a certificate that changed since it was trusted",
    codes: [XcpNgCollectionErrorCode.CertificateChanged],
    job: { trustedCertificateFingerprint: ANOTHER_CERTIFICATE.fingerprint256 },
  },
  {
    name: "a certificate nobody trusted",
    codes: [XcpNgCollectionErrorCode.UntrustedCertificate],
    job: { trustedCertificateFingerprint: undefined },
  },
  {
    name: "the plugin not loaded",
    codes: [XcpNgCollectionErrorCode.PluginNotLoaded],
    settings: { plugin: "off" },
  },
  {
    name: "Xen Orchestra connected to no pool",
    codes: [XcpNgCollectionErrorCode.NoPools],
    settings: { noPools: true },
  },
  {
    name: "a web page that is not Xen Orchestra's plugin",
    codes: [XcpNgCollectionErrorCode.NotXenOrchestra],
    settings: { notXenOrchestra: true },
  },
  {
    name: "an address that is not one",
    codes: [XcpNgCollectionErrorCode.InvalidAddress],
    job: { address: `https://${XO_HOST}/somewhere/else` },
  },
  {
    name: "a read larger than one upload takes",
    codes: [XcpNgCollectionErrorCode.PayloadTooLarge],
    dependencies: { maxPayloadBytes: 1000 },
  },
];

/*
 * A good read, then the read failing as `failure` makes it fail: its
 * markers, and none on the read that fails after it.
 */
async function failsAfterAGoodXoRead(failure: XoFailure): Promise<void> {
  const good: XcpNgCollectionReport = await goodXoRead();

  Object.assign(xo.settings, failure.settings || {});

  const failed: XcpNgCollectionReport = await XenOrchestraCollector.collect(
    xoJob(failure.job),
    xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS, failure.dependencies),
  );

  expect(failed.status).toBe("Failed");
  expect(failure.codes).toContain(failed.errorCode);
  expectMarkersOf({
    failed: failed,
    failedReadMs: XO_GOOD_READ_MS + AFTER_GOOD_READ_MS,
    good: good,
    pools: [POOL_PRODUCTION, POOL_UNNAMED],
  });

  // The receiver marks a series once: failing again sends nothing more.
  const again: XcpNgCollectionReport = await XenOrchestraCollector.collect(
    xoJob(failure.job),
    xoDependencies(
      XO_GOOD_READ_MS + AFTER_FAILED_READ_MS,
      failure.dependencies,
    ),
  );

  expect(again.status).toBe("Failed");
  expect(again.resourceMetrics).toBeUndefined();
}

describe("a failed read of a Xen Orchestra", () => {
  beforeAll(async () => {
    xo = await startFakeXenOrchestra({ certificate: XO_CERTIFICATE });
    Object.assign(XO_DEFAULTS, JSON.parse(JSON.stringify(xo.settings)));
  });

  afterAll(async () => {
    await xo.close();
  });

  beforeEach(() => {
    resetXenOrchestraCollectorState();
    xo.requests.length = 0;
    Object.assign(xo.settings, JSON.parse(JSON.stringify(XO_DEFAULTS)));
  });

  it.each(XO_FAILURES)(
    "marks every series the last good read sent untimed stale, once: $name",
    async (failure: XoFailure) => {
      await failsAfterAGoodXoRead(failure);
    },
  );

  it("names the series by the address they were read at, as the good read's resources do", async () => {
    const good: XcpNgCollectionReport = await goodXoRead();
    const failed: XcpNgCollectionReport = await XenOrchestraCollector.collect(
      // Read at another address now, which nothing answers.
      xoJob({ address: "https://xo-new.example.test:1" }),
      xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    for (const point of datapointsOf(failed.resourceMetrics)) {
      expect(point.resource).toContainEqual({
        key: "server.address",
        value: { stringValue: XO_HOST },
      });
      expect(point.resource).toContainEqual({
        key: "server.port",
        value: { stringValue: String(xo.port) },
      });
    }

    expect(datapointsOf(failed.resourceMetrics)).toHaveLength(2);
    expect(good.status).toBe("Succeeded");
  });

  it("leaves the series that carry their own time to it, as the receiver does: only xcp_pool_connected is marked", async () => {
    const good: XcpNgCollectionReport = await goodXoRead();
    const failed: XcpNgCollectionReport = await XenOrchestraCollector.collect(
      xoJob({ openMetricsSecret: "not-the-secret" }),
      xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    const served: Set<string> = new Set(
      datapointsOf(good.resourceMetrics).map((point: Datapoint): string => {
        return point.metric;
      }),
    );

    // The good read served dozens of series; the markers end one of them.
    expect(served.size).toBeGreaterThan(40);

    // The one it served without a timestamp: stamped with the read's moment.
    expect(
      Array.from(
        new Set(
          datapointsOf(good.resourceMetrics)
            .filter((point: Datapoint): boolean => {
              return (
                point.datapoint["timeUnixNano"] ===
                toUnixNanoText(XO_GOOD_READ_MS)
              );
            })
            .map((point: Datapoint): string => {
              return point.metric;
            }),
        ),
      ),
    ).toEqual([UNTIMED_SERIES]);
    expect(
      Array.from(
        new Set(
          datapointsOf(failed.resourceMetrics).map(
            (point: Datapoint): string => {
              return point.metric;
            },
          ),
        ),
      ),
    ).toEqual([UNTIMED_SERIES]);
  });

  it("sends the series with their values again on the next good read, and no marker", async () => {
    await goodXoRead();

    await XenOrchestraCollector.collect(
      xoJob({ openMetricsSecret: "not-the-secret" }),
      xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    const next: XcpNgCollectionReport = await XenOrchestraCollector.collect(
      xoJob(),
      xoDependencies(XO_GOOD_READ_MS + AFTER_FAILED_READ_MS),
    );

    expect(next.status).toBe("Succeeded");

    const points: Array<Datapoint> = datapointsOf(next.resourceMetrics);
    const connected: Array<Datapoint> = points.filter(
      (point: Datapoint): boolean => {
        return point.metric === UNTIMED_SERIES;
      },
    );

    expect(connected.map(byPoolId).sort()).toEqual(
      [POOL_PRODUCTION, POOL_UNNAMED].sort(),
    );

    for (const point of connected) {
      expect(point.datapoint["asDouble"]).toBe(1);
      expect(point.datapoint["timeUnixNano"]).toBe(
        toUnixNanoText(XO_GOOD_READ_MS + AFTER_FAILED_READ_MS),
      );
    }

    expect(
      points.filter((point: Datapoint): boolean => {
        return point.datapoint["flags"] !== undefined;
      }),
    ).toEqual([]);
  });

  it("marks again after a good read that came between", async () => {
    await goodXoRead();
    await XenOrchestraCollector.collect(
      xoJob({ openMetricsSecret: "not-the-secret" }),
      xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );
    const resumed: XcpNgCollectionReport = await XenOrchestraCollector.collect(
      xoJob(),
      xoDependencies(XO_GOOD_READ_MS + AFTER_FAILED_READ_MS),
    );
    const failedAgainAtMs: number =
      XO_GOOD_READ_MS + AFTER_FAILED_READ_MS + 60_000;
    const failedAgain: XcpNgCollectionReport =
      await XenOrchestraCollector.collect(
        xoJob({ openMetricsSecret: "not-the-secret" }),
        xoDependencies(failedAgainAtMs),
      );

    expect(resumed.status).toBe("Succeeded");
    expectMarkersOf({
      failed: failedAgain,
      failedReadMs: failedAgainAtMs,
      good: resumed,
      pools: [POOL_PRODUCTION, POOL_UNNAMED],
    });
  });

  it("sends nothing for a connection no read of this probe got through to", async () => {
    const failed: XcpNgCollectionReport = await XenOrchestraCollector.collect(
      xoJob({ openMetricsSecret: "not-the-secret" }),
      xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    expect(failed.status).toBe("Failed");
    expect(failed.resourceMetrics).toBeUndefined();
  });

  it("marks only the connection whose read failed", async () => {
    await goodXoRead();

    const other: XcpNgCollectionReport = await XenOrchestraCollector.collect(
      xoJob({
        xcpNgConnectionId: "11318000-0000-4000-8000-0000000000a2",
        openMetricsSecret: "not-the-secret",
      }),
      xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    expect(other.resourceMetrics).toBeUndefined();

    // The first connection's series are still there to mark.
    const failed: XcpNgCollectionReport = await XenOrchestraCollector.collect(
      xoJob({ openMetricsSecret: "not-the-secret" }),
      xoDependencies(XO_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    expect(datapointsOf(failed.resourceMetrics)).toHaveLength(2);
  });
});

function byPoolId(point: Datapoint): string {
  return poolIdOf(point.resource);
}

/*
 * ---------------------------------------------------------------------
 * Straight from a pool's XAPI (#10999).
 * ---------------------------------------------------------------------
 */

const STRANGER: TestCertificate = makeTestCertificate("not-the-host");
const OTHER_POOL: string = "0e1ec7ed-0000-4000-8000-000000000000";

let pool: FakeXapiPool;

function hostOf(key: string): FakeXapiHostServer {
  return pool.hosts.find((candidate: FakeXapiHostServer) => {
    return candidate.key === key;
  })!;
}

function xapiDependencies(
  nowMs: number,
  overrides?: Partial<XapiCollectorDependencies> | undefined,
): XapiCollectorDependencies {
  return {
    resolve: async (): Promise<Array<string>> => {
      return ["127.0.0.1"];
    },
    createTransport: (data: {
      endpoint: XcpNgEndpoint;
      pinnedAddresses: Array<string>;
      trustedFingerprint: string | null;
    }): XcpNgTransportHandle => {
      const server: FakeXapiHostServer | undefined = pool.hostByAddress(
        data.endpoint.host,
      );
      return createXcpNgTransport({
        endpoint: { host: data.endpoint.host, port: server ? server.port : 1 },
        pinnedAddresses: ["127.0.0.1"],
        trustedFingerprint: data.trustedFingerprint,
        requestTimeoutInMs: 5000,
      });
    },
    now: (): Date => {
      return new Date(nowMs);
    },
    scopeVersion: "test",
    ...(overrides || {}),
  };
}

function xapiJob(overrides?: Partial<XcpNgCollectionJob>): XcpNgCollectionJob {
  return {
    xcpNgConnectionId: "11318000-0000-4000-8000-0000000000b1",
    connectionName: "Production pool",
    connectionType: XcpNgConnectionType.Xapi,
    address: "https://10.0.0.11",
    trustedCertificateFingerprint: hostOf("prod1").certificate.fingerprint256,
    collectionIntervalInMinutes: 1,
    settingsVersion: 1,
    username: FAKE_XAPI_USERNAME,
    password: FAKE_XAPI_PASSWORD,
    ...(overrides || {}),
  };
}

// What the next read starts from, as the good read's report left it.
function afterRead(
  report: XcpNgCollectionReport,
  overrides?: Partial<XcpNgCollectionJob>,
): XcpNgCollectionJob {
  return xapiJob({
    xapiPoolId: report.xapiPoolId,
    xapiMasterAddress: report.xapiMasterAddress,
    xapiPoolHosts: report.xapiPoolHosts,
    messageWatermark: report.messageWatermark,
    ...(overrides || {}),
  });
}

async function goodXapiRead(): Promise<XcpNgCollectionReport> {
  const good: XcpNgCollectionReport = await XapiCollector.collect(
    xapiJob(),
    xapiDependencies(XAPI_GOOD_READ_MS),
  );

  expect(good.status).toBe("Succeeded");

  return good;
}

interface XapiFailure {
  name: string;
  codes: Array<XcpNgCollectionErrorCode>;
  // Makes the read fail, after the good read.
  arrange: (good: XcpNgCollectionReport) => {
    job: XcpNgCollectionJob;
    dependencies?: Partial<XapiCollectorDependencies> | undefined;
  };
}

const XAPI_FAILURES: Array<XapiFailure> = [
  {
    name: "the master and every host the pool listed unreachable",
    codes: [
      XcpNgCollectionErrorCode.ConnectionRefused,
      XcpNgCollectionErrorCode.ConnectionFailed,
      XcpNgCollectionErrorCode.ConnectionTimedOut,
    ],
    arrange: (good: XcpNgCollectionReport) => {
      pool.settings.downHosts = ["prod1", "prod2", "prod3"];
      return { job: afterRead(good) };
    },
  },
  {
    name: "the password refused",
    codes: [XcpNgCollectionErrorCode.InvalidLogin],
    arrange: (good: XcpNgCollectionReport) => {
      pool.settings.password = "another-password";
      return { job: afterRead(good) };
    },
  },
  {
    name: "no password saved",
    codes: [XcpNgCollectionErrorCode.InvalidLogin],
    arrange: (good: XcpNgCollectionReport) => {
      return { job: afterRead(good, { password: undefined }) };
    },
  },
  {
    name: "the account no longer allowed to read the pool",
    codes: [XcpNgCollectionErrorCode.NoPermission],
    arrange: (good: XcpNgCollectionReport) => {
      pool.settings.deniedMethods = ["VM.get_all_records"];
      return { job: afterRead(good) };
    },
  },
  {
    name: "a master certificate that changed since it was trusted",
    codes: [XcpNgCollectionErrorCode.CertificateChanged],
    arrange: () => {
      return {
        job: xapiJob({
          trustedCertificateFingerprint: STRANGER.fingerprint256,
        }),
      };
    },
  },
  {
    name: "the master answering for another pool",
    codes: [XcpNgCollectionErrorCode.NotPoolMaster],
    arrange: (good: XcpNgCollectionReport) => {
      pool.settings.answersForPool = {
        prod1: OTHER_POOL,
        prod2: OTHER_POOL,
        prod3: OTHER_POOL,
      };
      return { job: afterRead(good) };
    },
  },
  {
    name: "a web server where XAPI was",
    codes: [XcpNgCollectionErrorCode.NotXapi],
    arrange: () => {
      pool.settings.notXapiHosts = ["prod1"];
      return { job: xapiJob() };
    },
  },
  {
    name: "a read larger than one upload takes",
    codes: [XcpNgCollectionErrorCode.PayloadTooLarge],
    arrange: (good: XcpNgCollectionReport) => {
      return {
        job: afterRead(good),
        dependencies: { maxPayloadBytes: 1000 },
      };
    },
  },
];

// A good read, then the read failing as `failure` arranges it, then again.
async function failsAfterAGoodXapiRead(failure: XapiFailure): Promise<void> {
  const good: XcpNgCollectionReport = await goodXapiRead();
  const arranged: {
    job: XcpNgCollectionJob;
    dependencies?: Partial<XapiCollectorDependencies> | undefined;
  } = failure.arrange(good);

  const failed: XcpNgCollectionReport = await XapiCollector.collect(
    arranged.job,
    xapiDependencies(
      XAPI_GOOD_READ_MS + AFTER_GOOD_READ_MS,
      arranged.dependencies,
    ),
  );

  expect(failed.status).toBe("Failed");
  expect(failure.codes).toContain(failed.errorCode);
  expectMarkersOf({
    failed: failed,
    failedReadMs: XAPI_GOOD_READ_MS + AFTER_GOOD_READ_MS,
    good: good,
    pools: [POOL_PRODUCTION],
  });

  const again: XcpNgCollectionReport = await XapiCollector.collect(
    arranged.job,
    xapiDependencies(
      XAPI_GOOD_READ_MS + AFTER_FAILED_READ_MS,
      arranged.dependencies,
    ),
  );

  expect(again.status).toBe("Failed");
  expect(again.resourceMetrics).toBeUndefined();
}

describe("a failed read of a pool's XAPI", () => {
  beforeEach(async () => {
    resetXapiCollectorState();
    pool = await startFakeXapiPool({
      lab: buildXapiLab({
        pool: "production",
        scrape: 1,
        nowSeconds: SCRAPE_SECONDS[1],
      }),
    });
  });

  afterEach(async () => {
    await pool.close();
  });

  it.each(XAPI_FAILURES)(
    "marks every series the last good read sent untimed stale, once: $name",
    async (failure: XapiFailure) => {
      await failsAfterAGoodXapiRead(failure);
    },
  );

  it("names the series by the master the good read reached, wherever the failed read went", async () => {
    const good: XcpNgCollectionReport = await goodXapiRead();
    const goodConnected: Datapoint | undefined = datapointsOf(
      good.resourceMetrics,
    ).find((point: Datapoint): boolean => {
      return point.metric === UNTIMED_SERIES;
    });

    pool.settings.downHosts = ["prod1"];
    pool.settings.password = "another-password";

    const failed: XcpNgCollectionReport = await XapiCollector.collect(
      afterRead(good),
      xapiDependencies(XAPI_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    expect(failed.status).toBe("Failed");

    const markers: Array<Datapoint> = datapointsOf(failed.resourceMetrics);

    expect(markers).toHaveLength(1);
    expect(markers[0]!.resource).toEqual(goodConnected!.resource);
    expect(markers[0]!.resource).toContainEqual({
      key: "server.address",
      value: { stringValue: "10.0.0.11" },
    });
  });

  it("sends the series with their values again on the next good read, and no marker", async () => {
    const good: XcpNgCollectionReport = await goodXapiRead();

    pool.settings.password = "another-password";
    await XapiCollector.collect(
      afterRead(good),
      xapiDependencies(XAPI_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );
    pool.settings.password = FAKE_XAPI_PASSWORD;

    const next: XcpNgCollectionReport = await XapiCollector.collect(
      afterRead(good),
      xapiDependencies(XAPI_GOOD_READ_MS + AFTER_FAILED_READ_MS),
    );

    expect(next.status).toBe("Succeeded");

    const points: Array<Datapoint> = datapointsOf(next.resourceMetrics);

    expect(
      points
        .filter((point: Datapoint): boolean => {
          return point.metric === UNTIMED_SERIES;
        })
        .map((point: Datapoint): JSONObject => {
          return point.datapoint;
        }),
    ).toEqual([
      {
        timeUnixNano: toUnixNanoText(XAPI_GOOD_READ_MS + AFTER_FAILED_READ_MS),
        asDouble: 1,
      },
    ]);
    expect(
      points.filter((point: Datapoint): boolean => {
        return point.datapoint["flags"] !== undefined;
      }),
    ).toEqual([]);
  });

  it("sends nothing for a pool no read of this probe got through to", async () => {
    pool.settings.password = "another-password";

    const failed: XcpNgCollectionReport = await XapiCollector.collect(
      xapiJob(),
      xapiDependencies(XAPI_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    expect(failed.status).toBe("Failed");
    expect(failed.resourceMetrics).toBeUndefined();
  });

  it("never sends the password, the stale markers included", async () => {
    const good: XcpNgCollectionReport = await goodXapiRead();

    pool.settings.password = "another-password";

    const failed: XcpNgCollectionReport = await XapiCollector.collect(
      afterRead(good),
      xapiDependencies(XAPI_GOOD_READ_MS + AFTER_GOOD_READ_MS),
    );

    expect(JSON.stringify(failed)).not.toContain(FAKE_XAPI_PASSWORD);
    expect(datapointsOf(failed.resourceMetrics)).toHaveLength(1);
  });
});
