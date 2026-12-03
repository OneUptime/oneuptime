import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import logger from "Common/Server/Utils/Logger";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import PayloadTooLargeException from "Common/Types/Exception/PayloadTooLargeException";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import { writeOwnValue } from "Common/Utils/LookupTable";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import protobuf from "protobufjs";
import path from "path";
import zlib from "zlib";
import { promisify } from "util";
import {
  SPAN_ID_KEYS,
  TRACE_ID_KEYS,
  findHexCorrelationValue,
} from "../Utils/ProfileCorrelation";
import {
  getCurrentUnixNano,
  parsePyroscopeTimeParam,
  resolveProfileWindow,
  ProfileWindow,
} from "../Utils/PyroscopeTime";
import ProfilesQueueService from "./Queue/ProfilesQueueService";

// Load pprof proto schema
const PprofProto: protobuf.Root = protobuf.loadSync(
  path.resolve(__dirname, "..", "ProtoFiles", "pprof", "profile.proto"),
);
const PprofProfile: protobuf.Type = PprofProto.lookupType(
  "perftools.profiles.Profile",
);

// Load Pyroscope push proto schema (used by Grafana Alloy's pyroscope.write)
const PushProto: protobuf.Root = protobuf.loadSync(
  path.resolve(__dirname, "..", "ProtoFiles", "pyroscope", "push.proto"),
);
const PushRequest: protobuf.Type = PushProto.lookupType("push.v1.PushRequest");

/*
 * Decompressed-payload ceiling for ONE gzip member on this path.
 *
 * A real profile is tens of KB to a few MB of pprof (most SDKs gzip it;
 * pyroscope-dotnet does not); 32 MiB is well above anything a profiler
 * emits, so a legitimate client never approaches it. It exists because
 * `zlib.gunzip` with no ceiling turns the 16 MiB nginx lets through on
 * /pyroscope into however much the sender wants - a measured 1,029x on
 * repeated bytes is about a gigabyte of resident Buffer per MiB sent.
 */
export const MAX_DECOMPRESSED_PROFILE_BYTES: number = 32 * 1024 * 1024;

/*
 * Decompressed-payload ceiling for the WHOLE request, which is the number
 * that actually bounds the process.
 *
 * ingestPyroscopePush walks series[].samples[] and inflates every sample,
 * so a per-payload cap alone just multiplies by the sample count: 64
 * samples one byte under the per-profile cap is 2 GB. The budget below is
 * spent across every inflate in one request, the same shape
 * SessionReplayIngestService uses for its per-job allowance.
 */
export const MAX_DECOMPRESSED_REQUEST_BYTES: number = 64 * 1024 * 1024;

/*
 * Async, not gunzipSync: a multi-MB synchronous inflate pins the event
 * loop, which is the same reason the push loop yields between samples.
 */
const gunzipAsync: (
  buffer: Uint8Array,
  options: zlib.ZlibOptions,
) => Promise<Buffer> = promisify(zlib.gunzip) as unknown as (
  buffer: Uint8Array,
  options: zlib.ZlibOptions,
) => Promise<Buffer>;

// Interfaces for parsed Pyroscope push data
interface PyroscopeLabelPair {
  name: string;
  value: string;
}

interface PyroscopeRawSample {
  rawProfile: Uint8Array;
  id?: string;
}

interface PyroscopeRawProfileSeries {
  labels: Array<PyroscopeLabelPair>;
  samples: Array<PyroscopeRawSample>;
}

// Interfaces for parsed pprof data
interface PprofValueType {
  type: number;
  unit: number;
}

interface PprofSample {
  locationId: Array<number | string>;
  value: Array<number | string>;
  label?: Array<{ key: number; str?: number; num?: number; numUnit?: number }>;
}

interface PprofLocation {
  id: number | string;
  line: Array<{ functionId: number | string; line: number }>;
  address?: number | string;
}

interface PprofFunction {
  id: number | string;
  name: number;
  systemName?: number;
  filename: number;
  startLine?: number;
}

interface PprofProfileData {
  stringTable: Array<string>;
  sampleType: Array<PprofValueType>;
  sample: Array<PprofSample>;
  location: Array<PprofLocation>;
  function: Array<PprofFunction>;
  timeNanos: number | string;
  durationNanos: number | string;
  periodType?: PprofValueType;
  period: number | string;
}

// One parsed line of folded / collapsed profile text.
interface FoldedStack {
  // Frames in the order they appear on the line: root first, leaf last.
  frames: Array<string>;
  value: number;
}

/*
 * Returned when a client uploads JFR data. pyroscope-java ships JFR by
 * default; we have no JFR parser, so failing fast with guidance beats
 * silently producing an empty profile.
 */
const JFR_UNSUPPORTED_MESSAGE: string =
  "JFR format is not supported. Send profiles in pprof format instead, " +
  "or collect via Grafana Alloy's eBPF profiler (pyroscope.ebpf) which " +
  "pushes pprof to /pyroscope/push.v1.PusherService/Push.";

/*
 * Deliberately says nothing about how much was received or how much is
 * left of the budget. A caller probing for the exact ceiling learns
 * nothing from the response.
 */
const PYROSCOPE_TOO_LARGE_MESSAGE: string =
  "Profile payload is too large once decompressed. Reduce the profile " +
  "size or the number of samples per request.";

/*
 * Label keys that are PROMOTED to the link table rather than stored as
 * sample attributes: a valid id becomes a first-class traceId/spanId
 * column downstream, and an invalid one must be dropped entirely —
 * leaving it in the attribute table would let the worker's raw label
 * fallback resurrect the unvalidated value.
 */
const CORRELATION_LABEL_KEYS: Set<string> = new Set<string>([
  ...TRACE_ID_KEYS,
  ...SPAN_ID_KEYS,
]);

/*
 * Profile-type suffixes of the legacy Pyroscope application name,
 * "appName.profileType{label=value,...}".
 */
const LEGACY_PROFILE_TYPE_SUFFIXES: Array<string> = [
  ".cpu",
  ".wall",
  ".alloc_objects",
  ".alloc_space",
  ".inuse_objects",
  ".inuse_space",
  ".goroutine",
  ".mutex_count",
  ".mutex_duration",
  ".block_count",
  ".block_duration",
  ".contention",
  ".itimer",
];

export default class PyroscopeIngestService {
  @CaptureSpan()
  public static async ingestPyroscopeProfile(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      if (!(req as TelemetryRequest).projectId) {
        throw new BadRequestException(
          "Invalid request - projectId not found in request.",
        );
      }

      // Extract query params
      const appName: string = this.parseAppName(
        (req.query["name"] as string) || "unknown",
      );
      /*
       * `from` / `until` arrive in seconds, milliseconds or nanoseconds
       * depending on the SDK (see Utils/PyroscopeTime). Anything that is
       * not a plain unix timestamp — relative forms like "now-10s"
       * included — is "not provided", and the converter falls back to
       * the pprof's own time or ingestion time.
       */
      const nowUnixNano: bigint = getCurrentUnixNano();
      const fromUnixNano: bigint | null = parsePyroscopeTimeParam(
        req.query["from"],
        nowUnixNano,
      );
      const untilUnixNano: bigint | null = parsePyroscopeTimeParam(
        req.query["until"],
        nowUnixNano,
      );
      const format: string = ((req.query["format"] as string) || "")
        .toLowerCase()
        .trim();

      if (format === "jfr") {
        throw new BadRequestException(JFR_UNSUPPORTED_MESSAGE);
      }

      // Extract pprof data from request
      const pprofBuffer: Buffer | null = this.extractPprofFromRequest(req);

      if (!pprofBuffer || pprofBuffer.length === 0) {
        throw new BadRequestException("No profile data found in request body.");
      }

      /*
       * One payload per request on this route, so it may spend the whole
       * request allowance (the per-profile ceiling still applies inside).
       */
      const decompressed: Buffer = await this.decompressIfNeeded(
        pprofBuffer,
        MAX_DECOMPRESSED_REQUEST_BYTES,
      );

      /*
       * pyroscope-java omits format=jfr on some versions — catch the
       * payload by its magic bytes too, before a doomed pprof decode
       * turns it into an opaque protobuf parse error.
       */
      if (this.isJfrPayload(decompressed)) {
        throw new BadRequestException(JFR_UNSUPPORTED_MESSAGE);
      }

      let otlpBody: JSONObject;

      if (format === "folded" || format === "collapsed") {
        const stacks: Array<FoldedStack> | null =
          this.parseFoldedText(decompressed);
        if (!stacks) {
          throw new BadRequestException(
            'Request body is not valid folded/collapsed profile text. Expected UTF-8 lines of "frame;frame;frame <value>".',
          );
        }
        otlpBody = this.convertFoldedToOTLP({
          stacks,
          appName,
          fromUnixNano,
          untilUnixNano,
        });
      } else {
        try {
          // Parse pprof protobuf and convert to OTLP profiles format
          const pprofData: PprofProfileData = this.parsePprof(decompressed);
          otlpBody = this.convertPprofToOTLP({
            pprofData,
            appName,
            fromUnixNano,
            untilUnixNano,
          });
        } catch (parseError) {
          /*
           * Several Pyroscope SDKs upload collapsed text without a
           * format query param — fall back to folded parsing before
           * rejecting the payload outright.
           */
          const stacks: Array<FoldedStack> | null =
            this.parseFoldedText(decompressed);
          if (!stacks) {
            logger.debug("Pyroscope ingest: pprof decode failed:");
            logger.debug(parseError);
            throw new BadRequestException(
              "Unable to parse profile payload. Send pprof (optionally gzipped) or folded/collapsed text (format=folded).",
            );
          }
          otlpBody = this.convertFoldedToOTLP({
            stacks,
            appName,
            fromUnixNano,
            untilUnixNano,
          });
        }
      }

      // Set the converted body on the request for the queue processor
      req.body = otlpBody;

      // Built here as OTLP JSON: the queue stores it as it is (#12283).
      (req as TelemetryRequest).bodyIsPlainJson = true;

      /*
       * The queue worker resolves the decoder from productType — the
       * route middleware sets it, but keep a guard for callers that
       * assemble the request by hand.
       */
      if (!(req as TelemetryRequest).productType) {
        (req as TelemetryRequest).productType = ProductType.Profiles;
      }

      /*
       * Acknowledge only after queue admission, as the OTLP endpoints do.
       * This answered 200 first and queued after, so a profile the queue
       * then refused was lost behind a success; a 503 is retried.
       */
      if (
        !(await this.enqueueOrAnswerUnavailable(req as TelemetryRequest, res))
      ) {
        return;
      }

      Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  }

  @CaptureSpan()
  public static async ingestPyroscopePush(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      if (!(req as TelemetryRequest).projectId) {
        throw new BadRequestException(
          "Invalid request - projectId not found in request.",
        );
      }

      // Extract raw body (protobuf-encoded PushRequest)
      const rawBody: Buffer | null = this.extractRawBody(req);

      if (!rawBody || rawBody.length === 0) {
        throw new BadRequestException("No push data found in request body.");
      }

      /*
       * Running request-wide decompression allowance, spent by the outer
       * envelope and then sample by sample below. This is what bounds the
       * process: every decompressed sample stays resident until the merged
       * OTLP body is built at the end, so the ceiling has to be per
       * REQUEST, not per payload.
       */
      let decompressionBudgetRemaining: number = MAX_DECOMPRESSED_REQUEST_BYTES;

      const decompressed: Buffer = await this.decompressIfNeeded(
        rawBody,
        decompressionBudgetRemaining,
      );

      if (decompressed !== rawBody) {
        decompressionBudgetRemaining -= decompressed.length;
      }

      // Decode the PushRequest protobuf
      const pushMessage: protobuf.Message = PushRequest.decode(
        new Uint8Array(
          decompressed.buffer,
          decompressed.byteOffset,
          decompressed.byteLength,
        ),
      );
      const pushData: Record<string, unknown> = PushRequest.toObject(
        pushMessage,
        {
          longs: Number,
          defaults: true,
          arrays: true,
          bytes: Buffer,
        },
      ) as Record<string, unknown>;

      const series: Array<PyroscopeRawProfileSeries> =
        (pushData["series"] as Array<PyroscopeRawProfileSeries>) || [];

      // Collect all OTLP resource profiles from all series/samples
      const allResourceProfiles: Array<JSONObject> = [];

      /*
       * One budget for the push, asked before each sample
       * (Common/Server/Utils/EventLoop.ts, #8925).
       */
      const eventLoopBudget: EventLoopBudget = new EventLoopBudget();

      for (const s of series) {
        const appName: string = this.resolvePushServiceName(s.labels || []);

        for (const sample of s.samples || []) {
          if (!sample.rawProfile || sample.rawProfile.length === 0) {
            continue;
          }

          /*
           * Each non-empty sample is gzip-decompressed, pprof-parsed and
           * converted to OTLP below — heavy, variable-cost work (often
           * 10-50ms per profile, far less for a small one). The loop is
           * handed back once the work since the last time took the budget,
           * so a burst of large profiles can't starve the health probes,
           * and a push of many small ones does not hand it back for each.
           */
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }

          const profileBuffer: Buffer = Buffer.isBuffer(sample.rawProfile)
            ? sample.rawProfile
            : Buffer.from(sample.rawProfile);

          // Decompress if the embedded profile is gzipped
          const decompressedProfile: Buffer = await this.decompressIfNeeded(
            profileBuffer,
            decompressionBudgetRemaining,
          );

          if (decompressedProfile !== profileBuffer) {
            decompressionBudgetRemaining -= decompressedProfile.length;
          }

          // Parse the embedded pprof
          const pprofData: PprofProfileData =
            this.parsePprof(decompressedProfile);

          /*
           * The push protocol carries no from/until: the window comes from
           * the pprof itself. A pprof with a start but no duration is
           * treated as running until it was pushed; one with neither is
           * stamped with ingestion time.
           */
          const otlpBody: JSONObject = this.convertPprofToOTLP({
            pprofData,
            appName,
            fromUnixNano: null,
            untilUnixNano: getCurrentUnixNano(),
          });

          const resourceProfiles: Array<JSONObject> = (
            otlpBody as Record<string, unknown>
          )["resourceProfiles"] as Array<JSONObject>;
          if (resourceProfiles) {
            allResourceProfiles.push(...resourceProfiles);
          }
        }
      }

      if (allResourceProfiles.length === 0) {
        // No valid profiles found — still respond OK
        this.sendPushSuccessResponse(req, res);
        return;
      }

      // Set the merged OTLP body on the request for the queue processor
      req.body = { resourceProfiles: allResourceProfiles };

      // Built here as OTLP JSON: the queue stores it as it is (#12283).
      (req as TelemetryRequest).bodyIsPlainJson = true;

      /*
       * The queue worker resolves the decoder from productType — the
       * route middleware sets it, but keep a guard for callers that
       * assemble the request by hand.
       */
      if (!(req as TelemetryRequest).productType) {
        (req as TelemetryRequest).productType = ProductType.Profiles;
      }

      /*
       * Acknowledge only after queue admission, as the OTLP endpoints do.
       * This answered 200 first and queued after, so a push the queue then
       * refused was lost behind a success. A Connect client (Grafana
       * Alloy's pyroscope.write) reads a 503 as Unavailable and retries it.
       */
      if (
        !(await this.enqueueOrAnswerUnavailable(req as TelemetryRequest, res))
      ) {
        return;
      }

      this.sendPushSuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  }

  /*
   * Queue the converted profiles, or answer 503 when the queue cannot take
   * them - the answer the OTLP endpoints give, which every Pyroscope sender
   * retries. True when they were queued and the caller still answers. The
   * queue service logs the failure; the sender is told nothing of the
   * backend or its payload.
   */
  private static async enqueueOrAnswerUnavailable(
    req: TelemetryRequest,
    res: ExpressResponse,
  ): Promise<boolean> {
    try {
      await ProfilesQueueService.addProfileIngestJob(req);
    } catch {
      Response.sendCustomResponse(
        req,
        res,
        503,
        { message: "Telemetry queue unavailable. Please retry." },
        {},
      );
      return false;
    }

    return true;
  }

  private static extractRawBody(req: ExpressRequest): Buffer | null {
    if (Buffer.isBuffer(req.body)) {
      return req.body as Buffer;
    }
    if (req.body instanceof Uint8Array) {
      return Buffer.from(req.body);
    }
    return null;
  }

  /*
   * Answer a successful push in the shape the caller's protocol expects.
   *
   * Grafana Alloy's pyroscope.write is a Connect client (connect-go): it
   * posts `application/proto` with a Connect-Protocol-Version header and,
   * on a 200, insists the response uses the request's codec. A JSON `{}`
   * fails that check with CodeInternal, which Alloy retries — up to ten
   * times by default — so every accepted push would be ingested ten times
   * over. An empty body labelled application/proto is a valid serialized
   * push.v1.PushResponse (it has no fields).
   *
   * The Buffer matters: res.send of a string would append "; charset=utf-8"
   * to the content type, which connect-go rejects just the same. The
   * .NET SDK and pyroscope-rs send application/proto too and only look at
   * the status code. Other callers keep today's JSON response.
   */
  public static sendPushSuccessResponse(
    req: ExpressRequest,
    res: ExpressResponse,
  ): void {
    if (!this.isConnectProtoRequest(req)) {
      Response.sendEmptySuccessResponse(req, res);
      return;
    }

    res.setHeader("Content-Type", "application/proto");
    res.status(200).send(Buffer.alloc(0));
  }

  private static isConnectProtoRequest(req: ExpressRequest): boolean {
    const headers: ExpressRequest["headers"] = req.headers || {};

    if (headerValueToString(headers["connect-protocol-version"])) {
      return true;
    }

    const contentType: string =
      headerValueToString(headers["content-type"])?.toLowerCase() || "";

    // "application/proto" exactly, optionally with parameters.
    return contentType.split(";")[0]!.trim() === "application/proto";
  }

  /*
   * The service a push series belongs to.
   *
   * In the push.v1 data model `__name__` is the PROFILE TYPE
   * (process_cpu, wall, memory, ...) and `service_name` is the
   * application. The .NET SDK lists `__name__` first and Alloy sorts its
   * labels (so `__name__` sorts first there too); picking whichever of the
   * two came first named every service after its profile type.
   *
   * `service_name` wins whenever it is set, verbatim — it is a name, not
   * the legacy "app.cpu{k=v}" spelling, so it is not run through
   * parseAppName. `__name__` is only read as an application name when it
   * is in that legacy spelling; a bare profile-type name is not one.
   */
  private static resolvePushServiceName(
    labels: Array<PyroscopeLabelPair>,
  ): string {
    for (const label of labels) {
      if (label.name === "service_name") {
        const serviceName: string = (label.value || "").trim();
        if (serviceName) {
          return serviceName;
        }
      }
    }

    for (const label of labels) {
      if (label.name === "__name__" && this.isLegacyAppName(label.value)) {
        const appName: string = this.parseAppName(label.value).trim();
        if (appName) {
          return appName;
        }
      }
    }

    return "unknown";
  }

  private static isLegacyAppName(name: string | undefined): boolean {
    if (!name) {
      return false;
    }

    if (name.includes("{")) {
      return true;
    }

    return LEGACY_PROFILE_TYPE_SUFFIXES.some((suffix: string) => {
      return name.endsWith(suffix);
    });
  }

  private static parseAppName(name: string): string {
    /*
     * Pyroscope name format: "appName.profileType{label1=value1,label2=value2}"
     * Extract just the app name part (before the first '{' or '.')
     */
    const braceIndex: number = name.indexOf("{");
    if (braceIndex >= 0) {
      name = name.substring(0, braceIndex);
    }

    // Remove profile type suffix (e.g., ".cpu", ".wall", ".alloc_objects")
    for (const suffix of LEGACY_PROFILE_TYPE_SUFFIXES) {
      if (name.endsWith(suffix)) {
        return name.substring(0, name.length - suffix.length);
      }
    }

    return name;
  }

  private static extractPprofFromRequest(req: ExpressRequest): Buffer | null {
    // Check multer files (multipart/form-data)
    const files: Array<{ fieldname: string; buffer: Buffer }> | undefined =
      req.files as Array<{ fieldname: string; buffer: Buffer }> | undefined;

    if (files && files.length > 0) {
      // Find the 'profile' field
      const profileFile: { fieldname: string; buffer: Buffer } | undefined =
        files.find((f: { fieldname: string; buffer: Buffer }) => {
          return f.fieldname === "profile";
        });

      if (profileFile) {
        return profileFile.buffer;
      }

      // If no 'profile' field, use the first file
      return files[0]!.buffer;
    }

    // Check raw body (application/octet-stream)
    if (Buffer.isBuffer(req.body)) {
      return req.body as Buffer;
    }

    if (req.body instanceof Uint8Array) {
      return Buffer.from(req.body);
    }

    return null;
  }

  /*
   * gunzip under a hard output ceiling, or pass identity bytes through.
   *
   * `budgetBytes` is what is left of the request-wide allowance. It is
   * folded into `maxOutputLength` rather than checked afterwards so the
   * inflate ABORTS at the ceiling instead of completing and being rejected
   * once the memory has already been allocated - the whole point of the
   * limit.
   *
   * `maxOutputLength` works here because this is zlib's CONVENIENCE api.
   * Node honours the option on `gunzip`/`gunzipSync` only; on a
   * `createGunzip` stream it is accepted and silently ignored, so do not
   * "simplify" this into a stream without replacing the ceiling with a
   * manual byte count.
   */
  private static async decompressIfNeeded(
    data: Buffer,
    budgetBytes: number,
  ): Promise<Buffer> {
    // Check for gzip magic bytes (0x1f, 0x8b)
    if (data.length >= 2 && data[0] === 0x1f && data[1] === 0x8b) {
      const ceiling: number = Math.max(
        0,
        Math.min(MAX_DECOMPRESSED_PROFILE_BYTES, budgetBytes),
      );

      /*
       * A spent budget cannot inflate anything, and zlib treats
       * maxOutputLength: 0 as "no limit" rather than "nothing allowed", so
       * refuse before calling it.
       */
      if (ceiling === 0) {
        throw new PayloadTooLargeException(PYROSCOPE_TOO_LARGE_MESSAGE);
      }

      try {
        return await gunzipAsync(data as unknown as Uint8Array, {
          maxOutputLength: ceiling,
        });
      } catch (err) {
        if ((err as NodeJS.ErrnoException)?.code === "ERR_BUFFER_TOO_LARGE") {
          throw new PayloadTooLargeException(PYROSCOPE_TOO_LARGE_MESSAGE);
        }

        throw err;
      }
    }
    return data;
  }

  /*
   * JFR (Java Flight Recorder) chunks start with the magic bytes
   * "FLR\0". We cannot parse JFR, so detect it explicitly to give the
   * client an actionable error instead of a protobuf decode failure.
   */
  private static isJfrPayload(data: Buffer): boolean {
    return (
      data.length >= 4 &&
      data[0] === 0x46 && // 'F'
      data[1] === 0x4c && // 'L'
      data[2] === 0x52 && // 'R'
      data[3] === 0x00
    );
  }

  /*
   * Parse folded / collapsed profile text: one stack per line, frames
   * separated by ';' (root first, leaf last), with the sample value as
   * the last whitespace-separated token. Returns null when the body is
   * not parseable as folded text (binary content, malformed lines) so
   * callers can fall through to a proper error.
   */
  private static parseFoldedText(data: Buffer): Array<FoldedStack> | null {
    // Collapsed text never contains NUL bytes — cheap binary guard.
    if (data.includes(0)) {
      return null;
    }

    const text: string = data.toString("utf-8");

    // Invalid UTF-8 sequences decode to U+FFFD — also binary content.
    if (text.includes("�")) {
      return null;
    }

    const stacks: Array<FoldedStack> = [];

    for (const rawLine of text.split("\n")) {
      const line: string = rawLine.trim();
      if (!line) {
        continue;
      }

      const lastSpace: number = line.lastIndexOf(" ");
      if (lastSpace <= 0) {
        return null;
      }

      const value: number = Number(line.substring(lastSpace + 1));
      if (!Number.isFinite(value) || value < 0) {
        return null;
      }

      const frames: Array<string> = line
        .substring(0, lastSpace)
        .split(";")
        .map((frame: string) => {
          return frame.trim();
        })
        .filter((frame: string) => {
          return frame.length > 0;
        });

      if (frames.length === 0) {
        return null;
      }

      stacks.push({ frames, value });
    }

    return stacks.length > 0 ? stacks : null;
  }

  /*
   * Build a synthetic single-valued pprof structure from folded stacks
   * and reuse the pprof -> OTLP converter, so folded uploads flow
   * through the exact same normalization as protobuf uploads.
   */
  private static convertFoldedToOTLP(data: {
    stacks: Array<FoldedStack>;
    appName: string;
    fromUnixNano: bigint | null;
    untilUnixNano: bigint | null;
  }): JSONObject {
    const stringTable: Array<string> = [""];
    const stringIndexMap: Map<string, number> = new Map<string, number>([
      ["", 0],
    ]);

    const getStringIndex: (s: string) => number = (s: string): number => {
      const existing: number | undefined = stringIndexMap.get(s);
      if (existing !== undefined) {
        return existing;
      }
      const index: number = stringTable.length;
      stringTable.push(s);
      stringIndexMap.set(s, index);
      return index;
    };

    const functions: Array<PprofFunction> = [];
    const locations: Array<PprofLocation> = [];
    const locationIdByFrame: Map<string, number> = new Map<string, number>();

    /*
     * Folded frames are bare names (no file / line information), so
     * every unique frame maps 1:1 to one function and one location.
     * pprof ids are 1-based; 0 means "unset".
     */
    const getOrCreateLocationId: (frame: string) => number = (
      frame: string,
    ): number => {
      const existing: number | undefined = locationIdByFrame.get(frame);
      if (existing !== undefined) {
        return existing;
      }
      const id: number = locations.length + 1;
      functions.push({
        id,
        name: getStringIndex(frame),
        filename: 0,
      });
      locations.push({
        id,
        line: [{ functionId: id, line: 0 }],
      });
      locationIdByFrame.set(frame, id);
      return id;
    };

    const samples: Array<PprofSample> = data.stacks.map(
      (stack: FoldedStack): PprofSample => {
        /*
         * Folded lines are root-first; pprof `location_id` arrays are
         * leaf-first — reverse while mapping so the converted stacks
         * match what real pprof uploads produce.
         */
        const locationId: Array<number> = [];
        for (let i: number = stack.frames.length - 1; i >= 0; i--) {
          locationId.push(getOrCreateLocationId(stack.frames[i]!));
        }
        return {
          locationId,
          value: [stack.value],
        };
      },
    );

    const pprofData: PprofProfileData = {
      stringTable,
      sampleType: [
        {
          type: getStringIndex("samples"),
          unit: getStringIndex("count"),
        },
      ],
      sample: samples,
      location: locations,
      function: functions,
      /*
       * Folded text carries no capture time of its own; the window comes
       * entirely from the query params, resolved by the converter.
       */
      timeNanos: 0,
      durationNanos: 0,
      period: 0,
    };

    return this.convertPprofToOTLP({
      pprofData,
      appName: data.appName,
      fromUnixNano: data.fromUnixNano,
      untilUnixNano: data.untilUnixNano,
    });
  }

  /*
   * Resolve a pprof sample's string-valued labels through the string
   * table. Numeric labels (`num`/`numUnit`) are skipped: nothing that
   * carries trace correlation is numeric, and the OTLP attribute table
   * built from these entries stores strings.
   */
  private static extractSampleLabels(
    sample: PprofSample,
    stringTable: Array<string>,
  ): Dictionary<string> {
    const labels: Dictionary<string> = {};

    for (const label of sample.label || []) {
      const keyIndex: number = Number(label.key) || 0;
      const strIndex: number = Number(label.str) || 0;

      /* Index 0 is pprof's empty-string sentinel — "no value". */
      if (keyIndex <= 0 || keyIndex >= stringTable.length) {
        continue;
      }
      if (strIndex <= 0 || strIndex >= stringTable.length) {
        continue;
      }

      const key: string = stringTable[keyIndex]!;
      const value: string = stringTable[strIndex]!;

      if (!key || !value) {
        continue;
      }

      // As the sample's own label, even one named __proto__.
      writeOwnValue(labels, key, value);
    }

    return labels;
  }

  private static parsePprof(data: Buffer): PprofProfileData {
    const message: protobuf.Message = PprofProfile.decode(
      new Uint8Array(data.buffer, data.byteOffset, data.byteLength),
    );
    const obj: Record<string, unknown> = PprofProfile.toObject(message, {
      longs: Number,
      defaults: true,
      arrays: true,
    }) as Record<string, unknown>;

    return obj as unknown as PprofProfileData;
  }

  @CaptureSpan()
  private static convertPprofToOTLP(data: {
    pprofData: PprofProfileData;
    appName: string;
    fromUnixNano: bigint | null;
    untilUnixNano: bigint | null;
  }): JSONObject {
    const { pprofData, appName } = data;

    const stringTable: Array<string> = pprofData.stringTable || [];

    // Build function ID → index map
    const functionIdToIndex: Map<string, number> = new Map<string, number>();
    const functionTable: Array<JSONObject> = [];

    for (let i: number = 0; i < (pprofData.function || []).length; i++) {
      const fn: PprofFunction = pprofData.function[i]!;
      functionIdToIndex.set(fn.id.toString(), i);
      functionTable.push({
        name: fn.name,
        filename: fn.filename,
      });
    }

    // Build location ID → index map
    const locationIdToIndex: Map<string, number> = new Map<string, number>();
    const locationTable: Array<JSONObject> = [];

    for (let i: number = 0; i < (pprofData.location || []).length; i++) {
      const loc: PprofLocation = pprofData.location[i]!;
      locationIdToIndex.set(loc.id.toString(), i);

      const lines: Array<JSONObject> = (loc.line || []).map(
        (line: { functionId: number | string; line: number }) => {
          const fnIndex: number =
            functionIdToIndex.get(line.functionId.toString()) || 0;
          return {
            functionIndex: fnIndex,
            line: line.line || 0,
          };
        },
      );

      locationTable.push({ line: lines });
    }

    // Build stack table and samples from pprof samples
    const stackTable: Array<JSONObject> = [];
    const stackKeyMap: Map<string, number> = new Map<string, number>();
    const otlpSamples: Array<JSONObject> = [];

    /*
     * Trace correlation and label passthrough. pprof has no link table,
     * so Pyroscope SDKs carry trace context as sample labels
     * (pyroscope-go's pprof.Do / WithLabels). Valid ids become OTLP link
     * table entries referenced per sample via linkIndex — the exact shape
     * the worker already resolves into traceId/spanId columns. Index 0 of
     * both tables is the OTLP sentinel and is never referenced.
     */
    const linkTable: Array<JSONObject> = [];
    const linkIndexByCorrelation: Map<string, number> = new Map<
      string,
      number
    >();
    const attributeTable: Array<JSONObject> = [];
    const attributeIndexByLabel: Map<string, number> = new Map<
      string,
      number
    >();

    /*
     * Compute timestamps. A missing/zero capture time would land every
     * sample at the 1970 epoch — outside any dashboard window and
     * instantly past retention — so fall back to ingestion time when
     * neither the pprof payload nor the query params carry one.
     *
     * BigInt all the way to the string: a Number would render anything at
     * or above 1e21 as "1.7e+21", which ClickHouse rejects at async-insert
     * flush without anyone being told (see Utils/PyroscopeTime).
     */
    const window: ProfileWindow = resolveProfileWindow({
      pprofTimeNanos: pprofData.timeNanos,
      pprofDurationNanos: pprofData.durationNanos,
      fromUnixNano: data.fromUnixNano ?? null,
      untilUnixNano: data.untilUnixNano ?? null,
      nowUnixNano: getCurrentUnixNano(),
    });
    const startTimeNanos: string = window.startUnixNano.toString();
    const endTimeNanos: string = window.endUnixNano.toString();

    for (const sample of pprofData.sample || []) {
      // Convert location IDs to location indices
      const locationIndices: Array<number> = (sample.locationId || []).map(
        (locId: number | string) => {
          return locationIdToIndex.get(locId.toString()) || 0;
        },
      );

      // Deduplicate stacks
      const stackKey: string = locationIndices.join(",");
      let stackIndex: number | undefined = stackKeyMap.get(stackKey);
      if (stackIndex === undefined) {
        stackIndex = stackTable.length;
        stackTable.push({ locationIndices });
        stackKeyMap.set(stackKey, stackIndex);
      }

      // Convert values to strings
      const values: Array<string> = (sample.value || []).map(
        (v: number | string) => {
          return v.toString();
        },
      );

      const labels: Dictionary<string> = this.extractSampleLabels(
        sample,
        stringTable,
      );

      const traceId: string = findHexCorrelationValue(labels, TRACE_ID_KEYS);
      const spanId: string = findHexCorrelationValue(labels, SPAN_ID_KEYS);

      let linkIndex: number = 0;
      if (traceId || spanId) {
        if (linkTable.length === 0) {
          linkTable.push({ traceId: "", spanId: "" });
        }

        const correlationKey: string = `${traceId}:${spanId}`;
        const existingLinkIndex: number | undefined =
          linkIndexByCorrelation.get(correlationKey);

        if (existingLinkIndex !== undefined) {
          linkIndex = existingLinkIndex;
        } else {
          linkIndex = linkTable.length;
          linkTable.push({ traceId: traceId, spanId: spanId });
          linkIndexByCorrelation.set(correlationKey, linkIndex);
        }
      }

      const attributeIndices: Array<number> = [];
      for (const labelKey of Object.keys(labels)) {
        if (CORRELATION_LABEL_KEYS.has(labelKey)) {
          continue;
        }

        if (attributeTable.length === 0) {
          attributeTable.push({ key: "", value: {} });
        }

        const labelValue: string = labels[labelKey]!;
        /* NUL cannot appear in either half, so the pair key is unambiguous. */
        const attributeKey: string = `${labelKey}\u0000${labelValue}`;
        let attributeIndex: number | undefined =
          attributeIndexByLabel.get(attributeKey);

        if (attributeIndex === undefined) {
          attributeIndex = attributeTable.length;
          attributeTable.push({
            key: labelKey,
            value: { stringValue: labelValue },
          });
          attributeIndexByLabel.set(attributeKey, attributeIndex);
        }

        attributeIndices.push(attributeIndex);
      }

      const otlpSample: JSONObject = {
        stackIndex,
        value: values,
        timestampsUnixNano: [startTimeNanos],
      };

      if (linkIndex > 0) {
        otlpSample["linkIndex"] = linkIndex;
      }

      if (attributeIndices.length > 0) {
        otlpSample["attributeIndices"] = attributeIndices;
      }

      otlpSamples.push(otlpSample);
    }

    // Build sample types
    const sampleType: Array<JSONObject> = (pprofData.sampleType || []).map(
      (st: PprofValueType) => {
        return {
          type: st.type,
          unit: st.unit,
        };
      },
    );

    // Build period type
    const periodType: JSONObject = pprofData.periodType
      ? { type: pprofData.periodType.type, unit: pprofData.periodType.unit }
      : { type: 0, unit: 0 };

    // Generate profile ID
    const profileId: string = ObjectID.generate().toString();
    const profileIdBase64: string = Buffer.from(profileId, "hex").toString(
      "base64",
    );

    return {
      resourceProfiles: [
        {
          resource: {
            attributes: [
              {
                key: "service.name",
                value: { stringValue: appName },
              },
              {
                key: "telemetry.sdk.name",
                value: { stringValue: "pyroscope" },
              },
            ],
          },
          scopeProfiles: [
            {
              scope: {
                name: "pyroscope",
                version: "1.0.0",
              },
              profiles: [
                {
                  profileId: profileIdBase64,
                  startTimeUnixNano: startTimeNanos,
                  endTimeUnixNano: endTimeNanos,
                  attributes: [],
                  profile: {
                    stringTable,
                    sampleType,
                    sample: otlpSamples,
                    locationTable,
                    functionTable,
                    stackTable,
                    linkTable,
                    attributeTable,
                    periodType,
                    period: (pprofData.period || 0).toString(),
                  },
                },
              ],
            },
          ],
        },
      ],
    } as unknown as JSONObject;
  }
}
