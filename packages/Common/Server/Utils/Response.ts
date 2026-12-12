import {
  ExpressRequest,
  ExpressResponse,
  OneUptimeRequest,
  OneUptimeResponse,
} from "./Express";
import ClientRefusalLog, {
  isClientErrorStatus,
  isClientRefusal,
} from "./ClientRefusalLog";
import JsonToCsv from "./JsonToCsv";
import logger, { getLogAttributesFromRequest } from "./Logger";
import PublicCacheHeaders from "./PublicCacheHeaders";
import { sendUnexplainedError } from "./UnexplainedServerError";
import { withServerErrorReference } from "./ServerErrorReference";
import AnalyticsDataModel, {
  AnalyticsBaseModelType,
} from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import FileModel from "../../Models/DatabaseModels/DatabaseBaseModel/FileModel";
import EmptyResponse from "../../Types/API/EmptyResponse";
import StatusCode from "../../Types/API/StatusCode";
import URL from "../../Types/API/URL";
import { DEFAULT_LIMIT } from "../../Types/Database/LimitMax";
import Dictionary from "../../Types/Dictionary";
import { isEmptyErrorPhrase } from "../../Types/Exception/ErrorMessageRule";
import { getErrorDetails } from "../../Types/Exception/BadDataExceptionWithDetails";
import Exception from "../../Types/Exception/Exception";
import ServiceUnavailableException from "../../Types/Exception/ServiceUnavailableException";
import { RETRY_AFTER_HEADER } from "../../Utils/RetryAfter";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ListData from "../../Types/ListData";
import MimeType from "../../Types/File/MimeType";
import PositiveNumber from "../../Types/PositiveNumber";
import Route from "../../Types/API/Route";
import CaptureSpan from "./Telemetry/CaptureSpan";
import RetiredColumns from "./Database/RetiredColumns";
import { GoogleTagManagerEnabled } from "../EnvironmentConfig";
import { getProductBrandingViewVariables } from "./ProductBrandingViewVariables";
import { createHash } from "crypto";
import zlib from "zlib";

/*
 * How long a calendar client may reuse a feed body before asking again. The
 * body cache behind the feed routes has the same TTL, so a client that honours
 * this sees a new body no later than one it would have been served anyway.
 */
export const CALENDAR_RESPONSE_MAX_AGE_SECONDS: number = 300;

export const CALENDAR_RESPONSE_CONTENT_TYPE: string =
  "text/calendar; charset=utf-8";

export const CALENDAR_RESPONSE_FILE_NAME: string = "oneuptime-on-call.ics";

/*
 * The response headers a calendar feed carries, as a shape the API and its
 * tests can share. `etag` may be passed bare or already quoted; the helper
 * emits the quoted strong form either way. `lastModified` is when the body
 * was produced (rendered, or answered empty), and is what a client's
 * If-Modified-Since is compared against: a feed's body changes without any
 * edit to its schedules - the window rolls every day - so the schedules' last
 * edit would answer 304 to a body the client has never seen.
 */
export interface CalendarResponseData {
  body: string;
  etag: string;
  lastModified: Date;
  /*
   * The name an app or a browser saves the body under. The on-call feeds'
   * (CALENDAR_RESPONSE_FILE_NAME) unless a feed names its own.
   */
  fileName?: string | undefined;
  /*
   * "inline" for a feed a calendar app subscribes to; "attachment" for a
   * file a reader's browser downloads and opens (one maintenance event).
   */
  disposition?: CalendarResponseDisposition | undefined;
}

/*
 * What a list response says about its count besides the number: hasMore
 * when the count is a lower bound and only the next page is known (the
 * analytics lists), isCountCapped when more records match than the list
 * counted (BaseAPI.getList's countUpTo) - the count is the cap.
 */
export interface ListResponseOptions {
  hasMore?: boolean | undefined;
  isCountCapped?: boolean | undefined;
}

/*
 * What an answer of records adds to each: the columns the request selected
 * that no model has now, answered as null as they always were
 * (RetiredColumns, #10469).
 */
export interface EntityResponseOptions {
  retiredColumns?: ReadonlyArray<string> | undefined;
}

export enum CalendarResponseDisposition {
  Inline = "inline",
  Attachment = "attachment",
}

// A file name a Content-Disposition header can carry as it is.
const CALENDAR_FILE_NAME_PATTERN: RegExp = /^[A-Za-z0-9._-]{1,100}$/;

/*
 * Raster image types, which is to say the types that cannot carry script and
 * are therefore safe both to echo back verbatim and to render in our own
 * origin. An SVG is not here on purpose: it is a document, not a picture, and
 * a PDF is not here either because it gets its own scripting engine.
 *
 * The list is deliberately wider than the MimeType enum. Until November 2025
 * (62d74c1d84) the file picker stored the browser's own MIME string verbatim,
 * so installs upgrading through this change hold rows with values that never
 * appeared in the enum - "image/vnd.microsoft.icon" from a favicon upload,
 * "image/jpg" from assorted tools. Collapsing those to octet-stream would stop
 * every one of those avatars and logos from rendering, because nosniff means
 * an <img> cannot recover from a type it was given wrongly.
 */
const SAFE_IMAGE_MIME_TYPES: Set<string> = new Set<string>([
  MimeType.png,
  // MimeType.jpg is the same string as MimeType.jpeg, so it is covered.
  MimeType.jpeg,
  MimeType.gif,
  MimeType.webp,
  MimeType.ico,
  MimeType.bmp,
  MimeType.tiff,
  MimeType.avif,
  MimeType.heic,
  "image/jpg",
  "image/pjpeg",
  "image/vnd.microsoft.icon",
  "image/x-ms-bmp",
]);

/*
 * Browser-playable video types. Like raster images, binary video containers
 * cannot execute script on our origin, and we still send nosniff, a sandbox
 * CSP and X-Frame-Options: DENY on every response.
 */
const SAFE_VIDEO_MIME_TYPES: Set<string> = new Set<string>([
  MimeType.mp4,
  MimeType.webm,
  MimeType.mov,
  MimeType.ogv,
  "video/x-m4v",
]);

/*
 * `fileType` is a plain varchar filled in from the upload request body, so by
 * the time a file is served back it holds whatever string the uploader chose -
 * the MimeType enum is a compile-time type and is erased at runtime. Echoing
 * that string back as Content-Type is what turns "upload an image" into "run
 * script on the dashboard origin", because /api, /file and /dashboard are the
 * same origin. Only types we actually recognise get echoed back.
 *
 * Note this read-side list is wider than the one FileService enforces on
 * upload: new rows are held to the canonical enum, old rows only have to be
 * servable.
 */
const ALLOWED_MIME_TYPES: Set<string> = new Set<string>([
  ...Object.values(MimeType),
  ...SAFE_IMAGE_MIME_TYPES,
  ...SAFE_VIDEO_MIME_TYPES,
]);

const SINGLE_BYTE_RANGE_PATTERN: RegExp = /^bytes=(\d*)-(\d*)$/i;

type ParsedByteRange =
  | { kind: "valid"; start: number; end: number }
  | { kind: "unsatisfiable" }
  | { kind: "ignore" };

/*
 * Parses a single HTTP Range header (RFC 9110 §14.1.2) against `totalLength`.
 * Multi-range headers and unknown units are ignored so the caller falls back
 * to a full 200 response. Required for Safari/iOS <video> playback and
 * timeline seeking across all browsers.
 */
const parseByteRangeHeader: (
  rangeHeader: string | undefined,
  totalLength: number,
) => ParsedByteRange = (
  rangeHeader: string | undefined,
  totalLength: number,
): ParsedByteRange => {
  if (!rangeHeader) {
    return { kind: "ignore" };
  }

  const trimmed: string = rangeHeader.trim();

  if (!trimmed || trimmed.includes(",")) {
    return { kind: "ignore" };
  }

  const match: RegExpMatchArray | null = trimmed.match(
    SINGLE_BYTE_RANGE_PATTERN,
  );

  if (!match) {
    return { kind: "ignore" };
  }

  const startStr: string = match[1] || "";
  const endStr: string = match[2] || "";

  if (!startStr && !endStr) {
    return { kind: "ignore" };
  }

  if (totalLength <= 0) {
    return { kind: "unsatisfiable" };
  }

  if (!startStr) {
    // Suffix byte range: bytes=-<suffixLength>
    const suffixLength: number = Number(endStr);

    if (!Number.isSafeInteger(suffixLength) || suffixLength <= 0) {
      return { kind: "unsatisfiable" };
    }

    const start: number = Math.max(0, totalLength - suffixLength);

    return { kind: "valid", start: start, end: totalLength - 1 };
  }

  const start: number = Number(startStr);

  if (!Number.isSafeInteger(start) || start < 0 || start >= totalLength) {
    return { kind: "unsatisfiable" };
  }

  if (!endStr) {
    // Open-ended byte range: bytes=<start>-
    return { kind: "valid", start: start, end: totalLength - 1 };
  }

  const requestedEnd: number = Number(endStr);

  if (!Number.isSafeInteger(requestedEnd) || requestedEnd < start) {
    return { kind: "unsatisfiable" };
  }

  return {
    kind: "valid",
    start: start,
    end: Math.min(requestedEnd, totalLength - 1),
  };
};

// What an unrecognised fileType degrades to: opaque bytes, never a document.
const FALLBACK_MIME_TYPE: string = "application/octet-stream";

export interface ErrorResponseOptions {
  /*
   * The request is refused for what its client sent - no ingestion key, a
   * wrong one, one switched off or over its rate - and nothing is wrong with
   * the server, and the caller logs or counts it itself: logged at debug
   * alone, not counted by route (TelemetryIngest counts its own, #10703). A
   * refusal of a client without it is told apart by its status and its
   * Exception (ClientRefusalLog.isClientRefusal, #10768). A 5xx is logged
   * at error whatever this says.
   */
  isClientRefusal?: boolean | undefined;
}

export interface PreEncodedJsonPayload {
  jsonObject: JSONObject;
  raw: Buffer;
  gzip: Buffer;
  etag: string;
  bytes: number;
}

export interface CachedJsonResponseOptions {
  cacheControl?: string | undefined;
  setNoCache?: boolean | undefined;
}

export default class Response {
  @CaptureSpan()
  public static sendEmptySuccessResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.status(200).send({} as EmptyResponse);
  }

  @CaptureSpan()
  public static sendFileByPath(
    _req: ExpressRequest,
    res: ExpressResponse,
    path: string,
    /*
     * Called once the file is sent, or with why it could not be. Without it,
     * Express hands every failure - a missing file too - to the error
     * handler, which answers 500.
     */
    onSent?: (err?: Error) => void,
  ): void {
    Response.setNoCacheHeaders(res);

    if (onSent) {
      res.sendFile(path, onSent);
      return;
    }

    res.sendFile(path);
  }

  @CaptureSpan()
  public static sendCustomResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    statusCode: number,
    body: JSONObject | string,
    headers: Dictionary<string>,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    if (headers) {
      Response.setNoCacheHeaders(oneUptimeResponse);
      for (const key in headers) {
        oneUptimeResponse.set(key, headers[key]?.toString() || "");
      }
    }

    oneUptimeResponse.status(statusCode).send(body);
  }

  /*
   * Reduce a stored fileType to something safe to hand back as Content-Type.
   * Anything we do not recognise - a made-up string, "text/html", a row
   * written before uploads were validated - becomes opaque bytes.
   */
  public static getSafeFileType(fileType: string | undefined | null): string {
    const normalizedFileType: string = (fileType || "").trim().toLowerCase();

    if (ALLOWED_MIME_TYPES.has(normalizedFileType)) {
      return normalizedFileType;
    }

    return FALLBACK_MIME_TYPE;
  }

  /*
   * The filename goes into a response header, so it gets the same treatment as
   * the MIME string: no quotes, no CR/LF, nothing that could split the header.
   * This is the ASCII fallback only - see getContentDisposition, which pairs it
   * with an encoded copy so a non-Latin name is not reduced to underscores.
   */
  public static getSafeFileName(name: string | undefined | null): string {
    const safeFileName: string = (name || "")
      .replace(/[^a-zA-Z0-9._-]/g, "_")
      .slice(0, 100);

    return safeFileName || "download";
  }

  /*
   * RFC 6266: `filename` carries an ASCII-safe fallback for old clients and
   * `filename*` carries the real name percent-encoded, so "月次レポート.pdf"
   * downloads under its own name instead of as a row of underscores. Both are
   * escaped, so neither can close the quoted string or inject a header.
   */
  public static getContentDisposition(
    disposition: "inline" | "attachment",
    name: string | undefined | null,
  ): string {
    const fileName: string = (name || "").trim().slice(0, 100) || "download";

    /*
     * encodeURIComponent leaves !'()* alone and RFC 5987's attr-char does not
     * allow them - single quote especially, since it delimits the value.
     */
    const encodedFileName: string = encodeURIComponent(fileName).replace(
      /['()*!]/g,
      (character: string): string => {
        return `%${character.charCodeAt(0).toString(16).toUpperCase()}`;
      },
    );

    return `${disposition}; filename="${Response.getSafeFileName(fileName)}"; filename*=UTF-8''${encodedFileName}`;
  }

  @CaptureSpan()
  public static async sendFileResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    file: FileModel,
    options?: {
      /*
       * "attachment" for a file a person downloads and never sees in the
       * page that asked for it, whatever its type - a file custom field's
       * file. Left out, a raster image or browser-playable video is shown
       * inline (an <img> or <video>) and everything else downloads.
       */
      disposition?: "attachment" | undefined;
    },
  ): Promise<void> {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    Response.setFileHeaders(res, {
      fileType: file.fileType,
      name: file.name,
      disposition: options?.disposition,
    });

    if (Buffer.isBuffer(file.file)) {
      const totalLength: number = file.file.length;
      oneUptimeResponse.set("Accept-Ranges", "bytes");

      const rawRangeHeader: unknown = req?.headers?.["range"];
      const rangeHeader: string | undefined =
        typeof rawRangeHeader === "string" ? rawRangeHeader : undefined;
      const parsedRange: ParsedByteRange = parseByteRangeHeader(
        rangeHeader,
        totalLength,
      );

      if (parsedRange.kind === "unsatisfiable") {
        oneUptimeResponse.set("Content-Range", `bytes */${totalLength}`);
        oneUptimeResponse.status(416);
        oneUptimeResponse.send("");
        return;
      }

      if (parsedRange.kind === "valid") {
        const chunk: Buffer = file.file.subarray(
          parsedRange.start,
          parsedRange.end + 1,
        );
        oneUptimeResponse.set(
          "Content-Range",
          `bytes ${parsedRange.start}-${parsedRange.end}/${totalLength}`,
        );
        oneUptimeResponse.set("Content-Length", String(chunk.length));
        oneUptimeResponse.status(206);
        oneUptimeResponse.send(chunk);
        return;
      }

      oneUptimeResponse.set("Content-Length", String(totalLength));
    }

    oneUptimeResponse.status(200);

    oneUptimeResponse.send(file.file);
  }

  /*
   * A file kept in memory, sent with its ETag and the Cache-Control its
   * caller chose - a status page's favicon or logo (StatusPageImageCache) -
   * with the same safe Content-Type and Content-Disposition as
   * sendFileResponse. A request whose If-None-Match names the ETag already
   * has these bytes: it gets 304, the same headers and no body.
   *
   * Any no-cache headers an earlier middleware set are taken off: a body
   * that says both "max-age" and "no-cache" is asked for again every time.
   * One that any cache may keep carries nothing about who asked
   * (PublicCacheHeaders).
   */
  @CaptureSpan()
  public static sendCachedFileResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    file: {
      bytes: Buffer;
      fileType: string | undefined;
      name: string | undefined;
      // A strong, quoted tag of the bytes.
      etag: string;
    },
    cacheControl: string,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    PublicCacheHeaders.setCacheControl(res, cacheControl);
    oneUptimeResponse.set("ETag", file.etag);

    oneUptimeResponse.logBody = {
      contentType: Response.getSafeFileType(file.fileType),
      bytes: file.bytes.length,
    };

    if (Response.isETagMatched(req, file.etag)) {
      // As res.send answers a 304: no body, so no Content-Type either.
      oneUptimeResponse.status(304).end();
      return;
    }

    Response.setFileHeaders(res, {
      fileType: file.fileType,
      name: file.name,
      disposition: undefined,
    });

    oneUptimeResponse.status(200);
    oneUptimeResponse.send(file.bytes);
  }

  /*
   * Whether a request's If-None-Match names `etag`: "*", or the tag among
   * the ones it lists, compared weakly as RFC 9110 has it for this header -
   * W/"x" and "x" are the same tag.
   */
  public static isETagMatched(req: ExpressRequest, etag: string): boolean {
    const header: unknown = req.headers?.["if-none-match"];

    const value: string = (
      Array.isArray(header) ? header.join(",") : String(header || "")
    ).trim();

    if (!value) {
      return false;
    }

    if (value === "*") {
      return true;
    }

    const opaqueTag: (tag: string) => string = (tag: string): string => {
      const trimmed: string = tag.trim();

      return trimmed.startsWith("W/") ? trimmed.slice(2).trim() : trimmed;
    };

    const wanted: string = opaqueTag(etag);

    return value.split(",").some((tag: string): boolean => {
      return opaqueTag(tag) === wanted;
    });
  }

  /*
   * The headers every file goes out with: a Content-Type made safe, and
   * what keeps a file from being run as a page (see below).
   */
  private static setFileHeaders(
    res: ExpressResponse,
    file: {
      fileType: string | undefined;
      name: string | undefined;
      disposition: "attachment" | undefined;
    },
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    const fileType: string = Response.getSafeFileType(file.fileType);

    oneUptimeResponse.set("Content-Type", fileType);

    /*
     * Belt and braces for the types we do echo back. nosniff stops the browser
     * from guessing its way to a different type; the CSP gives the response an
     * opaque origin with no scripting even if it is opened as a top-level
     * document, so a crafted file cannot reach dashboard cookies; and nothing
     * we serve here is ever meant to be framed.
     */
    oneUptimeResponse.set("X-Content-Type-Options", "nosniff");
    oneUptimeResponse.set(
      "Content-Security-Policy",
      "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'",
    );
    oneUptimeResponse.set("X-Frame-Options", "DENY");

    /*
     * Inline is reserved for raster images and browser-playable videos, which
     * cannot execute script. Everything else - SVG, PDF, office docs, whatever
     * an older row happens to hold - downloads instead of rendering. This is
     * deliberately not an SVG ban: <img> and <link rel="icon"> ignore
     * Content-Disposition, so status page logos, favicons and avatars still
     * render. The only behaviour that changes is a top-level navigation to the
     * file URL, and that is exactly the navigation an XSS payload needs.
     */
    const isSafeInlineType: boolean =
      SAFE_IMAGE_MIME_TYPES.has(fileType) ||
      SAFE_VIDEO_MIME_TYPES.has(fileType);

    oneUptimeResponse.set(
      "Content-Disposition",
      Response.getContentDisposition(
        file.disposition !== "attachment" && isSafeInlineType
          ? "inline"
          : "attachment",
        file.name,
      ),
    );
  }

  @CaptureSpan()
  public static render(
    _req: ExpressRequest,
    res: ExpressResponse,
    path: string,
    vars: JSONObject,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    /*
     * Analytics is opt-in per render, and off unless this is the hosted
     * product. A self-hosted install has no reason to load Google Tag Manager
     * from googletagmanager.com, and an air-gapped one cannot - it would just
     * be another request left hanging. Same default the frontend index pages
     * already use; passing the flag explicitly still wins.
     */
    oneUptimeResponse.render(path, {
      enableGoogleTagManager: GoogleTagManagerEnabled,
      // How the installation names and shows itself; the page's own vars win.
      ...getProductBrandingViewVariables(),
      ...vars,
    });
  }

  /*
   * A 503 that says when to try again - such as a ClickHouse this process
   * has not connected to yet (#12925) - is answered with Retry-After, which
   * probes and collectors wait for before they send the request again. A
   * Retry-After the route set itself is kept.
   */
  public static setRetryAfterOf(res: ExpressResponse, error: unknown): void {
    if (!(error instanceof ServiceUnavailableException)) {
      return;
    }

    const seconds: number | undefined = error.retryAfterSeconds;

    if (
      typeof seconds !== "number" ||
      !Number.isFinite(seconds) ||
      seconds <= 0 ||
      typeof res.setHeader !== "function"
    ) {
      return;
    }

    if (
      typeof res.getHeader === "function" &&
      res.getHeader(RETRY_AFTER_HEADER) !== undefined
    ) {
      return;
    }

    res.setHeader("Retry-After", String(Math.ceil(seconds)));
  }

  @CaptureSpan()
  public static sendErrorResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    error: Exception,
    options?: ErrorResponseOptions | undefined,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    Response.setRetryAfterOf(res, error);

    oneUptimeResponse.logBody = { message: error.message }; // To be used in 'auditLog' middleware to log response data;
    /*
     * Exception.code is an ExceptionCode, and several of its members are not
     * HTTP statuses at all (APIException is 2, GeneralException 1,
     * BadOperationException 5, WebRequestException 6). `|| 500` only rescues
     * the zero-valued one; the rest reach res.status(), where Node throws
     * ERR_HTTP_INVALID_STATUS_CODE and Express answers with an HTML 500 that
     * carries none of this message. Fall back for every out-of-range code.
     */
    const status: number = StatusCode.isValidStatusCode(error.code)
      ? error.code
      : 500;

    /*
     * A refusal of what the client sent is no fault of the server's: logged
     * at debug - where its caller logs or counts it as it chooses (#10703),
     * or counted by its route, with a warn line a minute (ClientRefusalLog,
     * #10768). It came from anyone, and a client that kept sending what is
     * refused wrote one error-level line a request. Every 5xx, and every
     * refusal whose Exception does not say the fault is the client's, is
     * logged at error.
     */
    if (options?.isClientRefusal && isClientErrorStatus(status)) {
      logger.debug(error, getLogAttributesFromRequest(_req as any));
    } else if (isClientRefusal(error, status)) {
      ClientRefusalLog.log(_req, error, status);
    } else {
      logger.error(error, getLogAttributesFromRequest(_req as any));
    }

    /*
     * No message, or only "Server Error": the answer says what happened and
     * what to do next, with a reference to this request's log lines (#6836).
     */
    if (isEmptyErrorPhrase(error.message)) {
      sendUnexplainedError(_req, oneUptimeResponse, {
        status: status,
        errorField: "message",
      });
      return;
    }

    /*
     * Anything the exception adds goes beside its message, never over it.
     * A failure's answer names the request's reference beside them, which
     * the error line above carries with its stack (#12828).
     */
    const details: JSONObject = getErrorDetails(error);

    oneUptimeResponse.status(status).send(
      withServerErrorReference(
        { ...details, message: error.message },
        {
          status: status,
          requestId: (_req as OneUptimeRequest | undefined)?.requestId,
        },
      ),
    );
  }

  @CaptureSpan()
  public static sendEntityArrayResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    list: Array<BaseModel | AnalyticsDataModel>,
    count: PositiveNumber | number,
    modelType: { new (): BaseModel | AnalyticsDataModel },
    options?: (ListResponseOptions & EntityResponseOptions) | undefined,
  ): void {
    if (!(count instanceof PositiveNumber)) {
      count = new PositiveNumber(count);
    }

    let jsonArray: JSONArray = [];

    const model: BaseModel | AnalyticsDataModel = new modelType();

    if (model instanceof BaseModel) {
      jsonArray = BaseModel.toJSONArray(
        list as Array<BaseModel>,
        modelType as DatabaseBaseModelType,
      );
    }

    if (model instanceof AnalyticsDataModel) {
      jsonArray = AnalyticsDataModel.toJSONArray(
        list as Array<AnalyticsDataModel>,
        modelType as AnalyticsBaseModelType,
      );
    }

    RetiredColumns.answerAsNull(
      jsonArray as Array<JSONObject>,
      options?.retiredColumns || [],
    );

    return this.sendJsonArrayResponse(req, res, jsonArray, count, options);
  }

  @CaptureSpan()
  public static sendEntityResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    item: BaseModel | AnalyticsDataModel | null,
    modelType: { new (): BaseModel | AnalyticsDataModel },
    options?:
      | ({
          miscData?: JSONObject;
        } & EntityResponseOptions)
      | undefined,
  ): void {
    let response: JSONObject = {};

    if (item && item instanceof BaseModel) {
      response = RetiredColumns.answerAsNull(
        BaseModel.toJSON(item, modelType as DatabaseBaseModelType),
        options?.retiredColumns || [],
      );
    }

    if (item && item instanceof AnalyticsDataModel) {
      response = AnalyticsDataModel.toJSON(
        item,
        modelType as AnalyticsBaseModelType,
      );
    }

    if (options?.miscData) {
      response["_miscData"] = options.miscData;
    }

    return this.sendJsonObjectResponse(req, res, response);
  }

  public static redirect(
    _req: ExpressRequest,
    res: ExpressResponse,
    to: URL | Route,
  ): void {
    return res.redirect(to.toString());
  }

  @CaptureSpan()
  public static sendJsonArrayResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    list: Array<JSONObject>,
    count: PositiveNumber,
    options?: ListResponseOptions | undefined,
  ): void {
    const oneUptimeRequest: OneUptimeRequest = req as OneUptimeRequest;
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    const listData: ListData = new ListData({
      data: [],
      count: new PositiveNumber(0),
      skip: new PositiveNumber(0),
      limit: new PositiveNumber(0),
      hasMore: options?.hasMore,
      isCountCapped: options?.isCountCapped,
    });

    if (!list) {
      list = [];
    }

    listData.data = list as JSONArray;

    if (count) {
      listData.count = count;
    } else if (list) {
      listData.count = new PositiveNumber(list.length);
    }

    if (oneUptimeRequest.query["skip"]) {
      listData.skip = new PositiveNumber(
        parseInt(oneUptimeRequest.query["skip"].toString()),
      );
    }

    if (oneUptimeRequest.query["limit"]) {
      listData.limit = new PositiveNumber(
        parseInt(oneUptimeRequest.query["limit"].toString()),
      );
    } else {
      listData.limit = new PositiveNumber(DEFAULT_LIMIT);
    }

    if (oneUptimeRequest.query["output-type"] === "csv") {
      const csv: string = JsonToCsv.ToCsv(listData.data);
      Response.setCsvResponseHeaders(oneUptimeResponse);
      oneUptimeResponse.status(200).send(csv);
    } else {
      const serializedList: JSONObject = listData.toJSON();
      oneUptimeResponse.status(200).send(serializedList);
      oneUptimeResponse.logBody = {
        count: listData.count.toNumber(),
        limit: listData.limit.toNumber(),
        skip: listData.skip.toNumber(),
      };
    }
  }

  @CaptureSpan()
  public static sendJsonObjectResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    item: JSONObject,
    options?: {
      statusCode?: StatusCode;
    },
  ): void {
    const oneUptimeRequest: OneUptimeRequest = req as OneUptimeRequest;
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    if (oneUptimeRequest.query["output-type"] === "csv") {
      const csv: string = JsonToCsv.ToCsv([item as JSONObject]);
      Response.setCsvResponseHeaders(oneUptimeResponse);
      oneUptimeResponse.status(200).send(csv);

      return;
    }

    oneUptimeResponse.logBody = item as JSONObject;
    oneUptimeResponse
      .status(options?.statusCode ? options?.statusCode.toNumber() : 200)
      .send(item);
  }

  /*
   * Send a body that is ALREADY serialized JSON, as is.
   *
   * For responses built once and handed out many times (the Topology maps
   * cache their serialized payload): sendJsonObjectResponse would parse
   * nothing but re-stringify a multi-megabyte object on every hit, and
   * res.send would hash the whole body for an ETag nobody can use on a POST.
   * writeHead + end skips both, the way sendHtmlResponse does.
   *
   * no-store: the body is one project's inventory, read under the caller's
   * permissions. The audit log gets its size, never the payload.
   */
  @CaptureSpan()
  public static sendJsonStringResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    json: string,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    Response.setNoCacheHeaders(oneUptimeResponse);
    oneUptimeResponse.logBody = {
      contentType: "application/json",
      characters: json.length,
    };
    oneUptimeResponse.writeHead(200, {
      "Content-Type": "application/json; charset=utf-8",
    });
    oneUptimeResponse.end(json);
  }

  /*
   * Pre-serialize and pre-gzip a JSON payload once so hot cache hits can serve
   * the pre-built Buffer directly with zero per-request JSON.stringify() and
   * zero per-request zlib CPU.
   */
  public static encodeJsonPayload(item: JSONObject): PreEncodedJsonPayload {
    const raw: Buffer = Buffer.from(JSON.stringify(item), "utf8");
    const gzip: Buffer = zlib.gzipSync(raw);
    const etag: string = `"${createHash("sha256")
      .update(raw)
      .digest("hex")
      .slice(0, 32)}"`;

    return {
      jsonObject: item,
      raw,
      gzip,
      etag,
      bytes: raw.length,
    };
  }

  /*
   * Send JSON that was built once and is kept gzipped (the OpenAPI spec,
   * cached status page responses): the gzipped bytes as they are to a client
   * that accepts gzip, the pre-serialized raw bytes (or gunzipped bytes when
   * raw is omitted) to one that does not, and 304 to one that already has it
   * (If-None-Match with its ETag). HEAD gets the same headers. The audit log
   * gets its size, never the payload.
   */
  @CaptureSpan()
  public static sendGzippedJsonResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    body: {
      gzip: Buffer;
      raw?: Buffer | undefined;
      etag?: string | undefined;
      bytes: number;
    },
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.logBody = {
      contentType: "application/json",
      bytes: body.bytes,
    };
    // Added to what earlier middleware may have listed, never in its place.
    if (typeof oneUptimeResponse.vary === "function") {
      oneUptimeResponse.vary("Accept-Encoding");
    } else if (typeof oneUptimeResponse.setHeader === "function") {
      const existingVary: string = String(
        (typeof oneUptimeResponse.getHeader === "function"
          ? oneUptimeResponse.getHeader("Vary")
          : "") || "",
      );
      if (!existingVary.toLowerCase().includes("accept-encoding")) {
        oneUptimeResponse.setHeader(
          "Vary",
          existingVary ? `${existingVary}, Accept-Encoding` : "Accept-Encoding",
        );
      }
    }

    if (body.etag) {
      oneUptimeResponse.setHeader("ETag", body.etag);

      // req.fresh compares If-None-Match with the ETag just set.
      if (req.fresh || Response.isETagMatched(req, body.etag)) {
        // As res.send answers a 304: no body, so no Content-Type either.
        oneUptimeResponse.status(304).end();
        return;
      }
    }

    oneUptimeResponse.setHeader(
      "Content-Type",
      "application/json; charset=utf-8",
    );

    const acceptsGzip: boolean =
      typeof req.acceptsEncodings === "function"
        ? req.acceptsEncodings("gzip") === "gzip"
        : String(req.headers?.["accept-encoding"] || "")
            .toLowerCase()
            .includes("gzip");

    if (acceptsGzip) {
      oneUptimeResponse.setHeader("Content-Encoding", "gzip");
      oneUptimeResponse.setHeader("Content-Length", String(body.gzip.length));
      oneUptimeResponse.status(200).end(body.gzip);
      return;
    }

    const json: Buffer = body.raw ?? zlib.gunzipSync(body.gzip);
    oneUptimeResponse.setHeader("Content-Length", String(json.length));
    oneUptimeResponse.status(200).end(json);
  }

  /*
   * Send a pre-encoded cached JSON payload with either explicit public cache
   * headers + ETag/304 or strict no-store headers. Over real HTTP responses
   * (where req.acceptsEncodings and res.vary exist), streams the pre-encoded
   * gzip/raw buffer with zero per-request serialization or compression. Falls
   * back to sendJsonObjectResponse for synthetic mock Express objects used by
   * unit tests that inspect the parsed JSONObject passed to res.send.
   *
   * One with public cache headers carries nothing about who asked
   * (PublicCacheHeaders): a cache in front of OneUptime hands it to everyone.
   */
  @CaptureSpan()
  public static sendCachedJsonResponse(
    req: ExpressRequest,
    res: ExpressResponse,
    payload: PreEncodedJsonPayload,
    options?: CachedJsonResponseOptions,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;
    const isPublicCacheable: boolean = Boolean(options?.cacheControl);

    if (isPublicCacheable && options?.cacheControl) {
      PublicCacheHeaders.setCacheControl(res, options.cacheControl);
      oneUptimeResponse.setHeader("ETag", payload.etag);

      if (Response.isETagMatched(req, payload.etag)) {
        oneUptimeResponse.status(304).end();
        return;
      }
    } else if (options?.setNoCache) {
      Response.setNoCacheHeaders(res);
    }

    const supportsPreEncodedStream: boolean =
      typeof req.acceptsEncodings === "function" &&
      typeof oneUptimeResponse.vary === "function" &&
      typeof oneUptimeResponse.end === "function" &&
      req.query?.["output-type"] !== "csv";

    if (supportsPreEncodedStream) {
      Response.sendGzippedJsonResponse(req, res, {
        gzip: payload.gzip,
        raw: payload.raw,
        etag: isPublicCacheable ? payload.etag : undefined,
        bytes: payload.bytes,
      });
      return;
    }

    Response.sendJsonObjectResponse(req, res, payload.jsonObject);
  }

  /*
   * Mark every ?output-type=csv response as a downloadable CSV rather than
   * letting Express default a string body to text/html; charset=utf-8, which
   * would let tenant-controlled text execute HTML/script on the primary origin.
   */
  private static setCsvResponseHeaders(res: OneUptimeResponse): void {
    if (typeof res.setHeader === "function") {
      res.setHeader("Content-Type", "text/csv; charset=utf-8");
      res.setHeader("Content-Disposition", 'attachment; filename="export.csv"');
      res.setHeader("X-Content-Type-Options", "nosniff");
      res.setHeader(
        "Content-Security-Policy",
        "sandbox; default-src 'none'; frame-ancestors 'none'",
      );
    }
  }

  @CaptureSpan()
  public static sendTextResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    text: string,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.logBody = { text: text as string };

    if (typeof oneUptimeResponse.setHeader === "function") {
      const hasContentType: boolean =
        typeof oneUptimeResponse.getHeader === "function" &&
        Boolean(oneUptimeResponse.getHeader("Content-Type"));

      if (!hasContentType) {
        oneUptimeResponse.setHeader(
          "Content-Type",
          "text/plain; charset=utf-8",
        );
      }

      oneUptimeResponse.setHeader("X-Content-Type-Options", "nosniff");
    }

    oneUptimeResponse.status(200).send(text);
  }

  @CaptureSpan()
  public static sendHtmlResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    html: string,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.logBody = { html: html as string };
    oneUptimeResponse.writeHead(200, { "Content-Type": "text/html" });
    oneUptimeResponse.end(html);
  }

  /*
   * Markdown, as Markdown. It used to go out as text/html with no charset: a
   * browser parsed the page source as HTML - a `<project-id>` became a tag,
   * an `<a href>` in a code sample a link a crawler followed - and read a
   * translated page's text in the wrong encoding.
   */
  @CaptureSpan()
  public static sendMarkdownResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    markdown: string,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.logBody = { markdown: markdown };
    oneUptimeResponse.writeHead(200, {
      "Content-Type": "text/markdown; charset=utf-8",
    });
    oneUptimeResponse.end(markdown);
  }

  @CaptureSpan()
  public static sendXmlResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    xml: string,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.logBody = { xml: xml as string };
    oneUptimeResponse.writeHead(200, { "Content-Type": "text/xml" });
    oneUptimeResponse.end(xml);
  }

  @CaptureSpan()
  public static sendJavaScriptResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    javascript: string,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.logBody = { javascript: javascript as string };
    oneUptimeResponse.writeHead(200, { "Content-Type": "text/javascript" });
    oneUptimeResponse.end(javascript);
  }

  /*
   * A strong ETag for a calendar body: the first 32 hex characters of the
   * SHA-256 of the exact bytes sent, quoted. Strong rather than weak because
   * the body is byte-deterministic for a given input (the iCalendar serializer
   * orders properties and folds lines the same way every time), so two bodies
   * with the same tag are byte-identical and a client may treat them so.
   * Computed from the body rather than from an update timestamp so a cached
   * body and a freshly rendered identical one carry the same tag.
   */
  public static getCalendarETag(body: string): string {
    return `"${createHash("sha256").update(body, "utf8").digest("hex").slice(0, 32)}"`;
  }

  /*
   * Send an iCalendar feed body with the headers calendar clients expect.
   *
   * Deliberately its own method rather than sendCustomResponse: that one
   * starts from setNoCacheHeaders, which stamps `Pragma: no-cache` and cannot
   * take it back, and a feed that says both "max-age=300" and "no-cache" is
   * re-fetched on every open by clients that honour Pragma. Nor
   * sendTextResponse, which sets no Content-Type at all and would let Express
   * fall back to text/html.
   *
   * Conditional requests are left to Express: `res.send` answers 304 by itself
   * when `req.fresh` is true (If-None-Match against the ETag set here, weak
   * `W/` prefixes included, or If-Modified-Since against Last-Modified), and it
   * strips the body for HEAD. Nothing here inspects the method.
   *
   * private, not public: the body is one person's (or one team's) on-call
   * roster behind a bearer token in the URL, and a shared cache that stored it
   * would hand it to the next requester of that URL regardless of who they
   * are. Expires duplicates max-age for the clients that only read Expires.
   */
  @CaptureSpan()
  public static sendCalendarResponse(
    _req: ExpressRequest,
    res: ExpressResponse,
    data: CalendarResponseData,
  ): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    const etag: string = Response.normalizeStrongETag(data.etag);

    const expiresAt: Date = new Date(
      Date.now() + CALENDAR_RESPONSE_MAX_AGE_SECONDS * 1000,
    );

    const fileName: string =
      data.fileName && CALENDAR_FILE_NAME_PATTERN.test(data.fileName)
        ? data.fileName
        : CALENDAR_RESPONSE_FILE_NAME;

    oneUptimeResponse.set("Content-Type", CALENDAR_RESPONSE_CONTENT_TYPE);
    oneUptimeResponse.set(
      "Content-Disposition",
      `${data.disposition || CalendarResponseDisposition.Inline}; filename="${fileName}"`,
    );
    oneUptimeResponse.set(
      "Cache-Control",
      `private, max-age=${CALENDAR_RESPONSE_MAX_AGE_SECONDS}`,
    );
    oneUptimeResponse.set("Expires", expiresAt.toUTCString());
    oneUptimeResponse.set("ETag", etag);
    oneUptimeResponse.set("Last-Modified", data.lastModified.toUTCString());
    oneUptimeResponse.set("X-Content-Type-Options", "nosniff");
    oneUptimeResponse.set("X-Robots-Tag", "noindex");

    /*
     * A middleware upstream of the route may already have stamped the
     * no-cache trio (setNoCacheHeaders). Cache-Control and Expires were just
     * overwritten; Pragma has no "do cache" value, so the only correct thing
     * is for it not to be there.
     */
    oneUptimeResponse.removeHeader("Pragma");

    /*
     * Never the body: it is a roster behind a bearer token, and the audit log
     * is not where it belongs. Enough to know what went out and how big.
     */
    oneUptimeResponse.logBody = {
      contentType: CALENDAR_RESPONSE_CONTENT_TYPE,
      bytes: Buffer.byteLength(data.body, "utf8"),
    };

    oneUptimeResponse.status(200).send(data.body);
  }

  /*
   * Accept `abc`, `"abc"` or `W/"abc"` and return the strong, quoted form.
   * The tag is content-derived (see getCalendarETag), so weakening it would
   * only lose the byte-identical guarantee the client is entitled to.
   */
  private static normalizeStrongETag(etag: string): string {
    let value: string = etag.trim();

    if (value.startsWith("W/")) {
      value = value.slice(2).trim();
    }

    if (value.startsWith('"') && value.endsWith('"') && value.length >= 2) {
      value = value.slice(1, -1);
    }

    /*
     * RFC 7232: an entity-tag is quoted and may not itself contain a double
     * quote. Strip anything that would break the header rather than emit an
     * unparseable one.
     */
    value = value.replace(/["\r\n]/g, "");

    return `"${value}"`;
  }

  public static setNoCacheHeaders(res: ExpressResponse): void {
    const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

    oneUptimeResponse.setHeader(
      "Cache-Control",
      "no-store, no-cache, must-revalidate",
    );
    oneUptimeResponse.setHeader("Pragma", "no-cache");
    oneUptimeResponse.setHeader("Expires", "0");
  }
}
