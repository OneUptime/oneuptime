import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import Dictionary from "Common/Types/Dictionary";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import PayloadTooLargeException from "Common/Types/Exception/PayloadTooLargeException";
import { JSONObject } from "Common/Types/JSON";
import { writeOwnValue } from "Common/Utils/LookupTable";
import UUID from "Common/Utils/UUID";
import path from "path";
import protobuf from "protobufjs";
import { promisify } from "util";
import zlib from "zlib";
import {
  SPAN_ID_KEYS,
  TRACE_ID_KEYS,
  findHexCorrelationValue,
} from "../ProfileCorrelation";
import {
  ProfileWindow,
  getCurrentUnixNano,
  resolveProfileWindow,
} from "../PyroscopeTime";

/*
 * WHAT A PYROSCOPE SDK SENDS, AS OTLP PROFILES.
 *
 * A profile posted to /pyroscope/ingest (pprof, gzipped or not, or folded
 * text) and a push to /pyroscope/push.v1.PusherService/Push (a
 * push.v1.PushRequest of pprof samples) are decoded and converted here into
 * an OTLP profiles export request, which the worker stores as it stores
 * what an OpenTelemetry SDK sends.
 *
 * Decoding a pprof (protobufjs's decode, and a toObject copy with a number
 * for every 64-bit id and value) and converting it is tens of milliseconds
 * of synchronous CPU for an ordinary profile of a busy service, and
 * hundreds for a large heap profile. PyroscopeIngestService did it on the
 * request thread, which also answers OTLP and, on most installs, the
 * dashboard's API (#12286). It is done in a translation thread now
 * (CompatibleTranslation, CompatibleTranslationPool), as the compatible
 * endpoints' translations are (#12278): the request thread reads the body,
 * hands it over, and queues and answers what comes back.
 *
 * This module is loaded by those threads, so it imports none of Express,
 * Redis, the queue or the logger. A payload it refuses throws
 * PyroscopeProfileError (400) or PyroscopeProfileTooLargeError (413), which
 * cross back to the request thread by name and are answered as the
 * BadRequestException and PayloadTooLargeException they are.
 */

// Load pprof proto schema
const PprofProto: protobuf.Root = protobuf.loadSync(
  path.resolve(__dirname, "..", "..", "ProtoFiles", "pprof", "profile.proto"),
);
const PprofProfile: protobuf.Type = PprofProto.lookupType(
  "perftools.profiles.Profile",
);

// Load Pyroscope push proto schema (used by Grafana Alloy's pyroscope.write)
const PushProto: protobuf.Root = protobuf.loadSync(
  path.resolve(__dirname, "..", "..", "ProtoFiles", "pyroscope", "push.proto"),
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
 * translatePush walks series[].samples[] and inflates every sample, so a
 * per-payload cap alone just multiplies by the sample count: 64 samples
 * one byte under the per-profile cap is 2 GB. The budget below is spent
 * across every inflate in one request, the same shape
 * SessionReplayIngestService uses for its per-job allowance.
 */
export const MAX_DECOMPRESSED_REQUEST_BYTES: number = 64 * 1024 * 1024;

/*
 * Async, not gunzipSync: a multi-MB synchronous inflate pins the event
 * loop - the request thread's, where a pool of 0 threads translates on it
 * - which is the same reason the push loop yields between samples.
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
export interface PprofValueType {
  type: number;
  unit: number;
}

export interface PprofSample {
  locationId: Array<number | string>;
  value: Array<number | string>;
  label?: Array<{ key: number; str?: number; num?: number; numUnit?: number }>;
}

export interface PprofLocation {
  id: number | string;
  line: Array<{ functionId: number | string; line: number }>;
  address?: number | string;
}

export interface PprofFunction {
  id: number | string;
  name: number;
  systemName?: number;
  filename: number;
  startLine?: number;
}

export interface PprofProfileData {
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

// What /ingest's request says of its profile besides the payload.
export interface PyroscopeUpload {
  // The `format` query, lower-cased and trimmed ("" when absent).
  format: string;
  // The application, from the `name` query (PyroscopeProfiles.parseAppName).
  appName: string;
  /*
   * `from` and `until` as unix nanoseconds in decimal, or null when not
   * given as a plain unix timestamp (PyroscopeTime.parsePyroscopeTimeParam).
   * Text, not bigint: a task is plain data, posted to a thread.
   */
  fromUnixNano: string | null;
  untilUnixNano: string | null;
}

/*
 * Returned when a client uploads JFR data. pyroscope-java ships JFR by
 * default; we have no JFR parser, so failing fast with guidance beats
 * silently producing an empty profile.
 */
export const JFR_UNSUPPORTED_MESSAGE: string =
  "JFR format is not supported. Send profiles in pprof format instead, " +
  "or collect via Grafana Alloy's eBPF profiler (pyroscope.ebpf) which " +
  "pushes pprof to /pyroscope/push.v1.PusherService/Push.";

/*
 * Deliberately says nothing about how much was received or how much is
 * left of the budget. A caller probing for the exact ceiling learns
 * nothing from the response.
 */
export const PYROSCOPE_TOO_LARGE_MESSAGE: string =
  "Profile payload is too large once decompressed. Reduce the profile " +
  "size or the number of samples per request.";

const NOT_FOLDED_MESSAGE: string =
  'Request body is not valid folded/collapsed profile text. Expected UTF-8 lines of "frame;frame;frame <value>".';

const NOT_A_PROFILE_MESSAGE: string =
  "Unable to parse profile payload. Send pprof (optionally gzipped) or folded/collapsed text (format=folded).";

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

/*
 * A payload the endpoint cannot read: answered 400, with its message, as
 * the BadRequestException it is. By name, so it crosses back from a
 * translation thread as itself (CompatibleTranslation's ERROR_REVIVERS).
 * Its detail is the pprof decode's own error, where there was one: logged
 * at debug on the request thread, as it always was.
 */
export class PyroscopeProfileError extends BadRequestException {
  public readonly detail: string | undefined;

  public constructor(message: string, detail?: string | undefined) {
    super(message);
    this.name = "PyroscopeProfileError";
    this.detail = detail;
  }
}

// A payload over the decompression ceilings: answered 413.
export class PyroscopeProfileTooLargeError extends PayloadTooLargeException {
  public constructor(message: string = PYROSCOPE_TOO_LARGE_MESSAGE) {
    super(message);
    this.name = "PyroscopeProfileTooLargeError";
  }
}

export default class PyroscopeProfiles {
  /*
   * /ingest: one profile, as pprof or folded text, gzipped or not. Its
   * OTLP profiles export request; PyroscopeProfileError for a payload that
   * is neither, or is JFR, and PyroscopeProfileTooLargeError for one over
   * the ceilings.
   */
  public static async translateUpload(
    upload: PyroscopeUpload,
    payload: Buffer,
  ): Promise<JSONObject> {
    const fromUnixNano: bigint | null =
      upload.fromUnixNano === null ? null : BigInt(upload.fromUnixNano);
    const untilUnixNano: bigint | null =
      upload.untilUnixNano === null ? null : BigInt(upload.untilUnixNano);

    /*
     * One payload per request on this route, so it may spend the whole
     * request allowance (the per-profile ceiling still applies inside).
     */
    const decompressed: Buffer = await this.decompressIfNeeded(
      payload,
      MAX_DECOMPRESSED_REQUEST_BYTES,
    );

    /*
     * pyroscope-java omits format=jfr on some versions — catch the
     * payload by its magic bytes too, before a doomed pprof decode
     * turns it into an opaque protobuf parse error.
     */
    if (this.isJfrPayload(decompressed)) {
      throw new PyroscopeProfileError(JFR_UNSUPPORTED_MESSAGE);
    }

    if (upload.format === "folded" || upload.format === "collapsed") {
      const stacks: Array<FoldedStack> | null =
        this.parseFoldedText(decompressed);
      if (!stacks) {
        throw new PyroscopeProfileError(NOT_FOLDED_MESSAGE);
      }
      return this.convertFoldedToOTLP({
        stacks,
        appName: upload.appName,
        fromUnixNano,
        untilUnixNano,
      });
    }

    try {
      // Parse pprof protobuf and convert to OTLP profiles format
      const pprofData: PprofProfileData = this.parsePprof(decompressed);
      return this.convertPprofToOTLP({
        pprofData,
        appName: upload.appName,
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
        throw new PyroscopeProfileError(
          NOT_A_PROFILE_MESSAGE,
          parseError instanceof Error ? parseError.message : String(parseError),
        );
      }
      return this.convertFoldedToOTLP({
        stacks,
        appName: upload.appName,
        fromUnixNano,
        untilUnixNano,
      });
    }
  }

  /*
   * /push: a push.v1.PushRequest, gzipped or not. Its samples' profiles as
   * one OTLP profiles export request, or null when it holds none.
   */
  public static async translatePush(raw: Buffer): Promise<JSONObject | null> {
    /*
     * Running request-wide decompression allowance, spent by the outer
     * envelope and then sample by sample below. This is what bounds the
     * process: every decompressed sample stays resident until the merged
     * OTLP body is built at the end, so the ceiling has to be per
     * REQUEST, not per payload.
     */
    let decompressionBudgetRemaining: number = MAX_DECOMPRESSED_REQUEST_BYTES;

    const decompressed: Buffer = await this.decompressIfNeeded(
      raw,
      decompressionBudgetRemaining,
    );

    if (decompressed !== raw) {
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
     * (Common/Server/Utils/EventLoop.ts, #8925): a translation thread's own
     * loop, or the request thread's where the pool translates on it.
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
      return null;
    }

    return { resourceProfiles: allResourceProfiles };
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
  public static resolvePushServiceName(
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

  public static parseAppName(name: string): string {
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
  public static async decompressIfNeeded(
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
        throw new PyroscopeProfileTooLargeError();
      }

      try {
        return await gunzipAsync(data as unknown as Uint8Array, {
          maxOutputLength: ceiling,
        });
      } catch (err) {
        if ((err as NodeJS.ErrnoException)?.code === "ERR_BUFFER_TOO_LARGE") {
          throw new PyroscopeProfileTooLargeError();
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
  public static isJfrPayload(data: Buffer): boolean {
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
  public static parseFoldedText(data: Buffer): Array<FoldedStack> | null {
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
  public static convertFoldedToOTLP(data: {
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
  public static extractSampleLabels(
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

  public static parsePprof(data: Buffer): PprofProfileData {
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

  public static convertPprofToOTLP(data: {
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

    /*
     * The profile's id: a random UUID's 16 bytes, the size of OTLP's
     * profile_id, which the worker stores as 32 hex digits. The UUID is
     * made as ObjectID.generate() makes one, without loading ObjectID - and
     * the database types it brings - into a translation thread. Its dashes
     * are taken out before it is read as hex: Buffer.from(…, "hex") stops
     * at the first character that is not a hex digit, so the id was the
     * UUID's first 8 digits, 4 bytes that profiles came to share once
     * there were tens of thousands of them (#12676).
     */
    const profileIdBase64: string = Buffer.from(
      UUID.generate().replace(/-/g, ""),
      "hex",
    ).toString("base64");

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
