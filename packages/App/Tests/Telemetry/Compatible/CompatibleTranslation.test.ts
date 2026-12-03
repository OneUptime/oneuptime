import v8 from "v8";
import zlib from "zlib";
import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import { COMPATIBLE_JSON_MAX_VALUES } from "Common/Types/Telemetry/CompatibleIngest";
import { binaryToBase64Replacer } from "../../../FeatureSet/Telemetry/Utils/BinaryToBase64Replacer";
import { CompatibleBodyError } from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleBodyDecoding";
import CompatibleTranslation, {
  CompatibleStagedSignal,
  CompatibleTranslationFailure,
  CompatibleTranslationKind,
  CompatibleTranslationResult,
  CompatibleTranslationTask,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslation";
import { DatadogIntakeError } from "../../../FeatureSet/Telemetry/Utils/Compatible/DatadogIntake";
import LokiPush, {
  LokiPushError,
  LokiPushRequestType,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/LokiPush";
import PrometheusRemoteWrite, {
  PrometheusRemoteWriteError,
  PrometheusRemoteWriteVersion,
  WriteRequestV1,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/PrometheusRemoteWrite";
import { SentryEnvelopeError } from "../../../FeatureSet/Telemetry/Utils/Compatible/SentryEnvelope";
import SplunkHec, {
  SplunkHecParseResult,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/SplunkHec";
import OtelPayloadDecoder, {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
} from "../../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import { snappyCompress } from "./SnappyTestCompressor";

/*
 * A compatible endpoint's request translated off the request thread
 * (CompatibleTranslation, #12278): each signal is staged as the very OTLP
 * JSON the queue stored when the endpoint handed it an object - so the
 * worker parses what it parsed before - compressed with zstd, which the
 * worker's own decoder undoes; and a translation's errors cross back to
 * the request thread as the classes the endpoints answer in their own
 * words.
 */

// An error class, as instanceof takes it.
type ErrorClass = new (...args: Array<never>) => Error;

// What the queue stored for an export request handed in as an object.
const asQueuedBefore: (payload: unknown) => string = (
  payload: unknown,
): string => {
  return JSON.stringify(payload, binaryToBase64Replacer);
};

// A staged signal's body, its coding undone by the worker's own decoder.
const workerReads: (signal: CompatibleStagedSignal) => Promise<string> = async (
  signal: CompatibleStagedSignal,
): Promise<string> => {
  return (
    await OtelPayloadDecoder.decompress(signal.body, signal.encoding)
  ).toString("utf8");
};

// "now", which some translations stamp each record with, as such.
const withoutNow: (json: string) => string = (json: string): string => {
  return json.replace(
    /"observedTimeUnixNano":"\d+"/g,
    '"observedTimeUnixNano":"<now>"',
  );
};

const v1: (request: JSONObject) => Buffer = (request: JSONObject): Buffer => {
  return Buffer.from(
    WriteRequestV1.encode(WriteRequestV1.fromObject(request)).finish(),
  );
};

const WRITE: JSONObject = {
  timeseries: [
    {
      labels: [
        { name: "__name__", value: "http_requests_total" },
        { name: "job", value: "checkout" },
        { name: "path", value: '/pay?"quoted"&ünïcode' },
      ],
      samples: [
        { value: 1, timestamp: 1700000000000 },
        { value: 2.5, timestamp: 1700000015000 },
      ],
    },
  ],
};

const failureOf: (promise: Promise<unknown>) => Promise<unknown> = async (
  promise: Promise<unknown>,
): Promise<unknown> => {
  try {
    await promise;
  } catch (error) {
    return error;
  }

  throw new Error("It was expected to fail.");
};

describe("what a translation stages: the OTLP JSON the queue stored before, zstd-coded", () => {
  test("remote write: its metrics, as the request thread queued them, counted at the protobuf", async () => {
    const protobuf: Buffer = v1(WRITE);

    const result: CompatibleTranslationResult =
      await CompatibleTranslation.translate(
        {
          kind: CompatibleTranslationKind.PrometheusRemoteWrite,
          encoding: "snappy",
          version: PrometheusRemoteWriteVersion.V1,
          serviceName: "checkout",
        },
        snappyCompress(protobuf),
      );

    const before: string = asQueuedBefore(
      PrometheusRemoteWrite.toOtlp(
        PrometheusRemoteWrite.decode(protobuf, PrometheusRemoteWriteVersion.V1),
        { serviceName: "checkout" },
      ).metrics,
    );

    expect(result.signals).toHaveLength(1);
    expect(result.signals[0]!.signal).toBe("metrics");
    expect(result.signals[0]!.encoding).toBe("zstd");
    expect(await workerReads(result.signals[0]!)).toBe(before);
    expect(result.signals[0]!.jsonBytes).toBe(Buffer.byteLength(before));
    expect(result.signals[0]!.records).toBe(2);
    // Stored smaller than the JSON it holds.
    expect(result.signals[0]!.body.length).toBeLessThan(
      Buffer.byteLength(before),
    );
    expect(result.ingestBytes).toBe(protobuf.length);
    expect(result.prometheus).toEqual({
      refused: null,
      samplesWritten: 2,
      histogramsWritten: 0,
      exemplarsWritten: 0,
      hasMetrics: true,
    });
  });

  test("Loki: its logs, counted at the protobuf once snappy is undone", async () => {
    const protobuf: Buffer = Buffer.from(
      LokiPushRequestType.encode(
        LokiPushRequestType.fromObject({
          streams: [
            {
              labels: '{job="varlogs", host="web-1"}',
              entries: [
                {
                  timestamp: { seconds: 1700000000, nanos: 5 },
                  line: 'level=error msg="payment failed"',
                },
              ],
            },
          ],
        }),
      ).finish(),
    );

    const result: CompatibleTranslationResult =
      await CompatibleTranslation.translate(
        {
          kind: CompatibleTranslationKind.LokiPush,
          encoding: "none",
          isProtobuf: true,
        },
        snappyCompress(protobuf),
      );

    const before: string = asQueuedBefore(
      LokiPush.toOtlp(LokiPush.parseProtobuf(protobuf), {}).logs,
    );

    expect(withoutNow(await workerReads(result.signals[0]!))).toBe(
      withoutNow(before),
    );
    expect(result.ingestBytes).toBe(protobuf.length);
  });

  test("HEC: a batch's logs and metrics, in the order they are queued, and its refusals answered as HEC's", async () => {
    const text: string =
      '{"time": 1700000000.5, "event": {"message": "payment failed", "level": "error"}}' +
      '{"time": 1700000001, "event": "metric", "fields": {"metric_name:cpu.usage": 42.5}}';

    const result: CompatibleTranslationResult =
      await CompatibleTranslation.translate(
        {
          kind: CompatibleTranslationKind.SplunkHecEvents,
          encoding: "gzip",
          defaults: { host: "web-1" },
        },
        zlib.gzipSync(Buffer.from(text)),
      );

    const parsed: SplunkHecParseResult = SplunkHec.parseEvents(text);

    if ("error" in parsed) {
      throw new Error("The batch was expected to parse.");
    }

    const translation: ReturnType<typeof SplunkHec.eventsToOtlp> =
      SplunkHec.eventsToOtlp(parsed.events, { defaults: { host: "web-1" } });

    expect(
      result.signals.map((signal: CompatibleStagedSignal) => {
        return signal.signal;
      }),
    ).toEqual(["logs", "metrics"]);
    expect(withoutNow(await workerReads(result.signals[0]!))).toBe(
      withoutNow(asQueuedBefore(translation.logs)),
    );
    expect(await workerReads(result.signals[1]!)).toBe(
      asQueuedBefore(translation.metrics),
    );
    expect(result.ingestBytes).toBe(Buffer.byteLength(text));

    const refused: CompatibleTranslationResult =
      await CompatibleTranslation.translate(
        {
          kind: CompatibleTranslationKind.SplunkHecEvents,
          encoding: "none",
          defaults: {},
        },
        Buffer.from('{"event": "fine"}{"time": 1}'),
      );

    const refusal: SplunkHecParseResult = SplunkHec.parseEvents(
      '{"event": "fine"}{"time": 1}',
    );

    if (!("error" in refusal)) {
      throw new Error("The batch was expected to be refused.");
    }

    expect(refused.signals).toEqual([]);
    expect(refused.splunkRefusal).toEqual(SplunkHec.refusalFor(refusal));
    expect(refused.splunkRefusal!.httpStatus).toBe(400);
  });

  test("HEC raw: the lines it held, and none staged for a body of none", async () => {
    const task: CompatibleTranslationTask = {
      kind: CompatibleTranslationKind.SplunkHecRaw,
      encoding: "none",
      defaults: {},
    };

    const lines: CompatibleTranslationResult =
      await CompatibleTranslation.translate(task, Buffer.from("a\nb\n"));
    const none: CompatibleTranslationResult =
      await CompatibleTranslation.translate(task, Buffer.from("\n \n"));

    expect(lines.logCount).toBe(2);
    expect(lines.signals).toHaveLength(1);
    expect(none.logCount).toBe(0);
    expect(none.signals).toEqual([]);
  });

  test("Sentry: each signal counted at the bytes of its own items, and the event's id", async () => {
    const envelope: string = `${[
      JSON.stringify({ event_id: "fc6d8c0c43fc4630ad850ee518f1b9d0" }),
      JSON.stringify({ type: "event" }),
      JSON.stringify({
        event_id: "fc6d8c0c43fc4630ad850ee518f1b9d0",
        timestamp: 1700000000.5,
        level: "error",
        exception: { values: [{ type: "TypeError", value: "x" }] },
      }),
    ].join("\n")}\n`;

    const result: CompatibleTranslationResult =
      await CompatibleTranslation.translate(
        { kind: CompatibleTranslationKind.SentryEnvelope, encoding: "none" },
        Buffer.from(envelope),
      );

    expect(result.eventId).toBe("fc6d8c0c43fc4630ad850ee518f1b9d0");
    expect(
      result.signals.map((signal: CompatibleStagedSignal) => {
        return signal.signal;
      }),
    ).toEqual(["traces"]);
    expect(typeof result.ingestBytes).toBe("object");
    expect((result.ingestBytes as { traces?: number }).traces).toBeGreaterThan(
      0,
    );
  });
});

describe("serialize: the queue's JSON, without the cost of its replacer", () => {
  test("is the replacer's text for what the translators make", () => {
    const payload: JSONObject = {
      resourceLogs: [
        {
          resource: { attributes: [] },
          scopeLogs: [
            {
              logRecords: [
                {
                  timeUnixNano: "1700000000000000000",
                  body: {
                    stringValue: 'quote " backslash \\ ünïcode \u2028 end',
                  },
                  attributes: [
                    { key: "n", value: { doubleValue: 1.5 } },
                    { key: "b", value: { boolValue: false } },
                    { key: "nil", value: null },
                  ],
                  dropped: undefined,
                },
              ],
            },
          ],
        },
      ],
    } as unknown as JSONObject;

    expect(CompatibleTranslation.serialize(payload)).toBe(
      asQueuedBefore(payload),
    );
  });

  test("a Buffer or a Uint8Array that got in is written as base64, as the queue wrote it", () => {
    const payload: JSONObject = {
      bytes: Buffer.from("hi"),
      nested: [{ array: new Uint8Array([1, 2, 3]) }],
    } as unknown as JSONObject;

    const json: string = CompatibleTranslation.serialize(payload);

    expect(json).toBe(asQueuedBefore(payload));
    expect(json).toContain('"aGk="');
    expect(json).toContain('"AQID"');
  });

  test("text that only looks like a Buffer's is left as it is", () => {
    const payload: JSONObject = {
      a: '{"type":"Buffer","data":[104,105]}',
      b: '{"0":1,"1":2}',
    };

    expect(CompatibleTranslation.serialize(payload)).toBe(
      JSON.stringify(payload),
    );
    expect(CompatibleTranslation.serialize(payload)).toBe(
      asQueuedBefore(payload),
    );
  });
});

describe("staging", () => {
  // An export request whose JSON is exactly `bytes` long.
  const logsOfJsonBytes: (bytes: number) => JSONObject = (
    bytes: number,
  ): JSONObject => {
    const empty: number = Buffer.byteLength(
      JSON.stringify({
        resourceLogs: [
          { scopeLogs: [{ logRecords: [{ body: { stringValue: "" } }] }] },
        ],
      }),
    );

    return {
      resourceLogs: [
        {
          scopeLogs: [
            {
              logRecords: [
                { body: { stringValue: "x".repeat(bytes - empty) } },
              ],
            },
          ],
        },
      ],
    };
  };

  test("JSON at the worker's ceiling is staged zstd-coded, and the worker's decoder undoes it", async () => {
    const payload: JSONObject = logsOfJsonBytes(
      MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    );
    const staged: CompatibleStagedSignal = CompatibleTranslation.stage(
      "logs",
      payload,
    );

    expect(staged.jsonBytes).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
    expect(staged.encoding).toBe("zstd");

    const read: Buffer = await OtelPayloadDecoder.decompress(
      staged.body,
      "zstd",
    );

    expect(read.length).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
    expect(read.equals(Buffer.from(JSON.stringify(payload)))).toBe(true);
  });

  test("JSON past it is staged as it is, as the queue stored it before", () => {
    const payload: JSONObject = logsOfJsonBytes(
      MAX_DECOMPRESSED_OTLP_BODY_BYTES + 1,
    );
    const staged: CompatibleStagedSignal = CompatibleTranslation.stage(
      "logs",
      payload,
    );

    expect(staged.encoding).toBe("none");
    expect(staged.jsonBytes).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES + 1);
    expect(staged.body.equals(Buffer.from(JSON.stringify(payload)))).toBe(true);
  });

  test("a batch stages its non-empty signals, in the order they are queued", () => {
    const staged: Array<CompatibleStagedSignal> =
      CompatibleTranslation.stageBatch({
        profiles: { resourceProfiles: [{ scopeProfiles: [] }] },
        traces: { resourceSpans: [{ scopeSpans: [] }] },
        metrics: { resourceMetrics: [] },
        logs: { resourceLogs: [{ scopeLogs: [] }] },
      });

    expect(
      staged.map((signal: CompatibleStagedSignal) => {
        return signal.signal;
      }),
    ).toEqual(["logs", "traces", "profiles"]);
  });
});

describe("a translation's errors, as they cross back from a thread", () => {
  // As postMessage carries it: the structured clone v8 serializes.
  const crossed: (error: unknown) => Error = (error: unknown): Error => {
    const failure: CompatibleTranslationFailure = v8.deserialize(
      v8.serialize(CompatibleTranslation.describeError(error)),
    ) as CompatibleTranslationFailure;

    return CompatibleTranslation.reviveError(failure);
  };

  test.each<[string, Error, ErrorClass, number]>([
    [
      "CompatibleBodyError",
      new CompatibleBodyError(413, "too large"),
      CompatibleBodyError,
      413,
    ],
    [
      "PrometheusRemoteWriteError",
      new PrometheusRemoteWriteError(400, "bad write"),
      PrometheusRemoteWriteError,
      400,
    ],
    ["LokiPushError", new LokiPushError("bad push", 413), LokiPushError, 413],
    [
      "DatadogIntakeError",
      new DatadogIntakeError(400, "bad intake"),
      DatadogIntakeError,
      400,
    ],
    [
      "SentryEnvelopeError",
      new SentryEnvelopeError("bad envelope"),
      SentryEnvelopeError,
      400,
    ],
  ])(
    "%s is revived as its class, with its status, words and stack",
    (_name: string, error: Error, errorClass: ErrorClass, status: number) => {
      const revived: Error = crossed(error);

      expect(revived).toBeInstanceOf(errorClass);
      expect(revived.message).toBe(error.message);
      expect(revived.name).toBe(error.name);
      expect((revived as { statusCode?: number }).statusCode).toBe(status);
      expect(revived.stack).toBe(error.stack);
    },
  );

  test("any other error is an Error of its name, words and stack, for the error handler", () => {
    const error: TypeError = new TypeError("x is undefined");
    const revived: Error = crossed(error);

    expect(revived).toBeInstanceOf(Error);
    expect(revived).not.toBeInstanceOf(CompatibleBodyError);
    expect(revived.name).toBe("TypeError");
    expect(revived.message).toBe("x is undefined");
    expect(revived.stack).toBe(error.stack);
  });

  test("something thrown that is no Error is an Error of its text", () => {
    const revived: Error = crossed("a string");

    expect(revived.name).toBe("Error");
    expect(revived.message).toBe("a string");
  });

  test("a name the endpoints do not know is never looked up on an object's prototype", () => {
    for (const name of ["constructor", "toString", "__proto__"]) {
      const revived: Error = CompatibleTranslation.reviveError({
        name: name,
        message: "m",
      });

      expect(revived.constructor).toBe(Error);
      expect(revived.message).toBe("m");
    }
  });
});

describe("translating: refused as the endpoints refuse", () => {
  test.each<
    [string, CompatibleTranslationTask, Buffer, ErrorClass, number, string]
  >([
    [
      "a body that is not the gzip it says",
      {
        kind: CompatibleTranslationKind.DatadogSeriesV1,
        encoding: "gzip",
      },
      Buffer.from("not gzip"),
      CompatibleBodyError,
      400,
      "The request body is not valid gzip data.",
    ],
    [
      "a remote write declaring 4 GiB",
      {
        kind: CompatibleTranslationKind.PrometheusRemoteWrite,
        encoding: "snappy",
        version: PrometheusRemoteWriteVersion.V1,
      },
      Buffer.from([0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x61]),
      CompatibleBodyError,
      413,
      "The request body may not decompress to more than 33554432 bytes.",
    ],
    [
      "a Loki protobuf push that is not snappy",
      {
        kind: CompatibleTranslationKind.LokiPush,
        encoding: "none",
        isProtobuf: true,
      },
      Buffer.from([0x0a, 0x03, 0x01, 0x02, 0x03]),
      LokiPushError,
      400,
      "A protobuf push must be snappy-compressed, as Loki's clients send it.",
    ],
    [
      "a store event that is not an object",
      { kind: CompatibleTranslationKind.SentryStoreEvent, encoding: "none" },
      Buffer.from("[1, 2]"),
      SentryEnvelopeError,
      400,
      "The body is not a JSON event.",
    ],
  ])(
    "%s",
    async (
      _name: string,
      task: CompatibleTranslationTask,
      body: Buffer,
      errorClass: ErrorClass,
      status: number,
      message: string,
    ) => {
      const error: unknown = await failureOf(
        CompatibleTranslation.translate(task, body),
      );

      expect(error).toBeInstanceOf(errorClass);
      expect((error as { statusCode: number }).statusCode).toBe(status);
      expect((error as Error).message).toBe(message);
    },
  );

  test("HEC events of more JSON values than may be read: a 413, in HEC's words, never parsed", async () => {
    const parse: jest.SpyInstance = jest.spyOn(SplunkHec, "parseEvents");
    const body: string = `{"event": [${new Array(COMPATIBLE_JSON_MAX_VALUES)
      .fill("0")
      .join(",")}]}`;

    const error: unknown = await failureOf(
      CompatibleTranslation.translate(
        {
          kind: CompatibleTranslationKind.SplunkHecEvents,
          encoding: "none",
          defaults: {},
        },
        Buffer.from(body),
      ),
    );

    expect(error).toBeInstanceOf(CompatibleBodyError);
    expect((error as CompatibleBodyError).statusCode).toBe(413);
    expect((error as Error).message).toMatch(/Send fewer events a request\.$/);
    expect(parse).not.toHaveBeenCalled();
    parse.mockRestore();
  });
});
