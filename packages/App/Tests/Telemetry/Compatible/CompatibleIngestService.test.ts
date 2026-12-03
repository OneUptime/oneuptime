import zlib from "zlib";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import logger from "Common/Server/Utils/Logger";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import TelemetryIngestShedding, {
  TelemetryIngestShedError,
} from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import { TelemetryIngestRefusalReason } from "Common/Types/Telemetry/TelemetryIngestRefusal";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import CompatibleIngestService from "../../../FeatureSet/Telemetry/Services/CompatibleIngestService";
import TelemetryQueueService from "../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { CompatibleQueueUnavailableError } from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleIngestFailure";
import CompatibleTranslation, {
  CompatibleStagedSignal,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslation";
import { QueuedJob, recordJob } from "./CompatibleIngestRouteHarness";

/*
 * What a compatible endpoint's translation is queued as: one OTLP JSON job
 * per signal it holds, each with its own product type, the request's coding
 * gone and the JSON zstd-coded (as an OTLP/HTTP export may be, which the
 * worker undoes) - and the door's budget charge only on the job of the signal the
 * door checked, so a HEC batch's metric events or a Sentry envelope's logs
 * are counted against their own budgets, never another's. Each job is
 * counted at its share of the request's body decompressed, so a request is
 * counted once in all, at its own size.
 */

jest.mock(
  "../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addLogIngestJob: jest.fn(),
        addMetricIngestJob: jest.fn(),
        addTraceIngestJob: jest.fn(),
        addProfileIngestJob: jest.fn(),
      },
    };
  },
);

const queue: Record<string, jest.Mock> =
  TelemetryQueueService as unknown as Record<string, jest.Mock>;

let jobs: Array<QueuedJob> = [];

const LOGS: JSONObject = {
  resourceLogs: [{ resource: { attributes: [] }, scopeLogs: [] }],
};
const METRICS: JSONObject = {
  resourceMetrics: [{ resource: { attributes: [] }, scopeMetrics: [] }],
};
const TRACES: JSONObject = {
  resourceSpans: [{ resource: { attributes: [] }, scopeSpans: [] }],
};
const PROFILES: JSONObject = {
  resourceProfiles: [
    {
      resource: { attributes: [] },
      scopeProfiles: [{ scope: { name: "sentry" }, profiles: [{}, {}] }],
    },
  ],
};

// An export request of `count` records of its signal.
const logsOf: (count: number) => JSONObject = (count: number): JSONObject => {
  return {
    resourceLogs: [
      {
        resource: { attributes: [] },
        scopeLogs: [
          {
            logRecords: Array.from({ length: count }, (): JSONObject => {
              return { body: { stringValue: "line" } };
            }),
          },
        ],
      },
    ],
  };
};

const metricsOf: (count: number) => JSONObject = (
  count: number,
): JSONObject => {
  return {
    resourceMetrics: [
      {
        resource: { attributes: [] },
        scopeMetrics: [
          {
            metrics: [
              {
                name: "up",
                gauge: {
                  dataPoints: Array.from({ length: count }, (): JSONObject => {
                    return { asDouble: 1 };
                  }),
                },
              },
            ],
          },
        ],
      },
    ],
  };
};

const tracesOf: (count: number) => JSONObject = (count: number): JSONObject => {
  return {
    resourceSpans: [
      {
        resource: { attributes: [] },
        scopeSpans: [
          {
            spans: Array.from({ length: count }, (): JSONObject => {
              return { name: "span" };
            }),
          },
        ],
      },
    ],
  };
};

const request: (charge?: unknown) => TelemetryRequest = (
  charge?: unknown,
): TelemetryRequest => {
  const req: Record<string, unknown> = {
    projectId: new ObjectID("5d3b0f1a-0000-4000-8000-000000000001"),
    headers: {
      "content-type": "application/x-protobuf",
      "content-encoding": "snappy",
      "x-oneuptime-token": "secret",
    },
    body: Buffer.from("raw"),
  };

  if (charge !== undefined) {
    req["telemetryIngestionBudgetCharge"] = charge;
  }

  return req as unknown as TelemetryRequest;
};

beforeEach(() => {
  jobs = [];
  queue["addLogIngestJob"]!.mockReset().mockImplementation(
    async (req: unknown) => {
      recordJob(jobs, "logs", req as TelemetryRequest);
    },
  );
  queue["addMetricIngestJob"]!.mockReset().mockImplementation(
    async (req: unknown) => {
      recordJob(jobs, "metrics", req as TelemetryRequest);
    },
  );
  queue["addTraceIngestJob"]!.mockReset().mockImplementation(
    async (req: unknown) => {
      recordJob(jobs, "traces", req as TelemetryRequest);
    },
  );
  queue["addProfileIngestJob"]!.mockReset().mockImplementation(
    async (req: unknown) => {
      recordJob(jobs, "profiles", req as TelemetryRequest);
    },
  );
});

describe("CompatibleIngestService.enqueue", () => {
  test("a batch's profiles (a Sentry envelope's) are a Profiles job of their own, counted at their own bytes", async () => {
    const result: Awaited<ReturnType<typeof CompatibleIngestService.enqueue>> =
      await CompatibleIngestService.enqueue({
        req: request(),
        surface: TelemetryIngestSurface.Sentry,
        batch: { traces: TRACES, profiles: PROFILES },
        ingestBytes: { traces: 300, profiles: 4000 },
      });

    expect(result).toEqual({
      queuedLogs: false,
      queuedMetrics: false,
      queuedTraces: true,
      queuedProfiles: true,
    });
    expect(
      jobs.map((job: QueuedJob) => {
        return [job.signal, job.productType, job.ingestBytes];
      }),
    ).toEqual([
      ["traces", "Traces", 300],
      ["profiles", "Profiles", 4000],
    ]);
    expect(jobs[1]!.body).toEqual(PROFILES);
    expect(jobs[1]!.contentType).toBe("application/json");
    expect(jobs[1]!.budgetCharge).toBe("absent");
  });

  test("a request's size is shared with a profiles job by its profiles", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.Sentry,
      batch: { traces: tracesOf(2), profiles: PROFILES },
      ingestBytes: 1000,
    });

    expect(
      jobs.map((job: QueuedJob) => {
        return job.ingestBytes;
      }),
    ).toEqual([500, 500]);
    expect(
      CompatibleIngestService.recordCount(PROFILES, "resourceProfiles"),
    ).toBe(2);
  });

  test("an empty profiles export is no job", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.Sentry,
      batch: { profiles: { resourceProfiles: [] } },
    });

    expect(jobs).toHaveLength(0);
  });

  test("queues each signal the batch holds as its own OTLP JSON job", async () => {
    const result: Awaited<ReturnType<typeof CompatibleIngestService.enqueue>> =
      await CompatibleIngestService.enqueue({
        req: request(),
        surface: TelemetryIngestSurface.Sentry,
        batch: { logs: LOGS, metrics: METRICS, traces: TRACES },
      });

    expect(result).toEqual({
      queuedLogs: true,
      queuedMetrics: true,
      queuedTraces: true,
      queuedProfiles: false,
    });
    expect(
      jobs.map((job: QueuedJob) => {
        return [job.signal, job.productType];
      }),
    ).toEqual([
      ["logs", "Logs"],
      ["metrics", "Metrics"],
      ["traces", "Traces"],
    ]);

    for (const job of jobs) {
      expect(job.contentType).toBe("application/json");
      // The request's snappy is gone: the JSON is queued zstd-coded.
      expect(job.contentEncoding).toBe("zstd");
      expect(job.stored).not.toBeNull();
    }

    expect(jobs[0]!.body).toEqual(LOGS);
    expect(jobs[2]!.body).toEqual(TRACES);
  });

  test("a job's body is its OTLP JSON - the text the queue would have stored for the object - coded with zstd", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.Datadog,
      batch: { metrics: metricsOf(3) },
    });

    expect(zlib.zstdDecompressSync(jobs[0]!.stored!).toString("utf8")).toBe(
      JSON.stringify(metricsOf(3)),
    );
  });

  test("an empty or missing signal is not queued", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.SplunkHec,
      batch: { logs: { resourceLogs: [] }, metrics: null, traces: undefined },
    });

    expect(jobs).toHaveLength(0);
  });

  test("a single-signal surface's job carries the door's pending charge", async () => {
    const charge: JSONObject = { isPending: true, isExact: false };

    await CompatibleIngestService.enqueue({
      req: request(charge),
      surface: TelemetryIngestSurface.Loki,
      batch: { logs: LOGS },
    });

    expect(jobs[0]!.budgetCharge).toEqual(charge);
  });

  test("a null door charge (no budget in force) stays null on its signal's job", async () => {
    await CompatibleIngestService.enqueue({
      req: request(null),
      surface: TelemetryIngestSurface.PrometheusRemoteWrite,
      batch: { metrics: METRICS },
    });

    expect(jobs[0]!.budgetCharge).toBeNull();
  });

  test("a job of another signal than the door checked never takes its charge", async () => {
    const charge: JSONObject = { isPending: true, isExact: false };

    // Loki's door checks logs; a metrics job (were there one) is counted on its own.
    await CompatibleIngestService.enqueue({
      req: request(charge),
      surface: TelemetryIngestSurface.Loki,
      batch: { metrics: METRICS, logs: LOGS },
    });

    expect(
      jobs.find((job: QueuedJob) => {
        return job.signal === "logs";
      })!.budgetCharge,
    ).toEqual(charge);
    expect(
      jobs.find((job: QueuedJob) => {
        return job.signal === "metrics";
      })!.budgetCharge,
    ).toBe("absent");
  });

  test("a multi-signal surface's jobs are each counted at the queue", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.Datadog,
      batch: { logs: LOGS, metrics: METRICS },
    });

    for (const job of jobs) {
      expect(job.budgetCharge).toBe("absent");
    }
  });

  test("the queue failing is CompatibleQueueUnavailableError, for a 503", async () => {
    queue["addMetricIngestJob"]!.mockRejectedValue(
      new Error("redis down") as never,
    );

    await expect(
      CompatibleIngestService.enqueue({
        req: request(),
        surface: TelemetryIngestSurface.PrometheusRemoteWrite,
        batch: { metrics: METRICS },
      }),
    ).rejects.toBeInstanceOf(CompatibleQueueUnavailableError);
  });

  test("the job of the door's signal is counted at the body's decompressed size it is handed", async () => {
    await CompatibleIngestService.enqueue({
      req: request({ isPending: true, isExact: false }),
      surface: TelemetryIngestSurface.PrometheusRemoteWrite,
      batch: { metrics: METRICS },
      ingestBytes: 1234,
    });

    expect(jobs[0]!.ingestBytes).toBe(1234);
  });

  test("a job of another signal than the door's takes its share of the size, not the door's charge: the request is counted once", async () => {
    await CompatibleIngestService.enqueue({
      req: request({ isPending: true, isExact: false }),
      surface: TelemetryIngestSurface.Loki,
      batch: { metrics: metricsOf(1), logs: logsOf(3) },
      ingestBytes: 1234,
    });

    const logs: QueuedJob = jobs.find((job: QueuedJob) => {
      return job.signal === "logs";
    })!;
    const metrics: QueuedJob = jobs.find((job: QueuedJob) => {
      return job.signal === "metrics";
    })!;

    // Three log records to one datapoint.
    expect(logs.ingestBytes).toBe(926);
    expect(metrics.ingestBytes).toBe(308);
    expect(logs.ingestBytes! + metrics.ingestBytes!).toBe(1234);
    expect(metrics.budgetCharge).toBe("absent");
  });

  test("a multi-signal surface's jobs share the request's size by the records each became, and add up to it", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.SplunkHec,
      batch: { logs: logsOf(2), metrics: metricsOf(2) },
      ingestBytes: 1001,
    });

    expect(
      jobs.map((job: QueuedJob) => {
        return [job.signal, job.ingestBytes, job.budgetCharge];
      }),
    ).toEqual([
      ["logs", 501, "absent"],
      ["metrics", 500, "absent"],
    ]);
  });

  test("a multi-signal surface's request of one signal is counted at all of its size", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.Datadog,
      batch: { metrics: metricsOf(40) },
      ingestBytes: 5000,
    });

    expect(jobs).toHaveLength(1);
    expect(jobs[0]!.ingestBytes).toBe(5000);
  });

  test("each signal's own size, when the endpoint knows it, is what its job is counted at", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.Sentry,
      batch: { traces: tracesOf(1), logs: logsOf(10) },
      ingestBytes: { traces: 9000, logs: 120 },
    });

    expect(
      jobs.map((job: QueuedJob) => {
        return [job.signal, job.ingestBytes];
      }),
    ).toEqual([
      ["logs", 120],
      ["traces", 9000],
    ]);
  });

  test("a signal the endpoint gave no size of is counted at its OTLP JSON", async () => {
    await CompatibleIngestService.enqueue({
      req: request(),
      surface: TelemetryIngestSurface.Sentry,
      batch: { traces: tracesOf(1), logs: logsOf(1) },
      ingestBytes: { traces: 700 },
    });

    /*
     * Its OTLP JSON's size, carried: the queue cannot read it off the
     * compressed body it stores.
     */
    expect(
      jobs.map((job: QueuedJob) => {
        return [job.signal, job.ingestBytes];
      }),
    ).toEqual([
      ["logs", Buffer.byteLength(JSON.stringify(logsOf(1)))],
      ["traces", 700],
    ]);
  });

  test("without a size, a job is counted at the OTLP JSON it is queued as", async () => {
    const req: TelemetryRequest = request({ isPending: true, isExact: false });

    await CompatibleIngestService.enqueue({
      req: req,
      surface: TelemetryIngestSurface.PrometheusRemoteWrite,
      batch: { metrics: METRICS },
    });

    expect(jobs[0]!.ingestBytes).toBe(
      Buffer.byteLength(JSON.stringify(METRICS)),
    );
    expect(req.telemetryIngestBytes).toBeUndefined();
  });

  test("the request's raw body is let go once it is queued, and its coding with it", async () => {
    const req: TelemetryRequest = request();

    await CompatibleIngestService.enqueue({
      req: req,
      surface: TelemetryIngestSurface.Loki,
      batch: { logs: LOGS },
    });

    expect(req.body).toBeNull();
    expect(req.headers["content-encoding"]).toBeUndefined();
  });
});

describe("CompatibleIngestService.enqueueStaged", () => {
  const staged: (
    signal: CompatibleStagedSignal["signal"],
    payload: JSONObject,
  ) => CompatibleStagedSignal = (
    signal: CompatibleStagedSignal["signal"],
    payload: JSONObject,
  ): CompatibleStagedSignal => {
    return CompatibleTranslation.stage(signal, payload);
  };

  test("each staged body is queued as it is, with the coding it was staged with", async () => {
    const logs: CompatibleStagedSignal = staged("logs", logsOf(2));
    const json: Buffer = Buffer.from(JSON.stringify(metricsOf(1)));
    const metrics: CompatibleStagedSignal = {
      signal: "metrics",
      body: json,
      encoding: "none",
      jsonBytes: json.length,
      records: 1,
    };

    await CompatibleIngestService.enqueueStaged({
      req: request(),
      surface: TelemetryIngestSurface.SplunkHec,
      signals: [logs, metrics],
    });

    expect(
      jobs.map((job: QueuedJob) => {
        return [job.signal, job.contentEncoding, job.contentType];
      }),
    ).toEqual([
      ["logs", "zstd", "application/json"],
      ["metrics", undefined, "application/json"],
    ]);
    expect(jobs[0]!.stored).toEqual(logs.body);
    expect(jobs[1]!.stored).toEqual(json);
    expect(jobs[0]!.body).toEqual(logsOf(2));
    expect(jobs[1]!.body).toEqual(metricsOf(1));
  });

  test("a request's size is shared by the records each staged signal holds", async () => {
    await CompatibleIngestService.enqueueStaged({
      req: request(),
      surface: TelemetryIngestSurface.SplunkHec,
      signals: [staged("logs", logsOf(3)), staged("metrics", metricsOf(1))],
      ingestBytes: 1234,
    });

    expect(
      jobs.map((job: QueuedJob) => {
        return [job.signal, job.ingestBytes];
      }),
    ).toEqual([
      ["logs", 926],
      ["metrics", 308],
    ]);
  });

  test("no staged signal is no job, and the request is let go all the same", async () => {
    const req: TelemetryRequest = request();

    const result: Awaited<
      ReturnType<typeof CompatibleIngestService.enqueueStaged>
    > = await CompatibleIngestService.enqueueStaged({
      req: req,
      surface: TelemetryIngestSurface.SplunkHec,
      signals: [],
      ingestBytes: 10,
    });

    expect(jobs).toHaveLength(0);
    expect(result).toEqual({
      queuedLogs: false,
      queuedMetrics: false,
      queuedTraces: false,
      queuedProfiles: false,
    });
    expect(req.body).toBeNull();
  });

  test("the queue failing midway is CompatibleQueueUnavailableError, for a 503", async () => {
    queue["addTraceIngestJob"]!.mockRejectedValue(
      new Error("redis down") as never,
    );

    await expect(
      CompatibleIngestService.enqueueStaged({
        req: request(),
        surface: TelemetryIngestSurface.Sentry,
        signals: [staged("logs", logsOf(1)), staged("traces", tracesOf(1))],
      }),
    ).rejects.toBeInstanceOf(CompatibleQueueUnavailableError);
  });
});

describe("CompatibleIngestService.recordCount", () => {
  test("counts log records across resources and scopes", () => {
    const logs: JSONObject = logsOf(2);
    (logs["resourceLogs"] as Array<JSONObject>).push(
      (logsOf(3)["resourceLogs"] as Array<JSONObject>)[0]!,
    );

    expect(CompatibleIngestService.recordCount(logs, "resourceLogs")).toBe(5);
  });

  test("counts the datapoints of every metric shape", () => {
    const point: JSONObject = { asDouble: 1 };
    const metrics: JSONObject = {
      resourceMetrics: [
        {
          scopeMetrics: [
            {
              metrics: [
                { name: "a", gauge: { dataPoints: [point] } },
                { name: "b", sum: { dataPoints: [point, point] } },
                { name: "c", histogram: { dataPoints: [point] } },
                {
                  name: "d",
                  exponentialHistogram: { dataPoints: [point, point] },
                },
                { name: "e", summary: { dataPoints: [point] } },
                { name: "f" },
              ],
            },
          ],
        },
      ],
    };

    expect(
      CompatibleIngestService.recordCount(metrics, "resourceMetrics"),
    ).toBe(7);
  });

  test("counts spans", () => {
    expect(
      CompatibleIngestService.recordCount(tracesOf(4), "resourceSpans"),
    ).toBe(4);
  });

  test("reads nothing it does not expect as records", () => {
    expect(
      CompatibleIngestService.recordCount(
        {
          resourceLogs: [null, 3, { scopeLogs: "x" }],
        } as unknown as JSONObject,
        "resourceLogs",
      ),
    ).toBe(0);
  });
});

describe("CompatibleIngestService.shareIngestBytes", () => {
  test("shares a size by records, the remainder to the largest fractions, adding up exactly", () => {
    const shares: Array<number | undefined> =
      CompatibleIngestService.shareIngestBytes(
        [
          { signal: "logs", records: 1 },
          { signal: "metrics", records: 1 },
          { signal: "traces", records: 1 },
        ],
        100,
      );

    expect(shares).toEqual([34, 33, 33]);
  });

  test("a job of no records still takes a share: none is counted at nothing", () => {
    expect(
      CompatibleIngestService.shareIngestBytes(
        [
          { signal: "logs", records: 0 },
          { signal: "metrics", records: 9 },
        ],
        1000,
      ),
    ).toEqual([100, 900]);
  });

  test("a fractional size is counted in whole bytes", () => {
    expect(
      CompatibleIngestService.shareIngestBytes(
        [{ signal: "logs", records: 3 }],
        99.9,
      ),
    ).toEqual([99]);
  });

  test("over many shapes, the shares always add up to the size", () => {
    for (let total: number = 0; total < 200; total += 7) {
      for (const records of [
        [1, 1],
        [3, 7],
        [0, 0, 5],
        [1000, 1, 1],
      ]) {
        const shares: Array<number | undefined> =
          CompatibleIngestService.shareIngestBytes(
            records.map((count: number, index: number) => {
              return {
                signal: (["logs", "metrics", "traces"] as const)[index]!,
                records: count,
              };
            }),
            total,
          );

        expect(
          shares.reduce((sum: number, share: number | undefined) => {
            return sum + (share ?? 0);
          }, 0),
        ).toBe(total);
      }
    }
  });

  test("each signal's own size is taken as it is, and a missing one is left to the queue", () => {
    expect(
      CompatibleIngestService.shareIngestBytes(
        [
          { signal: "logs", records: 5 },
          { signal: "traces", records: 1 },
        ],
        { traces: 42.7 },
      ),
    ).toEqual([undefined, 42]);
  });

  test("no size, or one that is no size, leaves every job to the queue", () => {
    for (const size of [undefined, Number.NaN, -1, Infinity]) {
      expect(
        CompatibleIngestService.shareIngestBytes(
          [{ signal: "logs", records: 1 }],
          size,
        ),
      ).toEqual([undefined]);
    }
  });
});

describe("while OneUptime catches up (#12291)", () => {
  const PROJECT_ID: string = "5d3b0f1a-0000-4000-8000-000000000001";
  const KEY_ID: string = "5d3b0f1a-0000-4000-8000-000000000002";

  // The signals refused for the project, as TelemetryIngestShedding decides them.
  let refused: Set<ProductType>;
  // Each job as it was handed to the queue: its signal, and whether it was marked asked about.
  let handed: Array<{ signal: string; isDecided: unknown }>;

  const refusalOf: (signal: ProductType) => TelemetryIngestionBudgetRefusal = (
    signal: ProductType,
  ): TelemetryIngestionBudgetRefusal => {
    return {
      kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
      scope: TelemetryIngestionBudgetScope.Project,
      signal: signal as TelemetryIngestionBudgetRefusal["signal"],
      message: `OneUptime has not yet stored the ${signal} this project already sent. Retry in 30 seconds.`,
      retryAfterSeconds: 30,
      resetsAt: new Date("2026-12-03T10:00:30Z"),
    };
  };

  // A request through the guard: the key's policy on it.
  const keyedRequest: () => TelemetryRequest = (): TelemetryRequest => {
    const req: TelemetryRequest = request();
    (req as unknown as Record<string, unknown>)["ingestionKeyPolicy"] = {
      projectId: new ObjectID(PROJECT_ID),
      ingestionKeyId: new ObjectID(KEY_ID),
    };
    return req;
  };

  const askedSignals: () => Array<unknown> = (): Array<unknown> => {
    return (TelemetryIngestShedding.getRefusal as jest.Mock).mock.calls.map(
      (call: Array<unknown>): unknown => {
        return (call[0] as Record<string, unknown>)["signal"];
      },
    );
  };

  // The queue taking a job of `signal`: noted with whether it came marked asked about.
  const handTo: (
    signal: QueuedJob["signal"],
  ) => (req: unknown) => Promise<void> = (
    signal: QueuedJob["signal"],
  ): ((req: unknown) => Promise<void>) => {
    return async (req: unknown): Promise<void> => {
      handed.push({
        signal: signal,
        isDecided: (req as TelemetryRequest).telemetryIngestShedDecided,
      });
      recordJob(jobs, signal, req as TelemetryRequest);
    };
  };

  beforeEach(() => {
    refused = new Set();
    handed = [];

    jest
      .spyOn(TelemetryIngestShedding, "getRefusal")
      .mockImplementation(((asked: {
        projectId: ObjectID;
        signal: ProductType;
      }): TelemetryIngestionBudgetRefusal | null => {
        expect(asked.projectId.toString()).toBe(PROJECT_ID);
        return refused.has(asked.signal) ? refusalOf(asked.signal) : null;
      }) as never);
    jest
      .spyOn(TelemetryIngestRefusalRecorder, "record")
      .mockImplementation((): void => {});
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    queue["addLogIngestJob"]!.mockImplementation(handTo("logs"));
    queue["addMetricIngestJob"]!.mockImplementation(handTo("metrics"));
    queue["addTraceIngestJob"]!.mockImplementation(handTo("traces"));
    queue["addProfileIngestJob"]!.mockImplementation(handTo("profiles"));
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a request holding a refused signal is refused whole, before any of it is queued", async () => {
    refused.add(ProductType.Traces);

    const enqueued: Promise<unknown> = CompatibleIngestService.enqueue({
      req: keyedRequest(),
      surface: TelemetryIngestSurface.Sentry,
      batch: { logs: LOGS, traces: TRACES, profiles: PROFILES },
    });

    await expect(enqueued).rejects.toBeInstanceOf(TelemetryIngestShedError);
    await expect(enqueued).rejects.toMatchObject({
      refusal: refusalOf(ProductType.Traces),
    });

    // Nothing of it queued: its logs neither, though they were taken.
    expect(jobs).toHaveLength(0);
    expect(handed).toHaveLength(0);

    // Logged as no error: the flood is logged once, where it is decided.
    expect(logger.error).not.toHaveBeenCalled();
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("every signal it became is asked about, in the order they would be queued, until one is refused", async () => {
    refused.add(ProductType.Profiles);

    await expect(
      CompatibleIngestService.enqueue({
        req: keyedRequest(),
        surface: TelemetryIngestSurface.Sentry,
        batch: { logs: LOGS, traces: TRACES, profiles: PROFILES },
      }),
    ).rejects.toBeInstanceOf(TelemetryIngestShedError);

    expect(askedSignals()).toEqual([
      ProductType.Logs,
      ProductType.Traces,
      ProductType.Profiles,
    ]);
    expect(jobs).toHaveLength(0);
  });

  test("the refusal is counted against the key, under the refused signal, once", async () => {
    refused.add(ProductType.Metrics);

    await expect(
      CompatibleIngestService.enqueue({
        req: keyedRequest(),
        surface: TelemetryIngestSurface.SplunkHec,
        batch: { logs: LOGS, metrics: METRICS },
      }),
    ).rejects.toBeInstanceOf(TelemetryIngestShedError);

    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledTimes(1);
    const counted: Record<string, unknown> = (
      TelemetryIngestRefusalRecorder.record as jest.Mock
    ).mock.calls[0]![0] as Record<string, unknown>;
    expect((counted["projectId"] as ObjectID).toString()).toBe(PROJECT_ID);
    expect((counted["ingestionKeyId"] as ObjectID).toString()).toBe(KEY_ID);
    expect(counted["reason"]).toBe(
      TelemetryIngestRefusalReason.QueueBacklogged,
    );
    expect(counted["surface"]).toBe(TelemetryIngestSurface.OtelMetrics);
  });

  test("the queue nearly full for everyone is counted under its own reason", async () => {
    (TelemetryIngestShedding.getRefusal as jest.Mock).mockImplementation(
      ((): TelemetryIngestionBudgetRefusal => {
        return {
          ...refusalOf(ProductType.Logs),
          kind: TelemetryIngestionBudgetRefusalKind.QueueFull,
        };
      }) as never,
    );

    await expect(
      CompatibleIngestService.enqueue({
        req: keyedRequest(),
        surface: TelemetryIngestSurface.Loki,
        batch: { logs: LOGS },
      }),
    ).rejects.toBeInstanceOf(TelemetryIngestShedError);

    expect(
      (
        (TelemetryIngestRefusalRecorder.record as jest.Mock).mock
          .calls[0]![0] as Record<string, unknown>
      )["reason"],
    ).toBe(TelemetryIngestRefusalReason.QueueFull);
  });

  test("a request with no key's policy on it is refused all the same, and counted against none", async () => {
    refused.add(ProductType.Logs);

    await expect(
      CompatibleIngestService.enqueue({
        req: request(),
        surface: TelemetryIngestSurface.Loki,
        batch: { logs: LOGS },
      }),
    ).rejects.toBeInstanceOf(TelemetryIngestShedError);

    expect(TelemetryIngestRefusalRecorder.record).not.toHaveBeenCalled();
  });

  test("a request of taken signals is queued whole, while another signal is refused", async () => {
    refused.add(ProductType.Logs);
    refused.add(ProductType.Profiles);

    const result: Awaited<ReturnType<typeof CompatibleIngestService.enqueue>> =
      await CompatibleIngestService.enqueue({
        req: keyedRequest(),
        surface: TelemetryIngestSurface.Datadog,
        batch: { metrics: METRICS, traces: TRACES },
      });

    expect(
      jobs.map((job: QueuedJob) => {
        return job.signal;
      }),
    ).toEqual(["metrics", "traces"]);
    expect(result.queuedMetrics).toBe(true);
    expect(result.queuedTraces).toBe(true);
    expect(TelemetryIngestRefusalRecorder.record).not.toHaveBeenCalled();
  });

  test("its jobs are marked as asked about, so the queue does not ask again, and the mark is gone once they are queued", async () => {
    const req: TelemetryRequest = keyedRequest();

    await CompatibleIngestService.enqueue({
      req: req,
      surface: TelemetryIngestSurface.SplunkHec,
      batch: { logs: LOGS, metrics: METRICS },
    });

    expect(handed).toEqual([
      { signal: "logs", isDecided: true },
      { signal: "metrics", isDecided: true },
    ]);
    expect(req.telemetryIngestShedDecided).toBeUndefined();
    // Asked once each, here.
    expect(askedSignals()).toEqual([ProductType.Logs, ProductType.Metrics]);
  });

  test("the mark is gone when the queue fails too, which is still CompatibleQueueUnavailableError, logged", async () => {
    const req: TelemetryRequest = keyedRequest();
    queue["addMetricIngestJob"]!.mockRejectedValue(
      new Error("redis down") as never,
    );

    await expect(
      CompatibleIngestService.enqueue({
        req: req,
        surface: TelemetryIngestSurface.SplunkHec,
        batch: { logs: LOGS, metrics: METRICS },
      }),
    ).rejects.toBeInstanceOf(CompatibleQueueUnavailableError);

    expect(req.telemetryIngestShedDecided).toBeUndefined();
    expect(logger.error).toHaveBeenCalled();
  });

  test("a refusal the queue itself makes passes through as it is, unlogged", async () => {
    queue["addTraceIngestJob"]!.mockRejectedValue(
      new TelemetryIngestShedError(refusalOf(ProductType.Traces)) as never,
    );

    await expect(
      CompatibleIngestService.enqueue({
        req: keyedRequest(),
        surface: TelemetryIngestSurface.Sentry,
        batch: { traces: TRACES },
      }),
    ).rejects.toBeInstanceOf(TelemetryIngestShedError);

    expect(logger.error).not.toHaveBeenCalled();
  });

  test("staged signals are asked about the same way: refused whole, nothing queued", async () => {
    refused.add(ProductType.Metrics);

    await expect(
      CompatibleIngestService.enqueueStaged({
        req: keyedRequest(),
        surface: TelemetryIngestSurface.SplunkHec,
        signals: [
          CompatibleTranslation.stage("logs", logsOf(2)),
          CompatibleTranslation.stage("metrics", metricsOf(1)),
        ],
        ingestBytes: 100,
      }),
    ).rejects.toBeInstanceOf(TelemetryIngestShedError);

    expect(jobs).toHaveLength(0);
  });

  test("a request that became nothing is not refused: there is nothing to queue", async () => {
    refused.add(ProductType.Logs);
    refused.add(ProductType.Metrics);

    const result: Awaited<
      ReturnType<typeof CompatibleIngestService.enqueueStaged>
    > = await CompatibleIngestService.enqueueStaged({
      req: keyedRequest(),
      surface: TelemetryIngestSurface.SplunkHec,
      signals: [],
    });

    expect(result).toEqual({
      queuedLogs: false,
      queuedMetrics: false,
      queuedTraces: false,
      queuedProfiles: false,
    });
    expect(askedSignals()).toEqual([]);
  });
});
