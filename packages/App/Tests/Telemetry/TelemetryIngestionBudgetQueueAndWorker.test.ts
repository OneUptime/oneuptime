import { beforeEach, describe, expect, test } from "@jest/globals";
import zlib from "zlib";

/*
 * Telemetry ingestion budgets at the two ends of the telemetry queue (issue
 * #5917):
 *
 *   - the enqueue (TelemetryQueueService.addTelemetryIngestJob) counts a
 *     batch exactly once: not again when a gate already admitted it, at the
 *     stored size when a gate only checked it (Pyroscope), and in Drop mode
 *     when no gate ran (MQTT, the cloud streams, OneUptime's own collectors) -
 *     a batch dropped over a used-up budget stores no body and queues no job;
 *   - the worker (ProcessTelemetry) settles a compressed body counted on
 *     arrival at an estimate, once it has inflated it, on the job's first
 *     attempt only;
 *   - and, for a project with team or label budgets or usage metrics
 *     (#6386, #6355), the job carries what the request path counted, and
 *     the worker hands the ingest service the batch's attribution, at the
 *     size the request path counted it - an OTLP job's, and a Fluent or
 *     syslog job's (#10102).
 *
 * The budget decisions are mocked (TelemetryIngestionBudget is tested on its
 * own, and against a real Valkey); the queue, the body store and the ingest
 * services are mocked so nothing touches Redis, Postgres or ClickHouse.
 */

let capturedHandler: ((job: unknown) => Promise<void>) | null = null;

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: {
      getWorker: (
        _name: unknown,
        handler: (job: unknown) => Promise<void>,
      ): void => {
        capturedHandler = handler;
      },
    },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn().mockResolvedValue(undefined),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
      MarketingEvent: "MarketingEvent",
    },
  };
});

const processLogsFromQueue: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Services/OtelLogsIngestService", () => {
  return { __esModule: true, default: { processLogsFromQueue } };
});
jest.mock("../../FeatureSet/Telemetry/Services/OtelTracesIngestService", () => {
  return {
    __esModule: true,
    default: { processTracesFromQueue: jest.fn() },
  };
});
jest.mock(
  "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService",
  () => {
    return {
      __esModule: true,
      default: { processMetricsFromQueue: jest.fn() },
    };
  },
);
jest.mock(
  "../../FeatureSet/Telemetry/Services/OtelProfilesIngestService",
  () => {
    return {
      __esModule: true,
      default: { processProfilesFromQueue: jest.fn() },
    };
  },
);
jest.mock("../../FeatureSet/Telemetry/Services/SyslogIngestService", () => {
  return { __esModule: true, default: { processSyslogFromQueue: jest.fn() } };
});
jest.mock("../../FeatureSet/Telemetry/Services/FluentLogsIngestService", () => {
  return {
    __esModule: true,
    default: { processFluentLogsFromQueue: jest.fn() },
  };
});
jest.mock(
  "../../FeatureSet/Telemetry/Services/SecurityEventsIngestService",
  () => {
    return {
      __esModule: true,
      default: { processSecurityEventsFromQueue: jest.fn() },
    };
  },
);

const storeBody: jest.Mock = jest.fn().mockResolvedValue("telemetry:body:k");
const readBody: jest.Mock = jest.fn();
const deleteBody: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  return {
    __esModule: true,
    default: { storeBody, readBody, deleteBody },
  };
});

const admit: jest.Mock = jest.fn();
const chargePending: jest.Mock = jest.fn();
const reconcile: jest.Mock = jest.fn();
jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestionBudget", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestionBudget",
  ) as Record<string, unknown>;
  const actualDefault: Record<string, unknown> = actual["default"] as Record<
    string,
    unknown
  >;

  return {
    __esModule: true,
    ...actual,
    default: {
      admit,
      chargePending,
      reconcile,
      toJobCharge: actualDefault["toJobCharge"],
    },
  };
});

const getTeamLabelBudgetProjects: jest.Mock = jest.fn();
const getProjectConfig: jest.Mock = jest.fn();
jest.mock(
  "Common/Server/Utils/Telemetry/TelemetryIngestAttributionSettings",
  () => {
    return {
      __esModule: true,
      default: { getTeamLabelBudgetProjects, getProjectConfig },
    };
  },
);

const forBatch: jest.Mock = jest.fn();
jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestAttribution", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestAttribution",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      isNeededFor: async (projectId: string): Promise<boolean> => {
        return (await getProjectConfig(projectId)) !== null;
      },
      forBatch,
    },
  };
});

jest.mock(
  "isolated-vm",
  () => {
    return {
      __esModule: true,
      default: {},
      Isolate: jest.fn(),
      Reference: jest.fn(),
      Callback: jest.fn(),
      ExternalCopy: jest.fn(),
    };
  },
  { virtual: true },
);

import "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import FluentLogsIngestService from "../../FeatureSet/Telemetry/Services/FluentLogsIngestService";
import SyslogIngestService from "../../FeatureSet/Telemetry/Services/SyslogIngestService";
import TelemetryQueueService, {
  getTelemetryIngestionBudgetSignalForTelemetryType,
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import OtelPayloadDecoder, {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  OtelDecodedPayload,
  OtelPayloadFormat,
  TelemetryBodyMissingError,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import TelemetryIngestLoss from "Common/Server/Utils/Telemetry/TelemetryIngestLoss";
import Queue from "Common/Server/Infrastructure/Queue";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import {
  TelemetryIngestionBudgetAdmissionMode,
  TelemetryIngestionBudgetCharge,
  TelemetryIngestionBudgetJobCharge,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import {
  MAX_COUNTED_INGEST_BODY_BYTES,
  TelemetryIngestBodySize,
} from "Common/Server/Utils/Telemetry/TelemetryIngestBodySize";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import { TelemetryIngestionBudgetScope } from "Common/Types/Telemetry/TelemetryIngestionBudget";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111151";

const charge: (
  overrides?: Partial<TelemetryIngestionBudgetCharge>,
) => TelemetryIngestionBudgetCharge = (
  overrides?: Partial<TelemetryIngestionBudgetCharge>,
): TelemetryIngestionBudgetCharge => {
  return {
    projectId: PROJECT_ID,
    signal: ProductType.Logs,
    dayId: "20261109T0000Z",
    dayTtlSeconds: 1000,
    countedBytes: 120,
    isExact: true,
    isPending: false,
    scopes: [
      {
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: PROJECT_ID,
        dailyBudgetBytes: 1000,
        warningBytes: 800,
        rateLimitBytesPerSecond: null,
      },
    ],
    ...(overrides || {}),
  };
};

const request: (data: {
  body: unknown;
  headers?: Record<string, string>;
  charge?: TelemetryIngestionBudgetCharge | null;
  rawBody?: string;
}) => TelemetryRequest = (data: {
  body: unknown;
  headers?: Record<string, string>;
  charge?: TelemetryIngestionBudgetCharge | null;
  rawBody?: string;
}): TelemetryRequest => {
  const req: Record<string, unknown> = {
    projectId: new ObjectID(PROJECT_ID),
    body: data.body,
    headers: data.headers || {},
    productType: ProductType.Logs,
  };

  if (data.charge !== undefined) {
    req["telemetryIngestionBudgetCharge"] = data.charge;
  }

  if (data.rawBody !== undefined) {
    req["rawBody"] = data.rawBody;
  }

  return req as unknown as TelemetryRequest;
};

const enqueuedJob: () => TelemetryIngestJobData | undefined = ():
  | TelemetryIngestJobData
  | undefined => {
  const calls: Array<Array<unknown>> = (Queue.addJob as unknown as jest.Mock)
    .mock.calls;
  return calls.length > 0
    ? (calls[calls.length - 1]![3] as TelemetryIngestJobData)
    : undefined;
};

/*
 * The batch a syslog, Fluent or security events job was queued with: staged
 * out of the job (#12279), as the worker reads it back.
 */
const stagedBatch: () => Promise<unknown> = async (): Promise<unknown> => {
  const job: TelemetryIngestJobData = enqueuedJob()!;

  expect(job.requestBody).toBeUndefined();
  expect(job.bodyKey).toBe("telemetry:body:k");

  const stored: Buffer = storeBody.mock.calls[
    storeBody.mock.calls.length - 1
  ]![0] as Buffer;

  return JSON.parse(
    (await OtelPayloadDecoder.decompress(stored, job.bodyEncoding!)).toString(
      "utf8",
    ),
  );
};

const lastMeasure: () => TelemetryIngestBodySize =
  (): TelemetryIngestBodySize => {
    const call: Record<string, unknown> = admit.mock.calls[
      admit.mock.calls.length - 1
    ]![0] as Record<string, unknown>;

    return (call["measure"] as () => TelemetryIngestBodySize)();
  };

beforeEach(() => {
  jest.clearAllMocks();
  storeBody.mockResolvedValue("telemetry:body:k");
  admit.mockResolvedValue({ refusal: null, charge: null });
  chargePending.mockImplementation(
    async (data: {
      charge: TelemetryIngestionBudgetCharge;
      size: TelemetryIngestBodySize;
    }) => {
      return {
        ...data.charge,
        countedBytes: data.size.bytes,
        isExact: data.size.isExact,
        isPending: false,
      };
    },
  );
  reconcile.mockResolvedValue(undefined);
  getTeamLabelBudgetProjects.mockResolvedValue(new Set<string>());
  getProjectConfig.mockResolvedValue(null);
  forBatch.mockResolvedValue({ attribution: true });
});

describe("which queued telemetry is budgeted", () => {
  test("logs, syslog and Fluent count as logs; each OTel signal and security events as themselves", () => {
    expect(
      getTelemetryIngestionBudgetSignalForTelemetryType(TelemetryType.Logs),
    ).toBe(ProductType.Logs);
    expect(
      getTelemetryIngestionBudgetSignalForTelemetryType(TelemetryType.Syslog),
    ).toBe(ProductType.Logs);
    expect(
      getTelemetryIngestionBudgetSignalForTelemetryType(
        TelemetryType.FluentLogs,
      ),
    ).toBe(ProductType.Logs);
    expect(
      getTelemetryIngestionBudgetSignalForTelemetryType(TelemetryType.Traces),
    ).toBe(ProductType.Traces);
    expect(
      getTelemetryIngestionBudgetSignalForTelemetryType(TelemetryType.Metrics),
    ).toBe(ProductType.Metrics);
    expect(
      getTelemetryIngestionBudgetSignalForTelemetryType(TelemetryType.Profiles),
    ).toBe(ProductType.Profiles);
    expect(
      getTelemetryIngestionBudgetSignalForTelemetryType(
        TelemetryType.SecurityEvents,
      ),
    ).toBe(ProductType.SecurityEvents);
  });

  test("probe results, monitor evaluations, Kubernetes cost and session replay are not", () => {
    for (const type of [
      TelemetryType.ProbeIngest,
      TelemetryType.ServerMonitorIngest,
      TelemetryType.IncomingRequestIngest,
      TelemetryType.TelemetryMonitorEvaluation,
      TelemetryType.KubernetesCostIngest,
      TelemetryType.SessionReplay,
    ]) {
      expect(getTelemetryIngestionBudgetSignalForTelemetryType(type)).toBe(
        null,
      );
    }
  });
});

describe("the enqueue counts a batch once", () => {
  test("a batch no gate saw (MQTT, a cloud stream) is decided here, in Drop mode, at its stored size", async () => {
    const body: Record<string, unknown> = { resourceMetrics: [{ a: 1 }] };

    await TelemetryQueueService.addMetricIngestJob(request({ body: body }));

    expect(admit).toHaveBeenCalledTimes(1);
    const call: Record<string, unknown> = admit.mock.calls[0]![0] as Record<
      string,
      unknown
    >;
    expect(call["mode"]).toBe(TelemetryIngestionBudgetAdmissionMode.Drop);
    expect(call["signal"]).toBe(ProductType.Metrics);
    expect(lastMeasure()).toEqual({
      bytes: Buffer.byteLength(JSON.stringify(body)),
      isExact: true,
    });
    expect(Queue.addJob).toHaveBeenCalledTimes(1);
  });

  test("a batch over a used-up budget is dropped: no body is stored and no job is queued", async () => {
    admit.mockResolvedValue({
      refusal: { kind: "daily-budget-exhausted" },
      charge: null,
    });

    await TelemetryQueueService.addMetricIngestJob(
      request({ body: { resourceMetrics: [] } }),
    );

    expect(storeBody).not.toHaveBeenCalled();
    expect(Queue.addJob).not.toHaveBeenCalled();
  });

  /*
   * A batch the queue refuses is answered 5xx and sent again by its
   * exporter, so no job will ever read the body stored for it: reclaimed at
   * once, not left in Valkey for the body's six-hour TTL.
   */
  test("a batch whose job cannot be queued has its stored body deleted", async () => {
    (Queue.addJob as unknown as jest.Mock).mockRejectedValueOnce(
      new Error("OOM command not allowed when used memory > 'maxmemory'"),
    );

    await expect(
      TelemetryQueueService.addLogIngestJob(
        request({ body: Buffer.from("raw"), charge: charge() }),
      ),
    ).rejects.toThrow(/OOM command not allowed/);

    expect(storeBody).toHaveBeenCalledTimes(1);
    expect(deleteBody).toHaveBeenCalledWith("telemetry:body:k");
  });

  test("a queued batch keeps its body for its job", async () => {
    await TelemetryQueueService.addLogIngestJob(
      request({ body: Buffer.from("raw"), charge: charge() }),
    );

    expect(deleteBody).not.toHaveBeenCalled();
  });

  test("a batch a gate already counted is not counted again, and carries its charge so the worker can settle stored ClickHouse row bytes", async () => {
    await TelemetryQueueService.addLogIngestJob(
      request({ body: Buffer.from("raw"), charge: charge() }),
    );

    expect(admit).not.toHaveBeenCalled();
    expect(chargePending).not.toHaveBeenCalled();
    expect(Queue.addJob).toHaveBeenCalledTimes(1);
    expect(enqueuedJob()?.ingestionBudgetCharge).toEqual(
      expect.objectContaining({
        dayId: "20261109T0000Z",
        signalSlug: "logs",
        countedBytes: 120,
        isExact: true,
      }),
    );
  });

  test("a batch a gate decided without counting (no budget) is queued as it is", async () => {
    await TelemetryQueueService.addLogIngestJob(
      request({ body: Buffer.from("raw"), charge: null }),
    );

    expect(admit).not.toHaveBeenCalled();
    expect(enqueuedJob()?.ingestionBudgetCharge).toBeUndefined();
  });

  test("a compressed body counted at an estimate carries its charge to the worker", async () => {
    await TelemetryQueueService.addLogIngestJob(
      request({
        body: zlib.gzipSync(Buffer.from("y".repeat(3000))),
        headers: { "content-encoding": "gzip" },
        charge: charge({ isExact: false, countedBytes: 3000 }),
      }),
    );

    const jobCharge: TelemetryIngestionBudgetJobCharge | undefined =
      enqueuedJob()?.ingestionBudgetCharge;

    expect(jobCharge).toEqual({
      dayId: "20261109T0000Z",
      signalSlug: "logs",
      countedBytes: 3000,
      isExact: false,
      scopes: [
        {
          scope: TelemetryIngestionBudgetScope.Project,
          scopeId: PROJECT_ID,
          warningBytes: 800,
        },
      ],
    });
  });

  test("a project with team or label budgets carries even an exact charge, for the worker to take back what one drops", async () => {
    getTeamLabelBudgetProjects.mockResolvedValue(new Set([PROJECT_ID]));

    await TelemetryQueueService.addLogIngestJob(
      request({ body: Buffer.from("raw"), charge: charge({ isExact: true }) }),
    );

    expect(enqueuedJob()?.ingestionBudgetCharge).toEqual(
      expect.objectContaining({ countedBytes: 120, isExact: true }),
    );
  });

  test("an OTLP/gRPC export carries the size it was counted at, for the worker to share out", async () => {
    const req: TelemetryRequest = request({
      body: { resourceLogs: [] },
      charge: charge(),
    });
    (req as unknown as Record<string, unknown>)["telemetryIngestBytes"] = 777.6;

    await TelemetryQueueService.addLogIngestJob(req);

    expect(enqueuedJob()?.ingestBytes).toBe(777);
  });

  test("a batch only checked at the gate (Pyroscope) is counted now, at the size it is stored with", async () => {
    const body: Record<string, unknown> = { resourceProfiles: [{ p: 1 }] };

    await TelemetryQueueService.addProfileIngestJob(
      request({ body: body, charge: charge({ isPending: true }) }),
    );

    expect(admit).not.toHaveBeenCalled();
    expect(chargePending).toHaveBeenCalledTimes(1);
    expect(chargePending.mock.calls[0]![0].size).toEqual({
      bytes: Buffer.byteLength(JSON.stringify(body)),
      isExact: true,
    });
    // Carries the charge so the worker can settle stored ClickHouse row bytes.
    expect(enqueuedJob()?.ingestionBudgetCharge).toEqual(
      expect.objectContaining({
        countedBytes: Buffer.byteLength(JSON.stringify(body)),
        isExact: true,
      }),
    );
  });

  test("a compatible endpoint's batch checked at the door is counted at its body decompressed, not at the OTLP JSON it became", async () => {
    // What a remote write request of 42 bytes, snappy undone, became.
    const body: Record<string, unknown> = {
      resourceMetrics: [{ scopeMetrics: [{ metrics: [{ name: "up" }] }] }],
    };
    const req: TelemetryRequest = request({
      body: body,
      charge: charge({ isPending: true, signal: ProductType.Metrics }),
    });
    (req as unknown as Record<string, unknown>)["telemetryIngestBytes"] = 42;

    await TelemetryQueueService.addMetricIngestJob(req);

    expect(chargePending).toHaveBeenCalledTimes(1);
    expect(chargePending.mock.calls[0]![0].size).toEqual({
      bytes: 42,
      isExact: true,
    });
    // The same number the worker shares out over the batch's resources.
    expect(enqueuedJob()?.ingestBytes).toBe(42);
  });

  test("a batch no gate saw that carries its counted size is decided at that size", async () => {
    const req: TelemetryRequest = request({
      body: { resourceMetrics: [{ scopeMetrics: [] }] },
    });
    (req as unknown as Record<string, unknown>)["telemetryIngestBytes"] = 9;

    await TelemetryQueueService.addMetricIngestJob(req);

    expect(admit).toHaveBeenCalledTimes(1);
    expect(lastMeasure()).toEqual({ bytes: 9, isExact: true });
  });

  /*
   * A compatible endpoint's batch comes as its OTLP JSON, zstd-coded
   * (CompatibleTranslation, #12278): counted, as it was when it came as an
   * object, at the size the endpoint hands in - never at the compressed
   * bytes stored, nor at an estimate the worker would settle.
   */
  test("a compatible endpoint's staged batch checked at the door is counted at the size it hands in, not at the bytes stored", async () => {
    const json: Buffer = Buffer.from(
      JSON.stringify({
        resourceMetrics: [{ scopeMetrics: [{ metrics: [{ name: "up" }] }] }],
      }),
    );
    const req: TelemetryRequest = request({
      body: zlib.zstdCompressSync(json),
      headers: {
        "content-type": "application/json",
        "content-encoding": "zstd",
      },
      charge: charge({ isPending: true, signal: ProductType.Metrics }),
    });
    (req as unknown as Record<string, unknown>)["telemetryIngestBytes"] = 42;

    await TelemetryQueueService.addMetricIngestJob(req);

    expect(chargePending).toHaveBeenCalledTimes(1);
    expect(chargePending.mock.calls[0]![0].size).toEqual({
      bytes: 42,
      isExact: true,
    });
    // Carries the charge so the worker can settle stored ClickHouse row bytes.
    expect(enqueuedJob()?.ingestionBudgetCharge).toEqual(
      expect.objectContaining({ countedBytes: 42, isExact: true }),
    );
    expect(enqueuedJob()?.ingestBytes).toBe(42);
    expect(enqueuedJob()?.bodyFormat).toBe(OtelPayloadFormat.Json);
    expect(enqueuedJob()?.bodyEncoding).toBe("zstd");
    expect(storeBody.mock.calls[0]![0]).toEqual(zlib.zstdCompressSync(json));
  });

  test("a staged batch no gate saw (a HEC batch's metric events) is decided at the size it carries", async () => {
    const req: TelemetryRequest = request({
      body: zlib.zstdCompressSync(Buffer.from('{"resourceMetrics":[]}')),
      headers: {
        "content-type": "application/json",
        "content-encoding": "zstd",
      },
    });
    (req as unknown as Record<string, unknown>)["telemetryIngestBytes"] = 9;

    await TelemetryQueueService.addMetricIngestJob(req);

    expect(admit).toHaveBeenCalledTimes(1);
    expect(lastMeasure()).toEqual({ bytes: 9, isExact: true });
  });

  test("its job's body is read back as the JSON it was, by the worker's decoder", async () => {
    const json: string = JSON.stringify({
      resourceLogs: [{ scopeLogs: [{ logRecords: [{ body: {} }] }] }],
    });
    const req: TelemetryRequest = request({
      body: zlib.zstdCompressSync(Buffer.from(json)),
      headers: {
        "content-type": "application/json",
        "content-encoding": "zstd",
      },
      charge: null,
    });
    (req as unknown as Record<string, unknown>)["telemetryIngestBytes"] =
      Buffer.byteLength(json);

    await TelemetryQueueService.addLogIngestJob(req);

    const stored: Buffer = storeBody.mock.calls[0]![0] as Buffer;
    const job: TelemetryIngestJobData = enqueuedJob()!;

    expect(
      (await OtelPayloadDecoder.decompress(stored, job.bodyEncoding!)).toString(
        "utf8",
      ),
    ).toBe(json);
  });

  test("a raw gzip body no gate saw is sized from its trailer and settled by the worker", async () => {
    admit.mockImplementation(
      async (data: { measure: () => TelemetryIngestBodySize }) => {
        return {
          refusal: null,
          charge: charge({
            ...data.measure(),
            countedBytes: data.measure().bytes,
          }),
        };
      },
    );

    await TelemetryQueueService.addLogIngestJob(
      request({
        body: zlib.gzipSync(Buffer.from("z".repeat(9000))),
        headers: { "content-encoding": "gzip" },
      }),
    );

    expect(lastMeasure()).toEqual({ bytes: 9000, isExact: false });
    expect(enqueuedJob()?.ingestionBudgetCharge?.countedBytes).toBe(9000);
  });

  test("a parsed syslog batch no gate saw is sized from the text the parser kept", async () => {
    const rawBody: string = "<14>hello world";

    await TelemetryQueueService.addTelemetryIngestJob(
      request({ body: { messages: ["x"] }, rawBody: rawBody }),
      TelemetryType.Syslog,
    );

    expect(lastMeasure()).toEqual({
      bytes: Buffer.byteLength(rawBody),
      isExact: true,
    });
    expect(await stagedBatch()).toEqual({ messages: ["x"] });
  });
});

describe("the worker settles a compressed body's real size", () => {
  const plain: Buffer = Buffer.from(
    JSON.stringify({
      resourceLogs: [
        { scopeLogs: [{ logRecords: [{ body: "x".repeat(4000) }] }] },
      ],
    }),
  );

  const jobCharge: TelemetryIngestionBudgetJobCharge = {
    dayId: "20261109T0000Z",
    signalSlug: "logs",
    countedBytes: 100,
    scopes: [
      {
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: PROJECT_ID,
        warningBytes: null,
      },
    ],
  };

  const runJob: (data: {
    attemptsMade: number;
    withCharge: boolean;
    bodyGone?: boolean;
    wasHandedBack?: boolean;
  }) => Promise<void> = async (data: {
    attemptsMade: number;
    withCharge: boolean;
    bodyGone?: boolean;
    wasHandedBack?: boolean;
  }): Promise<void> => {
    readBody.mockResolvedValue(data.bodyGone ? null : zlib.deflateSync(plain));

    const jobData: TelemetryIngestJobData = {
      type: TelemetryType.Logs,
      projectId: PROJECT_ID,
      bodyKey: "telemetry:body:k",
      bodyFormat: OtelPayloadFormat.Json,
      bodyEncoding: "deflate",
      productType: ProductType.Logs,
      requestHeaders: {},
      ingestionTimestamp: new Date(),
      ...(data.withCharge ? { ingestionBudgetCharge: jobCharge } : {}),
      ...(data.wasHandedBack ? { wasHandedBack: true } : {}),
    };

    await capturedHandler!({
      id: "job-1",
      name: "ProcessTelemetry",
      data: jobData,
      attemptsMade: data.attemptsMade,
    });
  };

  test("adds what the deflate body really was to the day it was counted on", async () => {
    await runJob({ attemptsMade: 0, withCharge: true });

    expect(processLogsFromQueue).toHaveBeenCalledTimes(1);
    expect(reconcile).toHaveBeenCalledWith({
      charge: jobCharge,
      decodedBytes: plain.length,
    });
  });

  test("settles nothing on a retry, which would add the same difference again", async () => {
    await runJob({ attemptsMade: 1, withCharge: true });

    expect(processLogsFromQueue).toHaveBeenCalledTimes(1);
    expect(reconcile).not.toHaveBeenCalled();
  });

  /*
   * A worker that shut down while ClickHouse refused the job's rows handed
   * the job back without using an attempt (ProcessTelemetry): its first run
   * settled the charge, so this one must not settle it again.
   */
  test("settles nothing for a job handed back after its first run settled it", async () => {
    await runJob({ attemptsMade: 0, withCharge: true, wasHandedBack: true });

    expect(processLogsFromQueue).toHaveBeenCalledTimes(1);
    expect(reconcile).not.toHaveBeenCalled();
  });

  test("settles nothing for a job counted exactly, or whose body is gone", async () => {
    const recordLoss: jest.SpyInstance = jest
      .spyOn(TelemetryIngestLoss, "record")
      .mockImplementation(() => {});

    try {
      await runJob({ attemptsMade: 0, withCharge: false });

      // A body that ran out before its job ran: the batch is lost, said so.
      await expect(
        runJob({ attemptsMade: 0, withCharge: true, bodyGone: true }),
      ).rejects.toThrow(/was gone when its worker came to it/);

      expect(reconcile).not.toHaveBeenCalled();
      expect(recordLoss).toHaveBeenCalledTimes(1);
    } finally {
      recordLoss.mockRestore();
    }
  });
  test("settles stored ClickHouse row bytes when the ingest service records them on the batch meter (including exact wire charges)", async () => {
    processLogsFromQueue.mockImplementationOnce(
      async (req: {
        telemetryIngestionBudgetMeter?: {
          recordRow: (data: {
            tableName: string;
            row: Record<string, unknown>;
          }) => number;
        } | null;
      }) => {
        req.telemetryIngestionBudgetMeter?.recordRow({
          tableName: "LogItemV2",
          row: {
            projectId: PROJECT_ID,
            primaryEntityId: PROJECT_ID,
            primaryEntityType: "OpenTelemetry",
            body: "a".repeat(20_000),
          },
        });
      },
    );

    const exactCharge: TelemetryIngestionBudgetJobCharge = {
      ...jobCharge,
      isExact: true,
    };

    readBody.mockResolvedValue(plain);

    await capturedHandler!({
      id: "job-stored-1",
      name: "ProcessTelemetry",
      data: {
        type: TelemetryType.Logs,
        projectId: PROJECT_ID,
        bodyKey: "telemetry:body:k",
        bodyFormat: OtelPayloadFormat.Json,
        bodyEncoding: "none",
        productType: ProductType.Logs,
        requestHeaders: {},
        ingestionTimestamp: new Date(),
        ingestionBudgetCharge: exactCharge,
      } as TelemetryIngestJobData,
      attemptsMade: 0,
    });

    expect(reconcile).toHaveBeenCalledTimes(1);
    const call: { charge: unknown; storedBytes?: number } = reconcile.mock
      .calls[0]![0] as { charge: unknown; storedBytes?: number };
    expect(call.charge).toEqual(exactCharge);
    expect(call.storedBytes).toBeGreaterThan(20_000);
  });

  test("settles storedBytes=0 when all records in the batch were dropped by a drop filter", async () => {
    processLogsFromQueue.mockImplementationOnce(
      async (req: {
        telemetryIngestionBudgetMeter?: {
          recordDroppedRows: () => void;
        } | null;
      }) => {
        req.telemetryIngestionBudgetMeter?.recordDroppedRows();
      },
    );

    await runJob({ attemptsMade: 0, withCharge: true });

    expect(reconcile).toHaveBeenCalledWith({
      charge: jobCharge,
      storedBytes: 0,
    });
  });

  test("settles stored ClickHouse row bytes for Syslog, FluentLogs, and SecurityEvents jobs", async () => {
    const syslogMock: jest.Mock =
      SyslogIngestService.processSyslogFromQueue as unknown as jest.Mock;
    const fluentMock: jest.Mock =
      FluentLogsIngestService.processFluentLogsFromQueue as unknown as jest.Mock;
    const securityMock: jest.Mock = (
      await import(
        "../../FeatureSet/Telemetry/Services/SecurityEventsIngestService"
      )
    ).default.processSecurityEventsFromQueue as unknown as jest.Mock;

    for (const [type, mockFn, tableName, signalSlug] of [
      [TelemetryType.Syslog, syslogMock, "LogItemV2", "logs"],
      [TelemetryType.FluentLogs, fluentMock, "LogItemV2", "logs"],
      [
        TelemetryType.SecurityEvents,
        securityMock,
        "SecurityEventV2",
        "security-events",
      ],
    ] as Array<[TelemetryType, jest.Mock, string, string]>) {
      jest.clearAllMocks();
      reconcile.mockResolvedValue(undefined);
      getProjectConfig.mockResolvedValue(null);

      mockFn.mockImplementationOnce(
        async (req: {
          telemetryIngestionBudgetMeter?: {
            recordRow: (data: {
              tableName: string;
              row: Record<string, unknown>;
            }) => number;
          } | null;
        }) => {
          req.telemetryIngestionBudgetMeter?.recordRow({
            tableName: tableName,
            row: {
              projectId: PROJECT_ID,
              primaryEntityId: PROJECT_ID,
              primaryEntityType: "OpenTelemetry",
              body: "x".repeat(1500),
            },
          });
        },
      );

      const batchCharge: TelemetryIngestionBudgetJobCharge = {
        ...jobCharge,
        signalSlug: signalSlug,
        isExact: true,
      };

      await capturedHandler!({
        id: `job-${type}`,
        name: "ProcessTelemetry",
        data: {
          type: type,
          projectId: PROJECT_ID,
          requestBody: { messages: ["hi"], entries: [], events: [] },
          requestHeaders: {},
          ingestionTimestamp: new Date(),
          ingestionBudgetCharge: batchCharge,
        } as TelemetryIngestJobData,
        attemptsMade: 0,
      });

      expect(reconcile).toHaveBeenCalledTimes(1);
      const call: { charge: unknown; storedBytes?: number } = reconcile.mock
        .calls[0]![0] as { charge: unknown; storedBytes?: number };
      expect(call.charge).toEqual(batchCharge);
      expect(call.storedBytes).toBeGreaterThan(1500);
    }
  });
});

describe("the worker attributes a batch of a project that needs it", () => {
  const plain: Buffer = Buffer.from(
    JSON.stringify({
      resourceLogs: [{ scopeLogs: [{ logRecords: [{ body: "x" }] }] }],
    }),
  );

  const runJob: (data: {
    attemptsMade: number;
    ingestBytes?: number;
  }) => Promise<void> = async (data: {
    attemptsMade: number;
    ingestBytes?: number;
  }): Promise<void> => {
    readBody.mockResolvedValue(plain);

    const jobData: TelemetryIngestJobData = {
      type: TelemetryType.Logs,
      projectId: PROJECT_ID,
      bodyKey: "telemetry:body:k",
      bodyFormat: OtelPayloadFormat.Json,
      bodyEncoding: "none",
      productType: ProductType.Logs,
      requestHeaders: {},
      ingestionTimestamp: new Date("2026-11-09T12:00:00Z"),
      ...(data.ingestBytes !== undefined
        ? { ingestBytes: data.ingestBytes }
        : {}),
    };

    await capturedHandler!({
      id: "job-2",
      name: "ProcessTelemetry",
      data: jobData,
      attemptsMade: data.attemptsMade,
    });
  };

  test("hands the ingest service none for a project that needs none, and never asks", async () => {
    await runJob({ attemptsMade: 0 });

    expect(forBatch).not.toHaveBeenCalled();
    expect(
      (processLogsFromQueue.mock.calls[0]![0] as Record<string, unknown>)[
        "telemetryIngestAttribution"
      ],
    ).toBe(null);
  });

  test("shares out the body's size, decoded, as the request path settles it", async () => {
    getProjectConfig.mockResolvedValue({ publishesUsageMetrics: true });

    await runJob({ attemptsMade: 0 });

    expect(forBatch).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        signal: ProductType.Logs,
        bytes: plain.length,
        isRetry: false,
      }),
    );
    expect(
      (processLogsFromQueue.mock.calls[0]![0] as Record<string, unknown>)[
        "telemetryIngestAttribution"
      ],
    ).toEqual({ attribution: true });
  });

  test("shares out an OTLP/gRPC export's counted size, and a retry counts nothing again", async () => {
    getProjectConfig.mockResolvedValue({ publishesUsageMetrics: true });

    await runJob({ attemptsMade: 2, ingestBytes: 4096 });

    expect(forBatch).toHaveBeenCalledWith(
      expect.objectContaining({ bytes: 4096, isRetry: true }),
    );
  });
});

describe("OtelPayloadDecoder.decodeFromQueueMeasured", () => {
  test("answers the size of the body once inflated, for every coding", async () => {
    const plain: Buffer = Buffer.from(JSON.stringify({ resourceSpans: [] }));

    for (const [encoding, stored] of [
      ["none", plain],
      ["gzip", zlib.gzipSync(plain)],
      ["deflate", zlib.deflateSync(plain)],
      ["zstd", zlib.zstdCompressSync(plain)],
    ] as Array<["none" | "gzip" | "deflate" | "zstd", Buffer]>) {
      readBody.mockResolvedValue(stored);

      const decoded: OtelDecodedPayload =
        await OtelPayloadDecoder.decodeFromQueueMeasured({
          productType: ProductType.Traces,
          format: OtelPayloadFormat.Json,
          encoding: encoding,
          bodyKey: "telemetry:body:k",
        });

      expect(decoded.decodedBytes).toBe(plain.length);
      expect(decoded.body).toEqual({ resourceSpans: [] });
    }
  });

  test("says the body is gone, rather than answering an empty one", async () => {
    readBody.mockResolvedValue(null);

    await expect(
      OtelPayloadDecoder.decodeFromQueueMeasured({
        productType: ProductType.Traces,
        format: OtelPayloadFormat.Json,
        encoding: "none",
        bodyKey: "telemetry:body:k",
      }),
    ).rejects.toBeInstanceOf(TelemetryBodyMissingError);
  });

  test("never counts a body past what the worker would inflate", () => {
    expect(MAX_COUNTED_INGEST_BODY_BYTES).toBe(
      MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    );
  });
});

/*
 * #10102: a Fluent or syslog job carries the size its handler read before
 * it reshaped the body, and the worker hands its ingest service the batch's
 * attribution, as it does an OTLP job's.
 */
describe("a Fluent or syslog batch of a project that needs attribution", () => {
  test("is queued with the size its handler carried, for the worker to share out", async () => {
    for (const type of [TelemetryType.Syslog, TelemetryType.FluentLogs]) {
      jest.clearAllMocks();

      const req: TelemetryRequest = request({
        body: { messages: ["x"] },
        charge: charge({ countedBytes: 640 }),
      });
      (req as unknown as Record<string, unknown>)["telemetryIngestBytes"] = 640;

      await TelemetryQueueService.addTelemetryIngestJob(req, type);

      // Counted once, at the gate: not again here.
      expect(admit).not.toHaveBeenCalled();
      expect(enqueuedJob()?.ingestBytes).toBe(640);
      expect(await stagedBatch()).toEqual({ messages: ["x"] });
    }
  });

  const runJob: (data: {
    type: TelemetryType;
    attemptsMade: number;
    ingestBytes?: number;
    countedBytes?: number;
  }) => Promise<void> = async (data: {
    type: TelemetryType;
    attemptsMade: number;
    ingestBytes?: number;
    countedBytes?: number;
  }): Promise<void> => {
    const jobData: TelemetryIngestJobData = {
      type: data.type,
      projectId: PROJECT_ID,
      requestBody: { messages: ["<14>hello"] },
      requestHeaders: {},
      ingestionTimestamp: new Date("2026-11-09T12:00:00Z"),
      ...(data.ingestBytes !== undefined
        ? { ingestBytes: data.ingestBytes }
        : {}),
      ...(data.countedBytes !== undefined
        ? {
            ingestionBudgetCharge: {
              dayId: "20261109T0000Z",
              signalSlug: "logs",
              countedBytes: data.countedBytes,
              isExact: true,
              scopes: [
                {
                  scope: TelemetryIngestionBudgetScope.Project,
                  scopeId: PROJECT_ID,
                  warningBytes: null,
                },
              ],
            },
          }
        : {}),
    };

    await capturedHandler!({
      id: "job-3",
      name: "ProcessTelemetry",
      data: jobData,
      attemptsMade: data.attemptsMade,
    });
  };

  const handedOver: (type: TelemetryType) => Record<string, unknown> = (
    type: TelemetryType,
  ): Record<string, unknown> => {
    const process: jest.Mock = (type === TelemetryType.Syslog
      ? SyslogIngestService.processSyslogFromQueue
      : FluentLogsIngestService.processFluentLogsFromQueue) as unknown as jest.Mock;

    expect(process).toHaveBeenCalledTimes(1);

    return process.mock.calls[0]![0] as Record<string, unknown>;
  };

  for (const type of [TelemetryType.Syslog, TelemetryType.FluentLogs]) {
    test(`${type}: hands the ingest service none for a project that needs none, and never asks`, async () => {
      await runJob({ type: type, attemptsMade: 0, ingestBytes: 640 });

      expect(forBatch).not.toHaveBeenCalled();
      expect(handedOver(type)["telemetryIngestAttribution"]).toBe(null);
    });

    test(`${type}: shares out the size its handler carried, counted on the day the request path counted it`, async () => {
      getProjectConfig.mockResolvedValue({ publishesUsageMetrics: true });

      await runJob({
        type: type,
        attemptsMade: 0,
        ingestBytes: 640,
        countedBytes: 640,
      });

      expect(forBatch).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_ID,
          signal: ProductType.Logs,
          bytes: 640,
          isRetry: false,
          receivedAt: new Date("2026-11-09T12:00:00Z"),
          gateCharge: expect.objectContaining({
            dayId: "20261109T0000Z",
            countedBytes: 640,
          }),
        }),
      );
      expect(handedOver(type)["telemetryIngestAttribution"]).toEqual({
        attribution: true,
      });
    });

    test(`${type}: a job a release before this one queued is shared out at its charge's count, else at its body as stored`, async () => {
      getProjectConfig.mockResolvedValue({ publishesUsageMetrics: true });

      await runJob({ type: type, attemptsMade: 0, countedBytes: 300 });

      expect(forBatch).toHaveBeenLastCalledWith(
        expect.objectContaining({ bytes: 300 }),
      );

      jest.clearAllMocks();
      getProjectConfig.mockResolvedValue({ publishesUsageMetrics: true });

      await runJob({ type: type, attemptsMade: 0 });

      expect(forBatch).toHaveBeenLastCalledWith(
        expect.objectContaining({
          bytes: Buffer.byteLength(JSON.stringify({ messages: ["<14>hello"] })),
        }),
      );
    });

    test(`${type}: a retry drops what a used-up budget drops, and counts nothing again`, async () => {
      getProjectConfig.mockResolvedValue({ publishesUsageMetrics: true });

      await runJob({ type: type, attemptsMade: 1, ingestBytes: 640 });

      expect(forBatch).toHaveBeenCalledWith(
        expect.objectContaining({ bytes: 640, isRetry: true }),
      );
    });
  }

  test("security events are never attributed: they count against the project's and the key's budgets only", async () => {
    getProjectConfig.mockResolvedValue({ publishesUsageMetrics: true });

    await capturedHandler!({
      id: "job-4",
      name: "ProcessTelemetry",
      data: {
        type: TelemetryType.SecurityEvents,
        projectId: PROJECT_ID,
        requestBody: { events: [] },
        requestHeaders: {},
        ingestionTimestamp: new Date("2026-11-09T12:00:00Z"),
        ingestBytes: 50,
      } as TelemetryIngestJobData,
      attemptsMade: 0,
    });

    expect(forBatch).not.toHaveBeenCalled();
  });
});
