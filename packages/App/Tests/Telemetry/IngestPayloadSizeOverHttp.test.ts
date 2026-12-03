import FluentAPI from "../../FeatureSet/Telemetry/API/Fluent";
import ServerMonitorAPI from "../../FeatureSet/Telemetry/API/ServerMonitorIngest/ServerMonitor";
import SyslogAPI from "../../FeatureSet/Telemetry/API/Syslog";
import FluentLogsQueueService from "../../FeatureSet/Telemetry/Services/Queue/FluentLogsQueueService";
import SyslogQueueService from "../../FeatureSet/Telemetry/Services/Queue/SyslogQueueService";
import TelemetryQueueService from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { expressErrorHandler } from "Common/Server/Utils/StartServer";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryIngestAttributionSettings from "Common/Server/Utils/Telemetry/TelemetryIngestAttributionSettings";
import TelemetryIngestionBudgetCounter, {
  TelemetryIngestionBudgetCounterDecision,
  TelemetryIngestionBudgetCounterOutcome,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetCounter";
import TelemetryIngestionBudgetSettings from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetSettings";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import {
  BodyServer,
  SentRequest,
  sendOverHttp,
  startBodyServer,
} from "Common/Tests/Server/TestingUtils/RequestBodyOverHttp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { getEmptyTelemetryIngestionBudgetStoredSettings } from "Common/Types/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

// JSON.stringify as jest.spyOn types it: its last overload.
type Stringify = (
  value: unknown,
  replacer?: Array<string | number> | null,
  space?: string | number,
) => string;
import zlib from "zlib";

/*
 * FLUENT, SYSLOG AND A SERVER MONITOR'S REPORTS ARE MEASURED AS THEY WERE
 * READ (#12290), over HTTP, through StartServer's own middleware, the real
 * routers, the real key check and the real handlers, which reshape the body
 * before they answer. Only the key lookup, the budget's settings and
 * counter, and the queues a batch is handed to are stubbed.
 *
 * OneUptime's own ingest metrics measured these bodies by JSON.stringify of
 * the parsed body: a server monitor's report when the middleware ran, a
 * Fluent or syslog batch once the route had answered - the { entries } or
 * { messages } its handler had made of it. Now each is what was received:
 * its Content-Length, or, sent chunked, the bytes read off the connection -
 * a gzip body's compressed - and nothing is serialized to measure it.
 */

jest.setTimeout(120000);

const KEY: string = "12290000-0000-4000-8000-000000012290";

const policy: TelemetryIngestionKeyPolicy = {
  ingestionKeyId: ObjectID.generate(),
  projectId: ObjectID.generate(),
  keyType: TelemetryIngestionKeyType.Server,
  allowedOrigins: [],
  pinnedServiceName: null,
  isEnabled: true,
  expiresAt: null,
  requestsPerMinuteLimit: null,
  ingestionBudgets: null,
};

interface Recorded {
  value: number;
  attributes?: Record<string, unknown> | undefined;
}

const bytesCounted: Array<Recorded> = [];
const sizesRecorded: Array<Recorded> = [];
const requestsCounted: Array<Recorded> = [];

// What each handler handed its queue: the body as it reshaped it.
const queued: Array<unknown> = [];

let stringify: SpyInstance<Stringify>;
let server: BodyServer;

const TOKEN: Record<string, string> = { "x-oneuptime-token": KEY };
const JSON_TYPE: Record<string, string> = {
  "content-type": "application/json",
};

// Pretty-printed, as some senders send it: its bytes are not its JSON.stringify.
const RECORDS: Buffer = Buffer.from(
  JSON.stringify(
    Array.from({ length: 300 }, (_: unknown, index: number) => {
      return {
        message: `order ${index} placed for customer ü`,
        level: "info",
        "service.name": "checkout",
      };
    }),
    null,
    2,
  ),
);
const NDJSON: Buffer = Buffer.from(
  Array.from({ length: 300 }, (_: unknown, index: number) => {
    return JSON.stringify({ message: `order ${index} placed`, level: "info" });
  }).join("\n"),
);
const SYSLOG_JSON: Buffer = Buffer.from(
  JSON.stringify(
    {
      messages: Array.from({ length: 200 }, (_: unknown, index: number) => {
        return `<13>1 2026-11-22T10:00:00Z web-01 checkout - - order ${index} placed`;
      }),
    },
    null,
    2,
  ),
);
const SYSLOG_LINES: Buffer = Buffer.from(
  Array.from({ length: 200 }, (_: unknown, index: number) => {
    return `<13>1 2026-11-22T10:00:00Z web-01 checkout - - order ${index} placed`;
  }).join("\n"),
);
const REPORT: Buffer = Buffer.from(
  JSON.stringify(
    {
      hostname: "web-01",
      basicInfrastructureMetrics: {
        cpuMetrics: { percentUsed: 12.5 },
        memoryMetrics: { total: 8, free: 4, used: 4, percentUsed: 50 },
      },
      processes: Array.from({ length: 150 }, (_: unknown, pid: number) => {
        return {
          pid,
          name: `worker-${pid}`,
          command: `/usr/bin/worker --id ${pid}`,
        };
      }),
      onlyCheckRequestReceivedAt: false,
    },
    null,
    2,
  ),
);

beforeAll(async () => {
  for (const level of ["error", "warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
  jest
    .spyOn(TelemetryIngestionKeyService, "getPolicyFromSecretKey")
    .mockImplementation(
      async (
        secretKey: string,
      ): Promise<TelemetryIngestionKeyPolicy | null> => {
        return secretKey === KEY ? policy : null;
      },
    );
  jest
    .spyOn(TelemetryIngestionKeyService, "markUsed")
    .mockResolvedValue(undefined);
  jest
    .spyOn(TelemetryIngestRefusalRecorder, "record")
    .mockImplementation((): void => {});
  jest
    .spyOn(TelemetryIngestionBudgetSettings, "getInstanceSettings")
    .mockImplementation(async () => {
      return {
        budgets: getEmptyTelemetryIngestionBudgetStoredSettings(),
        warningPercent: 80,
        resetTime: "00:00",
        timezone: "UTC",
      };
    });
  jest
    .spyOn(TelemetryIngestionBudgetSettings, "getProjectOverrides")
    .mockResolvedValue(null);
  jest
    .spyOn(TelemetryIngestionBudgetCounter, "consume")
    .mockImplementation(
      async (): Promise<TelemetryIngestionBudgetCounterDecision> => {
        return { outcome: TelemetryIngestionBudgetCounterOutcome.Admitted };
      },
    );
  jest
    .spyOn(TelemetryIngestAttributionSettings, "isAttributedProject")
    .mockResolvedValue(false);
  jest
    .spyOn(TelemetryIngestAttributionSettings, "getTeamLabelBudgetProjects")
    .mockResolvedValue(new Set<string>());

  jest
    .spyOn(FluentLogsQueueService, "addFluentLogIngestJob")
    .mockImplementation(async (req: TelemetryRequest): Promise<void> => {
      queued.push(req.body);
    });
  jest
    .spyOn(SyslogQueueService, "addSyslogIngestJob")
    .mockImplementation(async (req: TelemetryRequest): Promise<void> => {
      queued.push(req.body);
    });
  jest
    .spyOn(TelemetryQueueService, "addServerMonitorIngestJob")
    .mockImplementation(
      async (data: { serverMonitorResponse: JSONObject }): Promise<void> => {
        queued.push(data.serverMonitorResponse);
      },
    );

  jest.spyOn(AppMetrics, "getIngestBytesCounter").mockReturnValue({
    add: (value: number, attributes?: Record<string, unknown>): void => {
      bytesCounted.push({ value, attributes });
    },
  } as unknown as ReturnType<typeof AppMetrics.getIngestBytesCounter>);
  jest.spyOn(AppMetrics, "getIngestPayloadBytes").mockReturnValue({
    record: (value: number, attributes?: Record<string, unknown>): void => {
      sizesRecorded.push({ value, attributes });
    },
  } as unknown as ReturnType<typeof AppMetrics.getIngestPayloadBytes>);
  jest.spyOn(AppMetrics, "getIngestCounter").mockReturnValue({
    add: (value: number, attributes?: Record<string, unknown>): void => {
      requestsCounted.push({ value, attributes });
    },
  } as unknown as ReturnType<typeof AppMetrics.getIngestCounter>);
  jest.spyOn(AppMetrics, "getIngestDuration").mockReturnValue({
    record: (): void => {},
  } as unknown as ReturnType<typeof AppMetrics.getIngestDuration>);

  stringify = jest.spyOn(JSON, "stringify");

  // The App's own express app: importing StartServer mounted its middleware.
  const app: ExpressApplication = Express.getExpressApp();

  for (const router of [FluentAPI, SyslogAPI, ServerMonitorAPI]) {
    app.use(["/telemetry", "/"], router);
  }

  app.use(expressErrorHandler);

  server = await startBodyServer(app);
});

afterAll(async () => {
  await server.close();
  jest.restoreAllMocks();
});

beforeEach(() => {
  bytesCounted.length = 0;
  sizesRecorded.length = 0;
  requestsCounted.length = 0;
  queued.length = 0;
  stringify.mockClear();
});

// Once the route has answered and the metrics have recorded it.
async function recorded(sent: SentRequest): Promise<SentRequest> {
  for (
    let turn: number = 0;
    turn < 100 && requestsCounted.length === 0;
    turn++
  ) {
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }

  return sent;
}

function measured(signal: string, surface: string): Array<Recorded> {
  return bytesCounted.filter((each: Recorded): boolean => {
    return (
      each.attributes?.["telemetry.signal"] === signal &&
      each.attributes?.["telemetry.surface"] === surface
    );
  });
}

// Whether a body a handler queued was serialized along the way.
function serialized(body: unknown): boolean {
  return stringify.mock.calls.some(
    (call: Parameters<typeof JSON.stringify>): boolean => {
      return call[0] === body;
    },
  );
}

interface Case {
  how: string;
  headers: Record<string, string>;
  body: Buffer;
  chunked: boolean;
}

const sentEachWay: (
  how: string,
  headers: Record<string, string>,
  body: Buffer,
) => Array<Case> = (
  how: string,
  headers: Record<string, string>,
  body: Buffer,
): Array<Case> => {
  return [
    { how: `${how}, with a Content-Length`, headers, body, chunked: false },
    { how: `${how}, chunked`, headers, body, chunked: true },
    {
      how: `gzip ${how}, with a Content-Length`,
      headers: { ...headers, "content-encoding": "gzip" },
      body: zlib.gzipSync(body),
      chunked: false,
    },
    {
      how: `gzip ${how}, chunked`,
      headers: { ...headers, "content-encoding": "gzip" },
      body: zlib.gzipSync(body),
      chunked: true,
    },
  ];
};

describe("Fluent, syslog and a server monitor's reports are measured as they were read (#12290)", () => {
  test.each([
    ...sentEachWay("a JSON array", JSON_TYPE, RECORDS),
    ...sentEachWay(
      "newline-delimited JSON",
      { "content-type": "application/x-ndjson" },
      NDJSON,
    ),
  ])("Fluent: $how", async (each: Case) => {
    const sent: SentRequest = await recorded(
      await sendOverHttp(server, {
        path: "/fluentd/v1/logs",
        headers: {
          ...each.headers,
          ...TOKEN,
          "x-oneuptime-service-name": "checkout",
        },
        body: each.body,
        chunked: each.chunked,
      }),
    );

    expect(sent.answer.status).toBe(200);
    expect(queued).toHaveLength(1);
    expect(
      ((queued[0] as JSONObject)["entries"] as Array<unknown>).length,
    ).toBe(300);
    // The bytes as they arrived: compressed, for gzip.
    expect(measured("logs", TelemetryIngestSurface.Fluent)).toEqual([
      {
        value: each.body.length,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": TelemetryIngestSurface.Fluent,
        },
      },
    ]);
    expect(
      sizesRecorded.map((size: Recorded) => {
        return size.value;
      }),
    ).toEqual([each.body.length]);
    // Not the { entries } the handler made of it, serialized again.
    expect(serialized(queued[0])).toBe(false);
  });

  test.each([
    /*
     * syslog-ng's HTTP destination: its messages as JSON. A gzip body is
     * read as rsyslog's lines, whatever its type (Syslog.ts), so JSON is
     * sent as it is.
     */
    ...sentEachWay("messages as JSON", JSON_TYPE, SYSLOG_JSON).slice(0, 2),
    // rsyslog's omhttp batches: its lines, gzip-compressed, sent as JSON.
    ...sentEachWay("lines", JSON_TYPE, SYSLOG_LINES).slice(2),
  ])("syslog: $how", async (each: Case) => {
    const sent: SentRequest = await recorded(
      await sendOverHttp(server, {
        path: "/syslog/v1/logs",
        headers: { ...each.headers, ...TOKEN },
        body: each.body,
        chunked: each.chunked,
      }),
    );

    expect(sent.answer.status).toBe(200);
    expect(queued).toHaveLength(1);
    expect(
      ((queued[0] as JSONObject)["messages"] as Array<unknown>).length,
    ).toBe(200);
    expect(measured("logs", TelemetryIngestSurface.Syslog)).toEqual([
      {
        value: each.body.length,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": TelemetryIngestSurface.Syslog,
        },
      },
    ]);
    expect(serialized(queued[0])).toBe(false);
  });

  test.each(sentEachWay("a JSON report", JSON_TYPE, REPORT))(
    "a server monitor's report: $how",
    async (each: Case) => {
      const sent: SentRequest = await recorded(
        await sendOverHttp(server, {
          path: `/server-monitor/response/ingest/${ObjectID.generate().toString()}`,
          headers: each.headers,
          body: each.body,
          chunked: each.chunked,
        }),
      );

      expect(sent.answer.status).toBe(200);
      expect(queued).toHaveLength(1);
      expect((queued[0] as JSONObject)["hostname"]).toBe("web-01");
      expect(measured("server-monitor", "server-monitor")).toEqual([
        {
          value: each.body.length,
          attributes: {
            "telemetry.signal": "server-monitor",
            "telemetry.surface": "server-monitor",
          },
        },
      ]);
    },
  );

  test("a request refused for its key has none of its body measured, as before", async () => {
    const sent: SentRequest = await recorded(
      await sendOverHttp(server, {
        path: "/fluentd/v1/logs",
        headers: {
          ...JSON_TYPE,
          "x-oneuptime-token": "00000000-0000-4000-8000-000000000000",
        },
        body: RECORDS,
      }),
    );

    expect(sent.answer.status).toBe(401);
    expect(queued).toHaveLength(0);
    expect(bytesCounted).toEqual([]);
    expect(requestsCounted[0]!.attributes).toEqual({
      "telemetry.signal": "logs",
      "telemetry.surface": TelemetryIngestSurface.Fluent,
      outcome: "rejected",
    });
  });
});
