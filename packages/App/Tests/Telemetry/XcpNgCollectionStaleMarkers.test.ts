/*
 * WHAT THE SERVER KEEPS OF A FAILED XCP-NG READ (#11318), through the real
 * XCP-ng router over HTTP, mounted where the App mounts it with no body
 * parser before it - as StartServer leaves a probe's collection
 * (RequestBodyLimit's PROBE_COLLECTION_PATHS). Only the probe's key lookup,
 * the connection's store, the pools' store and the ingest queue are stubbed.
 *
 * A failed read sends the stale markers of the series its last good read
 * sent, as the agent's prometheus receiver does for a scrape that fails.
 * The server stores them - and nothing else of a failed read - for the pools
 * the connection reads already, and only for its current settings. It never
 * makes, takes over or renames a pool for one, as a read that succeeded may,
 * and no value a failed read carries is ever stored.
 */
import XcpNgCollectionAPI from "../../FeatureSet/Telemetry/API/ProbeIngest/XcpNgCollection";
import TelemetryQueueService from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import ProbeService from "Common/Server/Services/ProbeService";
import XcpNgConnectionService from "Common/Server/Services/XcpNgConnectionService";
import XcpNgPoolService from "Common/Server/Services/XcpNgPoolService";
import {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  createExpressApp,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { XcpNgCollectionReportOutcome } from "Common/Server/Utils/XcpNg/XcpNgProbeCollectionStore";
import {
  XcpNgEventResource,
  buildXcpNgDerivedResourceMetrics,
  buildXcpNgEventResourceLogs,
  buildXcpNgMessageLogRecord,
} from "Common/Server/Utils/XcpNg/XcpNgEventRecords";
import XcpNgProbeEvents, {
  XcpNgProbeEventsOutcome,
  XcpNgProbeEventsQueue,
} from "Common/Server/Utils/XcpNg/XcpNgProbeEvents";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProbeKeyHeaders from "Common/Types/Probe/ProbeKeyHeaders";
import XcpNgConnectionType from "Common/Types/XcpNg/XcpNgConnectionType";
import { getXcpNgMessageDefinition } from "Common/Types/XcpNg/XcpNgMessageCatalog";
import { XcpNgCollectionReport } from "Common/Types/XcpNg/XcpNgProbeCollection";
import { XcpNgScope } from "Common/Types/XcpNg/XcpNgTelemetry";
import { expectQueuedAsPlainJson } from "./Helpers/QueuedPlainJson";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import http from "http";
import { AddressInfo } from "net";
import zlib from "zlib";

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): null => {
        return null;
      },
      isConnected: (): boolean => {
        return false;
      },
    },
  };
});

const PROBE_ID: string = "6c7f1e2a-3b4d-4e5f-8a9b-0c1d2e3f4a5b";
const PROBE_KEY: string = "probe-one-key-3b9f1c7e5a2d48f6b0e9";
const PROJECT_ID: ObjectID = new ObjectID(
  "11318000-0000-4000-8000-0000000000aa",
);
const CONNECTION_ID: string = "11318000-0000-4000-8000-0000000000c1";

const POOL_READ_HERE: string = "b7569d99-30f8-178a-7d94-801de3e29b5b";
const POOL_READ_ELSEWHERE: string = "2ad2c2ec-1d43-4a5c-9c62-e8d0b6a4c3f1";

// A failed read's marker for a pool's xcp_pool_connected, as the probe sends it.
function markerResource(
  poolId: string,
  dataPoints: Array<JSONObject> = [
    { timeUnixNano: "1795000090000000000", flags: 1 },
  ],
): JSONObject {
  return {
    resource: {
      attributes: [
        { key: "server.address", value: { stringValue: "xo.example.test" } },
        { key: "server.port", value: { stringValue: "443" } },
        { key: "url.scheme", value: { stringValue: "https" } },
        { key: "xcp_ng.pool.id", value: { stringValue: poolId } },
      ],
    },
    scopeMetrics: [
      {
        scope: { name: "oneuptime-probe-xcp-ng", version: "18.1.0" },
        metrics: [
          {
            name: "xcp_pool_connected",
            description: "Indicates if a pool is connected (1) or not (0)",
            gauge: { dataPoints: dataPoints },
            metadata: [
              { key: "prometheus.type", value: { stringValue: "gauge" } },
            ],
          },
        ],
      },
    ],
  };
}

function failedRead(resourceMetrics?: JSONArray): XcpNgCollectionReport {
  const report: XcpNgCollectionReport = {
    xcpNgConnectionId: CONNECTION_ID,
    settingsVersion: 3,
    collectedAt: "2026-11-29T12:01:30.000Z",
    status: "Failed",
    errorCode: "WrongSecret" as never,
    errorMessage: "Xen Orchestra refused the OpenMetrics secret.",
    durationInMs: 120,
  };

  if (resourceMetrics) {
    report.resourceMetrics = resourceMetrics;
  }

  return report;
}

// What the stand-ins answer, set per test.
const answers: {
  outcome: XcpNgCollectionReportOutcome;
  poolsReadByConnection: Set<string>;
  isIngestionDisabled: boolean;
} = {
  outcome: { accepted: true },
  poolsReadByConnection: new Set(),
  isIngestionDisabled: false,
};

// What reached the ingest queue: each metric job's body.
const metricJobs: Array<JSONObject> = [];
const logJobs: Array<JSONObject> = [];
// And every job, metrics and logs, as it was queued (#12283).
const queuedRequests: Array<TelemetryRequest> = [];

let lookups: ReturnType<typeof jest.spyOn>;
let assignments: ReturnType<typeof jest.spyOn>;
let eventIngests: ReturnType<typeof jest.spyOn>;
let server: http.Server;
let port: number;

beforeAll(async () => {
  for (const level of ["error", "warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  jest
    .spyOn(TelemetryIngestionDisabled, "isDisabled")
    .mockImplementation((): boolean => {
      return answers.isIngestionDisabled;
    });

  jest
    .spyOn(ProbeService, "verifyProbeKey")
    .mockImplementation(
      async (data: {
        probeId: ObjectID;
        probeKey: string;
      }): Promise<boolean> => {
        return (
          data.probeId.toString() === PROBE_ID && data.probeKey === PROBE_KEY
        );
      },
    );
  jest.spyOn(ProbeService, "hasProbeWithId").mockResolvedValue(true);
  jest
    .spyOn(ProbeService, "updateLastAlive")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(XcpNgConnectionService, "recordCollectionReport")
    .mockImplementation(async (): Promise<XcpNgCollectionReportOutcome> => {
      return answers.outcome;
    });
  jest
    .spyOn(XcpNgConnectionService, "addCollectionWarnings")
    .mockResolvedValue(undefined as never);

  lookups = jest
    .spyOn(XcpNgPoolService, "findPoolIdentifiersReadByConnection")
    .mockImplementation(async (): Promise<Set<string>> => {
      return answers.poolsReadByConnection;
    });
  assignments = jest
    .spyOn(XcpNgPoolService, "assignPoolsToConnection")
    .mockImplementation(
      async (data: {
        pools: Array<{ poolIdentifier: string }>;
      }): Promise<{ poolIdsToKeep: Set<string>; warnings: Array<string> }> => {
        return {
          poolIdsToKeep: new Set(
            data.pools.map((pool: { poolIdentifier: string }): string => {
              return pool.poolIdentifier;
            }),
          ),
          warnings: [],
        };
      },
    );
  eventIngests = jest
    .spyOn(XcpNgProbeEvents, "ingest")
    .mockResolvedValue({ recordCount: 0 } as never);

  jest
    .spyOn(TelemetryQueueService, "addMetricIngestJob")
    .mockImplementation(async (req: TelemetryRequest): Promise<void> => {
      metricJobs.push(req.body as JSONObject);
      queuedRequests.push(req);
    });
  jest
    .spyOn(TelemetryQueueService, "addLogIngestJob")
    .mockImplementation(async (req: TelemetryRequest): Promise<void> => {
      logJobs.push(req.body as JSONObject);
      queuedRequests.push(req);
    });

  const app: ExpressApplication = createExpressApp();

  // As the App mounts the probe routers, with no body parser before them.
  app.use(["/probe-ingest", "/ingestor", "/"], XcpNgCollectionAPI);
  app.use(
    (
      err: Record<string, unknown>,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ): void => {
      res.status(Number(err["status"]) || 500).json({
        message: err["message"],
      });
    },
  );

  server = http.createServer(app);

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  port = (server.address() as AddressInfo).port;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
  jest.restoreAllMocks();
});

beforeEach(() => {
  answers.outcome = {
    accepted: true,
    projectId: PROJECT_ID,
    connectionName: "Paris Xen Orchestra",
    connectionType: XcpNgConnectionType.XenOrchestra,
    isCurrent: true,
  };
  answers.poolsReadByConnection = new Set([POOL_READ_HERE]);
  answers.isIngestionDisabled = false;
  metricJobs.length = 0;
  logJobs.length = 0;
  queuedRequests.length = 0;
  lookups.mockClear();
  assignments.mockClear();
  eventIngests.mockClear();
});

// Posts a report as the probe does: gzip-compressed, its key in the headers.
function post(report: XcpNgCollectionReport): Promise<{
  status: number;
  body: JSONObject;
}> {
  const body: Buffer = zlib.gzipSync(
    Buffer.from(
      JSON.stringify({ probeKey: PROBE_KEY, probeId: PROBE_ID, ...report }),
    ),
  );

  return new Promise<{ status: number; body: JSONObject }>(
    (
      resolve: (answer: { status: number; body: JSONObject }) => void,
      reject: (err: Error) => void,
    ) => {
      const request: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: port,
          path: "/probe-ingest/probe/xcp-ng/collection",
          method: "POST",
          headers: {
            "content-type": "application/json",
            "content-encoding": "gzip",
            "content-length": String(body.length),
            ...ProbeKeyHeaders.build({
              probeId: PROBE_ID,
              probeKey: PROBE_KEY,
            }),
          },
        },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          response.on("end", () => {
            resolve({
              status: response.statusCode || 0,
              body: JSON.parse(Buffer.concat(chunks).toString("utf8")),
            });
          });
        },
      );

      request.on("error", reject);
      request.end(body);
    },
  );
}

// Every datapoint of the metric jobs, as the ingest is handed them.
function queuedDataPoints(): Array<JSONObject> {
  const found: Array<JSONObject> = [];

  for (const job of metricJobs) {
    for (const entry of job["resourceMetrics"] as Array<JSONObject>) {
      for (const scope of entry["scopeMetrics"] as Array<JSONObject>) {
        for (const metric of scope["metrics"] as Array<JSONObject>) {
          found.push(
            ...(((metric["gauge"] as JSONObject)["dataPoints"] ||
              []) as Array<JSONObject>),
          );
        }
      }
    }
  }

  return found;
}

function attributesOfQueued(index: number): Array<JSONObject> {
  return (
    (metricJobs[0]!["resourceMetrics"] as Array<JSONObject>)[index]![
      "resource"
    ] as JSONObject
  )["attributes"] as Array<JSONObject>;
}

describe("a failed read that carries its last good read's stale markers", () => {
  test("has them queued for the ingest, for the pools the connection reads, the Xen Orchestra named as on a good read", async () => {
    const answer: { status: number; body: JSONObject } = await post(
      failedRead([
        markerResource(POOL_READ_HERE),
        markerResource(POOL_READ_ELSEWHERE),
      ]),
    );

    expect(answer.status).toBe(200);
    expect(answer.body).toMatchObject({
      accepted: true,
      isCurrent: true,
      queuedResourceCount: 1,
    });

    // Asked of the pools the markers name, and nothing more.
    expect(lookups).toHaveBeenCalledTimes(1);
    expect(lookups.mock.calls[0]![0]).toEqual({
      projectId: PROJECT_ID,
      xcpNgConnectionId: new ObjectID(CONNECTION_ID),
      poolIdentifiers: [POOL_READ_ELSEWHERE, POOL_READ_HERE],
    });

    expect(metricJobs).toHaveLength(1);
    expect(metricJobs[0]!["resourceMetrics"] as JSONArray).toHaveLength(1);
    expect(queuedDataPoints()).toEqual([
      { timeUnixNano: "1795000090000000000", flags: 1 },
    ]);
    expect(attributesOfQueued(0)).toContainEqual({
      key: "xen_orchestra.name",
      value: { stringValue: "Paris Xen Orchestra" },
    });
  });

  test("never makes, takes over or renames a pool, and reads no events, for a failed read", async () => {
    await post(failedRead([markerResource(POOL_READ_HERE)]));

    expect(assignments).not.toHaveBeenCalled();
    expect(eventIngests).not.toHaveBeenCalled();
    expect(logJobs).toEqual([]);
  });

  test("keeps the markers alone: a value a failed read carries is never stored", async () => {
    await post(
      failedRead([
        markerResource(POOL_READ_HERE, [
          { timeUnixNano: "1795000090000000000", flags: 1 },
          { timeUnixNano: "1795000090000000000", asDouble: 1 },
          { timeUnixNano: "1795000090000000000", flags: 1, asDouble: 0 },
        ]),
      ]),
    );

    expect(queuedDataPoints()).toEqual([
      { timeUnixNano: "1795000090000000000", flags: 1 },
    ]);
  });

  test("queues nothing when the connection reads none of the pools the markers name", async () => {
    answers.poolsReadByConnection = new Set();

    const answer: { status: number; body: JSONObject } = await post(
      failedRead([markerResource(POOL_READ_ELSEWHERE)]),
    );

    expect(answer.status).toBe(200);
    expect(answer.body).toMatchObject({
      accepted: true,
      queuedResourceCount: 0,
    });
    expect(metricJobs).toEqual([]);
  });

  test("queues nothing for a failure of settings since replaced: the new ones' read speaks for its series", async () => {
    answers.outcome = { ...answers.outcome, isCurrent: false };

    const answer: { status: number; body: JSONObject } = await post(
      failedRead([markerResource(POOL_READ_HERE)]),
    );

    expect(answer.body).toMatchObject({ accepted: true, isCurrent: false });
    expect(lookups).not.toHaveBeenCalled();
    expect(metricJobs).toEqual([]);
  });

  test("queues nothing while telemetry ingestion is off", async () => {
    answers.isIngestionDisabled = true;

    await post(failedRead([markerResource(POOL_READ_HERE)]));

    expect(lookups).not.toHaveBeenCalled();
    expect(metricJobs).toEqual([]);
  });

  test("queues nothing for a report the store did not accept", async () => {
    answers.outcome = {
      accepted: false,
      reason: "This probe no longer reads this connection.",
    };

    const answer: { status: number; body: JSONObject } = await post(
      failedRead([markerResource(POOL_READ_HERE)]),
    );

    expect(answer.body).toEqual({
      accepted: false,
      reason: "This probe no longer reads this connection.",
    });
    expect(lookups).not.toHaveBeenCalled();
    expect(metricJobs).toEqual([]);
  });
});

describe("a failed read that carries nothing", () => {
  test("is recorded as it always was: nothing looked up, nothing queued", async () => {
    const answer: { status: number; body: JSONObject } =
      await post(failedRead());

    expect(answer.status).toBe(200);
    expect(answer.body).toMatchObject({
      accepted: true,
      queuedResourceCount: 0,
    });
    expect(lookups).not.toHaveBeenCalled();
    expect(assignments).not.toHaveBeenCalled();
    expect(metricJobs).toEqual([]);
  });
});

describe("a read that succeeded", () => {
  test("still goes through the pools' assignment, never the failed read's lookup", async () => {
    const answer: { status: number; body: JSONObject } = await post({
      ...failedRead(),
      status: "Succeeded",
      errorCode: undefined,
      errorMessage: undefined,
      resourceMetrics: [
        markerResource(POOL_READ_HERE, [
          { timeUnixNano: "1795000090000000000", asDouble: 1 },
        ]),
      ],
    });

    expect(answer.status).toBe(200);
    expect(assignments).toHaveBeenCalledTimes(1);
    expect(lookups).not.toHaveBeenCalled();
    expect(queuedDataPoints()).toEqual([
      { timeUnixNano: "1795000090000000000", asDouble: 1 },
    ]);
  });
});

describe("what a read queues (#12283)", () => {
  // The pool the events below are of, as XcpNgProbeEvents names it.
  const eventPool: XcpNgEventResource = {
    poolIdentifier: POOL_READ_HERE,
    reportedName: "Paris pool",
    xenOrchestraName: "Paris Xen Orchestra",
  };
  const observedAt: Date = new Date(1795000090 * 1000);

  test("a failed read's stale markers are OTLP JSON it built, stored without the binary replacer", async () => {
    const answer: { status: number; body: JSONObject } = await post(
      failedRead([markerResource(POOL_READ_HERE)]),
    );

    expect(answer.status).toBe(200);
    expect(queuedRequests).toHaveLength(1);
    expectQueuedAsPlainJson(queuedRequests[0]);
  });

  test("a good read's metrics, and the logs and series its events make, are OTLP JSON it built too", async () => {
    eventIngests.mockImplementationOnce((async (data: {
      projectId: ObjectID;
      queue: XcpNgProbeEventsQueue;
    }): Promise<XcpNgProbeEventsOutcome> => {
      await data.queue.queueLogs({
        projectId: data.projectId,
        resourceLogs: [
          buildXcpNgEventResourceLogs({
            resource: eventPool,
            records: [
              buildXcpNgMessageLogRecord({
                message: {
                  uuid: "m2",
                  poolId: POOL_READ_HERE,
                  name: "ALARM",
                  priority: 3,
                  objectClass: "VM",
                  objectUuid: "0b4a3a39-7c1e-4bd8-a3a4-1c8b6f2d9e01",
                  timestamp: new Date(1795000040 * 1000).toISOString(),
                  body: "value: 0.953",
                },
                definition: getXcpNgMessageDefinition({ name: "ALARM" }),
                object: {
                  type: XcpNgScope.VM,
                  uuid: "0b4a3a39-7c1e-4bd8-a3a4-1c8b6f2d9e01",
                  name: "db-01",
                },
                alarm: { variable: "cpu_usage", value: 0.953 },
                observedAt: observedAt,
              }),
            ],
          }),
        ],
      });

      const series: JSONObject | null = buildXcpNgDerivedResourceMetrics({
        resource: eventPool,
        readings: {
          at: observedAt,
          ha: {
            enabled: true,
            canTolerateHostFailure: true,
            hostFailuresToTolerate: 1,
            planExistsFor: 1,
          },
          vmBackups: [{ vmId: "vm-1", vmName: "db-01", overdue: true }],
          hostPatches: [{ hostId: "host-1", hostName: "xcp-01", count: 3 }],
        },
      });

      await data.queue.queueMetrics({
        projectId: data.projectId,
        resourceMetrics: [series!],
      });

      return { recordCount: 1, derivedPoolCount: 1 };
    }) as never);

    const answer: { status: number; body: JSONObject } = await post({
      ...failedRead(),
      status: "Succeeded",
      errorCode: undefined,
      errorMessage: undefined,
      resourceMetrics: [
        markerResource(POOL_READ_HERE, [
          { timeUnixNano: "1795000090000000000", asDouble: 1 },
        ]),
      ],
    });

    expect(answer.status).toBe(200);
    expect(eventIngests).toHaveBeenCalledTimes(1);

    // The read's metrics, its events' log records and its events' series.
    expect(queuedRequests).toHaveLength(3);
    expect(logJobs).toHaveLength(1);

    for (const request of queuedRequests) {
      expectQueuedAsPlainJson(request);
    }
  });
});
