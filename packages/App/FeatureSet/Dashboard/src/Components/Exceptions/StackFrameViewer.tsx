import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import {
  ResolvedStackFrame,
  SourceCodeSnippet,
} from "Common/Types/Telemetry/SourceMap";
import {
  applyResolvedFrames,
  countResolvedFrames,
  getFrameDisplayLocation,
  parseFramesJson,
  FrameDisplayLocation,
} from "../../Utils/SourceMapFrames";
import {
  RawStackTraceLine,
  SourceCodeToken,
  StackTraceDisplayItem,
  StackTraceFrameOrder,
  StackTraceViewMode,
  buildStackTraceDisplayItems,
  formatFrameLocation,
  formatResolvedStackTrace,
  getFramePackageName,
  getStackTraceHeadline,
  getTopAppFrameIndex,
  getVisibleFrameIndexes,
  orderFramesInnermostFirst,
  orderStackTraceDisplayItems,
  parseRawStackTraceLines,
  tokenizeSourceLine,
} from "../../Utils/StackTracePresentation";
import ExceptionSegmentedControl from "./ExceptionSegmentedControl";
import StackFrameLocation from "./StackFrameLocation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";

export interface ComponentProps {
  stackTrace: string;
  /** JSON-stringified Array<MinifiedStackFrame> (the parsedFrames column). */
  parsedFrames?: string;
  /*
   * Output of POST /telemetry/exceptions/resolve-stack-trace for the same
   * frames — present when source maps were uploaded for the exception's
   * (service, release). Frames with resolved: true display their original
   * source location instead of the minified one.
   */
  resolvedFrames?: Array<ResolvedStackFrame> | undefined;
  /*
   * Source maps a frame matched but the resolver skipped for size. Non-zero
   * means some frames stay minified for a reason an operator can fix.
   */
  skippedSourceMapCount?: number | undefined;
  /** Route to Source Maps management, surfaced beside minified stack frames (#11684). */
  sourceMapsRoute?: Route | undefined;
  /** Release string (service.version) associated with this exception occurrence. */
  release?: string | undefined;
}

type StackTraceTab = "frames" | "raw";

// --- Badges ---

interface FrameBadgeProps {
  // English keys, looked up here; a package name is shown as it is.
  label: string;
  className: string;
  title?: string | undefined;
  testId: string;
}

const FrameBadge: FunctionComponent<FrameBadgeProps> = (
  props: FrameBadgeProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <span
      title={translator.translateText(props.title)}
      data-testid={props.testId}
      className={`inline-flex max-w-[12rem] items-center truncate rounded-md px-1.5 py-0.5 text-[11px] font-medium ring-1 ring-inset ${props.className}`}
    >
      {translator.translateText(props.label)}
    </span>
  );
};

// --- Original source snippet ---

export interface SourceSnippetProps {
  snippet: SourceCodeSnippet;
  fileName: string;
}

export const SourceSnippetBlock: FunctionComponent<SourceSnippetProps> = ({
  snippet,
  fileName,
}: SourceSnippetProps): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <div
      className="overflow-hidden rounded-lg bg-gray-900 ring-1 ring-gray-800"
      data-testid="stack-frame-source-snippet"
    >
      <div className="flex items-center gap-2 border-b border-gray-800 px-4 py-1.5">
        <Icon icon={IconProp.Code} className="h-3.5 w-3.5 text-gray-500" />
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-gray-400">
          {fileName || translator.translateText("Original source")}
        </span>
        <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
          {translator.translateText("Original source")}
        </span>
      </div>
      <div className="overflow-x-auto">
        <table className="w-full font-mono text-xs leading-5">
          <tbody>
            {snippet.lines.map((line: string, i: number): ReactElement => {
              const lineNumber: number = snippet.startLine + i;
              const isHighlighted: boolean =
                lineNumber === snippet.highlightLine;
              return (
                <tr
                  key={i}
                  className={isHighlighted ? "bg-red-500/15" : undefined}
                  data-highlighted={isHighlighted ? "true" : undefined}
                >
                  <td
                    className={`w-[1%] select-none whitespace-nowrap border-r py-0.5 pl-4 pr-3 text-right ${
                      isHighlighted
                        ? "border-red-500/60 text-red-300"
                        : "border-gray-800 text-gray-500"
                    }`}
                  >
                    {lineNumber}
                  </td>
                  <td
                    className={`whitespace-pre py-0.5 pl-4 pr-4 ${
                      isHighlighted
                        ? "font-medium text-red-100"
                        : "text-gray-300"
                    }`}
                  >
                    {line
                      ? tokenizeSourceLine(line).map(
                          (
                            token: SourceCodeToken,
                            tokenIndex: number,
                          ): ReactElement => {
                            if (token.kind === "plain") {
                              return (
                                <React.Fragment key={tokenIndex}>
                                  {token.text}
                                </React.Fragment>
                              );
                            }
                            const tokenClassName: string =
                              token.kind === "keyword"
                                ? "font-medium text-indigo-300"
                                : token.kind === "string"
                                  ? "text-emerald-300"
                                  : token.kind === "number"
                                    ? "text-amber-300"
                                    : "italic text-gray-400";
                            return (
                              <span
                                key={tokenIndex}
                                data-token-kind={token.kind}
                                className={tokenClassName}
                              >
                                {token.text}
                              </span>
                            );
                          },
                        )
                      : " "}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
};

// --- Expanded frame detail ---

interface FrameDetailPanelProps {
  frame: ResolvedStackFrame;
  sourceMapsRoute?: Route | undefined;
}

interface FrameDetailRow {
  label: string;
  value: string;
  isMono: boolean;
  copyable: boolean;
}

const FrameDetailPanel: FunctionComponent<FrameDetailPanelProps> = ({
  frame,
  sourceMapsRoute,
}: FrameDetailPanelProps): ReactElement => {
  const translator: Translator = useTranslator();
  const location: FrameDisplayLocation = getFrameDisplayLocation(frame);
  const packageName: string | null = frame.inApp
    ? null
    : getFramePackageName(frame.fileName);

  const rows: Array<FrameDetailRow> = [
    {
      label: "Function",
      value: location.functionName || "<anonymous>",
      isMono: true,
      copyable: Boolean(location.functionName),
    },
    {
      label: "Location",
      value:
        formatFrameLocation(location, { shorten: false }) ||
        (translator.translateText("Unknown") as string),
      isMono: true,
      copyable: Boolean(location.fileName),
    },
  ];

  /*
   * When the frame was source mapped, the rows above show the original
   * location — surface the minified one too so the two can be cross-checked
   * against the raw stack trace.
   */
  if (location.isOriginal) {
    rows.push({
      label: "Minified",
      value: formatFrameLocation(
        {
          functionName: frame.functionName,
          fileName: frame.fileName,
          lineNumber: frame.lineNumber,
          columnNumber: frame.columnNumber,
          isOriginal: false,
        },
        { shorten: false },
      ),
      isMono: true,
      copyable: true,
    });
  }

  rows.push({
    label: "Origin",
    value: frame.inApp
      ? (translator.translateText("Your application code") as string)
      : packageName
        ? translator.translateTemplate("Library code ({{package}})", {
            package: packageName,
          })
        : (translator.translateText("Library or runtime code") as string),
    isMono: false,
    copyable: false,
  });

  return (
    <div
      className="space-y-3 pb-4 pl-4 pr-4 sm:pl-[4.25rem]"
      data-testid="stack-frame-detail"
    >
      <dl className="divide-y divide-gray-100 overflow-hidden rounded-lg bg-white ring-1 ring-inset ring-gray-200">
        {rows.map((row: FrameDetailRow): ReactElement => {
          return (
            <div
              key={row.label}
              className="flex flex-col gap-0.5 px-4 py-2 sm:flex-row sm:items-center sm:gap-4"
            >
              <dt className="text-xs font-medium text-gray-500 sm:w-20 sm:flex-shrink-0">
                {translator.translateText(row.label)}
              </dt>
              <dd className="flex min-w-0 flex-1 items-center gap-2">
                {row.isMono ? (
                  <bdi
                    dir="ltr"
                    className="min-w-0 flex-1 break-all font-mono text-[13px] text-gray-900"
                  >
                    {row.value}
                  </bdi>
                ) : (
                  <span className="min-w-0 flex-1 break-all text-sm text-gray-900">
                    {row.value}
                  </span>
                )}
                {row.copyable && (
                  <CopyTextButton
                    textToBeCopied={row.value}
                    iconOnly={true}
                    size="xs"
                    title={translator.translateTemplate("Copy {{field}}", {
                      field: translatableTerm(row.label, { inSentence: true }),
                    })}
                  />
                )}
              </dd>
            </div>
          );
        })}
      </dl>

      {/* Original source snippet, when the map carried sourcesContent */}
      {frame.sourceCodeSnippet && (
        <SourceSnippetBlock
          snippet={frame.sourceCodeSnippet}
          fileName={location.fileName}
        />
      )}

      {!frame.resolved && sourceMapsRoute && (
        <div className="flex items-center justify-between gap-2 rounded-md border border-indigo-100 bg-indigo-50/50 px-3 py-2 text-xs text-gray-700">
          <span>
            {translator.translateText("This frame is not source mapped yet.")}
          </span>
          <Link
            to={sourceMapsRoute}
            dataTestId="stack-frame-detail-upload-source-map"
            className="inline-flex flex-none items-center gap-1 font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
          >
            <Icon icon={IconProp.Code} className="h-3.5 w-3.5" />
            <span>{translator.translateText("Upload source map")}</span>
          </Link>
        </div>
      )}
    </div>
  );
};

// --- Single frame row ---

interface FrameRowProps {
  frame: ResolvedStackFrame;
  originalIndex: number;
  isExpanded: boolean;
  isTopAppFrame: boolean;
  onToggle: () => void;
  sourceMapsRoute?: Route | undefined;
}

const FrameRow: FunctionComponent<FrameRowProps> = ({
  frame,
  originalIndex,
  isExpanded,
  isTopAppFrame,
  onToggle,
  sourceMapsRoute,
}: FrameRowProps): ReactElement => {
  const translator: Translator = useTranslator();
  const displayLocation: FrameDisplayLocation = getFrameDisplayLocation(frame);
  const location: string = formatFrameLocation(displayLocation, {
    shorten: true,
  });
  const packageName: string | null = frame.inApp
    ? null
    : getFramePackageName(frame.fileName);

  return (
    <li
      className={`border-l-2 ${
        isTopAppFrame
          ? "border-l-red-500 bg-red-50/40"
          : isExpanded
            ? "border-l-indigo-400 bg-gray-50/60"
            : "border-l-transparent"
      }`}
      data-testid="stack-frame"
      data-frame-index={originalIndex}
      data-in-app={frame.inApp ? "true" : "false"}
    >
      <button
        type="button"
        className="group flex w-full items-start gap-3 px-4 py-2.5 text-left hover:bg-gray-50 focus:outline-none focus-visible:bg-gray-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500"
        aria-expanded={isExpanded}
        onClick={onToggle}
      >
        <span
          className={`mt-0.5 flex h-6 w-7 flex-shrink-0 items-center justify-center rounded-md text-xs font-semibold tabular-nums ${
            isTopAppFrame
              ? "bg-red-100 text-red-700"
              : frame.inApp
                ? "bg-indigo-50 text-indigo-700"
                : "bg-gray-100 text-gray-500"
          }`}
        >
          {originalIndex}
        </span>

        <Icon
          icon={isExpanded ? IconProp.ChevronDown : IconProp.ChevronRight}
          className="mt-1.5 h-3.5 w-3.5 flex-shrink-0 text-gray-400 group-hover:text-gray-600"
        />

        <span className="flex min-w-0 flex-1 flex-col gap-1.5 sm:flex-row sm:items-start sm:gap-3">
          <span className="min-w-0 flex-1">
            <bdi
              dir="ltr"
              className={`block truncate font-mono text-sm ${
                isTopAppFrame
                  ? "font-semibold text-red-800"
                  : frame.inApp
                    ? "font-medium text-gray-900"
                    : "text-gray-500"
              }`}
              data-testid="stack-frame-function"
            >
              {displayLocation.functionName || "<anonymous>"}
            </bdi>
            {location && (
              <StackFrameLocation
                location={displayLocation}
                shorten={true}
                variant={
                  isTopAppFrame ? "crash" : frame.inApp ? "default" : "muted"
                }
                className="mt-0.5 block truncate text-xs"
                dataTestId="stack-frame-location"
              />
            )}
          </span>

          <span className="flex flex-shrink-0 flex-wrap items-center gap-1.5 sm:mt-0.5 sm:justify-end">
            {isTopAppFrame && (
              <FrameBadge
                label="Crash point"
                className="bg-red-50 text-red-700 ring-red-600/20"
                title="The first frame in your own code: the most likely place the error was raised."
                testId="stack-frame-badge-crash"
              />
            )}
            {frame.resolved && (
              <FrameBadge
                label="Source mapped"
                className="bg-indigo-50 text-indigo-700 ring-indigo-600/20"
                title="Resolved to original source through an uploaded source map"
                testId="stack-frame-badge-mapped"
              />
            )}
            <FrameBadge
              label={frame.inApp ? "In app" : packageName || "Library"}
              title={
                frame.inApp
                  ? "Your application code"
                  : packageName
                    ? translator.translateTemplate(
                        "Library code from {{package}}",
                        { package: packageName },
                      )
                    : "Library or runtime code"
              }
              className={
                frame.inApp
                  ? "bg-emerald-50 text-emerald-700 ring-emerald-600/20"
                  : "bg-gray-50 text-gray-500 ring-gray-500/20"
              }
              testId="stack-frame-badge-origin"
            />
          </span>
        </span>
      </button>

      {isExpanded && (
        <FrameDetailPanel frame={frame} sourceMapsRoute={sourceMapsRoute} />
      )}
    </li>
  );
};

// --- Collapsed library group ---

interface CollapsedLibGroupRowProps {
  frameCount: number;
  commonPackage: string;
  onExpand: () => void;
}

const CollapsedLibGroupRow: FunctionComponent<CollapsedLibGroupRowProps> = (
  props: CollapsedLibGroupRowProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <li
      className="border-l-2 border-l-transparent bg-gray-50/40"
      data-testid="stack-frame-group"
    >
      <button
        type="button"
        className="group flex w-full items-center gap-3 px-4 py-2 text-left hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500"
        onClick={props.onExpand}
      >
        <span className="flex h-6 w-7 flex-shrink-0 items-center justify-center rounded-md border border-dashed border-gray-300 text-gray-400">
          <Icon icon={IconProp.EllipsisHorizontal} className="h-4 w-4" />
        </span>
        <span className="min-w-0 flex-1 truncate text-xs text-gray-500">
          {props.commonPackage ? (
            <TranslatedSentence
              template={{
                one: "{{count}} library frame hidden in {{package}}",
                other: "{{count}} library frames hidden in {{package}}",
              }}
              count={props.frameCount}
              slots={{
                package: (
                  <span className="font-mono text-gray-600">
                    {props.commonPackage}
                  </span>
                ),
              }}
            />
          ) : (
            translator.translatePlural(
              {
                one: "{{count}} library frame hidden",
                other: "{{count}} library frames hidden",
              },
              props.frameCount,
            )
          )}
        </span>
        <span className="flex-shrink-0 text-xs font-medium text-indigo-600 group-hover:text-indigo-500">
          {translator.translateText("Show")}
        </span>
      </button>
    </li>
  );
};

// --- Raw stack trace ---

interface RawStackTraceProps {
  stackTrace: string;
  wrapLines: boolean;
}

const RawStackTrace: FunctionComponent<RawStackTraceProps> = ({
  stackTrace,
  wrapLines,
}: RawStackTraceProps): ReactElement => {
  const lines: Array<RawStackTraceLine> = useMemo(() => {
    return parseRawStackTraceLines(stackTrace);
  }, [stackTrace]);

  const whitespaceClassName: string = wrapLines
    ? "whitespace-pre-wrap break-all"
    : "whitespace-pre";

  return (
    <div
      className="overflow-hidden rounded-lg bg-gray-900 ring-1 ring-gray-800"
      data-testid="raw-stack-trace"
      data-wrap={wrapLines ? "true" : "false"}
    >
      <div className="max-h-[560px] overflow-auto">
        <table className="w-full font-mono text-xs leading-5">
          <tbody>
            {lines.map((line: RawStackTraceLine): ReactElement => {
              return (
                <tr
                  key={line.lineNumber}
                  className={
                    line.kind === "message"
                      ? "bg-red-500/10"
                      : "hover:bg-white/[0.03]"
                  }
                >
                  <td className="w-[1%] select-none whitespace-nowrap border-r border-gray-800 py-0.5 pl-4 pr-3 align-top text-right text-gray-500">
                    {line.lineNumber}
                  </td>
                  <td className={`py-0.5 pl-4 pr-4 ${whitespaceClassName}`}>
                    {line.kind === "message" && (
                      <span className="font-medium text-red-300">
                        {line.text || " "}
                      </span>
                    )}
                    {line.kind === "frame" && (
                      <>
                        <span className="text-gray-500">{line.prefix}</span>
                        <span className="text-gray-100">
                          {line.functionName}
                        </span>
                        <span className="text-gray-400">{line.separator}</span>
                        <span className="text-sky-300">{line.location}</span>
                        <span className="text-gray-400">{line.suffix}</span>
                      </>
                    )}
                    {line.kind === "other" && (
                      <span className="text-gray-300">{line.text || " "}</span>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
};

// --- Toolbar button ---

interface ToolbarButtonProps {
  // An English key, looked up here.
  label: string;
  icon: IconProp;
  onClick: () => void;
  isPressed?: boolean | undefined;
  testId: string;
}

const ToolbarButton: FunctionComponent<ToolbarButtonProps> = (
  props: ToolbarButtonProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <button
      type="button"
      onClick={props.onClick}
      aria-pressed={props.isPressed}
      data-testid={props.testId}
      className={`inline-flex items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1.5 text-xs font-medium ring-1 ring-inset transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
        props.isPressed
          ? "bg-indigo-50 text-indigo-700 ring-indigo-200"
          : "bg-white text-gray-600 ring-gray-200 hover:bg-gray-50 hover:text-gray-900"
      }`}
    >
      <Icon icon={props.icon} className="h-3.5 w-3.5" />
      {translator.translateText(props.label)}
    </button>
  );
};

// --- Main component ---

const StackFrameViewer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * undefined = the user has not opened or closed a frame yet, so the crash
   * point is open by default. Several frames can be open at once, which is
   * how a caller and its callee get compared.
   */
  const [expandedFrames, setExpandedFrames] = useState<Set<number> | undefined>(
    undefined,
  );
  const [viewMode, setViewMode] = useState<StackTraceViewMode>(
    StackTraceViewMode.Smart,
  );
  const [frameOrder, setFrameOrder] = useState<StackTraceFrameOrder>(
    StackTraceFrameOrder.NewestFirst,
  );
  const [tab, setTab] = useState<StackTraceTab>("frames");
  const [wrapLines, setWrapLines] = useState<boolean>(false);
  const [expandedLibGroups, setExpandedLibGroups] = useState<Set<number>>(
    new Set(),
  );

  /*
   * Parse frames, overlay the source-map resolution result if any, and put
   * the crash point first whatever order the runtime printed them in.
   */
  const frames: Array<ResolvedStackFrame> = useMemo(() => {
    return orderFramesInnermostFirst(
      applyResolvedFrames(
        parseFramesJson(props.parsedFrames),
        props.resolvedFrames,
      ),
      props.stackTrace,
    );
  }, [props.parsedFrames, props.resolvedFrames, props.stackTrace]);

  const appFrameCount: number = useMemo((): number => {
    return frames.filter((frame: ResolvedStackFrame) => {
      return frame.inApp;
    }).length;
  }, [frames]);

  const libFrameCount: number = frames.length - appFrameCount;

  /*
   * The view switch only exists when there is both app and library code to
   * choose between. Otherwise every frame is shown, so a trace made entirely
   * of library frames is not folded away out of reach.
   */
  const canChooseViewMode: boolean = appFrameCount > 0 && libFrameCount > 0;
  const effectiveViewMode: StackTraceViewMode = canChooseViewMode
    ? viewMode
    : StackTraceViewMode.All;

  const resolvedFrameCount: number = useMemo((): number => {
    return countResolvedFrames(frames);
  }, [frames]);

  const topAppFrameIndex: number = useMemo((): number => {
    return getTopAppFrameIndex(frames);
  }, [frames]);

  const displayItems: Array<StackTraceDisplayItem> = useMemo(() => {
    return orderStackTraceDisplayItems(
      buildStackTraceDisplayItems({
        frames,
        viewMode: effectiveViewMode,
        expandedLibGroups,
      }),
      frameOrder,
    );
  }, [frames, effectiveViewMode, expandedLibGroups, frameOrder]);

  const headline: string | null = useMemo(() => {
    return getStackTraceHeadline(props.stackTrace);
  }, [props.stackTrace]);

  const resolvedStackTrace: string = useMemo(() => {
    if (resolvedFrameCount === 0) {
      return props.stackTrace;
    }
    return formatResolvedStackTrace({ headline, frames });
  }, [resolvedFrameCount, props.stackTrace, headline, frames]);

  const openFrames: Set<number> =
    expandedFrames ||
    new Set<number>(topAppFrameIndex >= 0 ? [topAppFrameIndex] : []);

  const visibleFrameIndexes: Array<number> =
    getVisibleFrameIndexes(displayItems);
  const areAllVisibleFramesOpen: boolean =
    visibleFrameIndexes.length > 0 &&
    visibleFrameIndexes.every((index: number) => {
      return openFrames.has(index);
    });

  /*
   * Everything above is a hook; the no-frames branch below is not a return,
   * so frames can go from empty to populated between renders (parsedFrames
   * and resolvedFrames both arrive async) without changing the hook count.
   */
  const hasFrames: boolean = frames.length > 0;
  const activeTab: StackTraceTab = hasFrames ? tab : "raw";
  const lineCount: number = props.stackTrace.split("\n").length;

  // Separate facts, each a phrase of its own, joined with " · ".
  const descriptionParts: Array<string> = hasFrames
    ? [
        translator.translatePlural(
          { one: "{{count}} frame", other: "{{count}} frames" },
          frames.length,
        ),
        translator.translatePlural(
          { one: "{{count}} in your code", other: "{{count}} in your code" },
          appFrameCount,
        ),
      ]
    : [
        translator.translatePlural(
          { one: "{{count}} line", other: "{{count}} lines" },
          lineCount,
        ),
      ];

  if (resolvedFrameCount > 0) {
    descriptionParts.push(
      translator.translatePlural(
        { one: "{{count}} source mapped", other: "{{count}} source mapped" },
        resolvedFrameCount,
      ),
    );
  }

  const crashFrame: ResolvedStackFrame | undefined =
    topAppFrameIndex >= 0 ? frames[topAppFrameIndex] : undefined;
  const crashLocation: FrameDisplayLocation | undefined = crashFrame
    ? getFrameDisplayLocation(crashFrame)
    : undefined;

  const toggleFrame: (index: number) => void = (index: number): void => {
    const next: Set<number> = new Set(openFrames);

    if (next.has(index)) {
      next.delete(index);
    } else {
      next.add(index);
    }

    setExpandedFrames(next);
  };

  return (
    <Card
      title="Stack Trace"
      description={
        hasFrames
          ? descriptionParts.join(" · ")
          : [
              ...descriptionParts,
              translator.translateText(
                "Structured frames were not recorded for the latest occurrence.",
              ),
            ].join(" · ")
      }
      rightElement={
        resolvedFrameCount > 0 ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <CopyTextButton
              textToBeCopied={resolvedStackTrace}
              size="sm"
              variant="soft"
              label="Copy stack trace"
              title="Copy the source-mapped stack trace"
            />
            <CopyTextButton
              textToBeCopied={props.stackTrace}
              size="sm"
              variant="ghost"
              className="text-gray-600 hover:text-gray-900"
              label="Copy raw"
              title="Copy the raw stack trace"
            />
          </div>
        ) : (
          <CopyTextButton
            textToBeCopied={props.stackTrace}
            size="sm"
            variant="soft"
            label="Copy stack trace"
            title="Copy the raw stack trace"
          />
        )
      }
    >
      <div className="space-y-4">
        <div className="flex flex-wrap items-center gap-2">
          {hasFrames && (
            <ExceptionSegmentedControl<StackTraceTab>
              label="Stack trace format"
              testId="stack-trace-tab"
              value={activeTab}
              onChange={setTab}
              options={[
                { value: "frames", label: "Frames" },
                { value: "raw", label: "Raw" },
              ]}
            />
          )}

          {activeTab === "frames" && (
            <div className="flex flex-wrap items-center gap-2 sm:ml-auto">
              {canChooseViewMode && (
                <ExceptionSegmentedControl<StackTraceViewMode>
                  label="Frames to show"
                  testId="stack-trace-view"
                  value={viewMode}
                  onChange={(mode: StackTraceViewMode) => {
                    setViewMode(mode);
                    setExpandedLibGroups(new Set());
                  }}
                  options={[
                    {
                      value: StackTraceViewMode.Smart,
                      label: "Smart",
                      title:
                        "Your code, with consecutive library frames folded",
                    },
                    {
                      value: StackTraceViewMode.AppOnly,
                      label: "App only",
                      hint: String(appFrameCount),
                    },
                    {
                      value: StackTraceViewMode.All,
                      label: "All",
                      hint: String(frames.length),
                    },
                  ]}
                />
              )}
              <ExceptionSegmentedControl<StackTraceFrameOrder>
                label="Frame order"
                testId="stack-trace-order"
                value={frameOrder}
                onChange={setFrameOrder}
                options={[
                  {
                    value: StackTraceFrameOrder.NewestFirst,
                    label: "Newest first",
                    title: "The crash point at the top",
                  },
                  {
                    value: StackTraceFrameOrder.OldestFirst,
                    label: "Oldest first",
                    title: "The entry point at the top",
                  },
                ]}
              />
              <ToolbarButton
                label={areAllVisibleFramesOpen ? "Collapse all" : "Expand all"}
                icon={
                  areAllVisibleFramesOpen ? IconProp.Collapse : IconProp.Expand
                }
                testId="stack-trace-expand-all"
                onClick={() => {
                  setExpandedFrames(
                    areAllVisibleFramesOpen
                      ? new Set()
                      : new Set(visibleFrameIndexes),
                  );
                }}
              />
            </div>
          )}

          {activeTab === "raw" && (
            <div className="sm:ml-auto">
              <ToolbarButton
                label="Wrap lines"
                icon={IconProp.Text}
                isPressed={wrapLines}
                testId="stack-trace-wrap"
                onClick={() => {
                  setWrapLines(!wrapLines);
                }}
              />
            </div>
          )}
        </div>

        {Boolean(props.skippedSourceMapCount) && (
          <div
            className="flex items-start gap-2 rounded-lg bg-amber-50 px-3 py-2 text-xs text-amber-800 ring-1 ring-inset ring-amber-600/20"
            data-testid="stack-trace-source-maps-skipped"
          >
            <Icon
              icon={IconProp.Alert}
              className="mt-0.5 h-3.5 w-3.5 flex-shrink-0"
            />
            <span>
              {translator.translatePlural(
                {
                  one: "{{count}} source map was too large to load, so some frames still show minified locations.",
                  other:
                    "{{count}} source maps were too large to load, so some frames still show minified locations.",
                },
                props.skippedSourceMapCount || 0,
              )}
            </span>
          </div>
        )}

        {hasFrames &&
          resolvedFrameCount < frames.length &&
          props.sourceMapsRoute && (
            <div
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-indigo-100 bg-indigo-50/50 px-3 py-2 text-xs text-gray-700"
              data-testid="stack-trace-upload-source-map-banner"
            >
              <span>
                {props.release
                  ? translator.translateTemplate(
                      "Some stack frames are minified. Upload source maps for release {{release}} to see original source code.",
                      { release: props.release },
                    )
                  : translator.translateText(
                      "Some stack frames are minified. Upload source maps to see original source code.",
                    )}
              </span>
              <Link
                to={props.sourceMapsRoute}
                dataTestId="stack-frame-upload-source-map"
                className="inline-flex flex-none items-center gap-1 font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
              >
                <Icon icon={IconProp.Code} className="h-3.5 w-3.5" />
                <span>{translator.translateText("Upload source map")}</span>
              </Link>
            </div>
          )}

        {activeTab === "frames" && hasFrames && (
          <div className="-mx-5 border-y border-gray-100 md:-mx-6">
            {(headline || crashLocation) && (
              <div
                className="flex items-start gap-3 border-b border-gray-100 border-l-[3px] border-l-red-500 bg-red-50/50 px-4 py-3.5 md:px-6"
                data-testid="stack-trace-crash-point"
              >
                <div
                  className="mt-0.5 flex h-6 w-6 flex-shrink-0 items-center justify-center rounded-md bg-red-100 text-red-700 ring-1 ring-inset ring-red-200"
                  aria-hidden="true"
                >
                  <Icon icon={IconProp.Error} className="h-3.5 w-3.5" />
                </div>
                <div className="min-w-0 flex-1 text-sm">
                  {headline && (
                    <p
                      className="break-words font-mono text-[13px] font-medium text-red-900"
                      data-testid="stack-trace-headline"
                    >
                      <bdi dir="ltr">{headline}</bdi>
                    </p>
                  )}
                  {crashLocation && (
                    <p className="mt-1 min-w-0 break-all text-red-800">
                      <span className="font-medium">
                        {translator.translateText("Most likely crash point:")}{" "}
                      </span>
                      {crashLocation.fileName ? (
                        <TranslatedSentence
                          template="{{function}} in {{file}}"
                          slots={{
                            function: (
                              <bdi
                                dir="ltr"
                                className="font-mono font-semibold"
                              >
                                {crashLocation.functionName || "<anonymous>"}
                              </bdi>
                            ),
                            file: (
                              <StackFrameLocation
                                location={{
                                  ...crashLocation,
                                  columnNumber: undefined,
                                }}
                                shorten={true}
                                variant="crash"
                              />
                            ),
                          }}
                          renderText={(text: string): ReactElement => {
                            return <span className="text-red-600">{text}</span>;
                          }}
                        />
                      ) : (
                        <bdi dir="ltr" className="font-mono font-semibold">
                          {crashLocation.functionName || "<anonymous>"}
                        </bdi>
                      )}
                    </p>
                  )}
                  {!crashLocation && (
                    <p className="mt-1 text-red-800">
                      {translator.translateText(
                        "No frame was identified as your own code; every frame below is library or runtime code.",
                      )}
                    </p>
                  )}
                </div>
                {crashLocation?.fileName &&
                  crashLocation.fileName !== "<anonymous>" && (
                    <CopyTextButton
                      textToBeCopied={formatFrameLocation(crashLocation, {
                        shorten: false,
                      })}
                      iconOnly={true}
                      size="xs"
                      variant="ghost"
                      title="Copy file location"
                      className="flex-shrink-0 border-red-200 bg-white/80 text-red-700 hover:bg-white hover:text-red-900"
                    />
                  )}
              </div>
            )}

            <ol
              className="divide-y divide-gray-100"
              aria-label={translator.translateText("Stack frames")}
            >
              {displayItems.map(
                (
                  item: StackTraceDisplayItem,
                  displayIndex: number,
                ): ReactElement => {
                  if (item.kind === "collapsed-lib") {
                    return (
                      <CollapsedLibGroupRow
                        key={`lib-group-${item.startIndex}`}
                        frameCount={item.frames.length}
                        commonPackage={item.commonPackage}
                        onExpand={() => {
                          const next: Set<number> = new Set(expandedLibGroups);
                          next.add(item.startIndex);
                          setExpandedLibGroups(next);
                        }}
                      />
                    );
                  }

                  return (
                    <FrameRow
                      key={`frame-${item.originalIndex}-${displayIndex}`}
                      frame={item.frame}
                      originalIndex={item.originalIndex}
                      isExpanded={openFrames.has(item.originalIndex)}
                      isTopAppFrame={item.isTopAppFrame}
                      sourceMapsRoute={props.sourceMapsRoute}
                      onToggle={() => {
                        toggleFrame(item.originalIndex);
                      }}
                    />
                  );
                },
              )}
            </ol>
          </div>
        )}

        {activeTab === "raw" && (
          <RawStackTrace stackTrace={props.stackTrace} wrapLines={wrapLines} />
        )}
      </div>
    </Card>
  );
};

export default StackFrameViewer;
