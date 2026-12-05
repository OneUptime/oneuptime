import { PROBE_INGEST_URL } from "../Config";
import JsonTextPieces from "./JsonTextPieces";
import ProbeAPIRequest from "./ProbeAPIRequest";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import API, { RequestOptions } from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import { once } from "events";
import { performance } from "perf_hooks";
import zlib from "zlib";

/*
 * WHAT A PROBE UPLOADS, GZIP-COMPRESSED WITHOUT HOLDING UP ITS CHECKS
 * (#12303, #12304).
 *
 * A probe runs every check it is handed on one event loop, and times them
 * on it: whatever holds the loop up makes the checks running meanwhile look
 * slower than they are, and can push them past their timeouts.
 *
 *   - Collections (a vCenter's, an XCP-ng pool's, a storage management
 *     server's, an OpenStack cloud's) are up to 48 MiB of JSON. They were
 *     written whole, copied into a Buffer and gzip-compressed with
 *     zlib.gzipSync, on the loop: about a second of nothing else, every
 *     collection, with the report held three times over in memory.
 *   - Check results, device polls, syslog and flows went uncompressed: JSON
 *     of response bodies, headers, SNMP tables and log lines that compress
 *     five to ten times, paid for as bandwidth out of the customer's network
 *     and into OneUptime's.
 *
 * Now an upload's JSON text is written a piece at a time (JsonTextPieces)
 * straight into a gzip stream, whose compression runs on libuv's thread
 * pool. Writing lets the loop go on every PROBE_UPLOAD_SLICE_MS, and
 * whenever the stream has enough to compress, so neither the text nor a
 * Buffer of it is ever held whole: only the compressed bytes are kept.
 *
 * A collection is always compressed: its route has always taken gzip. A
 * batch is compressed once its JSON reaches PROBE_UPLOAD_GZIP_MIN_BYTES:
 * smaller, it is sent as it always was. A OneUptime older than this probe
 * reads a compressed batch as a body without the probe's key and answers
 * 400: then the batch is sent again uncompressed, at once, and so is every
 * batch for PROBE_UPLOAD_GZIP_REFUSED_FOR_MS (post), as the batchers fall
 * back from their batch routes to single ones.
 */

// The JSON size from which a batch is sent gzip-compressed.
export const PROBE_UPLOAD_GZIP_MIN_BYTES: number = 8 * 1024;

// How long batches go uncompressed after a OneUptime refused a compressed one.
export const PROBE_UPLOAD_GZIP_REFUSED_FOR_MS: number = 5 * 60 * 1000;

// The longest writing an upload's text holds up the event loop at a stretch.
export const PROBE_UPLOAD_SLICE_MS: number = 5;

/*
 * gzip's level 3: on check results and collections alike, about twice as
 * fast as its default (6), for up to a fifth more bytes (100 API and
 * Website results: 6.4 times smaller at 145 MB/s, against 7.7 times at
 * 51 MB/s). It runs on the thread pool a probe's DNS lookups share.
 */
export const PROBE_UPLOAD_GZIP_LEVEL: number = 3;

// How much text is written into the gzip stream at a time.
const WRITE_CHARACTERS: number = 64 * 1024;

export enum ProbeUploadCompression {
  // A collection: its route has always taken gzip.
  Always = "Always",
  // A batch: once it reaches PROBE_UPLOAD_GZIP_MIN_BYTES, unless refused.
  FromMinimumSize = "FromMinimumSize",
  // As it always was: the body, for the HTTP client to write.
  Never = "Never",
}

export interface ProbeUpload {
  /*
   * What is sent: the gzip-compressed JSON's bytes, or else the body itself,
   * which the HTTP client writes as JSON, as every upload used to be.
   */
  data: Buffer | JSONObject;
  // With a compressed body, its encoding and the probe's id and key.
  headers: Dictionary<string>;
  isGzip: boolean;
}

// Where an upload's JSON text is written: a gzip stream.
class GzipSink {
  private readonly gzip: zlib.Gzip = zlib.createGzip({
    level: PROBE_UPLOAD_GZIP_LEVEL,
  });
  private readonly compressed: Array<Buffer> = [];
  private failure: Error | null = null;

  public constructor() {
    this.gzip.on("data", (chunk: Buffer): void => {
      this.compressed.push(chunk);
    });

    // Kept, not thrown: an error with no listener would end the probe.
    this.gzip.on("error", (err: Error): void => {
      this.failure = err;
    });
  }

  public async write(text: string): Promise<void> {
    this.throwIfFailed();

    if (!this.gzip.write(Buffer.from(text, "utf8"))) {
      await once(this.gzip, "drain");
    }
  }

  public async end(): Promise<Buffer> {
    this.throwIfFailed();

    const ended: Promise<Array<unknown>> = once(this.gzip, "end");

    this.gzip.end();
    await ended;
    this.throwIfFailed();

    return Buffer.concat(this.compressed);
  }

  // Lets go of the stream and what it holds, when the upload is not sent.
  public destroy(): void {
    this.gzip.destroy();
  }

  private throwIfFailed(): void {
    if (this.failure) {
      throw this.failure;
    }
  }
}

function letTheEventLoopGoOn(): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
}

export default class ProbeUploadBody {
  private static gzipRefusedUntilMs: number = 0;
  private static gzipRefusedBaseUrl: string | null = null;
  private static nowFn: () => number = Date.now;

  /*
   * `body`'s JSON, gzip-compressed (see above), with the headers it is sent
   * with; or, uncompressed, the body itself, sent as it always was.
   */
  public static async encode(
    body: JSONObject,
    compression: ProbeUploadCompression = ProbeUploadCompression.FromMinimumSize,
  ): Promise<ProbeUpload> {
    if (
      compression === ProbeUploadCompression.Never ||
      (compression === ProbeUploadCompression.FromMinimumSize &&
        ProbeUploadBody.isGzipRefused())
    ) {
      return ProbeUploadBody.uncompressed(body);
    }

    const minimumBytes: number =
      compression === ProbeUploadCompression.Always
        ? 0
        : PROBE_UPLOAD_GZIP_MIN_BYTES;

    let sink: GzipSink | null = null;

    try {
      let pending: string = "";
      let sliceStartedAt: number = performance.now();

      for (const piece of JsonTextPieces.of(body)) {
        pending += piece;

        if (pending.length < WRITE_CHARACTERS) {
          continue;
        }

        sink = sink || new GzipSink();
        await sink.write(pending);
        pending = "";

        if (performance.now() - sliceStartedAt >= PROBE_UPLOAD_SLICE_MS) {
          await letTheEventLoopGoOn();
          sliceStartedAt = performance.now();
        }
      }

      // A batch smaller than the minimum goes as it always went.
      if (!sink && Buffer.byteLength(pending, "utf8") < minimumBytes) {
        return ProbeUploadBody.uncompressed(body);
      }

      sink = sink || new GzipSink();

      if (pending.length > 0) {
        await sink.write(pending);
      }

      const compressed: Buffer = await sink.end();
      sink = null;

      return {
        data: compressed,
        headers: {
          "Content-Type": "application/json",
          "Content-Encoding": "gzip",
          ...ProbeAPIRequest.getProbeKeyHeaders(),
        },
        isGzip: true,
      };
    } finally {
      // A body that could not be written (a circular one) leaves nothing open.
      sink?.destroy();
    }
  }

  /*
   * Posts a batch to `url`, gzip-compressed from PROBE_UPLOAD_GZIP_MIN_BYTES
   * (encode), and its answer. One refused because this OneUptime is older
   * than the probe (isGzipRefusal) is sent again uncompressed, at once, and
   * so is every batch for PROBE_UPLOAD_GZIP_REFUSED_FOR_MS: the answer
   * returned is that one's. Whatever else goes wrong is the caller's, as it
   * was: an error answer returned, a failure thrown.
   */
  public static async post(data: {
    url: URL;
    body: JSONObject;
    options: RequestOptions;
    // What the batch holds, for the log line: "check results".
    holds: string;
  }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> {
    const upload: ProbeUpload = await ProbeUploadBody.encode(data.body);
    const answer: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await ProbeUploadBody.send(data.url, upload, data.options);

    if (!ProbeUploadBody.isGzipRefusal(upload, answer)) {
      return answer;
    }

    ProbeUploadBody.noteGzipRefused();

    logger.warn(
      `OneUptime answered HTTP ${answer.statusCode} to gzip-compressed ${data.holds}: it is older than this probe. This batch is sent again uncompressed, and every batch for the next ${Math.round(
        PROBE_UPLOAD_GZIP_REFUSED_FOR_MS / 1000,
      )} seconds. Update OneUptime to have them compressed.`,
    );

    return await ProbeUploadBody.send(
      data.url,
      await ProbeUploadBody.encode(data.body, ProbeUploadCompression.Never),
      data.options,
    );
  }

  /*
   * Whether `answer` is a OneUptime older than this probe refusing a
   * compressed batch: 400 (it read the compressed bytes as a body without
   * the probe's key) or 415, to a compressed upload.
   */
  public static isGzipRefusal(
    upload: ProbeUpload,
    answer: HTTPResponse<JSONObject> | HTTPErrorResponse,
  ): answer is HTTPErrorResponse {
    return (
      upload.isGzip &&
      answer instanceof HTTPErrorResponse &&
      (answer.statusCode === 400 || answer.statusCode === 415)
    );
  }

  // Batches go uncompressed for PROBE_UPLOAD_GZIP_REFUSED_FOR_MS.
  public static noteGzipRefused(): void {
    ProbeUploadBody.gzipRefusedBaseUrl = PROBE_INGEST_URL.toString();
    ProbeUploadBody.gzipRefusedUntilMs =
      ProbeUploadBody.nowFn() + PROBE_UPLOAD_GZIP_REFUSED_FOR_MS;
  }

  // Whether batches go uncompressed for now, to this probe's OneUptime.
  public static isGzipRefused(): boolean {
    return (
      ProbeUploadBody.gzipRefusedBaseUrl === PROBE_INGEST_URL.toString() &&
      ProbeUploadBody.nowFn() < ProbeUploadBody.gzipRefusedUntilMs
    );
  }

  // For tests: forget a refusal, and read the time from `now`.
  public static resetForTests(now: () => number = Date.now): void {
    ProbeUploadBody.gzipRefusedUntilMs = 0;
    ProbeUploadBody.gzipRefusedBaseUrl = null;
    ProbeUploadBody.nowFn = now;
  }

  private static uncompressed(body: JSONObject): ProbeUpload {
    return { data: body, headers: {}, isGzip: false };
  }

  private static async send(
    url: URL,
    upload: ProbeUpload,
    options: RequestOptions,
  ): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> {
    return await API.fetch<JSONObject>({
      method: HTTPMethod.POST,
      url: url,
      data: upload.data,
      headers: upload.headers,
      /*
       * Every batch carries the probe's key: a redirect may not take it to
       * another server, whatever options the caller handed in. Its callers
       * pass ProbeAPIRequest.getDefaultRequestOptions, which says so too.
       */
      options: { ...options, sameServerRedirectsOnly: true },
    });
  }
}
