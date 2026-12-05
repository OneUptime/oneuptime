import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import Queue from "Common/Server/Infrastructure/Queue";
import logger from "Common/Server/Utils/Logger";
import {
  ComparedRuns,
  fastestRunsCompared,
} from "Common/Tests/Helpers/FastestRun";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import * as BinaryToBase64Replacer from "../../FeatureSet/Telemetry/Utils/BinaryToBase64Replacer";
import TelemetryQueueService, {
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { OtelPayloadFormat } from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";

/*
 * A BODY ITS PRODUCER BUILT AS OTLP JSON IS STORED WITHOUT THE REPLACER (#12283).
 *
 * The cloud streams, the Vercel drain, Pyroscope and the probe collections
 * hand the queue OTLP JSON they built themselves. The queue wrote every
 * such body with JSON.stringify(body, binaryToBase64Replacer). That calls
 * back into JavaScript for every value and takes JSON.stringify off V8's
 * fast path: about four times the time for a 6 MiB logs body, on the
 * thread that takes the traffic. The replacer is there for proto-loader
 * output, whose ids are Buffers, and none of these bodies hold one. A
 * producer now says its body is plain JSON (bodyIsPlainJson), and the
 * queue writes it with a plain JSON.stringify: the same bytes.
 */

// The Queue module pulls in BullMQ at import time: only the job added matters here.
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn().mockResolvedValue(undefined as never),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
      TelemetryMonitorEvaluation: "TelemetryMonitorEvaluation",
      SessionReplay: "SessionReplay",
      Runbook: "Runbook",
    },
  };
});

// TelemetryBodyStore talks to Redis: the stored bytes are what is checked.
jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  let keyCounter: number = 0;

  return {
    __esModule: true,
    default: {
      storeBody: jest.fn().mockImplementation(() => {
        keyCounter++;
        return Promise.resolve(`telemetry:body:plain-json-${keyCounter}`);
      }),
      readBody: jest.fn(),
      deleteBody: jest.fn(),
    },
  };
});

type Replacer = (this: unknown, key: string, value: unknown) => unknown;

const realReplacer: Replacer = BinaryToBase64Replacer.binaryToBase64Replacer;

const storeBodyMock: jest.Mock = TelemetryBodyStore.storeBody as jest.Mock;
const addJobMock: jest.Mock = Queue.addJob as jest.Mock;

// The CPU time this thread has used: the event loop's, not the collector's or the compiler's.
const cpuNow: () => number = (): number => {
  const usage: NodeJS.CpuUsage =
    typeof process.threadCpuUsage === "function"
      ? process.threadCpuUsage()
      : process.cpuUsage();

  return (usage.user + usage.system) / 1000;
};

/*
 * An OTLP/JSON logs export as the cloud streams and the Vercel drain build
 * it: string ids and times, AnyValue attributes of every kind, and nested
 * JSON as text.
 */
function otlpLogsBody(records: number): JSONObject {
  const logRecords: Array<JSONObject> = [];

  for (let index: number = 0; index < records; index++) {
    const time: string = `${1795000000000 + index}000000`;

    logRecords.push({
      timeUnixNano: time,
      observedTimeUnixNano: time,
      severityNumber: index % 7 === 0 ? 17 : 9,
      severityText: index % 7 === 0 ? "ERROR" : "INFO",
      body: {
        stringValue: `GET /api/orders/${index} served in ${index % 97} ms, "ok" \\ ü ✓`,
      },
      attributes: [
        { key: "http.request.method", value: { stringValue: "GET" } },
        { key: "http.response.status_code", value: { intValue: 200 } },
        { key: "duration.ratio", value: { doubleValue: (index % 97) / 7 } },
        { key: "cache.hit", value: { boolValue: index % 2 === 0 } },
        {
          key: "tags",
          value: {
            arrayValue: {
              values: [{ stringValue: "a" }, { intValue: `${index}` }],
            },
          },
        },
        {
          key: "user",
          value: {
            kvlistValue: {
              values: [
                { key: "id", value: { stringValue: `user-${index % 1000}` } },
              ],
            },
          },
        },
        {
          key: "cloud.payload",
          value: { stringValue: JSON.stringify({ request: index, ok: true }) },
        },
      ],
      traceId: "5b8efff798038103d269b633813fc60c",
      spanId: "eee19b7ec3c1b174",
      flags: 1,
    });
  }

  return {
    resourceLogs: [
      {
        resource: {
          attributes: [
            { key: "service.name", value: { stringValue: "checkout" } },
            { key: "cloud.provider", value: { stringValue: "aws" } },
          ],
        },
        scopeLogs: [
          {
            scope: { name: "oneuptime.cloud-stream", version: "1" },
            logRecords: logRecords,
          },
        ],
      },
    ],
  };
}

function requestOf(data: {
  body: unknown;
  bodyIsPlainJson?: boolean | undefined;
  path?: string | undefined;
}): TelemetryRequest {
  return {
    projectId: ObjectID.generate(),
    headers: {},
    body: data.body,
    path: data.path,
    ...(data.bodyIsPlainJson === undefined
      ? {}
      : { bodyIsPlainJson: data.bodyIsPlainJson }),
  } as unknown as TelemetryRequest;
}

function storedText(callIndex: number = 0): string {
  return (storeBodyMock.mock.calls[callIndex]![0] as Buffer).toString("utf8");
}

function enqueuedJob(callIndex: number = 0): TelemetryIngestJobData {
  return addJobMock.mock.calls[callIndex]![3] as TelemetryIngestJobData;
}

// Each test starts as a fresh process would: no body logged yet.
function forgetLoggedBody(): void {
  (
    TelemetryQueueService as unknown as { isBinaryBodyLogged: boolean }
  ).isBinaryBodyLogged = false;
}

let replacer: SpyInstance<Replacer>;
let warn: SpyInstance<typeof logger.warn>;

// What the queue logged of a body that held binary (the budget settings log their own warnings here).
function binaryBodyWarnings(): Array<string> {
  return warn.mock.calls
    .map((call: Array<unknown>): string => {
      return String(call[0]);
    })
    .filter((message: string): boolean => {
      return message.includes("held a Buffer or a Uint8Array");
    });
}

beforeEach(() => {
  jest.clearAllMocks();
  forgetLoggedBody();
  replacer = jest.spyOn(BinaryToBase64Replacer, "binaryToBase64Replacer");
  warn = jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a body its producer built as OTLP JSON (bodyIsPlainJson)", () => {
  test("is stored as a plain JSON.stringify writes it, without a call to the replacer", async () => {
    const body: JSONObject = otlpLogsBody(50);

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: true }),
      TelemetryType.Logs,
    );

    expect(storeBodyMock).toHaveBeenCalledTimes(1);
    expect(storedText()).toBe(JSON.stringify(body));
    expect(replacer).not.toHaveBeenCalled();
    expect(binaryBodyWarnings()).toEqual([]);

    const job: TelemetryIngestJobData = enqueuedJob();
    expect(job.bodyFormat).toBe(OtelPayloadFormat.Json);
    expect(job.bodyEncoding).toBe("none");
    expect(job.bodyKey).toBe(
      await (storeBodyMock.mock.results[0]!.value as Promise<string>),
    );
  });

  test("is stored byte for byte as the replacer stored it", async () => {
    const body: JSONObject = otlpLogsBody(50);
    const before: Buffer = Buffer.from(JSON.stringify(body, realReplacer));

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: true }),
      TelemetryType.Logs,
    );

    const stored: Buffer = storeBodyMock.mock.calls[0]![0] as Buffer;
    expect(stored.equals(before)).toBe(true);
  });

  test("keeps text that reads like a Buffer's JSON as text: inside a string its quotes are escaped", async () => {
    const body: JSONObject = {
      resourceLogs: [
        {
          scopeLogs: [
            {
              logRecords: [
                {
                  body: { stringValue: '{"type":"Buffer","data":[1,2,3]}' },
                  attributes: [
                    { key: '{"0":1}', value: { stringValue: '{"0":1}' } },
                  ],
                },
              ],
            },
          ],
        },
      ],
    };

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: true }),
      TelemetryType.Logs,
    );

    expect(storedText()).toBe(JSON.stringify(body));
    expect(storedText()).toBe(JSON.stringify(body, realReplacer));
    expect(replacer).not.toHaveBeenCalled();
  });

  test("keeps an empty object (a Pyroscope attribute table's first entry) as an empty object", async () => {
    const body: JSONObject = {
      resourceProfiles: [],
      dictionary: {
        attributeTable: [{ key: "", value: {} }],
        stringTable: [""],
      },
    };

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: true }),
      TelemetryType.Profiles,
    );

    expect(storedText()).toBe(JSON.stringify(body, realReplacer));
    expect(replacer).not.toHaveBeenCalled();
  });

  test("with a Buffer or a Uint8Array in it after all, is written with them as base64, as it always was, and logged once", async () => {
    const traceId: Buffer = Buffer.from(
      "5b8efff798038103d269b633813fc60c",
      "hex",
    );
    const spanId: Uint8Array = new Uint8Array([
      0xee, 0xe1, 0x9b, 0x7e, 0xc3, 0xc1, 0xb1, 0x74,
    ]);
    const body: JSONObject = {
      resourceSpans: [
        { scopeSpans: [{ spans: [{ traceId, spanId, name: "checkout" }] }] },
      ],
    } as unknown as JSONObject;

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: true, path: "/a/producer" }),
      TelemetryType.Traces,
    );

    expect(JSON.parse(storedText())).toEqual({
      resourceSpans: [
        {
          scopeSpans: [
            {
              spans: [
                {
                  traceId: traceId.toString("base64"),
                  spanId: Buffer.from(spanId).toString("base64"),
                  name: "checkout",
                },
              ],
            },
          ],
        },
      ],
    });
    expect(storedText()).toBe(JSON.stringify(body, realReplacer));
    expect(binaryBodyWarnings()).toHaveLength(1);

    const message: string = binaryBodyWarnings()[0]!;
    expect(message).toContain("traces body for /a/producer");
    expect(message).toContain("though its producer set bodyIsPlainJson");

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: true, path: "/a/producer" }),
      TelemetryType.Traces,
    );

    expect(storedText(1)).toBe(JSON.stringify(body, realReplacer));
    expect(binaryBodyWarnings()).toHaveLength(1);
  });

  test("does not carry the flag into the job", async () => {
    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body: otlpLogsBody(3), bodyIsPlainJson: true }),
      TelemetryType.Logs,
    );

    expect(JSON.stringify(enqueuedJob())).not.toContain("bodyIsPlainJson");
  });

  test.each([
    TelemetryType.Logs,
    TelemetryType.Metrics,
    TelemetryType.Traces,
    TelemetryType.Profiles,
  ])("is stored so for %s", async (type: TelemetryType) => {
    const body: JSONObject = otlpLogsBody(5);

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: true }),
      type,
    );

    expect(storedText()).toBe(JSON.stringify(body));
    expect(replacer).not.toHaveBeenCalled();
    expect(enqueuedJob().type).toBe(type);
  });
});

describe("a decoded body its producer did not flag", () => {
  test("still has its Buffers and Uint8Arrays written as base64, through the replacer", async () => {
    const body: JSONObject = {
      resourceProfiles: [
        {
          profileId: Buffer.from("abc"),
          traceBytes: new Uint8Array([1, 2, 3]),
          scopeProfiles: [],
        },
      ],
    } as unknown as JSONObject;

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body }),
      TelemetryType.Profiles,
    );

    expect(replacer).toHaveBeenCalled();
    expect(JSON.parse(storedText())).toEqual({
      resourceProfiles: [
        {
          profileId: Buffer.from("abc").toString("base64"),
          traceBytes: Buffer.from([1, 2, 3]).toString("base64"),
          scopeProfiles: [],
        },
      ],
    });
  });

  test("is logged the first time one held binary, with its signal and path, and only the first time", async () => {
    const body: JSONObject = {
      resourceSpans: [{ traceId: Buffer.from([1, 2, 3, 4]) }],
    } as unknown as JSONObject;

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, path: "/legacy/caller" }),
      TelemetryType.Traces,
    );

    expect(binaryBodyWarnings()).toHaveLength(1);

    const message: string = binaryBodyWarnings()[0]!;
    expect(message).toContain("traces body for /legacy/caller");
    expect(message).toContain("held a Buffer or a Uint8Array");
    expect(message).not.toContain("though its producer set bodyIsPlainJson");

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, path: "/legacy/caller" }),
      TelemetryType.Traces,
    );
    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body: { resourceLogs: [{ id: new Uint8Array([9]) }] } }),
      TelemetryType.Logs,
    );

    expect(binaryBodyWarnings()).toHaveLength(1);
    expect(storeBodyMock).toHaveBeenCalledTimes(3);
  });

  test("that held no binary is written as before and logs nothing", async () => {
    const body: JSONObject = otlpLogsBody(20);

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body }),
      TelemetryType.Logs,
    );

    expect(replacer).toHaveBeenCalled();
    expect(storedText()).toBe(JSON.stringify(body));
    expect(binaryBodyWarnings()).toEqual([]);
  });

  test("does not take a NaN or an Infinity for binary", async () => {
    const body: JSONObject = {
      resourceMetrics: [
        {
          dataPoints: [
            { asDouble: NaN },
            { asDouble: Infinity },
            { asDouble: -0 },
          ],
        },
      ],
    };

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body }),
      TelemetryType.Metrics,
    );

    expect(storedText()).toBe(JSON.stringify(body, realReplacer));
    expect(binaryBodyWarnings()).toEqual([]);
  });

  test("bodyIsPlainJson: false is no flag", async () => {
    const body: JSONObject = otlpLogsBody(2);

    await TelemetryQueueService.addTelemetryIngestJob(
      requestOf({ body, bodyIsPlainJson: false }),
      TelemetryType.Logs,
    );

    expect(replacer).toHaveBeenCalled();
    expect(storedText()).toBe(JSON.stringify(body));
  });

  test("a raw body is stored as it came, whatever the flag says", async () => {
    const raw: Buffer = Buffer.from(JSON.stringify(otlpLogsBody(2)));

    await TelemetryQueueService.addTelemetryIngestJob(
      {
        ...requestOf({ body: raw, bodyIsPlainJson: true }),
        headers: { "content-type": "application/json" },
      } as unknown as TelemetryRequest,
      TelemetryType.Logs,
    );

    expect(storeBodyMock.mock.calls[0]![0]).toBe(raw);
    expect(replacer).not.toHaveBeenCalled();
  });
});

describe("the time a 5 MiB OTLP JSON body takes to write", () => {
  test("is at most half the replacer's when its producer flags it as plain JSON", () => {
    // The replacer as it runs in production, not through the spy.
    jest.restoreAllMocks();

    const body: JSONObject = otlpLogsBody(12_500);
    const plain: TelemetryRequest = requestOf({ body, bodyIsPlainJson: true });
    const unflagged: TelemetryRequest = requestOf({ body });

    expect(JSON.stringify(body).length).toBeGreaterThan(5 * 1024 * 1024);

    const runs: ComparedRuns<string, string> = fastestRunsCompared({
      first: (): string => {
        return TelemetryQueueService.stringifyDecodedBody(
          unflagged,
          TelemetryType.Logs,
        );
      },
      second: (): string => {
        return TelemetryQueueService.stringifyDecodedBody(
          plain,
          TelemetryType.Logs,
        );
      },
      now: cpuNow,
    });

    expect(runs.second.result).toBe(runs.first.result);
    expect(runs.second.inMs * 2).toBeLessThan(runs.first.inMs);
  });
});
