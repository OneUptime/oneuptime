import React, { FunctionComponent, ReactElement, useMemo } from "react";
import Route from "Common/Types/API/Route";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import { SessionReplayCustomSignalTrigger } from "Common/Types/Rum/SessionReplayFrustrationSignals";
import AppLink from "../../AppLink/AppLink";
import {
  formatReplayOffsetInLanguage,
  formatReplayOffsetPreciseInLanguage,
  formatReplayWallClockInLanguage,
  writeReplayMeasureInLanguage,
} from "../ReplayTimeFormat";
import { replayDurationValue } from "../ReplayTimelineMath";
import {
  ReplayBackendSignalKind,
  ReplayBackendSignalsSlot,
  ReplaySignal,
} from "./ReplaySignalTypes";
import {
  CUSTOM_SIGNAL_TRIGGER_SUBTITLES,
  REPLAY_NETWORK_CAPTURE_CAP,
  REPLAY_SLOW_REQUEST_MS,
  ReplayClientErrorSignalDetail,
  ReplayConsoleSignalDetail,
  ReplayCustomSignalDetail,
  ReplayFrustrationSignalDetail,
  ReplayInteractionSignalDetail,
  ReplayLogSignalDetail,
  ReplayMarkerSignalDetail,
  ReplayNavigationSignalDetail,
  ReplayNetworkSignalDetail,
  ReplayPerformanceSignalDetail,
  ReplayServerErrorSignalDetail,
  ReplaySpanSignalDetail,
  ReplayTraceWaterfallSpan,
  ReplayVitalReports,
  buildErrorCounterpartIndex,
  findErrorAfterInteraction,
  findErrorLogsForTrace,
  findVitalReports,
  formatPerformanceMeasure,
  formatSignalBytes,
  formatSignalDuration,
  formatVitalRating,
  indexTraceSignalsByTraceId,
  pairClientAndServerErrors,
  showsVitalView,
} from "./ReplaySignals";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import {
  getInlineSeparator,
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  getLineDirection,
  LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
} from "Common/UI/Utils/LineDirection";
import { ReadingDirection } from "Common/Types/ReadingDirection";

/*
 * The inline detail under a selected rail row, rendered by kind.
 *
 * Everything here comes from data the rail already holds: the signal's
 * own detail object plus cross-references into the merged list (the
 * trace that served a request, the error logs on that trace, the server
 * exception that mirrors a client error, the error that followed a
 * click). No request is made from a detail; where more data WOULD answer
 * the question (a request's backend when traces are not loaded yet) the
 * detail offers the one action that loads it, and otherwise says plainly
 * what it does not know ("bodies and headers are never recorded").
 */

export interface ReplayRailLinks {
  traceView: (traceId: string) => Route | null;
  spanView: (traceId: string, spanId: string) => Route | null;
  exceptionGroup: (fingerprint: string) => Route | null;
  /* The logs explorer scoped to this session, +-30s around the offset. */
  logsAtMoment: (offsetMs: number) => Route | null;
}

export interface ReplayRailDetailProps {
  signal: ReplaySignal;
  /* The merged list (recording + telemetry), for cross-references. */
  signals: Array<ReplaySignal>;
  /* Collapsed repeats of this row, when the list grouped them. */
  repeat?: { count: number; lastOffsetMs: number } | null | undefined;
  links: ReplayRailLinks;
  /* The Traces slot, so a request row can offer to load its backend. */
  spanSlot?: ReplayBackendSignalsSlot | null | undefined;
  onLoadBackend?: ((kind: ReplayBackendSignalKind) => void) | undefined;
  /*
   * Seek to a moment named by the detail (a waterfall span, a linked
   * error). Receives the target's own offset; the rail applies the
   * pre-roll so every seek in the product lands the same way.
   */
  onSeek: (offsetMs: number) => void;
  /* Select (and seek to) another row: the counterpart, the error after a click. */
  onSelectSignal: (signalId: string) => void;
  onShowOnStage?: ((x: number, y: number) => void) | undefined;
  /* "Logs for this trace": switch to Logs with trace:<id> in the box. */
  onFilterLogsByTrace?: ((traceId: string) => void) | undefined;
  onClose: () => void;
  startTimeUnixMs: number | null;
}

/* ---- Small building blocks. ---- */

/*
 * A fact's label column. In the reader's language a label can be one word
 * wider than any English one ("Eingabeverzögerung", "Inmatningsfördröjning",
 * "Длительность"), which ran on under its value: the column is wider than
 * the longest English label needs, and a word wider still breaks at a
 * syllable of the page's language (hyphens-auto; PageLanguage sets the
 * page's lang), or anywhere when the language has no hyphenation rules.
 */
export const REPLAY_RAIL_FACT_LABEL_CLASS_NAME: string =
  "w-24 shrink-0 hyphens-auto break-words text-gray-500";

const Fact: FunctionComponent<{
  label: string;
  children: React.ReactNode;
  mono?: boolean | undefined;
  /* The label is the page's own data (a property's key, a tag): as written. */
  isLabelAsWritten?: boolean | undefined;
}> = (props: {
  label: string;
  children: React.ReactNode;
  mono?: boolean | undefined;
  isLabelAsWritten?: boolean | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const label: string = props.isLabelAsWritten
    ? props.label
    : translator.translateText(props.label) || props.label;
  /*
   * A value that is one text - a page's path, a URL, a selector, "412ms" -
   * reads the way most of its letters do: on an Arabic page "/checkout",
   * not "checkout/". It still starts beside its label (text-end), where
   * the page's own values start.
   */
  const valueDirection: ReadingDirection | undefined =
    typeof props.children === "string"
      ? getLineDirection(props.children, translator.language)
      : undefined;

  return (
    <div className="flex gap-2 text-[11px] leading-5">
      <dt
        className={REPLAY_RAIL_FACT_LABEL_CLASS_NAME}
        dir={props.isLabelAsWritten ? "auto" : undefined}
      >
        {label}
      </dt>
      {/* text-pretty: a value that wraps never leaves one word alone. */}
      <dd
        className={`min-w-0 flex-1 text-pretty break-words text-gray-700 ${
          props.mono ? "font-mono" : ""
        } ${valueDirection ? LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME : ""}`}
        dir={valueDirection}
      >
        {props.children}
      </dd>
    </div>
  );
};

const LinkOut: FunctionComponent<{
  route: Route | null;
  label: string;
  testId?: string | undefined;
}> = (props: {
  route: Route | null;
  label: string;
  testId?: string | undefined;
}): ReactElement | null => {
  const translator: Translator = useTranslator();

  if (!props.route) {
    return null;
  }

  return (
    <AppLink
      to={props.route}
      className="inline-flex items-center gap-1 rounded border border-gray-200 bg-white px-1.5 py-0.5 text-[11px] font-medium text-indigo-700 hover:bg-indigo-50"
    >
      <span data-testid={props.testId}>
        {translator.translateText(props.label) || props.label}
      </span>
      <Icon icon={IconProp.ExternalLink} className="h-3 w-3" />
    </AppLink>
  );
};

const ActionButton: FunctionComponent<{
  label: string;
  onClick: () => void;
  testId?: string | undefined;
  icon?: IconProp | undefined;
}> = (props: {
  label: string;
  onClick: () => void;
  testId?: string | undefined;
  icon?: IconProp | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <button
      type="button"
      data-testid={props.testId}
      className="inline-flex items-center gap-1 rounded border border-gray-200 bg-white px-1.5 py-0.5 text-[11px] font-medium text-gray-700 hover:bg-gray-50"
      onClick={props.onClick}
    >
      {props.icon && <Icon icon={props.icon} className="h-3 w-3" />}
      {translator.translateText(props.label) || props.label}
    </button>
  );
};

const Note: FunctionComponent<{ children: React.ReactNode }> = (props: {
  children: React.ReactNode;
}): ReactElement => {
  return <p className="text-xs text-gray-500">{props.children}</p>;
};

function shortId(id: string): string {
  return id.length > 8 ? `${id.slice(0, 8)}…` : id;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/*
 * The spans of a trace and how many failed, as one phrase: "ok", or
 * "error in 2 of 7 spans".
 */
function describeTraceStatus(
  translator: Translator,
  trace: { hasError: boolean; errorSpanCount: number; spanCount: number },
): string {
  if (!trace.hasError) {
    return translator.translateText("ok") || "ok";
  }

  return translator.translatePlural(
    {
      one: "error in {{errors}} of {{count}} span",
      other: "error in {{errors}} of {{count}} spans",
    },
    trace.spanCount,
    { errors: translator.formatNumber(trace.errorSpanCount) },
  );
}

/* The console method a line without a level was written with: as written. */
const CONSOLE_DEFAULT_LEVEL: string = "log";

/* ---- Per-kind bodies. ---- */

const ConsoleDetail: FunctionComponent<{ signal: ReplaySignal }> = (props: {
  signal: ReplaySignal;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplayConsoleSignalDetail = props.signal
    .detail as ReplayConsoleSignalDetail;

  return (
    <div className="space-y-2">
      <dl>
        <Fact label="Level">{detail.level || CONSOLE_DEFAULT_LEVEL}</Fact>
      </dl>
      <CodeBlock
        code={
          detail.message ||
          translator.translateText("(empty message)") ||
          "(empty message)"
        }
        language="plaintext"
        maxHeight="12rem"
      />
    </div>
  );
};

const BackendForRequest: FunctionComponent<{
  traceId: string;
  signals: Array<ReplaySignal>;
  spanSlot: ReplayBackendSignalsSlot | null | undefined;
  onLoadBackend: ((kind: ReplayBackendSignalKind) => void) | undefined;
  onSelectSignal: (signalId: string) => void;
}> = (props: {
  traceId: string;
  signals: Array<ReplaySignal>;
  spanSlot: ReplayBackendSignalsSlot | null | undefined;
  onLoadBackend: ((kind: ReplayBackendSignalKind) => void) | undefined;
  onSelectSignal: (signalId: string) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const traceSignal: ReplaySignal | undefined = useMemo(() => {
    return indexTraceSignalsByTraceId(props.signals).get(props.traceId);
  }, [props.signals, props.traceId]);

  const errorLogs: Array<ReplaySignal> = useMemo(() => {
    return findErrorLogsForTrace(props.signals, props.traceId);
  }, [props.signals, props.traceId]);

  const status: ReplayBackendSignalsSlot["status"] | "unknown" =
    props.spanSlot?.status || "unknown";

  let body: ReactElement;

  if (traceSignal) {
    const trace: ReplaySpanSignalDetail =
      traceSignal.detail as ReplaySpanSignalDetail;

    body = (
      <dl data-testid="rail-backend-block">
        <Fact label="Root span" mono={true}>
          {trace.rootName}
        </Fact>
        {trace.serviceName && <Fact label="Service">{trace.serviceName}</Fact>}
        <Fact label="Duration">
          {formatSignalDuration(trace.durationMs, translator)}
        </Fact>
        <Fact label="Status">{describeTraceStatus(translator, trace)}</Fact>
        <Fact label="Spans">
          {translator.formatNumber(trace.spanCount)}
          <button
            type="button"
            className="ms-2 text-indigo-600 hover:underline"
            onClick={(): void => {
              props.onSelectSignal(traceSignal.id);
            }}
          >
            {translator.translateText("open the waterfall")}
          </button>
        </Fact>
        {errorLogs.length > 0 && (
          <Fact label="Error logs">
            <ul className="space-y-0.5">
              {errorLogs.slice(0, 5).map((log: ReplaySignal): ReactElement => {
                return (
                  <li key={log.id}>
                    <button
                      type="button"
                      className="truncate text-start text-rose-700 hover:underline"
                      title={log.title}
                      onClick={(): void => {
                        props.onSelectSignal(log.id);
                      }}
                    >
                      {/*
                       * The time in the reader's digits (#7318), left to
                       * right; the log's own words set apart from it, so a
                       * line that starts with a figure ("200 OK") is never
                       * read as one number with the time on a page read
                       * from the right.
                       */}
                      <span dir="ltr">
                        {formatReplayOffsetInLanguage(
                          log.offsetMs,
                          translator.language,
                        )}
                      </span>{" "}
                      <bdi>{log.title}</bdi>
                    </button>
                  </li>
                );
              })}
              {errorLogs.length > 5 && (
                <li className="text-gray-500">
                  {translator.translatePlural(
                    {
                      one: "and {{count}} more on this trace",
                      other: "and {{count}} more on this trace",
                    },
                    errorLogs.length - 5,
                  )}
                </li>
              )}
            </ul>
          </Fact>
        )}
      </dl>
    );
  } else if (status === "idle" || status === "unknown") {
    body = (
      <div className="flex items-center gap-2">
        <Note>
          {translator.translateText("Backend traces are not loaded yet.")}
        </Note>
        {props.onLoadBackend && (
          <ActionButton
            label="Load backend traces"
            testId="rail-load-traces"
            onClick={(): void => {
              props.onLoadBackend?.("span");
            }}
          />
        )}
      </div>
    );
  } else if (status === "loading") {
    body = (
      <Note>
        {translator.translateText("Loading backend traces for this session.")}
      </Note>
    );
  } else if (status === "locked") {
    body = (
      <Note>
        {props.spanSlot?.lockedPermission
          ? translator.translateTemplate(
              'Backend traces are locked: your role lacks "{{permission}}".',
              { permission: props.spanSlot.lockedPermission },
            )
          : translator.translateText("Backend traces are locked.")}
      </Note>
    );
  } else if (status === "error") {
    body = (
      <Note>
        {props.spanSlot?.errorMessage ||
          translator.translateText("Backend traces did not load.")}
      </Note>
    );
  } else if (props.spanSlot?.isTruncated) {
    /*
     * The fetch left rows out (the row cap, or more traces than one read
     * names), so the likeliest reason is that this trace was never asked
     * for - say that before pointing at propagation or export.
     */
    body = (
      <Note>
        {props.spanSlot.isTraceIdSetCapped
          ? translator.translateTemplate(
              "No span in the loaded traces carries trace {{trace}}. This session has more traces than one fetch names, so this may be one of the traces whose rows were not fetched. If it is not, the backend either did not receive the traceparent or has not exported the span yet.",
              { trace: shortId(props.traceId) },
            )
          : translator.translatePlural(
              {
                one: "No span in the loaded traces carries trace {{trace}}. Only the first {{count}} span was fetched, so this trace's spans may be among the rows left out. If it is not, the backend either did not receive the traceparent or has not exported the span yet.",
                other:
                  "No span in the loaded traces carries trace {{trace}}. Only the first {{count}} spans were fetched, so this trace's spans may be among the rows left out. If it is not, the backend either did not receive the traceparent or has not exported the span yet.",
              },
              props.spanSlot.rowCount ?? 0,
              { trace: shortId(props.traceId) },
            )}
      </Note>
    );
  } else {
    body = (
      <Note>
        {translator.translateTemplate(
          "No span in the loaded traces carries trace {{trace}}; the backend either did not receive the traceparent or has not exported the span yet.",
          { trace: shortId(props.traceId) },
        )}
      </Note>
    );
  }

  return (
    <div className="rounded border border-gray-200 bg-gray-50 p-2">
      <div className="mb-1 text-xs font-semibold text-gray-700">
        {translator.translateText("Backend for this request")}
      </div>
      {body}
    </div>
  );
};

/*
 * How much a request moved, both ways, as one phrase: "4.1 KB response,
 * 120 B request". A size the browser did not measure says so.
 */
function describeRequestBytes(
  translator: Translator,
  detail: ReplayNetworkSignalDetail,
): string {
  const hasResponse: boolean = isFiniteNumber(detail.responseBytes);
  const hasRequest: boolean = isFiniteNumber(detail.requestBytes);
  const response: string = hasResponse
    ? formatSignalBytes(detail.responseBytes as number, translator)
    : "";
  const request: string = hasRequest
    ? formatSignalBytes(detail.requestBytes as number, translator)
    : "";

  if (hasResponse && hasRequest) {
    return translator.translateTemplate(
      "{{response}} response, {{request}} request",
      { response: response, request: request },
    );
  }

  if (hasResponse) {
    return translator.translateTemplate("{{response}} response", {
      response: response,
    });
  }

  if (hasRequest) {
    return translator.translateTemplate(
      "response size not measured, {{request}} request",
      { request: request },
    );
  }

  return (
    translator.translateText("response size not measured") ||
    "response size not measured"
  );
}

const NetworkDetail: FunctionComponent<{
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  links: ReplayRailLinks;
  spanSlot: ReplayBackendSignalsSlot | null | undefined;
  onLoadBackend: ((kind: ReplayBackendSignalKind) => void) | undefined;
  onSelectSignal: (signalId: string) => void;
}> = (props: {
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  links: ReplayRailLinks;
  spanSlot: ReplayBackendSignalsSlot | null | undefined;
  onLoadBackend: ((kind: ReplayBackendSignalKind) => void) | undefined;
  onSelectSignal: (signalId: string) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplayNetworkSignalDetail = props.signal
    .detail as ReplayNetworkSignalDetail;

  /*
   * The cap marker is not a request: it carries no method, url or timing,
   * and rendering the request facts for it printed a row of blanks.
   */
  if (detail.isCapMarker) {
    return (
      <Note>
        {translator.translateTemplate(
          "The recorder records at most {{count}} requests per session. It reached that here, so requests after this moment are missing from the Network tab - the page kept making them.",
          { count: translator.formatNumber(REPLAY_NETWORK_CAPTURE_CAP) },
        )}
      </Note>
    );
  }

  /*
   * The timing bar: full width is the slow threshold (1s), so a 220ms
   * request reads as a fifth of the bar and anything past 1s fills it.
   */
  const barPercent: number | null = isFiniteNumber(detail.durationMs)
    ? Math.min(
        100,
        Math.max(2, (detail.durationMs / REPLAY_SLOW_REQUEST_MS) * 100),
      )
    : null;
  /* Cancelled is neither green (it never finished) nor red (nothing failed). */
  const barClass: string = detail.aborted
    ? "bg-gray-400"
    : detail.isSlow
      ? "bg-orange-400"
      : props.signal.severity === "error"
        ? "bg-rose-400"
        : props.signal.severity === "warn"
          ? "bg-amber-400"
          : "bg-emerald-400";

  return (
    <div className="space-y-2">
      <dl>
        <Fact label="Request" mono={true}>
          {detail.method}{" "}
          {detail.origin && (
            <span className="text-gray-500">{detail.origin}</span>
          )}
          <span className="text-gray-900">{detail.path || detail.url}</span>
        </Fact>
        <Fact label="Status">
          {detail.aborted
            ? translator.translateText(
                "cancelled by the page before a response (AbortController, or navigating away) - not a failure",
              )
            : detail.failedBeforeResponse
              ? translator.translateText(
                  "failed before a response (offline, DNS or blocked by CORS)",
                )
              : translator.translateTemplate("HTTP {{status}}", {
                  status: String(detail.status),
                })}
        </Fact>
        <Fact label="Timing">
          {barPercent !== null && isFiniteNumber(detail.durationMs) ? (
            <div className="flex items-center gap-2">
              <div
                className="h-1.5 w-32 overflow-hidden rounded bg-gray-200"
                aria-hidden="true"
              >
                <div
                  className={`h-full ${barClass}`}
                  style={{ width: `${barPercent}%` }}
                />
              </div>
              <span>
                {detail.isSlow
                  ? translator.translateTemplate("{{duration}} (slow)", {
                      duration: formatSignalDuration(
                        detail.durationMs,
                        translator,
                      ),
                    })
                  : formatSignalDuration(detail.durationMs, translator)}
              </span>
            </div>
          ) : (
            translator.translateText("not measured")
          )}
        </Fact>
        <Fact label="Bytes">{describeRequestBytes(translator, detail)}</Fact>
        {detail.initiator && <Fact label="Initiator">{detail.initiator}</Fact>}
        {detail.traceId && (
          <Fact label="Trace" mono={true}>
            {detail.traceId}
          </Fact>
        )}
      </dl>

      <Note>
        {translator.translateText("Bodies and headers are never recorded.")}
      </Note>

      {detail.traceId && (
        <div className="flex flex-wrap gap-1.5">
          <LinkOut
            route={props.links.traceView(detail.traceId)}
            label="Open trace"
            testId="rail-link-trace"
          />
        </div>
      )}

      {detail.traceId && (
        <BackendForRequest
          traceId={detail.traceId}
          signals={props.signals}
          spanSlot={props.spanSlot}
          onLoadBackend={props.onLoadBackend}
          onSelectSignal={props.onSelectSignal}
        />
      )}
    </div>
  );
};

const NavigationDetail: FunctionComponent<{
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  onSelectSignal: (signalId: string) => void;
}> = (props: {
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  onSelectSignal: (signalId: string) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplayNavigationSignalDetail = props.signal
    .detail as ReplayNavigationSignalDetail;

  /*
   * The vitals for THIS page: performance rows between this navigation
   * and the next one, joined by time because the recorder reports a
   * vital once the page settles, not at the moment of the route change.
   */
  const vitals: Array<ReplaySignal> = useMemo(() => {
    const nextNavigation: ReplaySignal | undefined = props.signals.find(
      (candidate: ReplaySignal): boolean => {
        return (
          candidate.kind === "navigation" &&
          candidate.offsetMs > props.signal.offsetMs
        );
      },
    );
    const endMs: number = nextNavigation
      ? nextNavigation.offsetMs
      : Number.POSITIVE_INFINITY;

    return props.signals.filter((candidate: ReplaySignal): boolean => {
      return (
        candidate.kind === "performance" &&
        candidate.offsetMs >= props.signal.offsetMs &&
        candidate.offsetMs < endMs
      );
    });
  }, [props.signals, props.signal]);

  /*
   * A CLS or INP reported again when it changed (issue #5181): the later
   * report is the page's value, so an earlier one says it was updated.
   */
  const updatedVitalIds: Set<string> = useMemo(() => {
    const ids: Set<string> = new Set<string>();

    for (const vital of vitals) {
      if (findVitalReports(props.signals, vital).later) {
        ids.add(vital.id);
      }
    }

    return ids;
  }, [props.signals, vitals]);

  /* "history push": the History API call's own name, as written. */
  const kindLabel: string =
    detail.kind === "full-load"
      ? translator.translateText("full page load") || "full page load"
      : detail.kind === "popstate"
        ? translator.translateText("back / forward") || "back / forward"
        : detail.kind === "hashchange"
          ? translator.translateText("hash change") || "hash change"
          : translator.translateTemplate("history {{kind}}", {
              kind: detail.kind,
            });

  /*
   * "From" and "To" are a message's sender and recipient in most of the
   * languages a label is translated into (差出人 / 宛先, От / Кому): the
   * labels name the pages instead.
   */
  return (
    <dl>
      {detail.from && (
        <Fact label="Previous page" mono={true}>
          {detail.from}
        </Fact>
      )}
      <Fact label="Page" mono={true}>
        {detail.to}
      </Fact>
      <Fact label="Kind">{kindLabel}</Fact>
      {isFiniteNumber(detail.viewportWidth) &&
        isFiniteNumber(detail.viewportHeight) && (
          <Fact label="Viewport">
            {detail.viewportWidth}x{detail.viewportHeight}
          </Fact>
        )}
      <Fact label="Vitals">
        {vitals.length === 0 ? (
          translator.translateText("none reported for this page yet")
        ) : (
          <ul className="space-y-0.5">
            {vitals.map((vital: ReplaySignal): ReactElement => {
              return (
                <li key={vital.id}>
                  <button
                    type="button"
                    className="text-start hover:underline"
                    onClick={(): void => {
                      props.onSelectSignal(vital.id);
                    }}
                  >
                    {vital.title}
                    {vital.subtitle ? ` ${vital.subtitle}` : ""}
                    {updatedVitalIds.has(vital.id) && (
                      <span className="text-gray-500">
                        <InlineSeparator />
                        {translator.translateText("updated later")}
                      </span>
                    )}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </Fact>
    </dl>
  );
};

/*
 * One of the application's own signals and what set it off: "checkout
 * failed (click)". The signal's name is the application's own.
 */
function describeOwnSignal(
  translator: Translator,
  name: string,
  trigger: SessionReplayCustomSignalTrigger,
): string {
  return translator.translateTemplate("{{name}} ({{trigger}})", {
    name: name,
    trigger: translatableTerm(CUSTOM_SIGNAL_TRIGGER_SUBTITLES[trigger], {
      inSentence: true,
    }),
  });
}

/* A frustration the recorder detected, in words: "rage click, 5 clicks". */
function describeFrustrationKind(
  translator: Translator,
  frustration: ReplayFrustrationSignalDetail,
): string {
  switch (frustration.kind) {
    case "rage-click":
      return isFiniteNumber(frustration.clickCount)
        ? translator.translatePlural(
            {
              one: "rage click, {{count}} click",
              other: "rage click, {{count}} clicks",
            },
            frustration.clickCount,
          )
        : translator.translateText("rage click") || "rage click";
    case "dead-click":
      return (
        translator.translateText("dead click: nothing changed after it") ||
        "dead click: nothing changed after it"
      );
    case "error-click":
      return (
        translator.translateText("error click: an error followed it") ||
        "error click: an error followed it"
      );
    case "refresh-rage":
      return isFiniteNumber(frustration.reloadCount)
        ? translator.translatePlural(
            {
              one: "refresh rage, {{count}} reload",
              other: "refresh rage, {{count}} reloads",
            },
            frustration.reloadCount,
          )
        : translator.translateText("refresh rage") || "refresh rage";
    default:
      // A kind this Dashboard does not know yet: its wire value, as written.
      return frustration.kind;
  }
}

const InteractionDetail: FunctionComponent<{
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  onSelectSignal: (signalId: string) => void;
  onShowOnStage: ((x: number, y: number) => void) | undefined;
}> = (props: {
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  onSelectSignal: (signalId: string) => void;
  onShowOnStage: ((x: number, y: number) => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const isFrustration: boolean = props.signal.kind === "frustration";
  const interaction: ReplayInteractionSignalDetail = props.signal
    .detail as ReplayInteractionSignalDetail;
  const frustration: ReplayFrustrationSignalDetail = props.signal
    .detail as ReplayFrustrationSignalDetail;
  const x: number | null = isFiniteNumber(props.signal.detail["x"])
    ? (props.signal.detail["x"] as number)
    : null;
  const y: number | null = isFiniteNumber(props.signal.detail["y"])
    ? (props.signal.detail["y"] as number)
    : null;

  const errorAfter: ReplaySignal | null = useMemo(() => {
    return findErrorAfterInteraction(props.signals, props.signal);
  }, [props.signals, props.signal]);

  return (
    <div className="space-y-2">
      <dl>
        {isFrustration && frustration.customSignalName && (
          <Fact label="Signal">
            {frustration.customSignalTrigger
              ? describeOwnSignal(
                  translator,
                  frustration.customSignalName,
                  frustration.customSignalTrigger,
                )
              : frustration.customSignalName}
          </Fact>
        )}
        {/* As a marker's detail says what it counted as (OwnSignalMarkerDetail). */}
        {isFrustration && frustration.customSignalName && (
          <Fact label="Counts as">
            {translator.translateText("frustration")}
          </Fact>
        )}
        {isFrustration && !frustration.customSignalName && (
          <Fact label="Signal">
            {describeFrustrationKind(translator, frustration)}
          </Fact>
        )}
        {!isFrustration && interaction.selector && (
          <Fact label="Selector" mono={true}>
            {interaction.selector}
          </Fact>
        )}
        {!isFrustration && interaction.text && (
          <Fact label="Text">{interaction.text}</Fact>
        )}
        {x !== null && y !== null && (
          <Fact label="Position">
            {x}, {y}
          </Fact>
        )}
        {errorAfter && (
          <Fact label="Then">
            <button
              type="button"
              className="text-start text-rose-700 hover:underline"
              data-testid="rail-error-after-click"
              onClick={(): void => {
                props.onSelectSignal(errorAfter.id);
              }}
            >
              {translator.translateTemplate(
                "error {{duration}} after this click: {{title}}",
                {
                  duration: formatSignalDuration(
                    errorAfter.offsetMs - props.signal.offsetMs,
                    translator,
                  ),
                  title: errorAfter.title,
                },
              )}
            </button>
          </Fact>
        )}
      </dl>

      {/*
       * A remark on the whole click, not a fact with a label: "Note" as a
       * label is a memo in most languages (Notiz, メモ, Заметка).
       */}
      {!isFrustration && interaction.isCoordinateOnly && (
        <Note>
          {translator.translateText(
            "This recording predates click labels; only the coordinates were captured.",
          )}
        </Note>
      )}

      {props.onShowOnStage && x !== null && y !== null && (
        <ActionButton
          label="Show on stage"
          testId="rail-show-on-stage"
          icon={IconProp.CursorArrowRays}
          onClick={(): void => {
            props.onShowOnStage?.(x, y);
          }}
        />
      )}
    </div>
  );
};

/*
 * Another report of the same view's CLS or INP, as a row of the rail:
 * "CLS 0.35 poor at 1:04.2" selects it, as a navigation's vitals do.
 */
const VitalReportLink: FunctionComponent<{
  report: ReplaySignal;
  testId: string;
  onSelectSignal: (signalId: string) => void;
}> = (props: {
  report: ReplaySignal;
  testId: string;
  onSelectSignal: (signalId: string) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <button
      type="button"
      className="text-start text-indigo-700 hover:underline"
      data-testid={props.testId}
      onClick={(): void => {
        props.onSelectSignal(props.report.id);
      }}
    >
      {translator.translateTemplate("{{title}} at {{time}}", {
        title: props.report.title,
        time: formatReplayOffsetPreciseInLanguage(
          props.report.offsetMs,
          translator.language,
        ),
      })}
    </button>
  );
};

const PerformanceDetail: FunctionComponent<{
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  onSelectSignal: (signalId: string) => void;
}> = (props: {
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  onSelectSignal: (signalId: string) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplayPerformanceSignalDetail = props.signal
    .detail as ReplayPerformanceSignalDetail;

  /*
   * CLS and INP are reported again when they changed after the visitor
   * came back to the tab, so one view can have two rows: each names the
   * other, the later one being the view's value (issue #5181).
   */
  const reports: ReplayVitalReports = useMemo(() => {
    return findVitalReports(props.signals, props.signal);
  }, [props.signals, props.signal]);

  return (
    <dl>
      {/* Never the raw enum: "long-task" is a wire value, not a word. */}
      <Fact label="Measure">
        {formatPerformanceMeasure(detail, translator)}
      </Fact>
      {isFiniteNumber(detail.value) && (
        <Fact label="Value">
          {detail.metric === "CLS"
            ? writeReplayMeasureInLanguage(
                String(detail.value),
                translator.language,
              )
            : formatSignalDuration(detail.value, translator)}
        </Fact>
      )}
      {isFiniteNumber(detail.durationMs) && (
        <Fact label="Duration">
          {formatSignalDuration(detail.durationMs, translator)}
        </Fact>
      )}
      {isFiniteNumber(detail.budgetMs) && (
        <Fact label="Budget">
          {translator.translateTemplate(
            detail.isOverBudget
              ? "{{duration}} (over)"
              : "{{duration}} (within)",
            { duration: formatSignalDuration(detail.budgetMs, translator) },
          )}
        </Fact>
      )}
      {detail.rating && (
        <Fact label="Rating">
          {formatVitalRating(detail.rating, translator)}
        </Fact>
      )}
      {/*
       * Whole labels: "Earlier" alone reads as a plural in Spanish
       * (Anteriores) and "Updated" as a date's label in Arabic.
       */}
      {reports.earlier && (
        <Fact label="Earlier report">
          <VitalReportLink
            report={reports.earlier}
            testId="rail-vital-earlier"
            onSelectSignal={props.onSelectSignal}
          />
        </Fact>
      )}
      {reports.later && (
        <Fact label="Later report">
          <VitalReportLink
            report={reports.later}
            testId="rail-vital-updated"
            onSelectSignal={props.onSelectSignal}
          />
        </Fact>
      )}
      {detail.url && (
        <Fact label="URL" mono={true}>
          {detail.url}
        </Fact>
      )}
      {/*
       * The kind of page view the vital describes, when that says
       * something (see showsVitalView). A prerendered page is measured
       * from when the visitor opened it, which is why its FCP can read
       * 68 ms when its navigation began seconds before (issue #5181).
       * Labelled "Navigation": "View" is a verb in most languages
       * (Anzeigen, Voir, عرض).
       */}
      {showsVitalView(detail) && (
        <Fact label="Navigation">
          {translator.translateText(
            detail.navigationType === "soft"
              ? "Route change (single-page app)"
              : detail.navigationType === "prerender"
                ? "Prerendered page load (measured from when it was opened)"
                : detail.navigationType === "back-forward-cache"
                  ? "Restored from back/forward cache"
                  : "Page load",
          )}
        </Fact>
      )}
      {detail.interactionType && (
        <Fact label="Input">
          {translator.translateText(
            detail.interactionType === "keyboard" ? "Keyboard" : "Pointer",
          )}
        </Fact>
      )}
      {detail.interactionTarget && (
        <Fact label="Element" mono={true}>
          {detail.interactionTarget}
        </Fact>
      )}
      {/*
       * Where the time went, in the order it was spent. Each part named
       * whole, as Input delay is: "Processing" alone is a busy state
       * (Wird verarbeitet, 処理中) and "Presentation" a slide deck.
       */}
      {isFiniteNumber(detail.inputDelayMs) && (
        <Fact label="Input delay">
          {formatSignalDuration(detail.inputDelayMs, translator)}
        </Fact>
      )}
      {isFiniteNumber(detail.processingDurationMs) && (
        <Fact label="Processing time">
          {formatSignalDuration(detail.processingDurationMs, translator)}
        </Fact>
      )}
      {isFiniteNumber(detail.presentationDelayMs) && (
        <Fact label="Presentation delay">
          {formatSignalDuration(detail.presentationDelayMs, translator)}
        </Fact>
      )}
    </dl>
  );
};

/*
 * The error kinds in words. "resource" and "unhandledrejection" are wire
 * values; the detail used to print whichever one it did not recognise.
 */
const CLIENT_ERROR_KIND_COPY: Record<
  ReplayClientErrorSignalDetail["kind"],
  string
> = {
  error: translationKey("uncaught error"),
  unhandledrejection: translationKey("unhandled promise rejection"),
  resource: translationKey("resource failed to load"),
  unknown: translationKey("error"),
};

const ErrorDetail: FunctionComponent<{
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  links: ReplayRailLinks;
  onSelectSignal: (signalId: string) => void;
}> = (props: {
  signal: ReplaySignal;
  signals: Array<ReplaySignal>;
  links: ReplayRailLinks;
  onSelectSignal: (signalId: string) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const isClient: boolean = props.signal.kind === "client-error";
  const client: ReplayClientErrorSignalDetail = props.signal
    .detail as ReplayClientErrorSignalDetail;
  const server: ReplayServerErrorSignalDetail = props.signal
    .detail as ReplayServerErrorSignalDetail;

  const counterpart: ReplaySignal | null = useMemo(() => {
    const index: Map<string, string> = buildErrorCounterpartIndex(
      pairClientAndServerErrors(props.signals),
    );
    const counterpartId: string | undefined = index.get(props.signal.id);

    if (!counterpartId) {
      return null;
    }

    return (
      props.signals.find((candidate: ReplaySignal): boolean => {
        return candidate.id === counterpartId;
      }) || null
    );
  }, [props.signals, props.signal.id]);

  /*
   * A client error has no fingerprint of its own; when the server saw the
   * same failure, its group is the right place to send the viewer.
   */
  const fingerprint: string | null = isClient
    ? counterpart
      ? (counterpart.detail as ReplayServerErrorSignalDetail).fingerprint
      : null
    : server.fingerprint;
  const traceId: string | null = props.signal.links.traceId || null;
  const stack: string | null = isClient ? client.stack : server.stackTrace;

  return (
    <div className="space-y-2">
      <dl>
        {isClient && client.kind && !client.isCapMarker && (
          <Fact label="Kind">
            {translator.translateText(CLIENT_ERROR_KIND_COPY[client.kind])}
          </Fact>
        )}
        {isClient && client.isCapMarker && (
          <Fact label="Kind">
            {translator.translateText("recorder notice")}
          </Fact>
        )}
        {!isClient && server.exceptionType && (
          <Fact label="Type" mono={true}>
            {server.exceptionType}
          </Fact>
        )}
        <Fact label="Message">
          {isClient ? client.message : server.message}
        </Fact>
        {isClient && client.kind === "resource" && client.tagName && (
          <Fact label="Element" mono={true}>
            &lt;{client.tagName}&gt;
          </Fact>
        )}
        {isClient && client.isRepeat && (
          <Fact label="Repeats">
            {client.occurrences !== null
              ? translator.translatePlural(
                  {
                    one: "seen {{count}} time so far this session",
                    other: "seen {{count}} times so far this session",
                  },
                  client.occurrences,
                )
              : translator.translateText(
                  "seen again after its first occurrence",
                )}
          </Fact>
        )}
        {/*
         * "File", not "Location": app.js:12:5 is a place in the code, and
         * "Location" is a site in most languages (Standort, Ubicación).
         */}
        {isClient && client.location && (
          <Fact label="File" mono={true}>
            {client.location}
          </Fact>
        )}
        {isClient && !client.location && client.source && (
          <Fact label="Source" mono={true}>
            {client.source}
          </Fact>
        )}
        {!isClient && server.serviceName && (
          <Fact label="Service">{server.serviceName}</Fact>
        )}
        {!isClient && server.spanName && (
          <Fact label="Span" mono={true}>
            {server.spanName}
          </Fact>
        )}
        {counterpart && (
          <Fact label="Also">
            <button
              type="button"
              className="text-start text-indigo-700 hover:underline"
              data-testid="rail-error-counterpart"
              onClick={(): void => {
                props.onSelectSignal(counterpart.id);
              }}
            >
              {translator.translateTemplate(
                isClient
                  ? "also reported server-side at {{time}}"
                  : "also seen in the browser at {{time}}",
                {
                  time: formatReplayOffsetPreciseInLanguage(
                    counterpart.offsetMs,
                    translator.language,
                  ),
                },
              )}
            </button>
          </Fact>
        )}
      </dl>

      {isClient && client.isCapMarker ? (
        <Note>
          {translator.translateText(
            "The recorder stopped recording new errors at its per-session cap; errors after this point are missing from this tab, and this row marks where that happened.",
          )}
        </Note>
      ) : stack ? (
        <CodeBlock code={stack} language="plaintext" maxHeight="14rem" />
      ) : (
        <Note>
          {translator.translateText(
            !isClient
              ? "No stack trace was reported with this exception."
              : client.kind === "resource"
                ? "A failed resource load has no stack: the element and its URL are all the browser reports. It is not counted as an error, so Next error steps past it."
                : "No stack trace reached the recorder for this error (cross-origin scripts hide theirs).",
          )}
        </Note>
      )}

      <div className="flex flex-wrap gap-1.5">
        {fingerprint && (
          <LinkOut
            route={props.links.exceptionGroup(fingerprint)}
            label="Open exception group"
            testId="rail-link-exception-group"
          />
        )}
        {traceId && (
          <LinkOut
            route={props.links.traceView(traceId)}
            label="Open trace"
            testId="rail-link-trace"
          />
        )}
      </div>
    </div>
  );
};

const LogDetail: FunctionComponent<{
  signal: ReplaySignal;
  links: ReplayRailLinks;
  onFilterLogsByTrace: ((traceId: string) => void) | undefined;
}> = (props: {
  signal: ReplaySignal;
  links: ReplayRailLinks;
  onFilterLogsByTrace: ((traceId: string) => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplayLogSignalDetail = props.signal
    .detail as ReplayLogSignalDetail;

  return (
    <div className="space-y-2">
      <CodeBlock
        code={
          detail.body ||
          translator.translateText("(empty log line)") ||
          "(empty log line)"
        }
        language="plaintext"
        maxHeight="12rem"
      />
      <dl>
        {detail.level && <Fact label="Level">{detail.level}</Fact>}
        {detail.serviceName && (
          <Fact label="Service">{detail.serviceName}</Fact>
        )}
        {detail.traceId && (
          <Fact label="Trace" mono={true}>
            {detail.traceId}
          </Fact>
        )}
        {detail.spanId && (
          <Fact label="Span" mono={true}>
            {detail.spanId}
          </Fact>
        )}
      </dl>
      <div className="flex flex-wrap gap-1.5">
        <LinkOut
          route={props.links.logsAtMoment(props.signal.offsetMs)}
          label="Open in Logs explorer at this moment"
          testId="rail-link-logs-at-moment"
        />
        {detail.traceId && (
          <LinkOut
            route={props.links.traceView(detail.traceId)}
            label="Open trace"
            testId="rail-link-trace"
          />
        )}
        {detail.traceId && detail.spanId && (
          <LinkOut
            route={props.links.spanView(detail.traceId, detail.spanId)}
            label="Open span"
            testId="rail-link-span"
          />
        )}
        {detail.traceId && props.onFilterLogsByTrace && (
          <ActionButton
            label="Logs for this trace"
            testId="rail-logs-for-trace"
            onClick={(): void => {
              props.onFilterLogsByTrace?.(detail.traceId as string);
            }}
          />
        )}
      </div>
    </div>
  );
};

const TraceDetail: FunctionComponent<{
  signal: ReplaySignal;
  links: ReplayRailLinks;
  onSeek: (offsetMs: number) => void;
  onFilterLogsByTrace: ((traceId: string) => void) | undefined;
}> = (props: {
  signal: ReplaySignal;
  links: ReplayRailLinks;
  onSeek: (offsetMs: number) => void;
  onFilterLogsByTrace: ((traceId: string) => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplaySpanSignalDetail = props.signal
    .detail as ReplaySpanSignalDetail;
  const totalMs: number = Math.max(
    1,
    detail.durationMs,
    ...detail.spans.map((span: ReplayTraceWaterfallSpan): number => {
      return span.startOffsetMs + span.durationMs;
    }),
  );

  return (
    <div className="space-y-2">
      <dl>
        {detail.serviceName && (
          <Fact label="Service">{detail.serviceName}</Fact>
        )}
        <Fact label="Duration">
          {formatSignalDuration(detail.durationMs, translator)}
        </Fact>
        <Fact label="Status">{describeTraceStatus(translator, detail)}</Fact>
        <Fact label="Trace" mono={true}>
          {detail.traceId}
        </Fact>
      </dl>

      <div
        className="space-y-px"
        role="list"
        aria-label={translator.translateText("Trace waterfall")}
        data-testid="rail-waterfall"
      >
        {detail.spans.map((span: ReplayTraceWaterfallSpan): ReactElement => {
          const leftPercent: number = Math.min(
            99,
            Math.max(0, (span.startOffsetMs / totalMs) * 100),
          );
          const widthPercent: number = Math.max(
            1,
            Math.min(100 - leftPercent, (span.durationMs / totalMs) * 100),
          );

          return (
            <div
              key={span.spanId}
              role="listitem"
              data-testid="rail-waterfall-span"
              data-depth={span.depth}
              className="flex items-center gap-2 rounded hover:bg-gray-50"
              style={{ paddingInlineStart: `${span.depth * 10}px` }}
            >
              <button
                type="button"
                className={`min-w-0 flex-1 truncate text-start font-mono text-xs ${
                  span.hasError ? "text-rose-700" : "text-gray-700"
                }`}
                title={translator.translateTemplate("Seek to {{time}}", {
                  time: formatReplayOffsetPreciseInLanguage(
                    span.sessionOffsetMs,
                    translator.language,
                  ),
                })}
                aria-label={translator.translateTemplate(
                  "Seek to span {{name}} at {{time}}",
                  {
                    name: span.name,
                    time: formatReplayOffsetPreciseInLanguage(
                      span.sessionOffsetMs,
                      translator.language,
                    ),
                  },
                )}
                onClick={(): void => {
                  props.onSeek(span.sessionOffsetMs);
                }}
              >
                {span.name}
                {span.serviceName ? (
                  <span className="text-gray-500"> {span.serviceName}</span>
                ) : null}
              </button>
              <div
                className="relative h-1.5 w-24 shrink-0 rounded bg-gray-100"
                aria-hidden="true"
              >
                <div
                  className={`absolute top-0 h-full rounded ${
                    span.hasError ? "bg-rose-400" : "bg-indigo-400"
                  }`}
                  style={{ left: `${leftPercent}%`, width: `${widthPercent}%` }}
                />
              </div>
              <span className="w-12 shrink-0 text-end font-mono text-xs text-gray-500">
                {formatSignalDuration(span.durationMs, translator)}
              </span>
              {/*
               * "Open span", not "open": alone the word is a status in
               * most languages (offen, 未解決, مفتوحة).
               */}
              <LinkOut
                route={props.links.spanView(detail.traceId, span.spanId)}
                label="Open span"
              />
            </div>
          );
        })}
      </div>

      {detail.isWaterfallTruncated && (
        <Note>
          {translator.translateTemplate(
            "Showing the first {{shown}} of {{total}} spans; open the trace for the rest.",
            {
              shown: translator.formatNumber(detail.spans.length),
              total: translator.formatNumber(detail.spanCount),
            },
          )}
        </Note>
      )}

      <div className="flex flex-wrap gap-1.5">
        <LinkOut
          route={props.links.traceView(detail.traceId)}
          label="Open trace"
          testId="rail-link-trace"
        />
        {props.onFilterLogsByTrace && (
          <ActionButton
            label="Logs for this trace"
            testId="rail-logs-for-trace"
            onClick={(): void => {
              props.onFilterLogsByTrace?.(detail.traceId);
            }}
          />
        )}
      </div>
    </div>
  );
};

/*
 * One of the application's own signals that only marked the moment (issue
 * #6443): which signal it was and what set it off, as a frustrating one
 * says it, that it did not count as frustration, and where a click
 * signal's click was. It carries no properties - the recorder sends the
 * signal's name, never what it matched - so it never says "Properties:
 * none" as a track() event with none would.
 */
const OwnSignalMarkerDetail: FunctionComponent<{
  detail: ReplayCustomSignalDetail;
  trigger: SessionReplayCustomSignalTrigger;
  onShowOnStage: ((x: number, y: number) => void) | undefined;
}> = (props: {
  detail: ReplayCustomSignalDetail;
  trigger: SessionReplayCustomSignalTrigger;
  onShowOnStage: ((x: number, y: number) => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const x: number | null = isFiniteNumber(props.detail.x)
    ? props.detail.x
    : null;
  const y: number | null = isFiniteNumber(props.detail.y)
    ? props.detail.y
    : null;

  return (
    <div className="space-y-2">
      <dl>
        <Fact label="Signal">
          {describeOwnSignal(translator, props.detail.name, props.trigger)}
        </Fact>
        <Fact label="Counts as">
          {translator.translateText("a marker, not frustration")}
        </Fact>
        {x !== null && y !== null && (
          <Fact label="Position">
            {x}, {y}
          </Fact>
        )}
      </dl>

      {props.onShowOnStage && x !== null && y !== null && (
        <ActionButton
          label="Show on stage"
          testId="rail-show-on-stage"
          icon={IconProp.CursorArrowRays}
          onClick={(): void => {
            props.onShowOnStage?.(x, y);
          }}
        />
      )}
    </div>
  );
};

const CustomDetail: FunctionComponent<{
  signal: ReplaySignal;
  onShowOnStage: ((x: number, y: number) => void) | undefined;
}> = (props: {
  signal: ReplaySignal;
  onShowOnStage: ((x: number, y: number) => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplayCustomSignalDetail = props.signal
    .detail as ReplayCustomSignalDetail;
  const keys: Array<string> = Object.keys(detail.properties || {});

  if (detail.customSignalTrigger) {
    return (
      <OwnSignalMarkerDetail
        detail={detail}
        trigger={detail.customSignalTrigger}
        onShowOnStage={props.onShowOnStage}
      />
    );
  }

  return (
    <div className="space-y-2">
      <dl>
        <Fact label="Event" mono={true}>
          {detail.name}
        </Fact>
        {keys.length === 0 ? (
          <Fact label="Properties">{translator.translateText("none")}</Fact>
        ) : (
          keys.map((key: string): ReactElement => {
            return (
              <Fact key={key} label={key} mono={true} isLabelAsWritten={true}>
                {detail.properties[key]}
              </Fact>
            );
          })
        )}
      </dl>
      {/* A remark under the properties, not a fact labelled "Note" (a memo). */}
      {detail.propertyCount > keys.length && (
        <Note>
          {translator.translatePlural(
            {
              one: "{{count}} more property was not captured (per-event cap).",
              other:
                "{{count}} more properties were not captured (per-event cap).",
            },
            detail.propertyCount - keys.length,
          )}
        </Note>
      )}
    </div>
  );
};

const MarkerDetail: FunctionComponent<{ signal: ReplaySignal }> = (props: {
  signal: ReplaySignal;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const detail: ReplayMarkerSignalDetail = props.signal
    .detail as ReplayMarkerSignalDetail;

  switch (detail.markerKind) {
    case "visibility":
      return (
        <Note>
          {translator.translateText(
            detail.visibilityState === "hidden"
              ? "The tab went hidden; nothing is drawn while it is in the background."
              : detail.visibilityState === "visible"
                ? "The tab went visible; nothing is drawn while it is in the background."
                : "The tab went to another state; nothing is drawn while it is in the background.",
          )}
        </Note>
      );
    case "identify":
      return (
        <Note>
          {translator.translateText(
            detail.hasTraits
              ? "The page identified its user here with traits; see Details for the label."
              : "The page identified its user here; see Details for the label.",
          )}
        </Note>
      );
    case "tags":
      return (
        <dl>
          {Object.keys(detail.tags || {}).map((key: string): ReactElement => {
            return (
              <Fact key={key} label={key} mono={true} isLabelAsWritten={true}>
                {(detail.tags as Record<string, string>)[key]}
              </Fact>
            );
          })}
        </dl>
      );
    case "click-dropped":
      return (
        <Note>
          {typeof detail.droppedCount === "number"
            ? translator.translatePlural(
                {
                  one: "{{count}} click in this chunk was not labelled: the per-chunk click cap was reached.",
                  other:
                    "{{count}} clicks in this chunk were not labelled: the per-chunk click cap was reached.",
                },
                detail.droppedCount,
              )
            : translator.translateText(
                "Some clicks in this chunk were not labelled: the per-chunk click cap was reached.",
              )}
        </Note>
      );
    case "custom-dropped":
      return (
        <Note>
          {typeof detail.droppedCount === "number"
            ? translator.translatePlural(
                {
                  one: "{{count}} custom event in this chunk was dropped: the per-chunk cap was reached.",
                  other:
                    "{{count}} custom events in this chunk were dropped: the per-chunk cap was reached.",
                },
                detail.droppedCount,
              )
            : translator.translateText(
                "Some custom events in this chunk were dropped: the per-chunk cap was reached.",
              )}
        </Note>
      );
    case "idle-pause":
      /*
       * The page's own pause (#7498): it paused recording and resumed it,
       * and somebody may have used it all along, on a part not recorded.
       */
      if (detail.pauseReason === "page") {
        return detail.idlePauseEdge === "resumed" ? (
          <Note>
            {typeof detail.pausedForMs === "number"
              ? translator.translateTemplate(
                  "The page resumed recording here after {{duration}}, on a fresh snapshot of the page. Nothing was recorded during the pause, so playback skips it.",
                  { duration: replayDurationValue(detail.pausedForMs) },
                )
              : translator.translateText(
                  "The page resumed recording here, on a fresh snapshot of the page. Nothing was recorded during the pause, so playback skips it.",
                )}
          </Note>
        ) : (
          <Note>
            {translator.translateText(
              "The page paused recording here. Nothing is recorded until the page resumes it, whatever the visitor does meanwhile.",
            )}
          </Note>
        );
      }

      return detail.idlePauseEdge === "resumed" ? (
        <Note>
          {typeof detail.pausedForMs === "number"
            ? translator.translateTemplate(
                "Input came back after {{duration}} and the recorder started again here, on a fresh snapshot of the page. Nothing was recorded during the pause, so playback skips it.",
                { duration: replayDurationValue(detail.pausedForMs) },
              )
            : translator.translateText(
                "Input came back and the recorder started again here, on a fresh snapshot of the page. Nothing was recorded during the pause, so playback skips it.",
              )}
        </Note>
      ) : (
        <Note>
          {typeof detail.idleForMs === "number"
            ? translator.translateTemplate(
                "Nobody touched the page for {{duration}}, so the recorder stopped capturing here. Nothing the page did on its own is recorded until the next input.",
                { duration: replayDurationValue(detail.idleForMs) },
              )
            : translator.translateText(
                "Nobody touched the page, so the recorder stopped capturing here. Nothing the page did on its own is recorded until the next input.",
              )}
        </Note>
      );
    default:
      return <Note>{props.signal.title}</Note>;
  }
};

/* ---- The detail shell. ---- */

/*
 * The line above a detail: when it happened on the session clock (and on
 * the wall clock), how its time was placed when the server stamped it, and
 * how often it repeated.
 */
function describeDetailMoment(
  translator: Translator,
  input: {
    signal: ReplaySignal;
    wallClock: string | null;
    repeat: { count: number; lastOffsetMs: number } | null | undefined;
  },
): string {
  const at: string = translator.translateTemplate("at {{time}}", {
    time: formatReplayOffsetPreciseInLanguage(
      input.signal.offsetMs,
      translator.language,
    ),
  });
  const parts: Array<string> = [
    input.wallClock ? `${at} (${input.wallClock})` : at,
  ];

  if (input.signal.alignment === "unanchored") {
    parts.push(
      translator.translateText("server-stamped, unanchored") ||
        "server-stamped, unanchored",
    );
  } else if (input.signal.alignment === "anchored") {
    parts.push(
      translator.translateText("anchored to the recording via traces") ||
        "anchored to the recording via traces",
    );
  }

  if (input.repeat && input.repeat.count > 1) {
    parts.push(
      translator.translatePlural(
        {
          one: "repeated {{count}} time until {{time}}",
          other: "repeated {{count}} times until {{time}}",
        },
        input.repeat.count,
        {
          time: formatReplayOffsetInLanguage(
            input.repeat.lastOffsetMs,
            translator.language,
          ),
        },
      ),
    );
  }

  return parts.join(getInlineSeparator(translator.language));
}

const ReplayRailDetail: FunctionComponent<ReplayRailDetailProps> = (
  props: ReplayRailDetailProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const signal: ReplaySignal = props.signal;
  // In the reader's digits, as the header's wall clock is (#7318).
  const wallClock: string | null = formatReplayWallClockInLanguage(
    props.startTimeUnixMs,
    signal.offsetMs,
    translator.language,
  );

  let body: ReactElement;

  switch (signal.kind) {
    case "console":
      body = <ConsoleDetail signal={signal} />;
      break;
    case "network":
      body = (
        <NetworkDetail
          signal={signal}
          signals={props.signals}
          links={props.links}
          spanSlot={props.spanSlot}
          onLoadBackend={props.onLoadBackend}
          onSelectSignal={props.onSelectSignal}
        />
      );
      break;
    case "navigation":
      body = (
        <NavigationDetail
          signal={signal}
          signals={props.signals}
          onSelectSignal={props.onSelectSignal}
        />
      );
      break;
    case "interaction":
    case "frustration":
      body = (
        <InteractionDetail
          signal={signal}
          signals={props.signals}
          onSelectSignal={props.onSelectSignal}
          onShowOnStage={props.onShowOnStage}
        />
      );
      break;
    case "performance":
      body = (
        <PerformanceDetail
          signal={signal}
          signals={props.signals}
          onSelectSignal={props.onSelectSignal}
        />
      );
      break;
    case "client-error":
    case "server-error":
      body = (
        <ErrorDetail
          signal={signal}
          signals={props.signals}
          links={props.links}
          onSelectSignal={props.onSelectSignal}
        />
      );
      break;
    case "log":
      body = (
        <LogDetail
          signal={signal}
          links={props.links}
          onFilterLogsByTrace={props.onFilterLogsByTrace}
        />
      );
      break;
    case "span":
      body = (
        <TraceDetail
          signal={signal}
          links={props.links}
          onSeek={props.onSeek}
          onFilterLogsByTrace={props.onFilterLogsByTrace}
        />
      );
      break;
    case "custom":
      body = (
        <CustomDetail signal={signal} onShowOnStage={props.onShowOnStage} />
      );
      break;
    default:
      body = <MarkerDetail signal={signal} />;
      break;
  }

  return (
    <div data-testid="rail-detail" data-signal-kind={signal.kind}>
      <div className="mb-1.5 flex items-center justify-between gap-2">
        <div data-testid="rail-detail-moment" className="text-xs text-gray-500">
          {describeDetailMoment(translator, {
            signal: signal,
            wallClock: wallClock,
            repeat: props.repeat,
          })}
        </div>
        <button
          type="button"
          className="rounded p-0.5 text-gray-400 hover:bg-gray-100 hover:text-gray-700"
          aria-label={translator.translateText("Close detail")}
          onClick={props.onClose}
        >
          <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
        </button>
      </div>
      {body}
    </div>
  );
};

export default ReplayRailDetail;
