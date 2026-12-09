import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import { QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS } from "Common/Server/Infrastructure/QueueUnavailable";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import logger from "Common/Server/Utils/Logger";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { CompatibleQueueUnavailableError } from "../Utils/Compatible/CompatibleIngestFailure";
import {
  CompatibleStagedSignal,
  CompatibleTranslationKind,
  CompatibleTranslationResult,
  CompatibleTranslationTask,
} from "../Utils/Compatible/CompatibleTranslation";
import CompatibleTranslator from "../Utils/Compatible/CompatibleTranslationPool";
import PyroscopeProfiles, {
  JFR_UNSUPPORTED_MESSAGE,
  PyroscopeProfileError,
} from "../Utils/Compatible/PyroscopeProfiles";
import {
  getCurrentUnixNano,
  parsePyroscopeTimeParam,
} from "../Utils/PyroscopeTime";
import ProfilesQueueService from "./Queue/ProfilesQueueService";

export {
  MAX_DECOMPRESSED_PROFILE_BYTES,
  MAX_DECOMPRESSED_REQUEST_BYTES,
} from "../Utils/Compatible/PyroscopeProfiles";

/*
 * Pyroscope's ingest API: POST /pyroscope/ingest (one profile, as pprof or
 * folded text) and the push protocol, POST
 * /pyroscope/push.v1.PusherService/Push (see API/Pyroscope).
 *
 * The request thread reads the request - its key, its query, its body -
 * and refuses what it can without decoding anything: no project, a JFR
 * upload by its format, an empty body. Everything else - the gunzip, the
 * pprof decode, the conversion into an OTLP profiles export request and its
 * JSON - is done in a translation thread (PyroscopeProfiles, through
 * CompatibleTranslator), as the compatible endpoints' translations are:
 * tens of milliseconds of synchronous CPU for an ordinary profile of a busy
 * service, which held up every other request the pod served (#12286). What
 * comes back is that JSON, zstd-coded, which is queued as it is: the worker
 * reads the very JSON the queue used to write for it.
 *
 * Every answer is the one it was: 200 once queued (a push's in the shape
 * its Connect client expects), 400 for a payload that is not a profile, 413
 * for one over the decompression ceilings, and 503 when the queue - or the
 * translation threads' own, while they are behind - cannot take it, which
 * every Pyroscope sender retries.
 */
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
      const appName: string = PyroscopeProfiles.parseAppName(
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

      // Decoded and converted in a translation thread (PyroscopeProfiles).
      const translation: CompatibleTranslationResult | null =
        await this.translateOrAnswerUnavailable(
          {
            kind: CompatibleTranslationKind.PyroscopeUpload,
            encoding: "none",
            format: format,
            appName: appName,
            fromUnixNano:
              fromUnixNano === null ? null : fromUnixNano.toString(),
            untilUnixNano:
              untilUnixNano === null ? null : untilUnixNano.toString(),
          },
          pprofBuffer,
          req,
          res,
        );

      if (!translation) {
        return;
      }

      /*
       * Acknowledge only after queue admission, as the OTLP endpoints do.
       * This answered 200 first and queued after, so a profile the queue
       * then refused was lost behind a success; a 503 is retried.
       */
      if (
        !(await this.enqueueOrAnswerUnavailable(
          req as TelemetryRequest,
          res,
          translation.signals,
        ))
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

      // Decoded and converted, sample by sample, in a translation thread.
      const translation: CompatibleTranslationResult | null =
        await this.translateOrAnswerUnavailable(
          { kind: CompatibleTranslationKind.PyroscopePush, encoding: "none" },
          rawBody,
          req,
          res,
        );

      if (!translation) {
        return;
      }

      if (translation.signals.length === 0) {
        // No valid profiles found — still respond OK
        this.sendPushSuccessResponse(req, res);
        return;
      }

      /*
       * Acknowledge only after queue admission, as the OTLP endpoints do.
       * This answered 200 first and queued after, so a push the queue then
       * refused was lost behind a success. A Connect client (Grafana
       * Alloy's pyroscope.write) reads a 503 as Unavailable and retries it.
       */
      if (
        !(await this.enqueueOrAnswerUnavailable(
          req as TelemetryRequest,
          res,
          translation.signals,
        ))
      ) {
        return;
      }

      this.sendPushSuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  }

  /*
   * The profile or push, decoded and converted in a translation thread
   * (CompatibleTranslator). A payload that is not a profile, or is over the
   * ceilings, is thrown as the 400 or 413 it is answered with - its pprof
   * decode error logged at debug, as it always was. While the threads are
   * too far behind to take it (CompatibleQueueUnavailableError), it is
   * answered as a full queue is, and null returned.
   */
  private static async translateOrAnswerUnavailable(
    task: CompatibleTranslationTask,
    body: Buffer,
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<CompatibleTranslationResult | null> {
    try {
      return await CompatibleTranslator.translate(task, body);
    } catch (error) {
      if (error instanceof CompatibleQueueUnavailableError) {
        this.answerUnavailable(req, res);
        return null;
      }

      if (error instanceof PyroscopeProfileError && error.detail) {
        logger.debug("Pyroscope ingest: pprof decode failed:");
        logger.debug(error.detail);
      }

      throw error;
    }
  }

  /*
   * Queue the converted profiles, or answer 503 when the queue cannot take
   * them - the answer the OTLP endpoints give, which every Pyroscope sender
   * retries. True when they were queued and the caller still answers. The
   * queue service logs the failure; the sender is told nothing of the
   * backend or its payload.
   *
   * The profiles are queued as the translation thread staged them: their
   * OTLP JSON, zstd-coded (or as it is, past the worker's decompressed
   * ceiling), stored as it came, as an OTLP/HTTP export's body is. Counted
   * against the ingestion budget - and shared out by the worker - at the
   * JSON's size, as they were when the queue wrote that JSON itself. The
   * request's own Content-Type and Content-Encoding are put back once they
   * are queued: a push is answered in its Connect client's codec, which is
   * read off its Content-Type.
   */
  private static async enqueueOrAnswerUnavailable(
    req: TelemetryRequest,
    res: ExpressResponse,
    profiles: ReadonlyArray<CompatibleStagedSignal>,
  ): Promise<boolean> {
    const contentType: string | Array<string> | undefined =
      req.headers["content-type"];
    const contentEncoding: string | Array<string> | undefined =
      req.headers["content-encoding"];

    try {
      for (const profile of profiles) {
        req.body = profile.body;
        req.headers["content-type"] = "application/json";

        if (profile.encoding === "zstd") {
          req.headers["content-encoding"] = "zstd";
        } else {
          delete req.headers["content-encoding"];
        }

        req.telemetryIngestBytes = profile.jsonBytes;

        /*
         * The queue worker resolves the decoder from productType — the
         * route middleware sets it, but keep a guard for callers that
         * assemble the request by hand.
         */
        if (!req.productType) {
          req.productType = ProductType.Profiles;
        }

        await ProfilesQueueService.addProfileIngestJob(req);
      }
    } catch {
      this.answerUnavailable(req, res);
      return false;
    } finally {
      PyroscopeIngestService.restoreHeader(req, "content-type", contentType);
      PyroscopeIngestService.restoreHeader(
        req,
        "content-encoding",
        contentEncoding,
      );
      delete req.telemetryIngestBytes;
    }

    return true;
  }

  private static answerUnavailable(
    req: ExpressRequest,
    res: ExpressResponse,
  ): void {
    Response.sendCustomResponse(
      req,
      res,
      503,
      { message: "Telemetry queue unavailable. Please retry." },
      // When to send it again (QueueUnavailable, #12923).
      { "Retry-After": String(QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS) },
    );
  }

  private static restoreHeader(
    req: ExpressRequest,
    name: "content-type" | "content-encoding",
    value: string | Array<string> | undefined,
  ): void {
    if (value === undefined) {
      delete req.headers[name];
      return;
    }

    (req.headers as Record<string, string | Array<string>>)[name] = value;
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
}
