import zlib from "zlib";
import { JSONObject } from "Common/Types/JSON";
import {
  COMPATIBLE_JSON_MAX_VALUES,
  LOKI_PUSH_MAX_BYTES,
  PROMETHEUS_REMOTE_WRITE_MAX_BYTES,
} from "Common/Types/Telemetry/CompatibleIngest";
import JsonElementCounter, {
  JsonElementCount,
  JsonElementCountOutcome,
  JsonValueBudget,
} from "Common/Utils/JsonElementCount";
import { BINARY_JSON, binaryToBase64Replacer } from "../BinaryToBase64Replacer";
import { MAX_DECOMPRESSED_OTLP_BODY_BYTES } from "../OtelPayloadDecompression";
import CompatibleBodyDecoding, {
  CompatibleBodyEncoding,
  CompatibleBodyError,
  CompatibleBodyLimits,
} from "./CompatibleBodyDecoding";
import CompatibleOtlpBatches, {
  COMPATIBLE_RESOURCE_KEYS,
  COMPATIBLE_SIGNALS,
  CompatibleIngestBytes,
  CompatibleOtlpBatch,
  CompatibleSignal,
} from "./CompatibleOtlpBatch";
import DatadogIntake, {
  DatadogIntakeError,
  DatadogLogQuery,
  DatadogLogsTranslation,
  DatadogMetricsTranslation,
} from "./DatadogIntake";
import DatadogTraces, {
  DatadogTracerHeaders,
  DatadogTracerProtocol,
  DatadogTracesTranslation,
} from "./DatadogTraces";
import LokiPush, {
  LokiPushError,
  LokiStream,
  LokiTranslation,
} from "./LokiPush";
import PrometheusRemoteWrite, {
  PrometheusRemoteWriteError,
  PrometheusRemoteWriteVersion,
  PrometheusTranslation,
  PrometheusWriteRequest,
} from "./PrometheusRemoteWrite";
import PyroscopeProfiles, {
  PyroscopeProfileError,
  PyroscopeProfileTooLargeError,
  PyroscopeUpload,
} from "./PyroscopeProfiles";
import SentryEnvelope, {
  ParsedSentryEnvelope,
  SentryEnvelopeError,
  SentryTranslation,
} from "./SentryEnvelope";
import SnappyBlock, { SnappyTooLargeError } from "./SnappyBlock";
import SplunkHec, {
  SplunkHecDefaults,
  SplunkHecEventsOtlp,
  SplunkHecParseResult,
  SplunkHecRawOtlp,
} from "./SplunkHec";

/*
 * TRANSLATING A COMPATIBLE ENDPOINT'S REQUEST, OFF THE REQUEST THREAD.
 *
 * What Prometheus remote write, Loki, Datadog, Splunk HEC, Sentry and
 * Pyroscope send is not OTLP: each request is decoded (snappy, gzip,
 * protobuf, MessagePack, JSON, pprof) and translated into OTLP export
 * requests before it can be queued - tens of milliseconds of synchronous CPU
 * for an ordinary 2,000-sample remote write or a busy service's CPU profile,
 * seconds for one near its ceiling. On the App's request thread that held up
 * every other request the pod served, the dashboard's API among them
 * (#12278; Pyroscope's profiles, #12286). So the request thread only reads
 * the body (CompatibleIngestBody.readUndecoded; Pyroscope's route reads its
 * own) and hands it here, in a translation thread
 * (CompatibleTranslationPool, CompatibleTranslationWorker.cjs), which does
 * the rest:
 *
 *   1. undoes the body's content coding (CompatibleBodyDecoding);
 *   2. decodes and translates it, with the endpoint's own translator - the
 *      same calls, in the same order, the endpoint made itself;
 *   3. serializes each signal's export request as the OTLP JSON its job is
 *      queued as, and compresses that with zstd (STAGING below).
 *
 * The request thread then queues what came back (CompatibleIngestService;
 * PyroscopeIngestService queues its own) and answers. What an endpoint answers that depends on the body - remote
 * write 2.0's written counts and both versions' partial-write 400s, HEC's
 * refusals, a Sentry event's id - comes back with it, so every answer is the
 * one the endpoint gave when it translated on the request thread, and a body
 * that cannot be read is refused with the same error: the translators'
 * errors cross back by name (describeError, reviveError).
 *
 * This module imports only what a thread can load: the translators, zlib,
 * and none of Express, Redis, the queue or the logger.
 *
 * STAGING
 *
 * Each signal's OTLP JSON is what the endpoint used to hand the queue as an
 * object, for TelemetryQueueService to serialize: the same text, so the
 * worker parses exactly what it parsed before. It is serialized with a plain
 * JSON.stringify - several times faster than the queue's replacer, and the
 * same text for what the translators make, which is only strings, numbers,
 * booleans, arrays and objects. Text that shows a Buffer or a Uint8Array
 * went in is serialized again with the replacer, so a translator that ever
 * let one through still stages what the queue would have.
 *
 * The JSON is then compressed with zstd, which the worker undoes as it
 * undoes an OTLP/HTTP export's (OtelPayloadDecoder), and which every
 * release since 14.0.10 reads - so a worker of the previous release takes
 * these jobs as they are during a rolling upgrade. OTLP JSON spells out
 * every attribute (and Loki's repeats each stream's labels on every line),
 * so it is many times the request as sent: 1.9 MB for a 74 KB remote write
 * of 2,000 samples, which zstd's fastest level stages as 60 KB in about
 * 0.7 ms. JSON over the worker's decompressed ceiling
 * (MAX_DECOMPRESSED_OTLP_BODY_BYTES) is staged as it is, as it always was.
 */

export const PROMETHEUS_REMOTE_WRITE_LIMITS: CompatibleBodyLimits = {
  maxBodyBytes: PROMETHEUS_REMOTE_WRITE_MAX_BYTES,
  maxDecompressedBytes: PROMETHEUS_REMOTE_WRITE_MAX_BYTES,
};

export const LOKI_LIMITS: CompatibleBodyLimits = {
  maxBodyBytes: LOKI_PUSH_MAX_BYTES,
  maxDecompressedBytes: LOKI_PUSH_MAX_BYTES,
};

export enum CompatibleTranslationKind {
  PrometheusRemoteWrite = "prometheus-remote-write",
  LokiPush = "loki-push",
  DatadogAgentTraces = "datadog-agent-traces",
  DatadogTracerTraces = "datadog-tracer-traces",
  DatadogLogs = "datadog-logs",
  DatadogSeriesV1 = "datadog-series-v1",
  DatadogSeriesV2 = "datadog-series-v2",
  DatadogSketches = "datadog-sketches",
  DatadogCheckRuns = "datadog-check-runs",
  SplunkHecEvents = "splunk-hec-events",
  SplunkHecRaw = "splunk-hec-raw",
  SentryEnvelope = "sentry-envelope",
  SentryStoreEvent = "sentry-store-event",
  PyroscopeUpload = "pyroscope-upload",
  PyroscopePush = "pyroscope-push",
}

interface TranslationTaskBase {
  // The content coding to undo (CompatibleIngestBody.readUndecoded).
  encoding: CompatibleBodyEncoding;
  // The x-oneuptime-service-name header.
  serviceName?: string | undefined;
}

/*
 * The endpoint's route a request came to, and what the route reads from
 * the request besides its body (headers, the query).
 */
export type CompatibleTranslationRoute =
  | {
      kind: CompatibleTranslationKind.PrometheusRemoteWrite;
      version: PrometheusRemoteWriteVersion;
    }
  | { kind: CompatibleTranslationKind.LokiPush; isProtobuf: boolean }
  | { kind: CompatibleTranslationKind.DatadogAgentTraces }
  | {
      kind: CompatibleTranslationKind.DatadogTracerTraces;
      protocol: DatadogTracerProtocol;
      isJson: boolean;
      tracer: DatadogTracerHeaders;
    }
  | { kind: CompatibleTranslationKind.DatadogLogs; query: DatadogLogQuery }
  | { kind: CompatibleTranslationKind.DatadogSeriesV1 }
  | { kind: CompatibleTranslationKind.DatadogSeriesV2; isJson: boolean }
  | { kind: CompatibleTranslationKind.DatadogSketches }
  | { kind: CompatibleTranslationKind.DatadogCheckRuns }
  | {
      kind: CompatibleTranslationKind.SplunkHecEvents;
      defaults: SplunkHecDefaults;
    }
  | {
      kind: CompatibleTranslationKind.SplunkHecRaw;
      defaults: SplunkHecDefaults;
    }
  | { kind: CompatibleTranslationKind.SentryEnvelope }
  | { kind: CompatibleTranslationKind.SentryStoreEvent }
  | ({ kind: CompatibleTranslationKind.PyroscopeUpload } & PyroscopeUpload)
  | { kind: CompatibleTranslationKind.PyroscopePush };

/*
 * What a request is to be translated as: its route, and its body's coding.
 * Plain data, to be posted to a thread.
 */
export type CompatibleTranslationTask = TranslationTaskBase &
  CompatibleTranslationRoute;

// How a staged export request's JSON is coded (an OtelPayloadEncoding).
export type CompatibleStagedEncoding = "zstd" | "none";

// One signal's export request, as its job stores it (STAGING above).
export interface CompatibleStagedSignal {
  signal: CompatibleSignal;
  // Its OTLP JSON, coded as `encoding` says.
  body: Buffer;
  encoding: CompatibleStagedEncoding;
  // The JSON's size in bytes: what the body decodes to.
  jsonBytes: number;
  // Its log records, metric datapoints, spans or profiles.
  records: number;
}

// What remote write answers with besides its status.
export interface PrometheusRemoteWriteOutcome {
  // The partial write's 400 text, or null when nothing was refused.
  refused: string | null;
  samplesWritten: number;
  histogramsWritten: number;
  exemplarsWritten: number;
  // Whether anything was accepted (the key is then stamped as used).
  hasMetrics: boolean;
}

export interface CompatibleTranslationResult {
  // The non-empty signals, in the order they are queued.
  signals: Array<CompatibleStagedSignal>;
  // What they are counted at: the body decompressed, or each signal's own.
  ingestBytes: CompatibleIngestBytes;
  prometheus?: PrometheusRemoteWriteOutcome | undefined;
  // HEC's refusal of events it cannot read: nothing is queued.
  splunkRefusal?: { httpStatus: number; body: JSONObject } | undefined;
  // The lines a HEC raw body held (none is HEC's "No data").
  logCount?: number | undefined;
  // What Sentry answers with ({"id": ...}), or null.
  eventId?: string | null | undefined;
}

// A translation's error, as it crosses back from a thread.
export interface CompatibleTranslationFailure {
  name: string;
  message: string;
  statusCode?: number | undefined;
  stack?: string | undefined;
  // What the error says for the log beside its message (an error's `detail`).
  detail?: string | undefined;
}

/*
 * The errors an endpoint answers in its own words, by name: revived on the
 * request thread as the class the endpoint's failure mapping knows.
 */
const ERROR_REVIVERS: Record<
  string,
  (
    message: string,
    statusCode: number | undefined,
    detail: string | undefined,
  ) => Error
> = {
  CompatibleBodyError: (message: string, statusCode?: number): Error => {
    return new CompatibleBodyError(statusCode ?? 400, message);
  },
  PrometheusRemoteWriteError: (message: string, statusCode?: number): Error => {
    return new PrometheusRemoteWriteError(statusCode ?? 400, message);
  },
  LokiPushError: (message: string, statusCode?: number): Error => {
    return new LokiPushError(message, statusCode);
  },
  DatadogIntakeError: (message: string, statusCode?: number): Error => {
    return new DatadogIntakeError(statusCode ?? 400, message);
  },
  SentryEnvelopeError: (message: string, statusCode?: number): Error => {
    return new SentryEnvelopeError(message, statusCode);
  },
  PyroscopeProfileError: (
    message: string,
    _statusCode?: number,
    detail?: string,
  ): Error => {
    return new PyroscopeProfileError(message, detail);
  },
  PyroscopeProfileTooLargeError: (message: string): Error => {
    return new PyroscopeProfileTooLargeError(message);
  },
};

const IS_ZSTD_COMPRESSION_AVAILABLE: boolean =
  typeof zlib.zstdCompressSync === "function";

// zstd's fastest level: smaller than its default on OTLP JSON, and faster.
const STAGING_ZSTD_LEVEL: number = 1;

export default class CompatibleTranslation {
  public static async translate(
    task: CompatibleTranslationTask,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    switch (task.kind) {
      case CompatibleTranslationKind.PrometheusRemoteWrite:
        return await CompatibleTranslation.prometheusRemoteWrite(
          task.encoding,
          task.version,
          task.serviceName,
          raw,
        );
      case CompatibleTranslationKind.LokiPush:
        return await CompatibleTranslation.lokiPush(
          task.encoding,
          task.isProtobuf,
          task.serviceName,
          raw,
        );
      case CompatibleTranslationKind.SplunkHecEvents:
        return await CompatibleTranslation.splunkHecEvents(
          task.encoding,
          task.defaults,
          task.serviceName,
          raw,
        );
      case CompatibleTranslationKind.SplunkHecRaw:
        return await CompatibleTranslation.splunkHecRaw(
          task.encoding,
          task.defaults,
          task.serviceName,
          raw,
        );
      case CompatibleTranslationKind.SentryEnvelope:
        return await CompatibleTranslation.sentryEnvelope(
          task.encoding,
          task.serviceName,
          raw,
        );
      case CompatibleTranslationKind.SentryStoreEvent:
        return await CompatibleTranslation.sentryStoreEvent(
          task.encoding,
          task.serviceName,
          raw,
        );
      case CompatibleTranslationKind.PyroscopeUpload:
        return CompatibleTranslation.pyroscope(
          await PyroscopeProfiles.translateUpload(task, raw),
        );
      case CompatibleTranslationKind.PyroscopePush:
        return CompatibleTranslation.pyroscope(
          await PyroscopeProfiles.translatePush(raw),
        );
      default:
        return await CompatibleTranslation.datadog(task, raw);
    }
  }

  /*
   * Each non-empty export request of a batch, staged (STAGING above), in
   * the order its jobs are queued: logs, metrics, traces, profiles.
   */
  public static stageBatch(
    batch: CompatibleOtlpBatch,
  ): Array<CompatibleStagedSignal> {
    const staged: Array<CompatibleStagedSignal> = [];

    for (const signal of COMPATIBLE_SIGNALS) {
      const payload: JSONObject | null | undefined = batch[signal];

      if (
        !CompatibleOtlpBatches.hasContent(
          payload,
          COMPATIBLE_RESOURCE_KEYS[signal],
        )
      ) {
        continue;
      }

      staged.push(CompatibleTranslation.stage(signal, payload));
    }

    return staged;
  }

  public static stage(
    signal: CompatibleSignal,
    payload: JSONObject,
  ): CompatibleStagedSignal {
    const json: Buffer = Buffer.from(
      CompatibleTranslation.serialize(payload),
      "utf8",
    );
    const records: number = CompatibleOtlpBatches.recordCount(
      payload,
      COMPATIBLE_RESOURCE_KEYS[signal],
    );

    if (
      !IS_ZSTD_COMPRESSION_AVAILABLE ||
      json.length > MAX_DECOMPRESSED_OTLP_BODY_BYTES
    ) {
      return {
        signal: signal,
        body: json,
        encoding: "none",
        jsonBytes: json.length,
        records: records,
      };
    }

    return {
      signal: signal,
      body: zlib.zstdCompressSync(json, {
        params: {
          [zlib.constants.ZSTD_c_compressionLevel]: STAGING_ZSTD_LEVEL,
        },
      }),
      encoding: "zstd",
      jsonBytes: json.length,
      records: records,
    };
  }

  /*
   * An export request as the JSON the queue would have stored it as
   * (JSON.stringify with binaryToBase64Replacer), without the replacer's
   * cost when nothing needs it (STAGING above).
   */
  public static serialize(payload: JSONObject): string {
    const json: string = JSON.stringify(payload);

    if (BINARY_JSON.test(json)) {
      return JSON.stringify(payload, binaryToBase64Replacer);
    }

    return json;
  }

  // An error as it crosses back from a thread.
  public static describeError(error: unknown): CompatibleTranslationFailure {
    if (error instanceof Error) {
      const statusCode: unknown = (error as { statusCode?: unknown })
        .statusCode;
      const detail: unknown = (error as { detail?: unknown }).detail;

      return {
        name: error.name,
        message: error.message,
        statusCode: typeof statusCode === "number" ? statusCode : undefined,
        stack: error.stack,
        detail: typeof detail === "string" ? detail : undefined,
      };
    }

    return { name: "Error", message: String(error) };
  }

  /*
   * The error a translation threw, as the class it was thrown as: one the
   * endpoints answer in their own words (ERROR_REVIVERS) as that class, any
   * other as an Error of its name, message and stack - for the error
   * handler, as it was before.
   */
  public static reviveError(failure: CompatibleTranslationFailure): Error {
    const revive:
      | ((
          message: string,
          statusCode: number | undefined,
          detail: string | undefined,
        ) => Error)
      | undefined = Object.prototype.hasOwnProperty.call(
      ERROR_REVIVERS,
      failure.name,
    )
      ? ERROR_REVIVERS[failure.name]
      : undefined;

    const error: Error = revive
      ? revive(failure.message, failure.statusCode, failure.detail)
      : new Error(failure.message);

    if (!revive) {
      error.name = failure.name;
    }

    if (failure.stack) {
      error.stack = failure.stack;
    }

    return error;
  }

  /*
   * A Pyroscope profile or push (PyroscopeProfiles): one profiles export
   * request, staged whatever it holds - as the queue stored every one the
   * endpoint handed it - or nothing, for a push that held no profile. It is
   * counted at its OTLP JSON (jsonBytes), as it was: there is no size of the
   * request's to count it at.
   */
  private static pyroscope(
    profiles: JSONObject | null,
  ): CompatibleTranslationResult {
    return {
      signals: profiles
        ? [CompatibleTranslation.stage("profiles", profiles)]
        : [],
      ingestBytes: {},
    };
  }

  /*
   * Remote write, as PrometheusRemoteWriteIngestService read it: snappy
   * whether or not the sender says so.
   */
  private static async prometheusRemoteWrite(
    encoding: CompatibleBodyEncoding,
    version: PrometheusRemoteWriteVersion,
    serviceName: string | undefined,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    let body: Buffer = await CompatibleBodyDecoding.decode(
      raw,
      encoding,
      PROMETHEUS_REMOTE_WRITE_LIMITS,
    );

    /*
     * Remote write is always snappy. A sender that leaves out the
     * Content-Encoding still sends snappy; one that sent the protobuf
     * as it is (no sender does, but nothing forbids it) is read as that.
     */
    if (encoding === "none") {
      body = CompatibleTranslation.snappyOrAsIs(body);
    }

    const request: PrometheusWriteRequest = PrometheusRemoteWrite.decode(
      body,
      version,
    );

    const translation: PrometheusTranslation = PrometheusRemoteWrite.toOtlp(
      request,
      { serviceName: serviceName },
    );

    return {
      signals: CompatibleTranslation.stageBatch({
        metrics: translation.metrics,
      }),
      ingestBytes: body.length,
      prometheus: {
        refused: PrometheusRemoteWrite.describeRefusals(translation),
        samplesWritten: translation.samplesWritten,
        histogramsWritten: translation.histogramsWritten,
        exemplarsWritten: translation.exemplarsWritten,
        hasMetrics: Boolean(translation.metrics),
      },
    };
  }

  /*
   * A body sent with no Content-Encoding: snappy if it is, else the
   * protobuf as it is. A snappy body that would decompress past the limit
   * is refused, not read as protobuf.
   */
  private static snappyOrAsIs(body: Buffer): Buffer {
    const maxBytes: number = CompatibleBodyDecoding.maxDecompressedBytes(
      PROMETHEUS_REMOTE_WRITE_LIMITS,
    );

    try {
      return SnappyBlock.decompress(body, maxBytes);
    } catch (error) {
      if (error instanceof SnappyTooLargeError) {
        throw CompatibleBodyDecoding.decompressesTooLarge(maxBytes);
      }

      return body;
    }
  }

  /*
   * A Loki push, as LokiIngestService read it: a Content-Encoding of snappy
   * says nothing (Loki's pkg/loghttp/push), and a protobuf push is
   * snappy-compressed whether or not it says so.
   */
  private static async lokiPush(
    encoding: CompatibleBodyEncoding,
    isProtobuf: boolean,
    serviceName: string | undefined,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    const body: Buffer =
      encoding === "snappy"
        ? raw
        : await CompatibleBodyDecoding.decode(raw, encoding, LOKI_LIMITS);

    // The body decompressed: what the push's budget counts.
    const decompressed: Buffer = isProtobuf
      ? CompatibleTranslation.unsnappy(body)
      : body;

    const streams: Array<LokiStream> = isProtobuf
      ? LokiPush.parseProtobuf(decompressed)
      : LokiPush.parseJson(decompressed);

    const translation: LokiTranslation = LokiPush.toOtlp(streams, {
      serviceName: serviceName,
    });

    return {
      signals: CompatibleTranslation.stageBatch({ logs: translation.logs }),
      ingestBytes: decompressed.length,
    };
  }

  private static unsnappy(body: Buffer): Buffer {
    const maxBytes: number =
      CompatibleBodyDecoding.maxDecompressedBytes(LOKI_LIMITS);

    try {
      return SnappyBlock.decompress(body, maxBytes);
    } catch (error) {
      if (error instanceof SnappyTooLargeError) {
        throw CompatibleBodyDecoding.decompressesTooLarge(maxBytes);
      }

      throw new LokiPushError(
        "A protobuf push must be snappy-compressed, as Loki's clients send it.",
      );
    }
  }

  /*
   * The Datadog Agent's and API's intake, as DatadogIngestService read each
   * route: one signal a route, counted at all of the body decompressed.
   */
  private static async datadog(
    task: CompatibleTranslationTask,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    const body: Buffer = await CompatibleBodyDecoding.decode(
      raw,
      task.encoding,
    );
    const serviceName: string | undefined = task.serviceName;
    let batch: CompatibleOtlpBatch;

    switch (task.kind) {
      case CompatibleTranslationKind.DatadogAgentTraces: {
        const translation: DatadogTracesTranslation =
          DatadogTraces.agentPayloadToOtlp(body, { serviceName: serviceName });
        batch = { traces: translation.traces };
        break;
      }
      case CompatibleTranslationKind.DatadogTracerTraces: {
        const translation: DatadogTracesTranslation =
          DatadogTraces.tracerTracesToOtlp(body, {
            protocol: task.protocol,
            isJson: task.isJson,
            serviceName: serviceName,
            tracer: task.tracer,
          });
        batch = { traces: translation.traces };
        break;
      }
      case CompatibleTranslationKind.DatadogLogs: {
        const translation: DatadogLogsTranslation = DatadogIntake.logsToOtlp(
          body,
          { serviceName: serviceName, query: task.query },
        );
        batch = { logs: translation.logs };
        break;
      }
      case CompatibleTranslationKind.DatadogSeriesV1: {
        const translation: DatadogMetricsTranslation =
          DatadogIntake.seriesV1ToOtlp(DatadogIntake.parseJson(body), {
            serviceName: serviceName,
          });
        batch = { metrics: translation.metrics };
        break;
      }
      case CompatibleTranslationKind.DatadogSeriesV2: {
        // The Agent sends a protobuf MetricPayload; Datadog's API also takes JSON.
        const translation: DatadogMetricsTranslation = task.isJson
          ? DatadogIntake.seriesV2ToOtlp(DatadogIntake.parseJson(body), {
              serviceName: serviceName,
            })
          : DatadogIntake.seriesV2ProtobufToOtlp(body, {
              serviceName: serviceName,
            });
        batch = { metrics: translation.metrics };
        break;
      }
      case CompatibleTranslationKind.DatadogSketches: {
        const translation: DatadogMetricsTranslation =
          DatadogIntake.sketchesToOtlp(body, { serviceName: serviceName });
        batch = { metrics: translation.metrics };
        break;
      }
      case CompatibleTranslationKind.DatadogCheckRuns: {
        const translation: DatadogMetricsTranslation =
          DatadogIntake.checkRunsToOtlp(DatadogIntake.parseJson(body), {
            serviceName: serviceName,
          });
        batch = { metrics: translation.metrics };
        break;
      }
      default:
        throw new Error(
          `CompatibleTranslation: unknown translation "${String(task.kind)}"`,
        );
    }

    return {
      signals: CompatibleTranslation.stageBatch(batch),
      ingestBytes: body.length,
    };
  }

  /*
   * HEC events, as SplunkHecIngestService read them: their JSON values
   * counted before anything parses them - over COMPATIBLE_JSON_MAX_VALUES is
   * a 413 (HEC's invalid data format, with why) - and a body HEC would
   * refuse answered with HEC's refusal, nothing queued.
   */
  private static async splunkHecEvents(
    encoding: CompatibleBodyEncoding,
    defaults: SplunkHecDefaults,
    serviceName: string | undefined,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    const body: Buffer = await CompatibleBodyDecoding.decode(raw, encoding);
    const text: string = body.toString("utf8");
    const values: JsonElementCount = JsonElementCounter.count(
      text,
      COMPATIBLE_JSON_MAX_VALUES,
    );

    if (values.outcome === JsonElementCountOutcome.OverLimit) {
      throw new CompatibleBodyError(
        413,
        `${JsonElementCounter.tooManyValuesMessage(COMPATIBLE_JSON_MAX_VALUES)} Send fewer events a request.`,
      );
    }

    const parsed: SplunkHecParseResult = SplunkHec.parseEvents(text);

    if ("error" in parsed) {
      return {
        signals: [],
        ingestBytes: body.length,
        splunkRefusal: SplunkHec.refusalFor(parsed),
      };
    }

    const translation: SplunkHecEventsOtlp = SplunkHec.eventsToOtlp(
      parsed.events,
      { defaults: defaults, serviceName: serviceName },
    );

    return {
      signals: CompatibleTranslation.stageBatch({
        logs: translation.logs,
        metrics: translation.metrics,
      }),
      ingestBytes: body.length,
    };
  }

  // A HEC raw body: a body of no line is HEC's "No data", nothing queued.
  private static async splunkHecRaw(
    encoding: CompatibleBodyEncoding,
    defaults: SplunkHecDefaults,
    serviceName: string | undefined,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    const body: Buffer = await CompatibleBodyDecoding.decode(raw, encoding);

    const translation: SplunkHecRawOtlp = SplunkHec.rawToOtlp(body, {
      defaults: defaults,
      serviceName: serviceName,
    });

    return {
      signals:
        translation.logCount === 0
          ? []
          : CompatibleTranslation.stageBatch({ logs: translation.logs }),
      ingestBytes: body.length,
      logCount: translation.logCount,
    };
  }

  /*
   * A Sentry envelope: one limit for its header lines and items together,
   * and each signal counted at the bytes of the items it came from.
   */
  private static async sentryEnvelope(
    encoding: CompatibleBodyEncoding,
    serviceName: string | undefined,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    const body: Buffer = await CompatibleBodyDecoding.decode(raw, encoding);
    const jsonValues: JsonValueBudget = new JsonValueBudget(
      COMPATIBLE_JSON_MAX_VALUES,
    );
    const envelope: ParsedSentryEnvelope = SentryEnvelope.parseEnvelope(
      body,
      jsonValues,
    );
    const translation: SentryTranslation = SentryEnvelope.fromEnvelope(
      envelope,
      { serviceName: serviceName, jsonValues: jsonValues },
    );

    return {
      signals: CompatibleTranslation.stageSentry(translation),
      ingestBytes: {
        traces: translation.ingestBytes.traces,
        logs: translation.ingestBytes.logs,
        profiles: translation.ingestBytes.profiles,
      },
      eventId: translation.eventId,
    };
  }

  /*
   * A store event: its JSON values counted before it is parsed, and one
   * event, which becomes a span or a log record, counted at all of the body.
   */
  private static async sentryStoreEvent(
    encoding: CompatibleBodyEncoding,
    serviceName: string | undefined,
    raw: Buffer,
  ): Promise<CompatibleTranslationResult> {
    const body: Buffer = await CompatibleBodyDecoding.decode(raw, encoding);
    const text: string = body.toString("utf8");
    const values: JsonElementCount = JsonElementCounter.count(
      text,
      COMPATIBLE_JSON_MAX_VALUES,
    );

    if (values.outcome === JsonElementCountOutcome.OverLimit) {
      throw SentryEnvelope.tooManyValues(COMPATIBLE_JSON_MAX_VALUES);
    }

    let event: unknown;

    try {
      event = JSON.parse(text);
    } catch {
      throw new SentryEnvelopeError("The body is not a JSON event.");
    }

    if (!event || typeof event !== "object" || Array.isArray(event)) {
      throw new SentryEnvelopeError("The body is not a JSON event.");
    }

    const translation: SentryTranslation = SentryEnvelope.fromStoreEvent(
      event as JSONObject,
      { serviceName: serviceName },
    );

    return {
      signals: CompatibleTranslation.stageSentry(translation),
      ingestBytes: body.length,
      eventId: translation.eventId,
    };
  }

  private static stageSentry(
    translation: SentryTranslation,
  ): Array<CompatibleStagedSignal> {
    return CompatibleTranslation.stageBatch({
      traces: translation.traces,
      logs: translation.logs,
      profiles: translation.profiles,
    });
  }
}
