import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { ResolvedStackFrame } from "Common/Types/Telemetry/SourceMap";
import Card from "Common/UI/Components/Card/Card";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import {
  applyResolvedFrames,
  countResolvedFrames,
  FrameDisplayLocation,
  getFrameDisplayLocation,
  parseFramesJson,
} from "../../Utils/SourceMapFrames";
import {
  formatFrameLocation,
  formatResolvedStackTrace,
  getFramePackageName,
  getRawStackTraceExcerpt,
  getStackTraceCrashPoint,
  getStackTraceHeadline,
  orderFramesInnermostFirst,
  parseRawStackTraceLines,
  RawStackTraceExcerpt,
  RawStackTraceLine,
  StackTraceCallerFrame,
  StackTraceCrashPoint,
} from "../../Utils/StackTracePresentation";
import AppLink from "../AppLink/AppLink";
import StackFrameLocation from "./StackFrameLocation";
import { SourceSnippetBlock } from "./StackFrameViewer";

/*
 * WHERE IT HAPPENED, ON THE EXCEPTION'S OVERVIEW.
 *
 * The line the exception was most likely raised from - the first frame of
 * the application's own code, its original location when a source map
 * resolved it, and the source around it when the map carried it - and the
 * call chain leading into it. What a person opening an exception reads first,
 * without leaving the Overview; the link under it opens every frame.
 *
 * A trace without structured frames shows a highlighted excerpt of its first
 * lines (the last ones of a Python traceback, which prints the crash point
 * last). An exception without a stack trace shows nothing: the Stack Trace
 * page says why.
 */

// The frames of the application that called the crash point, shown by default.
export const CRASH_POINT_MAX_CALLERS: number = 3;

// The lines of a trace without structured frames, shown as they are.
export const CRASH_POINT_RAW_LINE_COUNT: number = 8;

export const EXCEPTION_CRASH_POINT_TEST_IDS: {
  card: string;
  loading: string;
  frame: string;
  function: string;
  location: string;
  crashBadge: string;
  mappedBadge: string;
  originBadge: string;
  copyLocation: string;
  copyStackTrace: string;
  callers: string;
  caller: string;
  callerFunction: string;
  callerLocation: string;
  toggleCallers: string;
  raw: string;
  stackTraceLink: string;
  summary: string;
} = {
  card: "exception-crash-point",
  loading: "exception-crash-point-loading",
  frame: "exception-crash-point-frame",
  function: "exception-crash-point-function",
  location: "exception-crash-point-location",
  crashBadge: "exception-crash-point-badge-crash",
  mappedBadge: "exception-crash-point-badge-mapped",
  originBadge: "exception-crash-point-badge-origin",
  copyLocation: "exception-crash-point-copy-location",
  copyStackTrace: "exception-crash-point-copy-stack-trace",
  callers: "exception-crash-point-callers",
  caller: "exception-crash-point-caller",
  callerFunction: "exception-crash-point-caller-function",
  callerLocation: "exception-crash-point-caller-location",
  toggleCallers: "exception-crash-point-toggle-callers",
  raw: "exception-crash-point-raw",
  stackTraceLink: "exception-crash-point-stack-trace-link",
  summary: "exception-crash-point-summary",
};

export interface ComponentProps {
  // The exception's stack trace. Without one the card is not drawn.
  stackTrace?: string | undefined;
  // The latest occurrence's structured frames (its parsedFrames JSON).
  parsedFrames?: string | undefined;
  // The same frames resolved through the release's source maps, if any.
  resolvedFrames?: Array<ResolvedStackFrame> | undefined;
  // The latest occurrence (and its source maps) is still being read.
  isLoading: boolean;
  // The exception's Stack Trace page.
  stackTraceRoute: Route;
}

const ANONYMOUS_FUNCTION: string = "<anonymous>";

const ExceptionCrashPoint: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showAllCallers, setShowAllCallers] = useState<boolean>(false);

  const frames: Array<ResolvedStackFrame> = useMemo(() => {
    return orderFramesInnermostFirst(
      applyResolvedFrames(
        parseFramesJson(props.parsedFrames),
        props.resolvedFrames,
      ),
      props.stackTrace,
    );
  }, [props.parsedFrames, props.resolvedFrames, props.stackTrace]);

  const crashPoint: StackTraceCrashPoint | null = useMemo(() => {
    return getStackTraceCrashPoint(frames, CRASH_POINT_MAX_CALLERS);
  }, [frames]);

  const resolvedFrameCount: number = useMemo((): number => {
    return countResolvedFrames(frames);
  }, [frames]);

  const headline: string | null = useMemo(() => {
    return getStackTraceHeadline(props.stackTrace);
  }, [props.stackTrace]);

  const copyableStackTrace: string = useMemo((): string => {
    if (!props.stackTrace) {
      return "";
    }

    if (resolvedFrameCount === 0) {
      return props.stackTrace;
    }

    return formatResolvedStackTrace({ headline, frames });
  }, [props.stackTrace, resolvedFrameCount, headline, frames]);

  const rawExcerpt: RawStackTraceExcerpt | null = useMemo(() => {
    if (!props.stackTrace || crashPoint) {
      return null;
    }

    return getRawStackTraceExcerpt(
      props.stackTrace,
      CRASH_POINT_RAW_LINE_COUNT,
    );
  }, [props.stackTrace, crashPoint]);

  const rawExcerptLines: Array<RawStackTraceLine> = useMemo(() => {
    if (!rawExcerpt) {
      return [];
    }

    return parseRawStackTraceLines(rawExcerpt.lines.join("\n"));
  }, [rawExcerpt]);

  if (!props.stackTrace) {
    return <></>;
  }

  const summaryText: string = props.isLoading
    ? ""
    : crashPoint
      ? [
          translator.translatePlural(
            { one: "{{count}} frame", other: "{{count}} frames" },
            crashPoint.frameCount,
          ),
          translator.translatePlural(
            {
              one: "{{count}} in your code",
              other: "{{count}} in your code",
            },
            crashPoint.appFrameCount,
          ),
        ].join(" · ")
      : rawExcerpt && rawExcerpt.hiddenLineCount > 0
        ? translator.translatePlural(
            {
              one: "{{count}} more line",
              other: "{{count}} more lines",
            },
            rawExcerpt.hiddenLineCount,
          )
        : "";

  const headerRight: ReactElement | undefined = props.isLoading ? undefined : (
    <div className="flex flex-wrap items-center gap-2">
      {summaryText ? (
        <Pill
          text={summaryText}
          isUserContent={true}
          tone={PillTone.Neutral}
          isDotHidden={true}
          size={PillSize.Normal}
          dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.summary}
        />
      ) : (
        <></>
      )}
      <CopyTextButton
        textToBeCopied={copyableStackTrace}
        size="sm"
        variant="soft"
        label="Copy stack trace"
        title={
          resolvedFrameCount > 0
            ? "Copy the source-mapped stack trace"
            : "Copy the raw stack trace"
        }
        dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.copyStackTrace}
      />
    </div>
  );

  const footer: ReactElement = (
    <div className="mt-4 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      <AppLink
        to={props.stackTraceRoute}
        className="inline-flex items-center gap-1.5 rounded-lg border border-gray-200 bg-white px-3 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-indigo-50/50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.stackTraceLink}
      >
        <Icon icon={IconProp.Code} className="h-3.5 w-3.5 text-indigo-600" />
        <span>{translator.translateText("View full stack trace")}</span>
        <Icon
          icon={IconProp.ChevronRight}
          className="h-3.5 w-3.5 text-gray-500"
        />
      </AppLink>
    </div>
  );

  const renderBody: () => ReactElement = (): ReactElement => {
    if (props.isLoading) {
      return (
        <div
          className="flex min-h-24 items-center justify-center"
          data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.loading}
        >
          <TableSkeleton rows={3} hasHeader={false} />
        </div>
      );
    }

    if (!crashPoint) {
      return (
        <div>
          <div className="overflow-hidden rounded-xl bg-gray-900 ring-1 ring-gray-800">
            <pre
              dir="ltr"
              className="overflow-x-auto whitespace-pre px-4 py-3.5 font-mono text-xs leading-6 text-gray-200"
              data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.raw}
            >
              {rawExcerptLines.map(
                (line: RawStackTraceLine, index: number): ReactElement => {
                  const suffixNewline: string =
                    index < rawExcerptLines.length - 1 ? "\n" : "";

                  if (line.kind === "message") {
                    return (
                      <React.Fragment key={line.lineNumber}>
                        <span className="font-medium text-red-300">
                          {line.text}
                        </span>
                        {suffixNewline}
                      </React.Fragment>
                    );
                  }

                  if (line.kind === "frame") {
                    return (
                      <React.Fragment key={line.lineNumber}>
                        <span className="text-gray-500">{line.prefix}</span>
                        <span className="text-gray-100">
                          {line.functionName}
                        </span>
                        <span className="text-gray-400">{line.separator}</span>
                        <span className="text-sky-300">{line.location}</span>
                        <span className="text-gray-400">{line.suffix}</span>
                        {suffixNewline}
                      </React.Fragment>
                    );
                  }

                  return (
                    <React.Fragment key={line.lineNumber}>
                      <span className="text-gray-300">{line.text}</span>
                      {suffixNewline}
                    </React.Fragment>
                  );
                },
              )}
            </pre>
          </div>
          {footer}
        </div>
      );
    }

    const location: FrameDisplayLocation = getFrameDisplayLocation(
      crashPoint.frame,
    );
    const fullLocation: string = formatFrameLocation(location, {
      shorten: false,
    });
    const isCopyableCrashLocation: boolean =
      Boolean(fullLocation) && fullLocation !== ANONYMOUS_FUNCTION;
    const crashPackageName: string | null = crashPoint.isInApp
      ? null
      : getFramePackageName(crashPoint.frame.fileName);

    const visibleCallers: Array<StackTraceCallerFrame> = showAllCallers
      ? [...crashPoint.callers, ...crashPoint.extraCallers]
      : crashPoint.callers;
    const hasExtraCallers: boolean = crashPoint.extraCallers.length > 0;

    return (
      <div>
        <div className="overflow-hidden rounded-xl border border-gray-200/80 bg-white">
          {/* Culprit / crash point hero row */}
          <div
            className="relative border-l-[3px] border-l-red-500 bg-red-50/50 px-4 py-3.5 sm:px-5 sm:py-4"
            data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.frame}
            data-in-app={crashPoint.isInApp ? "true" : "false"}
            data-frame-index={crashPoint.originalIndex}
          >
            <div className="flex items-start gap-3 sm:gap-3.5">
              <div
                className="mt-0.5 flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-lg bg-red-100 text-red-700 ring-1 ring-inset ring-red-200"
                aria-hidden="true"
              >
                <Icon icon={IconProp.Error} className="h-4 w-4" />
              </div>

              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-x-2 gap-y-1.5">
                  <bdi
                    dir="ltr"
                    className="min-w-0 break-all font-mono text-[15px] font-semibold leading-6 text-red-900"
                    data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.function}
                  >
                    {location.functionName || ANONYMOUS_FUNCTION}
                  </bdi>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Pill
                      text={
                        crashPoint.isInApp ? "Crash point" : "Innermost frame"
                      }
                      tone={PillTone.Danger}
                      isDotHidden={true}
                      size={PillSize.Small}
                      dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.crashBadge}
                    />
                    {crashPoint.frame.resolved ? (
                      <Pill
                        text="Source mapped"
                        tone={PillTone.Info}
                        isDotHidden={true}
                        size={PillSize.Small}
                        dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.mappedBadge}
                      />
                    ) : (
                      <></>
                    )}
                    <Pill
                      text={
                        crashPoint.isInApp
                          ? "In app"
                          : crashPackageName || "Library"
                      }
                      isUserContent={
                        !crashPoint.isInApp && Boolean(crashPackageName)
                      }
                      tone={
                        crashPoint.isInApp ? PillTone.Success : PillTone.Neutral
                      }
                      isDotHidden={true}
                      size={PillSize.Small}
                      dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.originBadge}
                    />
                  </div>
                </div>

                {fullLocation ? (
                  <div className="mt-1.5 flex min-w-0 items-start gap-1.5">
                    <Icon
                      icon={IconProp.Document}
                      className="mt-[3px] h-3.5 w-3.5 flex-shrink-0 text-red-600/70"
                    />
                    <StackFrameLocation
                      location={location}
                      shorten={true}
                      variant="crash"
                      className="min-w-0 break-all text-xs leading-5 sm:truncate"
                      dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.location}
                    />
                  </div>
                ) : (
                  <></>
                )}
              </div>

              {isCopyableCrashLocation ? (
                <div className="flex flex-shrink-0 items-center">
                  <CopyTextButton
                    textToBeCopied={fullLocation}
                    iconOnly={true}
                    size="xs"
                    variant="ghost"
                    title="Copy file location"
                    dataTestId={EXCEPTION_CRASH_POINT_TEST_IDS.copyLocation}
                    className="border-red-200 bg-white/80 text-red-700 hover:bg-white hover:text-red-900"
                  />
                </div>
              ) : (
                <></>
              )}
            </div>
          </div>

          {/* Original source context when source maps carried it */}
          {crashPoint.frame.sourceCodeSnippet ? (
            <div className="border-t border-gray-200/80 bg-gray-50/50 p-4 sm:px-5">
              <SourceSnippetBlock
                snippet={crashPoint.frame.sourceCodeSnippet}
                fileName={location.fileName}
              />
            </div>
          ) : (
            <></>
          )}

          {/* Call chain leading into the culprit frame */}
          {visibleCallers.length > 0 ? (
            <section
              className="border-t border-gray-200/80"
              data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.callers}
            >
              <div className="flex items-center justify-between gap-2 border-b border-gray-100 bg-gray-50/70 px-4 py-2 sm:px-5">
                <h3 className="text-[11px] font-semibold uppercase tracking-wider text-gray-500">
                  {translator.translateText("Called from")}
                </h3>
              </div>

              <ol className="divide-y divide-gray-100">
                {visibleCallers.map(
                  (
                    caller: StackTraceCallerFrame,
                    index: number,
                  ): ReactElement => {
                    const callerLocation: FrameDisplayLocation =
                      getFrameDisplayLocation(caller.frame);
                    const callerFullLocation: string = formatFrameLocation(
                      callerLocation,
                      { shorten: false },
                    );
                    const isCopyableCallerLocation: boolean =
                      Boolean(callerFullLocation) &&
                      callerFullLocation !== ANONYMOUS_FUNCTION;
                    const callerPackageName: string | null = caller.frame.inApp
                      ? null
                      : getFramePackageName(caller.frame.fileName);
                    const isLastRow: boolean =
                      index === visibleCallers.length - 1;

                    return (
                      <li
                        key={caller.originalIndex}
                        className="group relative flex items-center gap-3 px-4 py-2.5 transition-colors hover:bg-gray-50/80 sm:gap-3.5 sm:px-5"
                        data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.caller}
                        data-frame-index={caller.originalIndex}
                      >
                        {/* Continuous vertical call-chain rail and frame index */}
                        <div className="relative -my-2.5 flex w-7 flex-shrink-0 items-center justify-center self-stretch py-2.5">
                          <span
                            aria-hidden="true"
                            className="pointer-events-none absolute top-0 h-1/2 w-px bg-gray-200"
                          />
                          {!isLastRow || hasExtraCallers ? (
                            <span
                              aria-hidden="true"
                              className="pointer-events-none absolute bottom-0 h-1/2 w-px bg-gray-200"
                            />
                          ) : (
                            <></>
                          )}
                          <span
                            className="relative z-10 flex h-6 min-w-7 items-center justify-center rounded-md bg-gray-100 px-1 font-mono text-[11px] font-semibold tabular-nums text-gray-600 ring-1 ring-inset ring-gray-200"
                            title={translator.translateTemplate(
                              "Frame {{number}}",
                              {
                                number: translator.formatNumber(
                                  caller.originalIndex,
                                ),
                              },
                            )}
                          >
                            #{translator.formatNumber(caller.originalIndex)}
                          </span>
                        </div>

                        {/* Aligned function name and structured file location */}
                        <div className="grid min-w-0 flex-1 grid-cols-1 items-baseline gap-x-6 gap-y-0.5 md:grid-cols-[minmax(12rem,22rem)_minmax(0,1fr)]">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <bdi
                              dir="ltr"
                              className="min-w-0 truncate font-mono text-[13px] font-medium text-gray-900"
                              title={
                                callerLocation.functionName ||
                                ANONYMOUS_FUNCTION
                              }
                              data-testid={
                                EXCEPTION_CRASH_POINT_TEST_IDS.callerFunction
                              }
                            >
                              {callerLocation.functionName ||
                                ANONYMOUS_FUNCTION}
                            </bdi>
                            {!crashPoint.isInApp && callerPackageName ? (
                              <Pill
                                text={callerPackageName}
                                isUserContent={true}
                                tone={PillTone.Neutral}
                                isDotHidden={true}
                                size={PillSize.Small}
                                className="flex-shrink-0"
                              />
                            ) : (
                              <></>
                            )}
                          </div>

                          {callerFullLocation ? (
                            <div className="min-w-0">
                              <StackFrameLocation
                                location={callerLocation}
                                shorten={true}
                                variant={
                                  caller.frame.inApp ? "default" : "muted"
                                }
                                className="block min-w-0 break-all text-xs leading-5 md:truncate"
                                dataTestId={
                                  EXCEPTION_CRASH_POINT_TEST_IDS.callerLocation
                                }
                              />
                            </div>
                          ) : (
                            <></>
                          )}
                        </div>

                        {/* Secondary status and one-click copy location */}
                        <div className="flex flex-shrink-0 items-center gap-1.5">
                          {caller.frame.resolved ? (
                            <Pill
                              text="Source mapped"
                              tone={PillTone.Info}
                              isDotHidden={true}
                              size={PillSize.Small}
                              className="max-sm:hidden sm:inline-flex"
                            />
                          ) : (
                            <></>
                          )}
                          {isCopyableCallerLocation ? (
                            <CopyTextButton
                              textToBeCopied={callerFullLocation}
                              iconOnly={true}
                              size="xs"
                              variant="ghost"
                              title="Copy file location"
                              className="text-gray-500 hover:text-gray-800"
                            />
                          ) : (
                            <></>
                          )}
                        </div>
                      </li>
                    );
                  },
                )}
              </ol>

              {hasExtraCallers ? (
                <div className="border-t border-gray-100 bg-gray-50/40 px-4 py-2 sm:px-5">
                  <button
                    type="button"
                    aria-expanded={showAllCallers}
                    data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.toggleCallers}
                    onClick={(): void => {
                      setShowAllCallers(!showAllCallers);
                    }}
                    className="inline-flex items-center gap-3 rounded text-xs font-medium text-indigo-600 transition-colors hover:text-indigo-500 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 sm:gap-3.5"
                  >
                    <span className="flex w-7 items-center justify-center">
                      <Icon
                        icon={
                          showAllCallers
                            ? IconProp.ChevronUp
                            : IconProp.ChevronDown
                        }
                        className="h-3.5 w-3.5"
                      />
                    </span>
                    <span>
                      {showAllCallers
                        ? translator.translateText("Show less")
                        : translator.translateTemplate(
                            "Show more ({{left}} left)",
                            {
                              left: translator.formatNumber(
                                crashPoint.extraCallers.length,
                              ),
                            },
                          )}
                    </span>
                  </button>
                </div>
              ) : (
                <></>
              )}
            </section>
          ) : (
            <></>
          )}
        </div>

        {footer}
      </div>
    );
  };

  return (
    <Card
      title="Where it happened"
      description={
        props.isLoading
          ? undefined
          : !crashPoint
            ? "Structured frames were not recorded for the latest occurrence."
            : crashPoint.isInApp
              ? "The first frame in your own code: the most likely place the error was raised."
              : "No frame is in your own code, so this is the innermost frame of the stack trace."
      }
      rightElement={headerRight}
    >
      <div data-testid={EXCEPTION_CRASH_POINT_TEST_IDS.card}>
        {renderBody()}
      </div>
    </Card>
  );
};

export default ExceptionCrashPoint;
