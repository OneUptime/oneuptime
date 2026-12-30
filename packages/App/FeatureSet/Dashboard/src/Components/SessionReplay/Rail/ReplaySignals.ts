import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Log from "Common/Models/AnalyticsModels/Log";
import Span, { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import LogSeverity from "Common/Types/Log/LogSeverity";
import {
  SessionReplayErrorKind,
  SessionReplayFrustrationKind,
  SessionReplayPerformanceBudgetKind,
  SessionReplayRouteKind,
  SessionReplayVisibilityState,
  SessionReplayWebVitalMetric,
  SessionReplayWebVitalRating,
  SessionReplayInteractionType,
  SessionReplayNavigationType,
  SessionReplayPauseReason,
} from "Common/Types/Rum/SessionReplayCustomEvents";
import { SessionReplayCustomSignalTrigger } from "Common/Types/Rum/SessionReplayFrustrationSignals";
import {
  Translator,
  createTranslator,
  getInlineSeparator,
  translationKey,
} from "Common/Types/Translator";
import { ReplayTimelineEvent } from "../ReplayTimelineTypes";
import { writeReplayMeasureInLanguage } from "../ReplayTimeFormat";
import { formatReplayDurationInLanguage } from "../ReplayTimelineMath";
import {
  alignTelemetryOffsetMs,
  alignmentLabelFor,
} from "./ReplayClockAlignment";
import {
  ParsedReplaySignalId,
  ReplaySignal,
  ReplaySignalKind,
  ReplaySignalSeverity,
  ReplayTelemetryClock,
  makeExceptionSignalId,
  makeLogSignalId,
  makeSpanSignalId,
  parseReplaySignalId,
} from "./ReplaySignalTypes";

/*
 * Adapters from everything the rail can show into ONE row shape.
 *
 * Recording rows (ReplayTimelineEvent, lifted by ChunkLoader from the
 * chunks) are exact on the session clock and carry their chunk index.
 * Telemetry rows (Log / Span / ExceptionInstance fetched by sessionId) are
 * server-stamped and go through ReplayClockAlignment to land on the same
 * clock, labelled with how much to trust the placement.
 *
 * Every adapter is pure and total: it never throws on a sparse row, and it
 * never invents a value - a missing duration is absent from the subtitle,
 * not rendered as 0ms. Copy rules: name the cause, quantify it. The row
 * title is the one line a person scans; the detail object carries
 * everything the inline panel needs, typed per kind below so the renderer
 * can branch on `kind` and read a known shape.
 */

/* Titles stay one line; the full text lives in detail. */
export const REPLAY_SIGNAL_TITLE_MAX_LENGTH: number = 200;

/* Row click lands this far before the row so the cause is on screen too. */
export const REPLAY_SIGNAL_SEEK_PRE_ROLL_MS: number = 1000;

/* A client error and a server exception this close with the same message. */
export const REPLAY_ERROR_PAIRING_WINDOW_MS: number = 2000;

/* The trace waterfall stops here; past it the trace view is the tool. */
export const REPLAY_TRACE_WATERFALL_MAX_SPANS: number = 50;

/* A request slower than this earns the "slow" chip. */
export const REPLAY_SLOW_REQUEST_MS: number = 1000;

export interface ReplayRecordingSignalContext {
  /*
   * header.startTimeUnixMs, so a recording row that carried no wall-clock
   * stamp of its own still gets one (start + offset) for the header's
   * wall-clock display and for pairing with server rows. null when the
   * manifest has not arrived yet.
   */
  startTimeUnixMs: number | null;
  /*
   * The reader's language, for the words a row adds to what was recorded
   * ("Rage click", "Tab hidden"). English without one.
   */
  translator?: Translator | undefined;
}

/*
 * A row's own words in the reader's language (#6516). A row's title and
 * subtitle are what the rail draws, what a screen reader reads and what
 * the rail's search matches, so they are built in the language the reader
 * sees. What the page or the server recorded - a message, a path, a
 * selector, a signal's name, an HTTP status - goes in as it was written.
 */
const ENGLISH: Translator = createTranslator(undefined, undefined, {
  drawsOnPage: true,
});

function wordsOf(context: { translator?: Translator | undefined }): Translator {
  return context.translator || ENGLISH;
}

// One of the rail's own phrases, in the reader's language.
function translateRailText(text: string, translator: Translator): string {
  return translator.translateText(text) ?? text;
}

/*
 * A figure the rail wrote itself - "482ms", "1.2KB" - in the reader's
 * digits and with their decimal sign, so a Persian row's title reads as the
 * offset beside it does.
 */
function writeFigure(figure: string, translator: Translator): string {
  return writeReplayMeasureInLanguage(figure, translator.language);
}

// A point on the page, whole and ungrouped ("1440"), in the reader's digits.
function writeCoordinate(value: number, translator: Translator): string {
  return writeFigure(String(Math.round(value)), translator);
}

/* ---- Detail shapes, one per kind. Type aliases so they satisfy Record. ---- */

export type ReplayConsoleSignalDetail = {
  level: string;
  message: string;
  atUnixMs: number | null;
};

export type ReplayNetworkSignalDetail = {
  method: string;
  url: string;
  origin: string;
  path: string;
  status: number;
  durationMs: number | null;
  responseBytes: number | null;
  requestBytes: number | null;
  initiator: "fetch" | "xhr" | null;
  traceId: string | null;
  isError: boolean;
  /*
   * status 0 and the page did NOT cancel it: offline, DNS, CORS-blocked -
   * the browser never got a reply. An abort is status 0 too, which is why
   * `aborted` is read first; see the recorder's own note that "an aborted
   * request is NOT an error".
   */
  failedBeforeResponse: boolean;
  /* The page cancelled it (AbortController, xhr.abort(), navigating away). */
  aborted: boolean;
  /*
   * The one entry the recorder emits at its per-session request cap, with
   * no method or url: capture stopped here, later requests are missing.
   */
  isCapMarker: boolean;
  isSlow: boolean;
  atUnixMs: number | null;
};

export type ReplayNavigationSignalDetail = {
  from: string | null;
  to: string;
  kind: SessionReplayRouteKind | "full-load";
  /*
   * Full loads only: the viewport rrweb's Meta event declared for the
   * page, so the detail can say "1440x900" next to the URL. null on
   * history-API routes (the viewport did not change) and on chunks whose
   * Meta lived in an earlier chunk.
   */
  viewportWidth: number | null;
  viewportHeight: number | null;
  atUnixMs: number | null;
};

export type ReplayClientErrorSignalDetail = {
  /*
   * "resource" is a subresource that failed to load (<img>, <script>).
   * The recorder deliberately keeps those out of its trigger counts, so
   * the rail keeps them out of the error lane and Next-error too.
   */
  kind: SessionReplayErrorKind | "resource" | "unknown";
  message: string;
  source: string | null;
  lineNumber: number | null;
  columnNumber: number | null;
  stack: string | null;
  /* "app.js:12:5" when the recorder captured a location. */
  location: string | null;
  /* Resource failures only: the element that failed, lower-case. */
  tagName: string | null;
  /* A repeat marker for an error already recorded, with its running count. */
  isRepeat: boolean;
  occurrences: number | null;
  /* The single entry marking where error capture stopped for this session. */
  isCapMarker: boolean;
  atUnixMs: number | null;
};

export type ReplayFrustrationSignalDetail = {
  kind: SessionReplayFrustrationKind | "unknown";
  x: number | null;
  y: number | null;
  clickCount: number | null;
  reloadCount: number | null;
  atUnixMs: number | null;
  /*
   * One of the application's own signals that counted as frustration
   * (issue #6443): its name and what set it off. Null for the built-in four.
   */
  customSignalName?: string | null;
  customSignalTrigger?: SessionReplayCustomSignalTrigger | null;
};

export type ReplayInteractionSignalDetail = {
  selector: string | null;
  text: string | null;
  x: number | null;
  y: number | null;
  /* Old recordings: rrweb MouseInteraction only, no selector or label. */
  isCoordinateOnly: boolean;
  atUnixMs: number | null;
};

export type ReplayPerformanceSignalDetail = {
  kind: SessionReplayPerformanceBudgetKind | "web-vital" | "unknown";
  durationMs: number | null;
  budgetMs: number | null;
  isOverBudget: boolean;
  metric: SessionReplayWebVitalMetric | null;
  value: number | null;
  rating: SessionReplayWebVitalRating | null;
  url: string | null;
  atUnixMs: number | null;
  /*
   * The kind of page view the vital describes: on every vital from
   * recorders that time vitals as web-vitals does (issue #5181), on INP
   * only from older ones that attribute it, and absent before that.
   */
  navigationType: SessionReplayNavigationType | null;
  /* INP attribution, only from recorders that attribute it. */
  interactionType: SessionReplayInteractionType | null;
  interactionTarget: string | null;
  inputDelayMs: number | null;
  processingDurationMs: number | null;
  presentationDelayMs: number | null;
};

export type ReplayCustomSignalDetail = {
  name: string;
  properties: Record<string, string>;
  propertyCount: number;
  atUnixMs: number | null;
  /*
   * Set when the row is one of the application's own signals shown as a
   * marker (issue #6443) rather than a track() event, with where a click
   * signal's click was, in the viewport's coordinates, as a click's are.
   */
  customSignalTrigger?: SessionReplayCustomSignalTrigger | null;
  x?: number | null;
  y?: number | null;
};

/*
 * What set one of the application's own signals off, as the rail says it
 * under the signal's name: keys, worded in the reader's language where
 * they are drawn.
 */
export const CUSTOM_SIGNAL_TRIGGER_SUBTITLES: Record<
  SessionReplayCustomSignalTrigger,
  string
> = {
  click: translationKey("Your signal: a click"),
  tap: translationKey("Your signal: a tap"),
  page: translationKey("Your signal: a page"),
  event: translationKey("Your signal: an event"),
  error: translationKey("Your signal: an error"),
};

export type ReplayMarkerKind =
  | "visibility"
  | "identify"
  | "tags"
  | "click-dropped"
  | "custom-dropped"
  | "idle-pause";

export type ReplayMarkerSignalDetail = {
  markerKind: ReplayMarkerKind;
  visibilityState: SessionReplayVisibilityState | null;
  hasTraits: boolean | null;
  tags: Record<string, string> | null;
  droppedCount: number | null;
  atUnixMs: number | null;
  /*
   * idle-pause only, null on every other marker. Which edge the row is;
   * on a paused row, how long nobody had touched the page when capture
   * stopped; on a resumed row, how long the stretch that was never
   * recorded lasted. Each length is null when the payload did not carry
   * a valid pair of stamps.
   */
  idlePauseEdge: "paused" | "resumed" | null;
  idleForMs: number | null;
  pausedForMs: number | null;
  /*
   * idle-pause only: "page" when the page paused recording itself
   * (OneUptimeReplay.pause(), issue #7498), and null for a pause because
   * nobody touched the page - and on every other marker. A page's pause
   * has no idle length: somebody was using the page, on a part of it
   * that is not recorded.
   */
  pauseReason: SessionReplayPauseReason | null;
};

export type ReplayLogSignalDetail = {
  body: string;
  /* Display level: ERROR, WARN, INFO, DEBUG, TRACE, FATAL, or "" when unset. */
  level: string;
  severityText: string | null;
  severityNumber: number | null;
  serviceId: string | null;
  serviceName: string | null;
  traceId: string | null;
  spanId: string | null;
  timeUnixMs: number;
  /* The baseline (server time - start) before anchoring, for the tooltip. */
  baselineOffsetMs: number;
};

export type ReplayServerErrorSignalDetail = {
  message: string;
  exceptionType: string | null;
  stackTrace: string | null;
  fingerprint: string | null;
  serviceId: string | null;
  serviceName: string | null;
  traceId: string | null;
  spanId: string | null;
  spanName: string | null;
  timeUnixMs: number;
  baselineOffsetMs: number;
};

export type ReplayTraceWaterfallSpan = {
  spanId: string;
  parentSpanId: string | null;
  name: string;
  serviceName: string | null;
  /* Nesting under the root, for indentation. Root = 0. */
  depth: number;
  /* Relative to the trace's first span, for the bar's left edge. */
  startOffsetMs: number;
  durationMs: number;
  hasError: boolean;
  /* Session clock, so a click on the bar can seek. */
  sessionOffsetMs: number;
};

export type ReplaySpanSignalDetail = {
  traceId: string;
  rootSpanId: string;
  rootName: string;
  serviceId: string | null;
  serviceName: string | null;
  durationMs: number;
  spanCount: number;
  errorSpanCount: number;
  hasError: boolean;
  startUnixMs: number;
  baselineOffsetMs: number;
  spans: Array<ReplayTraceWaterfallSpan>;
  isWaterfallTruncated: boolean;
};

/*
 * ---- Small formatters, shared by titles, subtitles and the detail's facts,
 * in the reader's language when its translator is handed in. ----
 */

export function formatSignalBytes(
  bytes: number,
  translator: Translator = ENGLISH,
): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "";
  }

  if (bytes < 1024) {
    return writeFigure(`${Math.round(bytes)}B`, translator);
  }

  if (bytes < 1024 * 1024) {
    return writeFigure(`${Math.round((bytes / 1024) * 10) / 10}KB`, translator);
  }

  return writeFigure(
    `${Math.round((bytes / (1024 * 1024)) * 10) / 10}MB`,
    translator,
  );
}

export function formatSignalDuration(
  ms: number,
  translator: Translator = ENGLISH,
): string {
  if (!Number.isFinite(ms) || ms < 0) {
    return "";
  }

  if (ms < 1000) {
    return writeFigure(`${Math.round(ms)}ms`, translator);
  }

  if (ms < 60 * 1000) {
    return writeFigure(`${Math.round((ms / 1000) * 10) / 10}s`, translator);
  }

  const minutes: number = Math.floor(ms / 60000);
  const seconds: number = Math.round((ms % 60000) / 1000);

  return writeFigure(`${minutes}m ${seconds}s`, translator);
}

function firstLine(text: string): string {
  const newlineIndex: number = text.indexOf("\n");

  return newlineIndex === -1 ? text : text.slice(0, newlineIndex);
}

function toTitle(text: string): string {
  const line: string = firstLine(text).trim();

  if (line.length <= REPLAY_SIGNAL_TITLE_MAX_LENGTH) {
    return line;
  }

  return `${line.slice(0, REPLAY_SIGNAL_TITLE_MAX_LENGTH - 1)}…`;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function numberOrNull(value: unknown): number | null {
  return isFiniteNumber(value) ? value : null;
}

function stringOrNull(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 ? value : null;
}

/* Split a URL into origin and path without throwing on relative ones. */
export function splitSignalUrl(url: string): { origin: string; path: string } {
  try {
    const parsed: URL = new URL(url);

    return {
      origin: parsed.origin,
      path: `${parsed.pathname}${parsed.search}${parsed.hash}`,
    };
  } catch {
    return { origin: "", path: url };
  }
}

function wallClockFor(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): number | null {
  if (isFiniteNumber(event.atUnixMs)) {
    return event.atUnixMs;
  }

  if (ctx.startTimeUnixMs !== null && isFiniteNumber(ctx.startTimeUnixMs)) {
    return ctx.startTimeUnixMs + event.offsetMs;
  }

  return null;
}

function baseSignal(
  event: ReplayTimelineEvent,
  kind: ReplaySignalKind,
  severity: ReplaySignalSeverity,
  title: string,
): ReplaySignal {
  return {
    id: event.id,
    kind: kind,
    source: "recording",
    offsetMs: event.offsetMs,
    severity: severity,
    title: title,
    chunkIndex: event.chunkIndex,
    links: {},
    detail: {},
    alignment: "exact",
  };
}

/* ---- Recording adapters. ---- */

/*
 * Fields the recorder puts on its network and error payloads that the
 * shared ReplayTimelineEvent interface does not declare yet:
 *
 *   network: aborted, isCapMarker      (NetworkRecorder)
 *   error:   errorKind "resource", tagName, isRepeat, occurrences,
 *            isCapMarker               (ErrorRecorder)
 *
 * They are read defensively rather than typed, so the adapters are
 * correct the moment ChunkLoader.extractTimelineEvents copies them onto
 * the row (requested; the loader is another package's file). Until then
 * every reader below simply sees "absent", which is the old behaviour for
 * recordings that never sent them at all.
 */
function readEventFlag(event: ReplayTimelineEvent, name: string): boolean {
  return (event as unknown as Record<string, unknown>)[name] === true;
}

function readEventNumber(
  event: ReplayTimelineEvent,
  name: string,
): number | null {
  return numberOrNull((event as unknown as Record<string, unknown>)[name]);
}

function readEventString(
  event: ReplayTimelineEvent,
  name: string,
): string | null {
  return stringOrNull((event as unknown as Record<string, unknown>)[name]);
}

/* An aborted request is not a failed one; it never grades as an error. */
export function networkSeverity(
  status: number | undefined,
  isError: boolean | undefined,
  aborted?: boolean | undefined,
): ReplaySignalSeverity {
  if (aborted === true) {
    return "info";
  }

  if (status === 0 || status === undefined || status === null) {
    return "error";
  }

  if (status >= 500) {
    return "error";
  }

  if (status >= 400 || isError === true) {
    return "warn";
  }

  return "info";
}

function consoleSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const level: string = (event.level || "log").toString();
  const message: string = event.message || "";
  const severity: ReplaySignalSeverity =
    level === "error" ? "error" : level === "warn" ? "warn" : "info";
  const signal: ReplaySignal = baseSignal(
    event,
    "console",
    severity,
    toTitle(message) || `console.${level}`,
  );

  signal.subtitle = level;

  const detail: ReplayConsoleSignalDetail = {
    level: level,
    message: message,
    atUnixMs: wallClockFor(event, ctx),
  };

  signal.detail = detail;

  return signal;
}

/*
 * The recorder stops recording requests after this many in one session
 * (BrowserRecorder's MAX_REQUESTS_RECORDED - a separate bundle, so the
 * number is quoted here rather than imported, and the cap marker row is
 * the only place it is shown).
 */
export const REPLAY_NETWORK_CAPTURE_CAP: number = 500;

function networkSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const method: string = (event.method || "GET").toUpperCase();
  const url: string = event.url || "";
  const status: number = isFiniteNumber(event.status) ? event.status : 0;
  const { origin, path } = splitSignalUrl(url);
  const aborted: boolean = readEventFlag(event, "aborted");
  const isCapMarker: boolean = readEventFlag(event, "isCapMarker");
  /* An abort IS status 0, so it is subtracted here rather than added. */
  const failedBeforeResponse: boolean =
    status === 0 && !aborted && !isCapMarker;
  const durationMs: number | null = numberOrNull(event.durationMs);
  const responseBytes: number | null = numberOrNull(event.responseBytes);
  const words: Translator = wordsOf(ctx);

  /*
   * The cap marker carries no method and no url. Rendered as a request it
   * read "GET failed " with an empty path - a phantom failure at the exact
   * moment the viewer most needs to know that capture STOPPED.
   */
  if (isCapMarker) {
    const capSignal: ReplaySignal = baseSignal(
      event,
      "network",
      "info",
      words.translateTemplate(
        "Network capture stopped after {{count}} requests",
        { count: words.formatNumber(REPLAY_NETWORK_CAPTURE_CAP) },
      ),
    );

    capSignal.subtitle = translateRailText(
      "later requests were not recorded",
      words,
    );
    capSignal.detail = {
      method: "",
      url: "",
      origin: "",
      path: "",
      status: 0,
      durationMs: null,
      responseBytes: null,
      requestBytes: null,
      initiator: null,
      traceId: null,
      isError: false,
      failedBeforeResponse: false,
      aborted: false,
      isCapMarker: true,
      isSlow: false,
      atUnixMs: wallClockFor(event, ctx),
    } as ReplayNetworkSignalDetail;

    return capSignal;
  }

  /*
   * "GET 500 /api/orders" is all code and reads as written; a request with
   * no answer says what became of it in the reader's words, around its
   * method and path.
   */
  let requestTitle: string = `${method} ${String(status)} ${path || url}`;

  if (aborted) {
    requestTitle = words.translateTemplate("{{method}} cancelled {{path}}", {
      method: method,
      path: path || url,
    });
  } else if (failedBeforeResponse) {
    requestTitle = words.translateTemplate("{{method}} failed {{path}}", {
      method: method,
      path: path || url,
    });
  }

  const signal: ReplaySignal = baseSignal(
    event,
    "network",
    networkSeverity(status, event.isError, aborted),
    toTitle(requestTitle),
  );

  const meta: Array<string> = [];

  if (durationMs !== null) {
    meta.push(formatSignalDuration(durationMs, words));
  }

  if (responseBytes !== null && responseBytes > 0) {
    meta.push(formatSignalBytes(responseBytes, words));
  }

  if (meta.length > 0) {
    signal.subtitle = meta.join(" ");
  }

  if (event.traceId) {
    signal.links.traceId = event.traceId;
  }

  const detail: ReplayNetworkSignalDetail = {
    method: method,
    url: url,
    origin: origin,
    path: path,
    status: status,
    durationMs: durationMs,
    responseBytes: responseBytes,
    requestBytes: numberOrNull(event.requestBytes),
    initiator: event.initiator || null,
    traceId: event.traceId || null,
    /*
     * A cancelled request is never a failure: the timeline's network lane
     * colours from isError, and painting every type-ahead abort rose is
     * how a healthy SPA looked broken.
     */
    isError:
      !aborted &&
      (event.isError === true || failedBeforeResponse || status >= 400),
    failedBeforeResponse: failedBeforeResponse,
    aborted: aborted,
    isCapMarker: false,
    isSlow: durationMs !== null && durationMs > REPLAY_SLOW_REQUEST_MS,
    atUnixMs: wallClockFor(event, ctx),
  };

  signal.detail = detail;

  return signal;
}

const ROUTE_KIND_LABELS: Record<SessionReplayRouteKind | "full-load", string> =
  {
    pushState: translationKey("history push"),
    replaceState: translationKey("history replace"),
    popstate: translationKey("back/forward"),
    hashchange: translationKey("hash change"),
    "full-load": translationKey("full page load"),
  };

function navigationSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const isFullLoad: boolean = event.kind === "navigation";
  const kind: SessionReplayRouteKind | "full-load" = isFullLoad
    ? "full-load"
    : event.routeKind || "pushState";
  const to: string = event.to || event.url || "";
  const words: Translator = wordsOf(ctx);
  const signal: ReplaySignal = baseSignal(
    event,
    "navigation",
    "info",
    toTitle(to) ||
      (isFullLoad
        ? translateRailText("Page loaded", words)
        : translateRailText("Route changed", words)),
  );

  signal.subtitle = translateRailText(ROUTE_KIND_LABELS[kind], words);

  const detail: ReplayNavigationSignalDetail = {
    from: stringOrNull(event.from),
    to: to,
    kind: kind,
    viewportWidth: numberOrNull(event.viewportWidth),
    viewportHeight: numberOrNull(event.viewportHeight),
    atUnixMs: wallClockFor(event, ctx),
  };

  signal.detail = detail;

  return signal;
}

const ERROR_KIND_LABELS: Record<
  SessionReplayErrorKind | "resource" | "unknown",
  string
> = {
  error: translationKey("uncaught error"),
  unhandledrejection: translationKey("unhandled rejection"),
  resource: translationKey("resource failed to load"),
  unknown: translationKey("error"),
};

function errorLocation(event: ReplayTimelineEvent): string | null {
  if (!event.source) {
    return null;
  }

  const { path } = splitSignalUrl(event.source);
  const file: string = path || event.source;

  if (isFiniteNumber(event.lineNumber)) {
    if (isFiniteNumber(event.columnNumber)) {
      return `${file}:${event.lineNumber}:${event.columnNumber}`;
    }

    return `${file}:${event.lineNumber}`;
  }

  return file;
}

/*
 * Which error rows are real client errors - what the Errors lane, the
 * error marker ticks and E / Shift+E step through. A subresource that
 * failed to load, a repeat marker's "this threw again" notice and the
 * "capture stopped" marker are all real rows, but none of them is a new
 * uncaught error, and the recorder itself excludes resource failures from
 * its trigger counts.
 */
export function isSteppableClientError(signal: ReplaySignal): boolean {
  if (signal.kind !== "client-error") {
    return false;
  }

  const detail: ReplayClientErrorSignalDetail =
    signal.detail as ReplayClientErrorSignalDetail;

  return (
    detail.kind !== "resource" &&
    detail.isCapMarker !== true &&
    detail.isRepeat !== true
  );
}

function clientErrorSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const rawKind: string | null = readEventString(event, "errorKind");
  const kind: SessionReplayErrorKind | "resource" | "unknown" =
    rawKind === "resource" ? "resource" : event.errorKind || "unknown";
  const message: string = event.message || "";
  const location: string | null = errorLocation(event);
  const tagName: string | null = readEventString(event, "tagName");
  const isRepeat: boolean = readEventFlag(event, "isRepeat");
  const isCapMarker: boolean = readEventFlag(event, "isCapMarker");
  const occurrences: number | null = readEventNumber(event, "occurrences");
  const isResource: boolean = kind === "resource";
  const words: Translator = wordsOf(ctx);
  const kindLabel: string = translateRailText(ERROR_KIND_LABELS[kind], words);

  /*
   * A resource failure is a warning, not an uncaught error; the cap
   * marker is a notice about the recorder. Only a real error is graded
   * "error", which is what puts a row in the Errors lane.
   */
  const severity: ReplaySignalSeverity =
    isResource || isCapMarker ? "warn" : "error";

  let title: string = toTitle(message) || kindLabel;

  if (isResource) {
    /*
     * The recorder's message already reads "Resource failed to load:
     * <img>"; the element's URL is what tells the viewer WHICH one.
     */
    const resourcePath: string | null = event.source
      ? splitSignalUrl(event.source).path || event.source
      : null;

    title = toTitle(resourcePath ? `${message} ${resourcePath}` : message);
  }

  const signal: ReplaySignal = baseSignal(
    event,
    "client-error",
    severity,
    title,
  );

  const subtitleParts: Array<string> = [];

  if (isCapMarker) {
    subtitleParts.push(translateRailText("recorder cap", words));
  } else {
    subtitleParts.push(kindLabel);

    if (location && !isResource) {
      subtitleParts.push(location);
    }

    if (isRepeat) {
      subtitleParts.push(
        occurrences !== null
          ? words.translatePlural(
              {
                one: translationKey("seen {{count}} time"),
                other: translationKey("seen {{count}} times"),
              },
              occurrences,
            )
          : translateRailText("seen again", words),
      );
    }
  }

  signal.subtitle = subtitleParts.join(getInlineSeparator(words.language));

  const detail: ReplayClientErrorSignalDetail = {
    kind: kind,
    message: message,
    source: stringOrNull(event.source),
    lineNumber: numberOrNull(event.lineNumber),
    columnNumber: numberOrNull(event.columnNumber),
    stack: stringOrNull(event.stack),
    location: location,
    tagName: tagName,
    isRepeat: isRepeat,
    occurrences: occurrences,
    isCapMarker: isCapMarker,
    atUnixMs: wallClockFor(event, ctx),
  };

  signal.detail = detail;

  return signal;
}

function frustrationTitle(
  event: ReplayTimelineEvent,
  words: Translator,
): string {
  /* One of the application's own: it is called what the application named it. */
  if (event.customSignalName) {
    return toTitle(event.customSignalName);
  }

  switch (event.frustrationKind) {
    case "rage-click":
      return isFiniteNumber(event.clickCount)
        ? words.translatePlural(
            {
              one: translationKey("Rage click ({{count}} click)"),
              other: translationKey("Rage click ({{count}} clicks)"),
            },
            event.clickCount,
          )
        : translateRailText("Rage click", words);
    case "dead-click":
      return translateRailText("Dead click", words);
    case "error-click":
      return translateRailText("Error click", words);
    case "refresh-rage":
      return isFiniteNumber(event.reloadCount)
        ? words.translatePlural(
            {
              one: translationKey("Refresh rage ({{count}} reload)"),
              other: translationKey("Refresh rage ({{count}} reloads)"),
            },
            event.reloadCount,
          )
        : translateRailText("Refresh rage", words);
    default:
      return translateRailText("Frustration", words);
  }
}

function frustrationSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const words: Translator = wordsOf(ctx);
  const signal: ReplaySignal = baseSignal(
    event,
    "frustration",
    "warn",
    frustrationTitle(event, words),
  );

  if (event.customSignalName && event.customSignalTrigger) {
    signal.subtitle = translateRailText(
      CUSTOM_SIGNAL_TRIGGER_SUBTITLES[event.customSignalTrigger],
      words,
    );
  } else if (isFiniteNumber(event.x) && isFiniteNumber(event.y)) {
    signal.subtitle = words.translateTemplate("at {{x}}, {{y}}", {
      x: writeCoordinate(event.x, words),
      y: writeCoordinate(event.y, words),
    });
  }

  const detail: ReplayFrustrationSignalDetail = {
    kind: event.frustrationKind || "unknown",
    x: numberOrNull(event.x),
    y: numberOrNull(event.y),
    clickCount: numberOrNull(event.clickCount),
    reloadCount: numberOrNull(event.reloadCount),
    atUnixMs: wallClockFor(event, ctx),
    customSignalName: event.customSignalName || null,
    customSignalTrigger: event.customSignalTrigger || null,
  };

  signal.detail = detail;

  return signal;
}

function clickSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const text: string | null = stringOrNull(event.text?.trim());
  const selector: string | null = stringOrNull(event.selector);
  const hasCoordinates: boolean =
    isFiniteNumber(event.x) && isFiniteNumber(event.y);
  const isCoordinateOnly: boolean = !text && !selector;
  const words: Translator = wordsOf(ctx);
  let title: string;

  if (text) {
    title = words.translateTemplate('Click "{{text}}"', {
      text: toTitle(text),
    });
  } else if (selector) {
    title = words.translateTemplate("Click {{selector}}", {
      selector: toTitle(selector),
    });
  } else if (hasCoordinates) {
    title = words.translateTemplate("Click at ({{x}}, {{y}})", {
      x: writeCoordinate(event.x as number, words),
      y: writeCoordinate(event.y as number, words),
    });
  } else {
    title = translateRailText("Click", words);
  }

  const signal: ReplaySignal = baseSignal(event, "interaction", "info", title);

  if (text && selector) {
    signal.subtitle = selector;
  } else if (hasCoordinates && !isCoordinateOnly) {
    signal.subtitle = words.translateTemplate("at {{x}}, {{y}}", {
      x: writeCoordinate(event.x as number, words),
      y: writeCoordinate(event.y as number, words),
    });
  }

  const detail: ReplayInteractionSignalDetail = {
    selector: selector,
    text: text,
    x: numberOrNull(event.x),
    y: numberOrNull(event.y),
    isCoordinateOnly: isCoordinateOnly,
    atUnixMs: wallClockFor(event, ctx),
  };

  signal.detail = detail;

  return signal;
}

/*
 * Kebab-case library values never reach the screen: "long-task" is a wire
 * value, "Long task" is what a person reads. Exported so the row title
 * and the inline detail quote the same words.
 */
export const REPLAY_BUDGET_KIND_LABELS: Record<
  SessionReplayPerformanceBudgetKind,
  string
> = {
  lcp: "LCP",
  "long-task": translationKey("Long task"),
  "slow-request": translationKey("Slow request"),
};

export const REPLAY_VITAL_RATING_LABELS: Record<
  SessionReplayWebVitalRating,
  string
> = {
  good: translationKey("good"),
  "needs-improvement": translationKey("needs improvement"),
  poor: translationKey("poor"),
};

/*
 * The web-vital rating in words, in the reader's language; "" when the
 * vital carried no rating.
 */
export function formatVitalRating(
  rating: SessionReplayWebVitalRating | null | undefined,
  translator: Translator = ENGLISH,
): string {
  if (!rating) {
    return "";
  }

  const label: string | undefined = REPLAY_VITAL_RATING_LABELS[rating];

  return label ? translateRailText(label, translator) : rating;
}

/*
 * A budget's kind in words, in the reader's language: "LCP" is the
 * metric's own name and reads as written.
 */
function formatBudgetKind(
  kind: SessionReplayPerformanceBudgetKind,
  translator: Translator,
): string {
  const label: string | undefined = REPLAY_BUDGET_KIND_LABELS[kind];

  if (!label) {
    return translateRailText("Performance", translator);
  }

  return kind === "lcp" ? label : translateRailText(label, translator);
}

/* What a performance row measures, in words, in the reader's language. */
export function formatPerformanceMeasure(
  detail: ReplayPerformanceSignalDetail,
  translator: Translator = ENGLISH,
): string {
  if (detail.metric) {
    return detail.metric.toUpperCase();
  }

  if (detail.kind === "web-vital") {
    return translateRailText("Web vital", translator);
  }

  if (detail.kind === "unknown") {
    return translateRailText("Performance", translator);
  }

  return formatBudgetKind(detail.kind, translator);
}

/*
 * Whether a vital's detail names the kind of page view it describes (the
 * View row). Any view but an ordinary page load always does: a page the
 * browser prerendered is measured from when the visitor opened it, which
 * is why its FCP can read 68 ms when its navigation began seconds earlier
 * (issue #5181), and a page back from the back/forward cache has vitals of
 * its own. An ordinary page load's FCP, LCP, TTFB and CLS do not: those
 * measure the page load by definition, so "Page load" would be a row that
 * says nothing - and recordings from before #5181 never carried it, so a
 * new recording of an ordinary page reads exactly as an old one. INP
 * names its view either way: a page has one INP per view, its load's and
 * each route change's.
 */
export function showsVitalView(detail: ReplayPerformanceSignalDetail): boolean {
  if (!detail.navigationType) {
    return false;
  }

  return detail.navigationType !== "hard" || detail.metric === "INP";
}

function formatVitalValue(
  metric: SessionReplayWebVitalMetric | null,
  value: number,
): string {
  /* CLS is unitless; everything else is milliseconds. */
  if (metric === "CLS") {
    return String(Math.round(value * 1000) / 1000);
  }

  return formatSignalDuration(value);
}

function performanceSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const performanceKind:
    | SessionReplayPerformanceBudgetKind
    | "web-vital"
    | "unknown" =
    event.performanceKind || (event.metric ? "web-vital" : "unknown");
  const atUnixMs: number | null = wallClockFor(event, ctx);
  const words: Translator = wordsOf(ctx);
  let title: string;
  let severity: ReplaySignalSeverity;
  let isOverBudget: boolean = false;

  if (performanceKind === "web-vital") {
    const metric: SessionReplayWebVitalMetric | null = event.metric || null;
    const value: number | null = numberOrNull(event.value);
    const rating: SessionReplayWebVitalRating | null = event.rating || null;

    title = [
      metric || translateRailText("Web vital", words),
      value !== null ? writeFigure(formatVitalValue(metric, value), words) : "",
      formatVitalRating(rating, words),
    ]
      .filter((part: string): boolean => {
        return part.length > 0;
      })
      .join(" ");
    severity =
      rating === "poor"
        ? "error"
        : rating === "needs-improvement"
          ? "warn"
          : rating === "good"
            ? "success"
            : "info";
    isOverBudget = rating === "poor" || rating === "needs-improvement";
  } else {
    const label: string =
      performanceKind === "unknown"
        ? translateRailText("Performance", words)
        : formatBudgetKind(performanceKind, words);
    const durationMs: number | null = numberOrNull(event.durationMs);
    const budgetMs: number | null = numberOrNull(event.budgetMs);

    isOverBudget =
      durationMs !== null && budgetMs !== null && durationMs > budgetMs;
    title = label;

    if (durationMs !== null) {
      title = `${label} ${formatSignalDuration(durationMs, words)}`;
    }

    if (budgetMs !== null) {
      title = words.translateTemplate("{{measure}} (budget {{duration}})", {
        measure: title,
        duration: formatSignalDuration(budgetMs, words),
      });
    }

    severity = isOverBudget ? "warn" : "info";
  }

  const signal: ReplaySignal = baseSignal(
    event,
    "performance",
    severity,
    toTitle(title),
  );

  if (event.url) {
    signal.subtitle = splitSignalUrl(event.url).path || event.url;
  }

  const detail: ReplayPerformanceSignalDetail = {
    kind: performanceKind,
    durationMs: numberOrNull(event.durationMs),
    budgetMs: numberOrNull(event.budgetMs),
    isOverBudget: isOverBudget,
    metric: event.metric || null,
    value: numberOrNull(event.value),
    rating: event.rating || null,
    url: stringOrNull(event.url),
    atUnixMs: atUnixMs,
    navigationType: event.navigationType || null,
    interactionType: event.interactionType || null,
    interactionTarget: stringOrNull(event.interactionTarget),
    inputDelayMs: numberOrNull(event.inputDelayMs),
    processingDurationMs: numberOrNull(event.processingDurationMs),
    presentationDelayMs: numberOrNull(event.presentationDelayMs),
  };

  signal.detail = detail;

  return signal;
}

function customSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  const words: Translator = wordsOf(ctx);
  const name: string = event.name || translateRailText("custom event", words);
  const properties: Record<string, string> = event.properties || {};
  const propertyCount: number = Object.keys(properties).length;
  const signal: ReplaySignal = baseSignal(
    event,
    "custom",
    "info",
    toTitle(name),
  );

  if (event.customSignalTrigger) {
    signal.subtitle = translateRailText(
      CUSTOM_SIGNAL_TRIGGER_SUBTITLES[event.customSignalTrigger],
      words,
    );
  } else if (propertyCount > 0) {
    signal.subtitle = words.translatePlural(
      {
        one: translationKey("{{count}} property"),
        other: translationKey("{{count}} properties"),
      },
      propertyCount,
    );
  }

  const detail: ReplayCustomSignalDetail = {
    name: name,
    properties: properties,
    propertyCount: propertyCount,
    atUnixMs: wallClockFor(event, ctx),
    customSignalTrigger: event.customSignalTrigger || null,
    x: event.customSignalTrigger ? numberOrNull(event.x) : null,
    y: event.customSignalTrigger ? numberOrNull(event.y) : null,
  };

  signal.detail = detail;

  return signal;
}

/* to - from, when both are numbers and the stretch has any length. */
function positiveSpanMs(
  fromMs: number | undefined,
  toMs: number | undefined,
): number | null {
  if (!isFiniteNumber(fromMs) || !isFiniteNumber(toMs) || toMs <= fromMs) {
    return null;
  }

  return toMs - fromMs;
}

function markerSignal(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  let markerKind: ReplayMarkerKind;
  let title: string;
  let severity: ReplaySignalSeverity = "info";
  let subtitle: string | undefined;
  const droppedCount: number | null = numberOrNull(event.droppedCount);
  const isIdlePause: boolean = event.kind === "idle-pause";
  const idlePauseEdge: "paused" | "resumed" | null = isIdlePause
    ? event.idlePauseEdge || "paused"
    : null;
  const pauseReason: SessionReplayPauseReason | null =
    isIdlePause && event.pauseReason === "page" ? "page" : null;
  const idleForMs: number | null =
    idlePauseEdge === "paused" && pauseReason === null
      ? positiveSpanMs(event.idleSinceUnixMs, event.pausedAtUnixMs)
      : null;
  const pausedForMs: number | null =
    idlePauseEdge === "resumed"
      ? positiveSpanMs(event.pausedAtUnixMs, event.resumedAtUnixMs)
      : null;
  const words: Translator = wordsOf(ctx);

  switch (event.kind) {
    case "visibility":
      markerKind = "visibility";
      title =
        event.visibilityState === "hidden"
          ? translateRailText("Tab hidden", words)
          : translateRailText("Tab visible", words);
      break;
    case "identify":
      markerKind = "identify";
      title = translateRailText("User identified", words);
      subtitle = event.hasTraits
        ? translateRailText("with traits", words)
        : undefined;
      break;
    case "tags": {
      markerKind = "tags";
      const tagCount: number = Object.keys(event.tags || {}).length;

      title = translateRailText("Tags set", words);
      subtitle =
        tagCount > 0
          ? words.translatePlural(
              {
                one: translationKey("{{count}} tag"),
                other: translationKey("{{count}} tags"),
              },
              tagCount,
            )
          : undefined;
      break;
    }
    case "click-dropped":
      markerKind = "click-dropped";
      severity = "warn";
      title =
        droppedCount !== null
          ? words.translatePlural(
              {
                one: translationKey(
                  "{{count}} click not labelled (recorder cap)",
                ),
                other: translationKey(
                  "{{count}} clicks not labelled (recorder cap)",
                ),
              },
              droppedCount,
            )
          : translateRailText("Some clicks not labelled (recorder cap)", words);
      break;
    case "idle-pause":
      /*
       * Where the footage stops and where it starts again. Without these
       * two rows the rail would run straight from the last thing before
       * the pause to the first thing after it, with nothing to say why
       * minutes of the session left no trace.
       */
      markerKind = "idle-pause";

      /*
       * Whose pause it was decides the words (#7498). The page's own
       * pause() is "by the page": somebody was using it, on a part that
       * is not recorded, so "nobody touched the page" and "idle" would be
       * untrue. A pause because nobody touched the page - and every pause
       * an older recorder made, which gives no reason - reads as always.
       */
      if (idlePauseEdge === "resumed") {
        if (pauseReason === "page") {
          title =
            pausedForMs !== null
              ? words.translateTemplate(
                  "Recording resumed by the page after {{duration}}",
                  {
                    duration: formatReplayDurationInLanguage(
                      pausedForMs,
                      words,
                    ),
                  },
                )
              : translateRailText("Recording resumed by the page", words);
        } else {
          title =
            pausedForMs !== null
              ? words.translateTemplate(
                  "Recording resumed after {{duration}} idle",
                  {
                    duration: formatReplayDurationInLanguage(
                      pausedForMs,
                      words,
                    ),
                  },
                )
              : translateRailText(
                  "Recording resumed after an idle pause",
                  words,
                );
        }
      } else if (pauseReason === "page") {
        title = translateRailText("Recording paused by the page", words);
      } else {
        title =
          idleForMs !== null
            ? words.translateTemplate(
                "Recording paused: no input for {{duration}}",
                {
                  duration: formatReplayDurationInLanguage(idleForMs, words),
                },
              )
            : translateRailText(
                "Recording paused: nobody touched the page",
                words,
              );
      }
      break;
    default:
      markerKind = "custom-dropped";
      severity = "warn";
      title =
        droppedCount !== null
          ? words.translatePlural(
              {
                one: translationKey(
                  "{{count}} custom event not recorded (recorder cap)",
                ),
                other: translationKey(
                  "{{count}} custom events not recorded (recorder cap)",
                ),
              },
              droppedCount,
            )
          : translateRailText(
              "Some custom events not recorded (recorder cap)",
              words,
            );
      break;
  }

  const signal: ReplaySignal = baseSignal(event, "marker", severity, title);

  if (subtitle) {
    signal.subtitle = subtitle;
  }

  const detail: ReplayMarkerSignalDetail = {
    markerKind: markerKind,
    visibilityState: event.visibilityState || null,
    hasTraits: typeof event.hasTraits === "boolean" ? event.hasTraits : null,
    tags: event.tags || null,
    droppedCount: droppedCount,
    atUnixMs: wallClockFor(event, ctx),
    idlePauseEdge: idlePauseEdge,
    idleForMs: idleForMs,
    pausedForMs: pausedForMs,
    pauseReason: pauseReason,
  };

  signal.detail = detail;

  return signal;
}

/*
 * ReplayTimelineEvent -> ReplaySignal. Total over every timeline kind: the
 * rail must never drop a row the loader kept, so an unknown kind still
 * becomes a marker rather than nothing.
 */
export function fromTimelineEvent(
  event: ReplayTimelineEvent,
  ctx: ReplayRecordingSignalContext,
): ReplaySignal {
  switch (event.kind) {
    case "console":
      return consoleSignal(event, ctx);
    case "network":
      return networkSignal(event, ctx);
    case "route":
    case "navigation":
      return navigationSignal(event, ctx);
    case "error":
      return clientErrorSignal(event, ctx);
    case "frustration":
      return frustrationSignal(event, ctx);
    case "click":
      return clickSignal(event, ctx);
    case "performance":
      return performanceSignal(event, ctx);
    case "custom":
      return customSignal(event, ctx);
    case "visibility":
    case "identify":
    case "tags":
    case "click-dropped":
    case "custom-dropped":
    case "idle-pause":
    default:
      return markerSignal(event, ctx);
  }
}

interface TimelineSignalsCacheEntry {
  /* wallClockFor derives atUnixMs from this; a different clock re-adapts. */
  startTimeUnixMs: number | null;
  /*
   * The language the rows' words were built in: a reader who switches
   * language re-adapts. The language, not the translator, which the
   * player builds anew every render.
   */
  language: string;
  signals: Array<ReplaySignal>;
}

/*
 * The last adaptation per input array. The loader hands the player one
 * shared, read-only array that only changes identity when a chunk's rows
 * were extracted, yet the player's memo re-runs on every fed chunk, so
 * without this every feed re-adapted thousands of unchanged rows into new
 * objects (a `new URL` per network row) in the same task as the feed. A
 * WeakMap so a dropped array takes its signals with it.
 */
const TIMELINE_SIGNALS_CACHE: WeakMap<
  Array<ReplayTimelineEvent>,
  TimelineSignalsCacheEntry
> = new WeakMap();

/*
 * Batch adapter, memoised on the input array identity plus the session
 * clock: the same array with the same clock returns the same signals
 * (same array, same objects). fromTimelineEvent stays pure. The returned
 * array is shared across calls and must not be mutated by a caller. The
 * length check is a cheap guard against an array that was grown in place.
 */
export function fromTimelineEvents(
  events: Array<ReplayTimelineEvent>,
  ctx: ReplayRecordingSignalContext,
): Array<ReplaySignal> {
  const cached: TimelineSignalsCacheEntry | undefined =
    TIMELINE_SIGNALS_CACHE.get(events);
  const language: string = wordsOf(ctx).language;

  if (
    cached &&
    cached.startTimeUnixMs === ctx.startTimeUnixMs &&
    cached.language === language &&
    cached.signals.length === events.length
  ) {
    return cached.signals;
  }

  const signals: Array<ReplaySignal> = events.map(
    (event: ReplayTimelineEvent): ReplaySignal => {
      return fromTimelineEvent(event, ctx);
    },
  );

  TIMELINE_SIGNALS_CACHE.set(events, {
    startTimeUnixMs: ctx.startTimeUnixMs,
    language: language,
    signals: signals,
  });

  return signals;
}

/* ---- Telemetry adapters. ---- */

function idToString(value: unknown): string | null {
  if (value === null || value === undefined) {
    return null;
  }

  if (typeof value === "string") {
    return value.length > 0 ? value : null;
  }

  if (typeof value === "object" && "toString" in value) {
    const text: string = String(value);

    return text.length > 0 && text !== "[object Object]" ? text : null;
  }

  return null;
}

function dateToUnixMs(value: unknown): number | null {
  if (value instanceof Date) {
    const ms: number = value.getTime();

    return Number.isFinite(ms) ? ms : null;
  }

  if (typeof value === "string" || typeof value === "number") {
    const ms: number = new Date(value).getTime();

    return Number.isFinite(ms) ? ms : null;
  }

  return null;
}

function serviceNameFor(
  clock: ReplayTelemetryClock,
  serviceId: string | null,
): string | null {
  if (!serviceId || !clock.serviceNameById) {
    return null;
  }

  return stringOrNull(clock.serviceNameById[serviceId]);
}

const LOG_LEVEL_DISPLAY: Record<string, string> = {
  [LogSeverity.Error]: "ERROR",
  [LogSeverity.Fatal]: "FATAL",
  [LogSeverity.Warning]: "WARN",
  [LogSeverity.Information]: "INFO",
  [LogSeverity.Debug]: "DEBUG",
  [LogSeverity.Trace]: "TRACE",
  [LogSeverity.Unspecified]: "",
};

export function logLevelDisplay(severityText: string | null): string {
  if (!severityText) {
    return "";
  }

  const known: string | undefined = LOG_LEVEL_DISPLAY[severityText];

  if (known !== undefined) {
    return known;
  }

  return severityText.toUpperCase();
}

export function logSeverityToSignalSeverity(
  severityText: string | null,
  severityNumber: number | null,
): ReplaySignalSeverity {
  if (
    severityText === LogSeverity.Error ||
    severityText === LogSeverity.Fatal
  ) {
    return "error";
  }

  if (severityText === LogSeverity.Warning) {
    return "warn";
  }

  /* Unknown text: fall back to the OTLP number ranges. */
  if (severityText === null || severityText === "") {
    if (severityNumber !== null && severityNumber >= 17) {
      return "error";
    }

    if (severityNumber !== null && severityNumber >= 13) {
      return "warn";
    }
  }

  return "info";
}

/* Null when the row has no id or no time: nothing to address, nowhere to put it. */
export function fromLogRow(
  row: Log,
  clock: ReplayTelemetryClock,
): ReplaySignal | null {
  const id: string | null = idToString(row.id);
  const timeUnixMs: number | null = dateToUnixMs(row.time);

  if (!id || timeUnixMs === null) {
    return null;
  }

  const severityText: string | null = stringOrNull(row.severityText);
  const severityNumber: number | null = numberOrNull(row.severityNumber);
  const body: string = typeof row.body === "string" ? row.body : "";
  const level: string = logLevelDisplay(severityText);
  const serviceId: string | null = idToString(row.primaryEntityId);
  const serviceName: string | null = serviceNameFor(clock, serviceId);
  const traceId: string | null = stringOrNull(row.traceId);
  const spanId: string | null = stringOrNull(row.spanId);
  const baselineOffsetMs: number = timeUnixMs - clock.startTimeUnixMs;
  const titleBody: string =
    toTitle(body) || translateRailText("(empty log line)", wordsOf(clock));

  const signal: ReplaySignal = {
    id: makeLogSignalId(id),
    kind: "log",
    source: "telemetry",
    offsetMs: alignTelemetryOffsetMs(
      timeUnixMs,
      clock.startTimeUnixMs,
      clock.alignment,
    ),
    severity: logSeverityToSignalSeverity(severityText, severityNumber),
    title: level ? `[${level}] ${titleBody}` : titleBody,
    links: {},
    detail: {},
    alignment: alignmentLabelFor(clock.alignment),
  };

  if (serviceName) {
    signal.subtitle = serviceName;
  }

  if (traceId) {
    signal.links.traceId = traceId;
  }

  if (spanId) {
    signal.links.spanId = spanId;
  }

  signal.links.logId = id;

  const detail: ReplayLogSignalDetail = {
    body: body,
    level: level,
    severityText: severityText,
    severityNumber: severityNumber,
    serviceId: serviceId,
    serviceName: serviceName,
    traceId: traceId,
    spanId: spanId,
    timeUnixMs: timeUnixMs,
    baselineOffsetMs: baselineOffsetMs,
  };

  signal.detail = detail;

  return signal;
}

export function fromExceptionRow(
  row: ExceptionInstance,
  clock: ReplayTelemetryClock,
): ReplaySignal | null {
  const id: string | null = idToString(row.id);
  const timeUnixMs: number | null = dateToUnixMs(row.time);

  if (!id || timeUnixMs === null) {
    return null;
  }

  const message: string = typeof row.message === "string" ? row.message : "";
  const exceptionType: string | null = stringOrNull(row.exceptionType);
  const fingerprint: string | null = stringOrNull(row.fingerprint);
  const serviceId: string | null = idToString(row.primaryEntityId);
  const serviceName: string | null = serviceNameFor(clock, serviceId);
  const traceId: string | null = stringOrNull(row.traceId);
  const spanId: string | null = stringOrNull(row.spanId);
  const baselineOffsetMs: number = timeUnixMs - clock.startTimeUnixMs;
  const headline: string = toTitle(message);
  let title: string;

  if (exceptionType && headline) {
    title = toTitle(`${exceptionType}: ${headline}`);
  } else if (exceptionType) {
    title = exceptionType;
  } else {
    title = headline || translateRailText("Exception", wordsOf(clock));
  }

  const signal: ReplaySignal = {
    id: makeExceptionSignalId(id),
    kind: "server-error",
    source: "telemetry",
    offsetMs: alignTelemetryOffsetMs(
      timeUnixMs,
      clock.startTimeUnixMs,
      clock.alignment,
    ),
    severity: "error",
    title: title,
    links: { exceptionInstanceId: id },
    detail: {},
    alignment: alignmentLabelFor(clock.alignment),
  };

  if (serviceName) {
    signal.subtitle = serviceName;
  }

  if (fingerprint) {
    signal.links.exceptionFingerprint = fingerprint;
  }

  if (traceId) {
    signal.links.traceId = traceId;
  }

  if (spanId) {
    signal.links.spanId = spanId;
  }

  const detail: ReplayServerErrorSignalDetail = {
    message: message,
    exceptionType: exceptionType,
    stackTrace: stringOrNull(row.stackTrace),
    fingerprint: fingerprint,
    serviceId: serviceId,
    serviceName: serviceName,
    traceId: traceId,
    spanId: spanId,
    spanName: stringOrNull(row.spanName),
    timeUnixMs: timeUnixMs,
    baselineOffsetMs: baselineOffsetMs,
  };

  signal.detail = detail;

  return signal;
}

/* Everything groupSpansIntoTraces needs from a Span row, read once. */
interface SpanFacts {
  spanId: string;
  parentSpanId: string | null;
  traceId: string;
  name: string;
  startUnixMs: number;
  durationMs: number;
  hasError: boolean;
  serviceId: string | null;
}

function spanFacts(row: Span): SpanFacts | null {
  const spanId: string | null = stringOrNull(row.spanId);
  const traceId: string | null = stringOrNull(row.traceId);
  const startUnixMs: number | null = dateToUnixMs(row.startTime);

  if (!spanId || !traceId || startUnixMs === null) {
    return null;
  }

  const durationNanos: number | null = numberOrNull(row.durationUnixNano);

  return {
    spanId: spanId,
    parentSpanId: stringOrNull(row.parentSpanId),
    traceId: traceId,
    name: stringOrNull(row.name) || "(unnamed span)",
    startUnixMs: startUnixMs,
    durationMs:
      durationNanos !== null ? Math.max(0, durationNanos / 1000000) : 0,
    hasError: row.statusCode === SpanStatus.Error,
    serviceId: idToString(row.primaryEntityId),
  };
}

/* One span as its own row; used when a caller wants spans ungrouped. */
export function fromSpanRow(
  row: Span,
  clock: ReplayTelemetryClock,
): ReplaySignal | null {
  const facts: SpanFacts | null = spanFacts(row);

  if (!facts) {
    return null;
  }

  return traceSignal([facts], clock);
}

function buildWaterfall(
  spans: Array<SpanFacts>,
  traceStartUnixMs: number,
  clock: ReplayTelemetryClock,
): Array<ReplayTraceWaterfallSpan> {
  const byId: Map<string, SpanFacts> = new Map<string, SpanFacts>();

  for (const span of spans) {
    byId.set(span.spanId, span);
  }

  const depthOf: (span: SpanFacts) => number = (span: SpanFacts): number => {
    let depth: number = 0;
    let cursor: SpanFacts | undefined = span;
    const seen: Set<string> = new Set<string>();

    while (cursor && cursor.parentSpanId && !seen.has(cursor.spanId)) {
      seen.add(cursor.spanId);
      cursor = byId.get(cursor.parentSpanId);

      if (cursor) {
        depth++;
      }
    }

    return depth;
  };

  return spans.map((span: SpanFacts): ReplayTraceWaterfallSpan => {
    return {
      spanId: span.spanId,
      parentSpanId: span.parentSpanId,
      name: span.name,
      serviceName: serviceNameFor(clock, span.serviceId),
      depth: depthOf(span),
      startOffsetMs: span.startUnixMs - traceStartUnixMs,
      durationMs: span.durationMs,
      hasError: span.hasError,
      sessionOffsetMs: alignTelemetryOffsetMs(
        span.startUnixMs,
        clock.startTimeUnixMs,
        clock.alignment,
      ),
    };
  });
}

function traceSignal(
  spans: Array<SpanFacts>,
  clock: ReplayTelemetryClock,
): ReplaySignal {
  const sorted: Array<SpanFacts> = [...spans].sort(
    (a: SpanFacts, b: SpanFacts): number => {
      return a.startUnixMs - b.startUnixMs;
    },
  );
  const first: SpanFacts = sorted[0] as SpanFacts;
  /*
   * The root is the span without a parent inside this trace; when the root
   * was not ingested (sampling, a different project) the earliest span
   * stands in, which is still the span a person would call "the request".
   */
  const spanIds: Set<string> = new Set<string>(
    sorted.map((span: SpanFacts): string => {
      return span.spanId;
    }),
  );
  const root: SpanFacts =
    sorted.find((span: SpanFacts): boolean => {
      return !span.parentSpanId || !spanIds.has(span.parentSpanId);
    }) || first;

  let endUnixMs: number = first.startUnixMs;
  let errorSpanCount: number = 0;

  for (const span of sorted) {
    endUnixMs = Math.max(endUnixMs, span.startUnixMs + span.durationMs);

    if (span.hasError) {
      errorSpanCount++;
    }
  }

  const durationMs: number = Math.max(0, endUnixMs - first.startUnixMs);
  const serviceName: string | null = serviceNameFor(clock, root.serviceId);
  const offsetMs: number = alignTelemetryOffsetMs(
    first.startUnixMs,
    clock.startTimeUnixMs,
    clock.alignment,
  );
  const words: Translator = wordsOf(clock);
  const meta: Array<string> = [];

  if (serviceName) {
    meta.push(serviceName);
  }

  meta.push(formatSignalDuration(durationMs, words));
  meta.push(
    words.translatePlural(
      {
        one: translationKey("{{count}} span"),
        other: translationKey("{{count}} spans"),
      },
      sorted.length,
    ),
  );

  const waterfallSpans: Array<SpanFacts> = sorted.slice(
    0,
    REPLAY_TRACE_WATERFALL_MAX_SPANS,
  );

  const detail: ReplaySpanSignalDetail = {
    traceId: root.traceId,
    rootSpanId: root.spanId,
    rootName: root.name,
    serviceId: root.serviceId,
    serviceName: serviceName,
    durationMs: durationMs,
    spanCount: sorted.length,
    errorSpanCount: errorSpanCount,
    hasError: errorSpanCount > 0,
    startUnixMs: first.startUnixMs,
    baselineOffsetMs: first.startUnixMs - clock.startTimeUnixMs,
    spans: buildWaterfall(waterfallSpans, first.startUnixMs, clock),
    isWaterfallTruncated: sorted.length > REPLAY_TRACE_WATERFALL_MAX_SPANS,
  };

  return {
    id: makeSpanSignalId(root.spanId),
    kind: "span",
    source: "telemetry",
    offsetMs: offsetMs,
    endOffsetMs: offsetMs + durationMs,
    severity: errorSpanCount > 0 ? "error" : "info",
    title: toTitle(root.name),
    subtitle: meta.join(getInlineSeparator(words.language)),
    links: { traceId: root.traceId, spanId: root.spanId },
    detail: detail,
    alignment: alignmentLabelFor(clock.alignment),
  };
}

/*
 * One signal per trace, active from its first span to its last. Rows
 * without a trace id or a start time are skipped; they cannot be placed.
 * Output order follows the earliest span of each trace.
 */
export function groupSpansIntoTraces(
  rows: Array<Span>,
  clock: ReplayTelemetryClock,
): Array<ReplaySignal> {
  const byTrace: Map<string, Array<SpanFacts>> = new Map<
    string,
    Array<SpanFacts>
  >();

  for (const row of rows) {
    const facts: SpanFacts | null = spanFacts(row);

    if (!facts) {
      continue;
    }

    const bucket: Array<SpanFacts> | undefined = byTrace.get(facts.traceId);

    if (bucket) {
      bucket.push(facts);
    } else {
      byTrace.set(facts.traceId, [facts]);
    }
  }

  const signals: Array<ReplaySignal> = [];

  for (const spans of byTrace.values()) {
    signals.push(traceSignal(spans, clock));
  }

  return signals.sort((a: ReplaySignal, b: ReplaySignal): number => {
    return a.offsetMs - b.offsetMs;
  });
}

/* ---- Merging and the playhead. ---- */

const SOURCE_ORDER: Record<ReplaySignal["source"], number> = {
  recording: 0,
  telemetry: 1,
};

/*
 * Stable merge: by offset, then recording before telemetry (the exact row
 * outranks the placed one at the same instant), then input order. Input
 * order is kept explicitly so the result does not depend on the engine's
 * sort stability.
 */
export function mergeSignals(
  ...lists: Array<Array<ReplaySignal>>
): Array<ReplaySignal> {
  const decorated: Array<{ signal: ReplaySignal; index: number }> = [];
  let index: number = 0;

  for (const list of lists) {
    for (const signal of list) {
      decorated.push({ signal: signal, index: index });
      index++;
    }
  }

  decorated.sort(
    (
      a: { signal: ReplaySignal; index: number },
      b: { signal: ReplaySignal; index: number },
    ): number => {
      if (a.signal.offsetMs !== b.signal.offsetMs) {
        return a.signal.offsetMs - b.signal.offsetMs;
      }

      const sourceDelta: number =
        SOURCE_ORDER[a.signal.source] - SOURCE_ORDER[b.signal.source];

      if (sourceDelta !== 0) {
        return sourceDelta;
      }

      return a.index - b.index;
    },
  );

  return decorated.map(
    (entry: { signal: ReplaySignal; index: number }): ReplaySignal => {
      return entry.signal;
    },
  );
}

/*
 * The plain "row the playhead has most recently passed" rule over a list
 * sorted by offsetMs: the LAST index with offsetMs <= currentTimeMs (the
 * last of a tie), -1 before the first row. An upper-bound binary search,
 * because the rail asks this on every clock tick and the old linear scan
 * walked from row 0 to the playhead each time. A NaN currentTimeMs makes
 * every `<=` false and lands on -1, exactly as the scan did.
 */
export function findLastSignalIndexAtOrBefore(
  signals: Array<ReplaySignal>,
  currentTimeMs: number,
): number {
  let lo: number = 0;
  let hi: number = signals.length;

  while (lo < hi) {
    const mid: number = (lo + hi) >>> 1;

    if ((signals[mid] as ReplaySignal).offsetMs <= currentTimeMs) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }

  return lo - 1;
}

/*
 * The row the playhead has most recently passed, in a list sorted by
 * offset: the last row with offsetMs <= currentTimeMs, -1 before the
 * first. Same rule the old panel used.
 *
 * selectedSignalId resolves the pre-roll contradiction: clicking a row
 * seeks to offset - REPLAY_SIGNAL_SEEK_PRE_ROLL_MS, which by the plain
 * rule makes the PREVIOUS row active and dims the one just clicked. While
 * the playhead sits inside the selected row's pre-roll window the selected
 * row stays active; once the playhead moves on, the plain rule applies.
 */
export function getActiveSignalIndex(
  signals: Array<ReplaySignal>,
  currentTimeMs: number,
  selectedSignalId?: string | undefined,
): number {
  const index: number = findLastSignalIndexAtOrBefore(signals, currentTimeMs);

  if (selectedSignalId) {
    const selectedIndex: number = signals.findIndex(
      (signal: ReplaySignal): boolean => {
        return signal.id === selectedSignalId;
      },
    );

    if (selectedIndex !== -1) {
      const selected: ReplaySignal = signals[selectedIndex] as ReplaySignal;

      if (
        currentTimeMs < selected.offsetMs &&
        currentTimeMs >= selected.offsetMs - REPLAY_SIGNAL_SEEK_PRE_ROLL_MS
      ) {
        return selectedIndex;
      }
    }
  }

  return index;
}

/* A trace stays "live" for its whole duration; everything else is a point. */
export function isSignalActiveAt(
  signal: ReplaySignal,
  currentTimeMs: number,
): boolean {
  const endMs: number = isFiniteNumber(signal.endOffsetMs)
    ? Math.max(signal.endOffsetMs, signal.offsetMs)
    : signal.offsetMs;

  return currentTimeMs >= signal.offsetMs && currentTimeMs <= endMs;
}

/* ---- Cross-references between rows. ---- */

/*
 * A row addressed by a signal id, and the moment that id points at.
 * offsetMs differs from the row's own offset only when the id addressed
 * something INSIDE the row - a child span of a trace row.
 */
export interface ReplaySignalMatch {
  signal: ReplaySignal;
  offsetMs: number;
}

/*
 * Resolve a ?signal= id (or a cross-link's id) against the rows the rail
 * has, by id first and then by containment.
 *
 * Containment matters for spans: a "view the session at this span"
 * cross-link carries the id of the span that was CLICKED, while the
 * Traces tab has one row per trace keyed by its ROOT span. Matching only
 * by row id meant ?signal=span:<child> selected nothing at all, so the
 * link looked broken (integration-003). The row that owns the span is the
 * honest answer, and the moment is that span's own start.
 */
export function findSignalMatch(
  signals: Array<ReplaySignal>,
  signalId: string,
): ReplaySignalMatch | null {
  if (typeof signalId !== "string" || signalId.length === 0) {
    return null;
  }

  const exact: ReplaySignal | undefined = signals.find(
    (candidate: ReplaySignal): boolean => {
      return candidate.id === signalId;
    },
  );

  if (exact) {
    return { signal: exact, offsetMs: exact.offsetMs };
  }

  const parsed: ParsedReplaySignalId | null = parseReplaySignalId(signalId);

  if (!parsed || parsed.source !== "span") {
    return null;
  }

  for (const signal of signals) {
    if (signal.kind !== "span") {
      continue;
    }

    const detail: ReplaySpanSignalDetail =
      signal.detail as ReplaySpanSignalDetail;
    const member: ReplayTraceWaterfallSpan | undefined = (
      detail.spans || []
    ).find((span: ReplayTraceWaterfallSpan): boolean => {
      return span.spanId === parsed.id;
    });

    if (member) {
      return {
        signal: signal,
        offsetMs: Number.isFinite(member.sessionOffsetMs)
          ? member.sessionOffsetMs
          : signal.offsetMs,
      };
    }
  }

  return null;
}

/* traceId -> the trace row, for "Backend for this request". */
export function indexTraceSignalsByTraceId(
  signals: Array<ReplaySignal>,
): Map<string, ReplaySignal> {
  const index: Map<string, ReplaySignal> = new Map<string, ReplaySignal>();

  for (const signal of signals) {
    if (signal.kind !== "span" || !signal.links.traceId) {
      continue;
    }

    if (!index.has(signal.links.traceId)) {
      index.set(signal.links.traceId, signal);
    }
  }

  return index;
}

/* Error-severity log rows on a trace, for the request's backend block. */
export function findErrorLogsForTrace(
  signals: Array<ReplaySignal>,
  traceId: string,
): Array<ReplaySignal> {
  if (!traceId) {
    return [];
  }

  return signals.filter((signal: ReplaySignal): boolean => {
    return (
      signal.kind === "log" &&
      signal.severity === "error" &&
      signal.links.traceId === traceId
    );
  });
}

export interface ReplayErrorPair {
  clientSignalId: string;
  serverSignalId: string;
  /* server offset - client offset; negative when the server saw it first. */
  gapMs: number;
}

function normaliseErrorMessage(message: string): string {
  return message.trim().toLowerCase().replace(/\s+/g, " ");
}

/*
 * A client error and a server exception with the same message within
 * REPLAY_ERROR_PAIRING_WINDOW_MS are the same failure seen from both ends.
 * They are linked ("also reported server-side"), never collapsed: each
 * side carries detail the other lacks (stack vs. fingerprint). Each client
 * row pairs with at most its nearest server row and vice versa.
 */
export function pairClientAndServerErrors(
  signals: Array<ReplaySignal>,
  windowMs: number = REPLAY_ERROR_PAIRING_WINDOW_MS,
): Array<ReplayErrorPair> {
  /*
   * Only real client errors pair. A 404 image, a repeat marker or the
   * "capture stopped" notice has nothing a server exception can be the
   * other half of, and pairing one would put a bogus "also reported
   * server-side" jump on it.
   */
  const clientErrors: Array<ReplaySignal> = signals.filter(
    isSteppableClientError,
  );
  const serverErrors: Array<ReplaySignal> = signals.filter(
    (signal: ReplaySignal): boolean => {
      return signal.kind === "server-error";
    },
  );

  if (clientErrors.length === 0 || serverErrors.length === 0) {
    return [];
  }

  const pairs: Array<ReplayErrorPair> = [];
  const usedServerIds: Set<string> = new Set<string>();

  for (const client of clientErrors) {
    const clientDetail: ReplayClientErrorSignalDetail =
      client.detail as ReplayClientErrorSignalDetail;
    const clientMessage: string = normaliseErrorMessage(
      typeof clientDetail.message === "string"
        ? clientDetail.message
        : client.title,
    );

    if (!clientMessage) {
      continue;
    }

    let best: ReplaySignal | null = null;
    let bestGap: number = Number.POSITIVE_INFINITY;

    for (const server of serverErrors) {
      if (usedServerIds.has(server.id)) {
        continue;
      }

      const serverDetail: ReplayServerErrorSignalDetail =
        server.detail as ReplayServerErrorSignalDetail;
      const serverMessage: string = normaliseErrorMessage(
        typeof serverDetail.message === "string" ? serverDetail.message : "",
      );
      const typedMessage: string = serverDetail.exceptionType
        ? normaliseErrorMessage(
            `${serverDetail.exceptionType}: ${serverDetail.message || ""}`,
          )
        : "";

      if (clientMessage !== serverMessage && clientMessage !== typedMessage) {
        continue;
      }

      const gap: number = server.offsetMs - client.offsetMs;

      if (Math.abs(gap) > windowMs) {
        continue;
      }

      if (Math.abs(gap) < Math.abs(bestGap)) {
        best = server;
        bestGap = gap;
      }
    }

    if (best) {
      usedServerIds.add(best.id);
      pairs.push({
        clientSignalId: client.id,
        serverSignalId: best.id,
        gapMs: bestGap,
      });
    }
  }

  return pairs;
}

/* signalId -> counterpart id, both directions, for row badges. */
export function buildErrorCounterpartIndex(
  pairs: Array<ReplayErrorPair>,
): Map<string, string> {
  const index: Map<string, string> = new Map<string, string>();

  for (const pair of pairs) {
    index.set(pair.clientSignalId, pair.serverSignalId);
    index.set(pair.serverSignalId, pair.clientSignalId);
  }

  return index;
}

/*
 * "error 0.4s after this click": the first client error within windowMs
 * AFTER an interaction row, for the interaction's detail cross-reference.
 */
export function findErrorAfterInteraction(
  signals: Array<ReplaySignal>,
  interaction: ReplaySignal,
  windowMs: number = REPLAY_ERROR_PAIRING_WINDOW_MS,
): ReplaySignal | null {
  let best: ReplaySignal | null = null;

  for (const signal of signals) {
    /* "error 400ms after this click" means a real error, not a 404 image. */
    if (!isSteppableClientError(signal)) {
      continue;
    }

    const gap: number = signal.offsetMs - interaction.offsetMs;

    if (gap < 0 || gap > windowMs) {
      continue;
    }

    if (!best || signal.offsetMs < best.offsetMs) {
      best = signal;
    }
  }

  return best;
}

/*
 * One page view's CLS or INP, reported more than once. Both cover the
 * view's whole life, so the recorder reports them again when they changed
 * after the visitor came back to the tab (issue #5181): a page can have a
 * "CLS 0.02 good" row and, a minute later, a "CLS 0.35 poor" one. The
 * detail links each report to the one before and after it, so whoever
 * opens the first learns it was updated, and the second says what it
 * replaced.
 */
export interface ReplayVitalReports {
  /* The report of the same vital for the same view just before this one. */
  earlier: ReplaySignal | null;
  /* The one just after it, which replaced this one's value. */
  later: ReplaySignal | null;
}

function webVitalDetailOf(
  signal: ReplaySignal,
): ReplayPerformanceSignalDetail | null {
  if (signal.kind !== "performance" || signal.source !== "recording") {
    return null;
  }

  const detail: ReplayPerformanceSignalDetail =
    signal.detail as ReplayPerformanceSignalDetail;

  return detail.kind === "web-vital" ? detail : null;
}

/* A route change: each one starts an INP view of its own. */
function isRouteChangeSignal(signal: ReplaySignal): boolean {
  return (
    signal.kind === "navigation" &&
    (signal.detail as ReplayNavigationSignalDetail).kind !== "full-load"
  );
}

/*
 * Reports of one view share the metric and the kind of page view; only
 * recorders that send navigationType report a vital twice, so a vital
 * without it is never linked. A recording tab is one document (the
 * recorder mints a tab per page load, and a page back from the
 * back/forward cache records as a new tab), so every CLS of the tab is the
 * same view's. INP's views also end at each route change, so two INPs are
 * one view's only with the same URL and no route change between them
 * (a full-load row mid-tab is a periodic re-snapshot, not a new page).
 */
export function findVitalReports(
  signals: Array<ReplaySignal>,
  signal: ReplaySignal,
): ReplayVitalReports {
  const reports: ReplayVitalReports = { earlier: null, later: null };
  const detail: ReplayPerformanceSignalDetail | null = webVitalDetailOf(signal);

  if (
    !detail ||
    !detail.navigationType ||
    (detail.metric !== "CLS" && detail.metric !== "INP")
  ) {
    return reports;
  }

  const isInp: boolean = detail.metric === "INP";
  const ownIndex: number = signals.findIndex(
    (candidate: ReplaySignal): boolean => {
      return candidate.id === signal.id;
    },
  );
  const routeOffsets: Array<number> = isInp
    ? signals
        .filter((candidate: ReplaySignal): boolean => {
          return isRouteChangeSignal(candidate);
        })
        .map((route: ReplaySignal): number => {
          return route.offsetMs;
        })
    : [];

  signals.forEach((candidate: ReplaySignal, index: number): void => {
    const other: ReplayPerformanceSignalDetail | null =
      webVitalDetailOf(candidate);

    if (
      !other ||
      candidate.id === signal.id ||
      other.metric !== detail.metric ||
      other.navigationType !== detail.navigationType ||
      (isInp && other.url !== detail.url)
    ) {
      return;
    }

    const fromMs: number = Math.min(candidate.offsetMs, signal.offsetMs);
    const toMs: number = Math.max(candidate.offsetMs, signal.offsetMs);

    /* Inclusive: a route change at either report's moment splits them. */
    if (
      routeOffsets.some((routeMs: number): boolean => {
        return routeMs >= fromMs && routeMs <= toMs;
      })
    ) {
      return;
    }

    /* Two reports at the same moment keep the list's order. */
    const isBefore: boolean =
      candidate.offsetMs < signal.offsetMs ||
      (candidate.offsetMs === signal.offsetMs && index < ownIndex);

    if (isBefore) {
      if (!reports.earlier || candidate.offsetMs >= reports.earlier.offsetMs) {
        reports.earlier = candidate;
      }
    } else if (!reports.later || candidate.offsetMs < reports.later.offsetMs) {
      reports.later = candidate;
    }
  });

  return reports;
}
