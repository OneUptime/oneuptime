import React, {
  Fragment,
  FunctionComponent,
  MemoExoticComponent,
  MutableRefObject,
  ReactElement,
  ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  createTranslator,
  SentenceOptions,
  TemplateValues,
  translatableTerm,
  translationKey,
  Translator,
} from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import TableSkeleton from "../../Skeleton/TableSkeleton";
import { EMPTY_VALUE_MARK } from "../../../../Types/EmptyValueMark";
import TranslatedSentence from "../../TranslatedSentence/TranslatedSentence";
import Log from "../../../../Models/AnalyticsModels/Log";
import Service from "../../../../Models/DatabaseModels/Service";
import Dictionary from "../../../../Types/Dictionary";
import OneUptimeDate from "../../../../Types/Date";
import Route from "../../../../Types/API/Route";
import URL from "../../../../Types/API/URL";
import CopyTextButton from "../../CopyTextButton/CopyTextButton";
import { CopyLogRowLinkButton } from "./CopyLogLineLinkButton";
import IsolatedText from "../../IsolatedText/IsolatedText";
import ComponentLoader from "../../ComponentLoader/ComponentLoader";
import Link from "../../Link/Link";
import Navigation from "../../../Utils/Navigation";
import SeverityBadge from "./SeverityBadge";
import { getSeverityTheme, SeverityTheme } from "./severityTheme";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import Icon from "../../Icon/Icon";
import IconProp from "../../../../Types/Icon/IconProp";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import {
  getLogsAttributeKeyFromColumnId,
  isLogsAttributeColumnId,
  normalizeLogsTableColumns,
} from "../types";
import { TelemetryEntityNameMap } from "../../../Utils/Telemetry/TelemetryEntityNames";
import {
  getLogEntityDisplay,
  getLogEntityType,
  LogEntityDisplay,
  LogsResourceEntityMaps,
} from "../LogsEntityNames";
import { ResizableColumns } from "../../Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell, {
  ColumnResize,
} from "../../Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "../../Table/ColumnResize/ColumnWidths";
import ResetColumnWidthsButton from "../../Table/ColumnResize/ResetColumnWidthsButton";
import TableEmptyValue from "../../Table/TableEmptyValue";

export interface LogsTableProps {
  logs: Array<Log>;
  serviceMap: Dictionary<Service>;
  /*
   * Names for primaryEntityIds serviceMap does not hold — a RUM
   * application, a host, a serverless function (see LogsEntityNames). The
   * Service column falls back to it instead of printing the raw id.
   */
  entityNameMap?: TelemetryEntityNameMap | undefined;
  /*
   * Preloaded host / Docker host / Podman host / Kubernetes cluster maps.
   * Agent-ingested telemetry is primary-keyed on those rows, and such ids
   * are named from these maps rather than sent to the resolver.
   */
  resourceEntityMaps?: LogsResourceEntityMaps | undefined;
  isLoading: boolean;
  emptyMessage?: LogsEmptyMessage | undefined;
  /*
   * Drawn in place of the empty list's message when set - the Logs page's
   * first steps (LogsViewer's emptyContentWhenUnfiltered).
   */
  emptyContent?: ReactNode | undefined;
  onRowClick: (log: Log, rowId: string) => void;
  selectedLogId?: string | null;
  renderExpandedContent?: (log: Log) => ReactElement | null;
  sortField?: LogsTableSortField | undefined;
  sortOrder?: SortOrder | undefined;
  onSortChange?: (field: LogsTableSortField) => void;
  selectedColumns?: Array<string> | undefined;
  focusedRowIndex?: number | undefined;
  getEntityRoute?:
    | ((log: Log, resolvedEntityType?: ServiceType) => Route | URL | undefined)
    | undefined;
  getTraceRoute?:
    | ((traceId: string, log: Log) => Route | URL | undefined)
    | undefined;
  getSpanRoute?:
    | ((spanId: string, log: Log) => Route | URL | undefined)
    | undefined;
  /*
   * Async fallback for spanId-only rows: the sync builder needs the trace id
   * the row doesn't carry, so the destination is resolved on click (one Span
   * lookup) rather than per-row.
   */
  resolveSpanRoute?:
    | ((spanId: string, log: Log) => Promise<Route | URL | undefined>)
    | undefined;
  /*
   * The link that opens one line (#9794), as the app builds it: given, a
   * row has Copy Link beside its Copy log message (#9944), the same link
   * its details copy. Left out, rows have none.
   */
  getLogLink?: ((log: Log) => string | null | undefined) | undefined;
  /*
   * The list's columns as wide as a person made them (Table/ColumnResize):
   * an edge on each column's header to drag, and Reset column widths at the
   * header row's end while one is sized - as a table with no ⋯ keeps it.
   * Left out, the columns are the list's own.
   */
  resizableColumns?: ResizableColumns | undefined;
}

/*
 * How each of the list's columns may be cut short as it is narrowed: the
 * time and the severity never (a date, a badge), the message wraps, any
 * other value gives way to 8rem (ColumnWidths' ColumnWidthKind).
 */
export const getLogsColumnWidthKind: (columnId: string) => ColumnWidthKind = (
  columnId: string,
): ColumnWidthKind => {
  if (columnId === "time" || columnId === "severity") {
    return ColumnWidthKind.Whole;
  }

  if (columnId === "message") {
    return ColumnWidthKind.Prose;
  }

  return ColumnWidthKind.Text;
};

export const resolveLogIdentifier: (log: Log, index: number) => string = (
  log: Log,
  index: number,
): string => {
  const possibleIds: Array<unknown> = [
    (log as any).id,
    (log as any)._id,
    (log as any)._objectId,
    log.traceId,
    log.timeUnixNano,
  ];

  for (const candidate of possibleIds) {
    if (!candidate) {
      continue;
    }

    try {
      return candidate.toString();
    } catch {
      continue;
    }
  }

  return `log-row-${index}`;
};

export type LogsTableSortField = "time" | "severityText";

// The list's own box: the rows, their loader and their empty state.
export const LOGS_TABLE_TEST_ID: string = "logs-table";

/*
 * Row windowing parameters (#11751): when a page holds more than 100 rows in a
 * measurable viewport, only visible rows plus overscan are mounted in the DOM
 * so live-tail refreshes and large result pages stay responsive.
 */
export const LOGS_TABLE_VIRTUALIZATION_THRESHOLD: number = 100;
export const LOGS_TABLE_OVERSCAN_ROWS: number = 20;
export const LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX: number = 44;
export const LOGS_TABLE_TOP_SPACER_TEST_ID: string =
  "logs-table-virtual-top-spacer";
export const LOGS_TABLE_BOTTOM_SPACER_TEST_ID: string =
  "logs-table-virtual-bottom-spacer";

export interface LogsTableVirtualWindow {
  isVirtualized: boolean;
  startIndex: number;
  endIndex: number;
  topSpacerHeightPx: number;
  bottomSpacerHeightPx: number;
}

export function computeLogsTableVirtualWindow(params: {
  totalCount: number;
  scrollOffsetPx: number;
  viewportHeightPx: number;
  rowHeightPx?: number | undefined;
  overscanRows?: number | undefined;
  threshold?: number | undefined;
}): LogsTableVirtualWindow {
  const threshold: number =
    params.threshold ?? LOGS_TABLE_VIRTUALIZATION_THRESHOLD;
  const rowHeightPx: number =
    params.rowHeightPx && params.rowHeightPx > 0
      ? params.rowHeightPx
      : LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX;
  const overscanRows: number =
    params.overscanRows !== undefined && params.overscanRows >= 0
      ? params.overscanRows
      : LOGS_TABLE_OVERSCAN_ROWS;

  if (
    params.totalCount <= threshold ||
    !Number.isFinite(params.viewportHeightPx) ||
    params.viewportHeightPx <= 0
  ) {
    return {
      isVirtualized: false,
      startIndex: 0,
      endIndex: params.totalCount,
      topSpacerHeightPx: 0,
      bottomSpacerHeightPx: 0,
    };
  }

  const clampedScroll: number = Math.max(0, params.scrollOffsetPx);
  const rawStart: number = Math.floor(clampedScroll / rowHeightPx);
  const visibleCount: number = Math.ceil(params.viewportHeightPx / rowHeightPx);
  const startIndex: number = Math.max(0, rawStart - overscanRows);
  const endIndex: number = Math.min(
    params.totalCount,
    rawStart + visibleCount + overscanRows,
  );

  return {
    isVirtualized: true,
    startIndex,
    endIndex,
    topSpacerHeightPx: startIndex * rowHeightPx,
    bottomSpacerHeightPx:
      Math.max(0, params.totalCount - endIndex) * rowHeightPx,
  };
}

const findVerticalScrollParent: (
  element: HTMLElement | null,
) => HTMLElement | null = (element: HTMLElement | null): HTMLElement | null => {
  if (typeof window === "undefined" || !element) {
    return null;
  }

  let current: HTMLElement | null = element.parentElement;
  while (
    current &&
    current !== document.body &&
    current !== document.documentElement
  ) {
    const style: CSSStyleDeclaration = window.getComputedStyle(current);
    const overflowY: string = style.overflowY;
    if (
      (overflowY === "auto" ||
        overflowY === "scroll" ||
        overflowY === "overlay") &&
      current.clientHeight > 0
    ) {
      return current;
    }
    current = current.parentElement;
  }

  return null;
};

/*
 * A row's own actions (Copy log message, Copy Link): out of sight until the
 * pointer is on the row, or the keyboard's focus is in it - never a focus
 * ring on something unseen. A screen with no pointer to hover - a phone, a
 * tablet - shows them on every row: there was nothing to reveal them there,
 * and an unseen button took the tap meant for the row. Under a finger each
 * is 32px across, with room between them (#9944).
 */
export const LOGS_TABLE_ROW_ACTION_CLASS_NAME: string =
  "opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:opacity-100 [@media(pointer:coarse)]:min-h-8 [@media(pointer:coarse)]:min-w-8";

// The row's actions, side by side: further apart under a finger.
export const LOGS_TABLE_ROW_ACTIONS_CLASS_NAME: string =
  "flex flex-none items-center gap-1 [@media(pointer:coarse)]:gap-2";

export const LOGS_TABLE_ROW_ACTIONS_TEST_ID: string = "logs-table-row-actions";

/*
 * A log's message: its own line breaks kept, a run too long for the column
 * broken where it must, and never narrower than 8rem.
 */
export const LOGS_TABLE_MESSAGE_CLASS_NAME: string =
  "min-w-[8rem] whitespace-pre-wrap text-sm text-gray-800 [overflow-wrap:anywhere]";

/*
 * A sortable column's header (Time, Severity): a button, which Tailwind's
 * base styles leave in the case it is written in - so it says it in
 * capitals itself, like every other header of the row (SERVICE, MESSAGE).
 */
export const LOGS_TABLE_SORT_BUTTON_CLASS_NAME: string =
  "flex items-center gap-2 text-left font-semibold uppercase tracking-wider text-gray-500 transition-colors hover:text-gray-700 focus:outline-none";

/*
 * The line under "No logs found": what to do, often a sentence or two from
 * the page (how logs reach a cloud resource, an environment, a host). Gray
 * 500 reads at 4.8:1 on white (gray 400 was 2.5:1), and its lines are
 * balanced, so no word is left alone on the last one.
 */
export const LOGS_TABLE_EMPTY_HINT_CLASS_NAME: string =
  "max-w-xl text-balance text-xs leading-5 text-gray-500";

// What an empty list says, and the line under it when its host says nothing.
export const LOGS_TABLE_EMPTY_TITLE: string = translationKey("No logs found");
export const LOGS_TABLE_EMPTY_HINT: string = translationKey(
  "Adjust filters or check again later.",
);

/*
 * A line under "No logs found" with values in it - the window a search
 * covered: the English sentence (the translation key) and its values,
 * written in the reader's language where the list is drawn
 * (writeLogsEmptyMessage). Handed over as one English string with the
 * dates already in it, it had no wording in any language, and read English
 * on every page (issue #7280).
 */
export interface LogsEmptySentence {
  template: string;
  values: TemplateValues;
}

/*
 * What a host hands over for the line under "No logs found": an English
 * sentence of its own, looked up as it is, or a sentence with values.
 */
export type LogsEmptyMessage = string | LogsEmptySentence;

// Without a reader's translator, the English, exactly.
const ENGLISH_WORDS: Translator = createTranslator(undefined);

/*
 * A line under "No logs found" in `translator`'s language - English when
 * none is given. A sentence with values is translated whole, and its values
 * are written in the language it came out in: a German sentence holds a
 * German date, an English one (a language with no wording of it yet) an
 * English date.
 */
export function writeLogsEmptyMessage(
  message: LogsEmptyMessage,
  translator: Translator = ENGLISH_WORDS,
  options?: SentenceOptions | undefined,
): string {
  if (typeof message === "string") {
    return translator.translateText(message) || message;
  }

  return translator.translateTemplate(
    message.template,
    message.values,
    options,
  );
}

// "No logs found." and "no logs found" read as the same sentence.
const asSentenceKey: (text: string) => string = (text: string): string => {
  let value: string = text.trim().toLowerCase();

  while (value.endsWith(".")) {
    value = value.slice(0, -1).trimEnd();
  }

  return value;
};

/**
 * The line under "No logs found". A host's message says why nothing came
 * or what to try; one that only says "No logs found" again - an incident's
 * or an alert's logs, a log monitor's preview - would print the title twice
 * in a row, so it gives way to the list's own hint, as an unset one does.
 */
export function getLogsTableEmptyHint(
  emptyMessage: LogsEmptyMessage | undefined,
): LogsEmptyMessage {
  // A sentence with values in it says more than the title, always.
  if (typeof emptyMessage === "object") {
    return emptyMessage;
  }

  if (
    !emptyMessage ||
    asSentenceKey(emptyMessage).length === 0 ||
    asSentenceKey(emptyMessage) === asSentenceKey(LOGS_TABLE_EMPTY_TITLE)
  ) {
    return LOGS_TABLE_EMPTY_HINT;
  }

  return emptyMessage;
}

const stringifyLogValue: (value: unknown) => string = (
  value: unknown,
): string => {
  if (value === undefined || value === null) {
    return EMPTY_VALUE_MARK;
  }

  if (typeof value === "string") {
    return value || EMPTY_VALUE_MARK;
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return value.toString();
  }

  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
};

const LOG_LINK_CLASS_NAME: string =
  "font-mono text-indigo-600 hover:text-indigo-500 hover:underline";

interface LogsTableRowProps {
  log: Log;
  rowId: string;
  selectedColumns: Array<string>;
  showTraceColumn: boolean;
  showSpanColumn: boolean;
  hasEndFiller: boolean;
  isSelected: boolean;
  isFocused: boolean;
  serviceMap: Dictionary<Service>;
  entityNameMap?: TelemetryEntityNameMap | undefined;
  resourceEntityMaps?: LogsResourceEntityMaps | undefined;
  language: string;
  translatorRef: MutableRefObject<Translator>;
  onRowClick: (log: Log, rowId: string) => void;
  hasGetEntityRoute: boolean;
  getEntityRoute: (
    log: Log,
    resolvedEntityType?: ServiceType,
  ) => Route | URL | undefined;
  hasGetTraceRoute: boolean;
  getTraceRoute: (traceId: string, log: Log) => Route | URL | undefined;
  hasGetSpanRoute: boolean;
  getSpanRoute: (spanId: string, log: Log) => Route | URL | undefined;
  hasResolveSpanRoute: boolean;
  onOpenSpanLazily: (spanId: string, log: Log) => void;
  hasGetLogLink: boolean;
  getLogLink: (log: Log) => string | null | undefined;
  renderExpandedContent?: ((log: Log) => ReactElement | null) | undefined;
}

/*
 * Memoized row component (#11751): live-tail refreshes and selection/focus
 * changes skip re-rendering unchanged rows.
 */
export const LogsTableRow: MemoExoticComponent<
  FunctionComponent<LogsTableRowProps>
> = React.memo((rowProps: LogsTableRowProps): ReactElement => {
  const {
    log,
    rowId,
    selectedColumns,
    showTraceColumn,
    showSpanColumn,
    hasEndFiller,
    isSelected,
    isFocused,
    serviceMap,
    entityNameMap,
    resourceEntityMaps,
    language,
    translatorRef,
    onRowClick,
    hasGetEntityRoute,
    getEntityRoute,
    hasGetTraceRoute,
    getTraceRoute,
    hasGetSpanRoute,
    getSpanRoute,
    hasResolveSpanRoute,
    onOpenSpanLazily,
    hasGetLogLink,
    getLogLink,
    renderExpandedContent,
  } = rowProps;
  // language triggers memo invalidation when the reader switches locale.
  void language;
  const translator: Translator = translatorRef.current;

  const primaryEntityId: string = log.primaryEntityId?.toString() || "";
  const entityDisplay: LogEntityDisplay = getLogEntityDisplay({
    primaryEntityId,
    serviceMap,
    resourceMaps: resourceEntityMaps,
    entityNameMap,
  });
  const resolvedEntityType: ServiceType | undefined = getLogEntityType({
    primaryEntityId,
    primaryEntityType: log.primaryEntityType,
    serviceMap,
    resourceMaps: resourceEntityMaps,
    entityNameMap,
  });
  const entityRoute: Route | URL | undefined = hasGetEntityRoute
    ? getEntityRoute(log, resolvedEntityType)
    : undefined;
  const serviceName: string =
    entityDisplay.name || translator.translateText("Unknown") || "";
  const serviceColor: string = entityDisplay.color || "#94a3b8";
  const serviceTitle: string = entityDisplay.typeLabel
    ? translator.translateTemplate("{{type}}: {{name}}", {
        type: translatableTerm(entityDisplay.typeLabel),
        name: serviceName,
      })
    : serviceName;

  const message: string = log.body?.toString() || "";
  const traceId: string = log.traceId?.toString() || "";
  const spanId: string = log.spanId?.toString() || "";
  const severityTheme: SeverityTheme = getSeverityTheme(log.severityText);

  const renderTraceIdValue: (id: string) => ReactElement = (
    id: string,
  ): ReactElement => {
    const traceRoute: Route | URL | undefined = hasGetTraceRoute
      ? getTraceRoute(id, log)
      : undefined;

    if (!traceRoute) {
      return (
        <span className="font-mono" title={id}>
          {id}
        </span>
      );
    }

    return (
      <span
        onClick={(event: React.MouseEvent<HTMLSpanElement>) => {
          event.stopPropagation();
        }}
      >
        <Link
          to={traceRoute}
          className={LOG_LINK_CLASS_NAME}
          title={translator.translateTemplate("View trace {{id}}", {
            id,
          })}
          isTitleTranslated={true}
        >
          {id}
        </Link>
      </span>
    );
  };

  const renderSpanIdValue: (id: string) => ReactElement = (
    id: string,
  ): ReactElement => {
    const spanRoute: Route | URL | undefined = hasGetSpanRoute
      ? getSpanRoute(id, log)
      : undefined;

    if (spanRoute) {
      return (
        <span
          onClick={(event: React.MouseEvent<HTMLSpanElement>) => {
            event.stopPropagation();
          }}
        >
          <Link
            to={spanRoute}
            className={LOG_LINK_CLASS_NAME}
            title={translator.translateTemplate("View span {{id}}", {
              id,
            })}
            isTitleTranslated={true}
          >
            {id}
          </Link>
        </span>
      );
    }

    if (hasResolveSpanRoute) {
      return (
        <span
          onClick={(event: React.MouseEvent<HTMLSpanElement>) => {
            event.stopPropagation();
          }}
        >
          <Link
            onClick={() => {
              onOpenSpanLazily(id, log);
            }}
            className={LOG_LINK_CLASS_NAME}
            title={translator.translateTemplate("View span {{id}}", {
              id,
            })}
            isTitleTranslated={true}
          >
            {id}
          </Link>
        </span>
      );
    }

    return (
      <span className="font-mono" title={id}>
        {id}
      </span>
    );
  };

  return (
    <Fragment>
      <tr
        onClick={() => {
          onRowClick(log, rowId);
        }}
        className={`group cursor-pointer align-top transition-colors hover:bg-gray-50/70 border-l-[3px] ${severityTheme.borderClass} ${
          isSelected
            ? "bg-indigo-50/50 ring-1 ring-inset ring-indigo-200"
            : isFocused
              ? "bg-gray-100/70 ring-1 ring-inset ring-gray-300"
              : ""
        }`}
        data-focused={isFocused || undefined}
        aria-selected={isSelected}
        aria-expanded={isSelected}
      >
        {selectedColumns.map((columnId: string) => {
          if (columnId === "time") {
            return (
              <td
                className="whitespace-nowrap px-4 py-2 text-[13px] font-mono text-gray-600"
                key={columnId}
              >
                {log.time ? (
                  OneUptimeDate.getDateAsUserFriendlyFormattedString(log.time)
                ) : (
                  <TableEmptyValue />
                )}
              </td>
            );
          }

          if (columnId === "service") {
            return (
              <td className="px-4 py-2" key={columnId}>
                <div className="flex items-center gap-3 text-sm text-gray-700">
                  <span
                    className="h-2.5 w-2.5 flex-none rounded-full shadow-sm"
                    style={{ backgroundColor: serviceColor }}
                    aria-hidden="true"
                  />
                  {entityRoute ? (
                    <span
                      className="min-w-0 truncate"
                      onClick={(event: React.MouseEvent<HTMLSpanElement>) => {
                        event.stopPropagation();
                      }}
                    >
                      <Link
                        to={entityRoute}
                        className="truncate hover:text-indigo-600 hover:underline"
                        title={serviceTitle}
                        isTitleTranslated={true}
                        dataTestId="logs-table-entity-link"
                      >
                        {serviceName}
                      </Link>
                    </span>
                  ) : (
                    <span className="truncate" title={serviceTitle}>
                      {serviceName}
                    </span>
                  )}
                </div>
              </td>
            );
          }

          if (columnId === "severity") {
            return (
              <td className="px-4 py-2" key={columnId}>
                <SeverityBadge severity={log.severityText} />
              </td>
            );
          }

          if (columnId === "message") {
            return (
              <td className="px-4 py-2" key={columnId}>
                <div className="flex flex-col gap-1">
                  <div className="flex items-start justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      {/*
                       * Read the way it is written (IsolatedText):
                       * an English message on a Persian page keeps
                       * its full stop at its end. A word longer
                       * than the column breaks where it must
                       * (anywhere), so the column keeps to the
                       * list's width: an RDS line opens with one
                       * long run (its time, client, user and
                       * process), and break-words alone let it
                       * push the message past the list's edge.
                       * Breaking anywhere would also let a narrow
                       * list squeeze the column to a letter a
                       * line (a phone did): 8rem is its floor.
                       */}
                      <p
                        className={LOGS_TABLE_MESSAGE_CLASS_NAME}
                        title={message}
                      >
                        {message ? (
                          <IsolatedText text={message} />
                        ) : (
                          <TableEmptyValue />
                        )}
                      </p>
                    </div>
                    {/*
                     * Shown under the pointer, and to the keyboard
                     * as Tab reaches it: it was there to Tab to but
                     * stayed unseen, a focus ring on nothing.
                     * Beside the message's first line only: the
                     * trace and span under it keep the cell's
                     * whole width.
                     */}
                    <div
                      className={LOGS_TABLE_ROW_ACTIONS_CLASS_NAME}
                      data-testid={LOGS_TABLE_ROW_ACTIONS_TEST_ID}
                    >
                      <CopyTextButton
                        textToBeCopied={message}
                        size="xs"
                        variant="ghost"
                        iconOnly={true}
                        title="Copy log message"
                        className={LOGS_TABLE_ROW_ACTION_CLASS_NAME}
                      />
                      {/*
                       * The line's link, without opening it
                       * (#9944): the link its details copy.
                       */}
                      {hasGetLogLink ? (
                        <CopyLogRowLinkButton
                          log={log}
                          getLogLink={getLogLink}
                          className={LOGS_TABLE_ROW_ACTION_CLASS_NAME}
                        />
                      ) : (
                        <></>
                      )}
                    </div>
                  </div>
                  {((traceId && !showTraceColumn) ||
                    (spanId && !showSpanColumn)) && (
                    <div className="flex flex-wrap gap-3 text-[11px] tracking-wide text-gray-400">
                      {traceId && !showTraceColumn && (
                        <span>
                          <TranslatedSentence
                            template="Trace: {{id}}"
                            slots={{
                              id: renderTraceIdValue(traceId),
                            }}
                          />
                        </span>
                      )}
                      {spanId && !showSpanColumn && (
                        <span>
                          <TranslatedSentence
                            template="Span: {{id}}"
                            slots={{
                              id: renderSpanIdValue(spanId),
                            }}
                          />
                        </span>
                      )}
                    </div>
                  )}
                </div>
              </td>
            );
          }

          if (columnId === "traceId") {
            return (
              <td
                className="max-w-xs px-4 py-2 text-sm text-gray-600"
                key={columnId}
              >
                <span className="block truncate font-mono">
                  {traceId ? renderTraceIdValue(traceId) : <TableEmptyValue />}
                </span>
              </td>
            );
          }

          if (columnId === "spanId") {
            return (
              <td
                className="max-w-xs px-4 py-2 text-sm text-gray-600"
                key={columnId}
              >
                <span className="block truncate font-mono">
                  {spanId ? renderSpanIdValue(spanId) : <TableEmptyValue />}
                </span>
              </td>
            );
          }

          if (isLogsAttributeColumnId(columnId)) {
            const attributeKey: string | null =
              getLogsAttributeKeyFromColumnId(columnId);
            const attributeValue: unknown =
              attributeKey &&
              typeof log.attributes === "object" &&
              log.attributes
                ? (log.attributes as Record<string, unknown>)[attributeKey]
                : undefined;

            const displayValue: string = stringifyLogValue(attributeValue);

            return (
              <td
                className="max-w-xs px-4 py-2 text-sm text-gray-600"
                key={columnId}
              >
                <span className="block truncate" title={displayValue}>
                  {displayValue}
                </span>
              </td>
            );
          }

          return (
            <td className="px-4 py-2 text-sm text-gray-600" key={columnId}>
              <TableEmptyValue />
            </td>
          );
        })}
        {hasEndFiller ? <td aria-hidden="true" className="p-0" /> : <></>}
      </tr>

      {isSelected && renderExpandedContent && (
        <tr className="bg-white">
          <td
            colSpan={selectedColumns.length + (hasEndFiller ? 1 : 0)}
            className="px-6 pb-6 pt-3"
          >
            {renderExpandedContent(log)}
          </td>
        </tr>
      )}
    </Fragment>
  );
});
LogsTableRow.displayName = "LogsTableRow";

const LogsTable: FunctionComponent<LogsTableProps> = (
  props: LogsTableProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const translatorRef: MutableRefObject<Translator> =
    useRef<Translator>(translator);
  translatorRef.current = translator;

  const tbodyRef: React.RefObject<HTMLTableSectionElement> =
    useRef<HTMLTableSectionElement>(null);

  // Stabilize callbacks passed to memoized rows so live-tail updates keep unchanged rows memoized.
  const onRowClickRef: MutableRefObject<(log: Log, rowId: string) => void> =
    useRef<(log: Log, rowId: string) => void>(props.onRowClick);
  onRowClickRef.current = props.onRowClick;

  const handleRowClick: (log: Log, rowId: string) => void = useCallback(
    (log: Log, rowId: string): void => {
      onRowClickRef.current(log, rowId);
    },
    [],
  );

  const getTraceRouteRef: MutableRefObject<
    ((traceId: string, log: Log) => Route | URL | undefined) | undefined
  > = useRef<
    ((traceId: string, log: Log) => Route | URL | undefined) | undefined
  >(props.getTraceRoute);
  getTraceRouteRef.current = props.getTraceRoute;

  const stableGetTraceRoute: (
    traceId: string,
    log: Log,
  ) => Route | URL | undefined = useCallback(
    (traceId: string, log: Log): Route | URL | undefined => {
      return getTraceRouteRef.current?.(traceId, log);
    },
    [],
  );

  const getSpanRouteRef: MutableRefObject<
    ((spanId: string, log: Log) => Route | URL | undefined) | undefined
  > = useRef<
    ((spanId: string, log: Log) => Route | URL | undefined) | undefined
  >(props.getSpanRoute);
  getSpanRouteRef.current = props.getSpanRoute;

  const stableGetSpanRoute: (
    spanId: string,
    log: Log,
  ) => Route | URL | undefined = useCallback(
    (spanId: string, log: Log): Route | URL | undefined => {
      return getSpanRouteRef.current?.(spanId, log);
    },
    [],
  );

  const getEntityRouteRef: MutableRefObject<
    | ((log: Log, resolvedEntityType?: ServiceType) => Route | URL | undefined)
    | undefined
  > = useRef<
    | ((log: Log, resolvedEntityType?: ServiceType) => Route | URL | undefined)
    | undefined
  >(props.getEntityRoute);
  getEntityRouteRef.current = props.getEntityRoute;

  const stableGetEntityRoute: (
    log: Log,
    resolvedEntityType?: ServiceType,
  ) => Route | URL | undefined = useCallback(
    (log: Log, resolvedEntityType?: ServiceType): Route | URL | undefined => {
      return getEntityRouteRef.current?.(log, resolvedEntityType);
    },
    [],
  );

  const getLogLinkRef: MutableRefObject<
    ((log: Log) => string | null | undefined) | undefined
  > = useRef<((log: Log) => string | null | undefined) | undefined>(
    props.getLogLink,
  );
  getLogLinkRef.current = props.getLogLink;

  const stableGetLogLink: (log: Log) => string | null | undefined = useCallback(
    (log: Log): string | null | undefined => {
      return getLogLinkRef.current?.(log);
    },
    [],
  );

  const resolveSpanRouteRef: MutableRefObject<
    ((spanId: string, log: Log) => Promise<Route | URL | undefined>) | undefined
  > = useRef<
    ((spanId: string, log: Log) => Promise<Route | URL | undefined>) | undefined
  >(props.resolveSpanRoute);
  resolveSpanRouteRef.current = props.resolveSpanRoute;

  const openSpanLazily: (spanId: string, log: Log) => void = useCallback(
    (spanId: string, log: Log): void => {
      const resolver:
        | ((spanId: string, log: Log) => Promise<Route | URL | undefined>)
        | undefined = resolveSpanRouteRef.current;

      if (!resolver) {
        return;
      }

      const navigateToSpan: () => Promise<void> = async (): Promise<void> => {
        try {
          const route: Route | URL | undefined = await resolver(spanId, log);

          if (route) {
            Navigation.navigate(route);
          }
        } catch {
          // Resolution failed — leave the user where they are.
        }
      };

      void navigateToSpan();
    },
    [],
  );

  const selectedColumnsKey: string = (props.selectedColumns || []).join(
    "\u0000",
  );
  const selectedColumns: Array<string> = useMemo((): Array<string> => {
    return normalizeLogsTableColumns(props.selectedColumns);
  }, [selectedColumnsKey]);

  const [viewportMetrics, setViewportMetrics] = useState<{
    scrollOffsetPx: number;
    viewportHeightPx: number;
  }>({
    scrollOffsetPx: 0,
    viewportHeightPx: 0,
  });

  const shouldObserveScroll: boolean =
    props.logs.length > LOGS_TABLE_VIRTUALIZATION_THRESHOLD;

  useEffect(() => {
    if (!shouldObserveScroll || typeof window === "undefined") {
      setViewportMetrics(
        (current: { scrollOffsetPx: number; viewportHeightPx: number }) => {
          if (current.scrollOffsetPx === 0 && current.viewportHeightPx === 0) {
            return current;
          }
          return { scrollOffsetPx: 0, viewportHeightPx: 0 };
        },
      );
      return undefined;
    }

    const tbody: HTMLTableSectionElement | null = tbodyRef.current;
    const scrollParent: HTMLElement | null = findVerticalScrollParent(tbody);

    const measure: () => void = (): void => {
      const currentTbody: HTMLTableSectionElement | null = tbodyRef.current;
      if (!currentTbody) {
        return;
      }

      const currentScrollParent: HTMLElement | null =
        scrollParent || findVerticalScrollParent(currentTbody);

      if (currentScrollParent && currentScrollParent.clientHeight > 0) {
        const scrollRect: DOMRect = currentScrollParent.getBoundingClientRect();
        const tbodyRect: DOMRect = currentTbody.getBoundingClientRect();
        const scrollOffsetPx: number =
          tbodyRect.top === scrollRect.top && currentScrollParent.scrollTop > 0
            ? currentScrollParent.scrollTop
            : Math.max(0, scrollRect.top - tbodyRect.top);
        const viewportHeightPx: number = currentScrollParent.clientHeight;

        setViewportMetrics(
          (prev: { scrollOffsetPx: number; viewportHeightPx: number }) => {
            if (
              prev.scrollOffsetPx === scrollOffsetPx &&
              prev.viewportHeightPx === viewportHeightPx
            ) {
              return prev;
            }
            return { scrollOffsetPx, viewportHeightPx };
          },
        );
        return;
      }

      const tbodyRect: DOMRect = currentTbody.getBoundingClientRect();
      // In zero-layout environments (e.g. unmocked JSDOM), keep all rows mounted.
      if (
        window.innerHeight > 0 &&
        (tbodyRect.height > 0 || tbodyRect.width > 0)
      ) {
        const scrollOffsetPx: number = Math.max(0, -tbodyRect.top);
        const viewportHeightPx: number = window.innerHeight;
        setViewportMetrics(
          (prev: { scrollOffsetPx: number; viewportHeightPx: number }) => {
            if (
              prev.scrollOffsetPx === scrollOffsetPx &&
              prev.viewportHeightPx === viewportHeightPx
            ) {
              return prev;
            }
            return { scrollOffsetPx, viewportHeightPx };
          },
        );
      }
    };

    measure();

    const scrollTarget: HTMLElement | Window = scrollParent || window;
    scrollTarget.addEventListener("scroll", measure, { passive: true });
    window.addEventListener("resize", measure, { passive: true });

    return () => {
      scrollTarget.removeEventListener("scroll", measure);
      window.removeEventListener("resize", measure);
    };
  }, [shouldObserveScroll, props.logs.length]);

  const virtualWindow: LogsTableVirtualWindow =
    useMemo((): LogsTableVirtualWindow => {
      return computeLogsTableVirtualWindow({
        totalCount: props.logs.length,
        scrollOffsetPx: viewportMetrics.scrollOffsetPx,
        viewportHeightPx: viewportMetrics.viewportHeightPx,
      });
    }, [
      props.logs.length,
      viewportMetrics.scrollOffsetPx,
      viewportMetrics.viewportHeightPx,
    ]);

  const showEmptyState: boolean = !props.isLoading && props.logs.length === 0;
  /*
   * Loading with no rows yet - the first page, or a list that waits for a
   * saved view to apply (issue #4709). The loader gets the room the rows
   * will take, as the other explorers' lists give theirs, rather than a
   * strip across the column headings.
   */
  const isLoadingFirstRows: boolean =
    props.isLoading && props.logs.length === 0;
  const activeSortField: LogsTableSortField | undefined = props.sortField;
  const activeSortOrder: SortOrder = props.sortOrder || SortOrder.Descending;
  const showTraceColumn: boolean = selectedColumns.includes("traceId");
  const showSpanColumn: boolean = selectedColumns.includes("spanId");

  const resolveSortIcon: (field: LogsTableSortField) => IconProp = (
    field: LogsTableSortField,
  ): IconProp => {
    if (activeSortField !== field) {
      return IconProp.ArrowUpDown;
    }

    return activeSortOrder === SortOrder.Descending
      ? IconProp.ChevronDown
      : IconProp.ChevronUp;
  };

  const resolveSortIconClass: (field: LogsTableSortField) => string = (
    field: LogsTableSortField,
  ): string => {
    const base: string = "h-3.5 w-3.5 flex-none transition-colors";
    if (activeSortField === field) {
      return `${base} text-indigo-500`;
    }

    return `${base} text-gray-300`;
  };

  /*
   * A column's edge, which a person drags to size it, named after the
   * column as its header says it.
   */
  const getColumnResize: (
    columnId: string,
    title: string,
  ) => ColumnResize | undefined = (
    columnId: string,
    title: string,
  ): ColumnResize | undefined => {
    if (!props.resizableColumns) {
      return undefined;
    }

    return {
      columns: props.resizableColumns,
      columnId: columnId,
      columnTitle: title,
      kind: getLogsColumnWidthKind(columnId),
    };
  };

  // A sized list ends each row with a cell that takes the room left over.
  const hasEndFiller: boolean = Boolean(
    props.resizableColumns?.hasColumnWidths,
  );
  const totalColumnCount: number =
    selectedColumns.length + (hasEndFiller ? 1 : 0);

  const getHeaderCell: (columnId: string) => ReactElement = (
    columnId: string,
  ): ReactElement => {
    if (columnId === "time") {
      return (
        <ResizableHeaderCell
          scope="col"
          className="px-4 py-2.5"
          key={columnId}
          resize={getColumnResize(
            columnId,
            translator.translateText("Time") || "Time",
          )}
        >
          <button
            type="button"
            className={`${LOGS_TABLE_SORT_BUTTON_CLASS_NAME} ${
              activeSortField === "time" ? "text-gray-700" : ""
            }`}
            onClick={() => {
              props.onSortChange?.("time");
            }}
            aria-sort={
              activeSortField === "time"
                ? activeSortOrder === SortOrder.Descending
                  ? "descending"
                  : "ascending"
                : "none"
            }
          >
            <span>{translator.translateText("Time")}</span>
            <Icon
              icon={resolveSortIcon("time")}
              className={resolveSortIconClass("time")}
              aria-hidden="true"
            />
          </button>
        </ResizableHeaderCell>
      );
    }

    if (columnId === "severity") {
      return (
        <ResizableHeaderCell
          scope="col"
          className="px-4 py-2.5"
          key={columnId}
          resize={getColumnResize(
            columnId,
            translator.translateText("Severity") || "Severity",
          )}
        >
          <button
            type="button"
            className={`${LOGS_TABLE_SORT_BUTTON_CLASS_NAME} ${
              activeSortField === "severityText" ? "text-gray-700" : ""
            }`}
            onClick={() => {
              props.onSortChange?.("severityText");
            }}
            aria-sort={
              activeSortField === "severityText"
                ? activeSortOrder === SortOrder.Descending
                  ? "descending"
                  : "ascending"
                : "none"
            }
          >
            <span>{translator.translateText("Severity")}</span>
            <Icon
              icon={resolveSortIcon("severityText")}
              className={resolveSortIconClass("severityText")}
              aria-hidden="true"
            />
          </button>
        </ResizableHeaderCell>
      );
    }

    const title: string =
      columnId === "service"
        ? translator.translateText("Service") || "Service"
        : columnId === "message"
          ? translator.translateText("Message") || "Message"
          : columnId === "traceId"
            ? translator.translateText("Trace ID") || "Trace ID"
            : columnId === "spanId"
              ? translator.translateText("Span ID") || "Span ID"
              : getLogsAttributeKeyFromColumnId(columnId) || columnId;

    return (
      <ResizableHeaderCell
        scope="col"
        className="px-4 py-2.5"
        key={columnId}
        resize={getColumnResize(columnId, title)}
      >
        <span>{title}</span>
      </ResizableHeaderCell>
    );
  };

  /*
   * Keep the selected (expanded) and keyboard-focused rows mounted even when
   * scrolled outside the active virtualization window so expansion state and
   * keyboard navigation never vanish.
   */
  const pinnedIndicesBefore: Array<number> = [];
  const pinnedIndicesAfter: Array<number> = [];

  if (virtualWindow.isVirtualized) {
    const pinnedSet: Set<number> = new Set<number>();

    if (
      props.focusedRowIndex !== undefined &&
      props.focusedRowIndex >= 0 &&
      props.focusedRowIndex < props.logs.length
    ) {
      pinnedSet.add(props.focusedRowIndex);
    }

    if (props.selectedLogId) {
      for (let i: number = 0; i < props.logs.length; i++) {
        if (resolveLogIdentifier(props.logs[i]!, i) === props.selectedLogId) {
          pinnedSet.add(i);
          break;
        }
      }
    }

    for (const idx of Array.from(pinnedSet).sort((a: number, b: number) => {
      return a - b;
    })) {
      if (idx < virtualWindow.startIndex) {
        pinnedIndicesBefore.push(idx);
      } else if (idx >= virtualWindow.endIndex) {
        pinnedIndicesAfter.push(idx);
      }
    }
  }

  const hasResolveSpanRoute: boolean = Boolean(props.resolveSpanRoute);
  const hasGetEntityRoute: boolean = Boolean(props.getEntityRoute);
  const hasGetTraceRoute: boolean = Boolean(props.getTraceRoute);
  const hasGetSpanRoute: boolean = Boolean(props.getSpanRoute);
  const hasGetLogLink: boolean = Boolean(props.getLogLink);

  const renderRowAtIndex: (index: number) => ReactElement = (
    index: number,
  ): ReactElement => {
    const log: Log = props.logs[index]!;
    const rowId: string = resolveLogIdentifier(log, index);
    const isSelected: boolean = props.selectedLogId === rowId;
    const isFocused: boolean = props.focusedRowIndex === index;

    return (
      <LogsTableRow
        key={rowId}
        log={log}
        rowId={rowId}
        selectedColumns={selectedColumns}
        showTraceColumn={showTraceColumn}
        showSpanColumn={showSpanColumn}
        hasEndFiller={hasEndFiller}
        isSelected={isSelected}
        isFocused={isFocused}
        serviceMap={props.serviceMap}
        entityNameMap={props.entityNameMap}
        resourceEntityMaps={props.resourceEntityMaps}
        language={translator.language}
        translatorRef={translatorRef}
        onRowClick={handleRowClick}
        hasGetEntityRoute={hasGetEntityRoute}
        getEntityRoute={stableGetEntityRoute}
        hasGetTraceRoute={hasGetTraceRoute}
        getTraceRoute={stableGetTraceRoute}
        hasGetSpanRoute={hasGetSpanRoute}
        getSpanRoute={stableGetSpanRoute}
        hasResolveSpanRoute={hasResolveSpanRoute}
        onOpenSpanLazily={openSpanLazily}
        hasGetLogLink={hasGetLogLink}
        getLogLink={stableGetLogLink}
        renderExpandedContent={
          isSelected ? props.renderExpandedContent : undefined
        }
      />
    );
  };

  const windowIndices: Array<number> = [];
  for (
    let i: number = virtualWindow.startIndex;
    i < virtualWindow.endIndex;
    i++
  ) {
    windowIndices.push(i);
  }

  return (
    <div className="relative" data-testid={LOGS_TABLE_TEST_ID}>
      <div className="overflow-x-auto bg-white">
        {props.resizableColumns ? props.resizableColumns.styles : <></>}
        <table
          className="min-w-full"
          {...(props.resizableColumns?.tableAttributes || {})}
        >
          <thead className="bg-gray-50/80">
            <tr className="text-left text-[11px] font-semibold uppercase tracking-wider text-gray-500">
              {selectedColumns.map((columnId: string) => {
                return getHeaderCell(columnId);
              })}
              {hasEndFiller ? (
                <th
                  scope="col"
                  className="p-0"
                  aria-hidden={
                    props.resizableColumns?.isResetInCardMenu ? true : undefined
                  }
                  data-testid="logs-table-end-filler"
                >
                  {/*
                   * Reset column widths, unless the card the list is in
                   * keeps it in its ⋯ (useResizableColumns).
                   */}
                  {props.resizableColumns?.isResetInCardMenu ? (
                    <></>
                  ) : (
                    <div className="flex items-center justify-end py-1.5 pl-3 pr-4">
                      <ResetColumnWidthsButton
                        onClick={() => {
                          props.resizableColumns?.columnWidths.resetColumnWidths();
                        }}
                      />
                    </div>
                  )}
                </th>
              ) : (
                <></>
              )}
            </tr>
          </thead>
          <tbody ref={tbodyRef} className="divide-y divide-gray-100">
            {pinnedIndicesBefore.map(renderRowAtIndex)}
            {virtualWindow.topSpacerHeightPx > 0 && (
              <tr
                aria-hidden="true"
                data-testid={LOGS_TABLE_TOP_SPACER_TEST_ID}
              >
                <td
                  colSpan={totalColumnCount}
                  style={{
                    height: `${virtualWindow.topSpacerHeightPx}px`,
                    padding: 0,
                    border: 0,
                  }}
                />
              </tr>
            )}
            {windowIndices.map(renderRowAtIndex)}
            {virtualWindow.bottomSpacerHeightPx > 0 && (
              <tr
                aria-hidden="true"
                data-testid={LOGS_TABLE_BOTTOM_SPACER_TEST_ID}
              >
                <td
                  colSpan={totalColumnCount}
                  style={{
                    height: `${virtualWindow.bottomSpacerHeightPx}px`,
                    padding: 0,
                    border: 0,
                  }}
                />
              </tr>
            )}
            {pinnedIndicesAfter.map(renderRowAtIndex)}
          </tbody>
        </table>
      </div>

      {/*
       * The first rows draw as rows; a new search over rows already on
       * screen is drawn over them, as the rows being replaced.
       */}
      {isLoadingFirstRows && <TableSkeleton rows={8} hasHeader={false} />}

      {props.isLoading && !isLoadingFirstRows && (
        <div className="absolute inset-0 flex items-center justify-center bg-white/80 backdrop-blur-sm">
          <ComponentLoader />
        </div>
      )}

      {showEmptyState && props.emptyContent !== undefined && (
        <div className="bg-white" data-testid="logs-table-empty-content">
          {props.emptyContent}
        </div>
      )}

      {/*
       * Drawn as every other explorer draws an empty list (TelemetryViewer):
       * a search icon, what is true, and what to try. It was a boxed card of
       * upper-case monospace text, unlike any other empty list.
       */}
      {showEmptyState && props.emptyContent === undefined && (
        <div
          className="flex flex-col items-center justify-center gap-2 bg-white px-6 py-12 text-center"
          data-testid="logs-table-empty"
        >
          <Icon icon={IconProp.Search} className="h-8 w-8 text-gray-300" />
          <p className="text-sm font-medium text-gray-500">
            {translator.translateText(LOGS_TABLE_EMPTY_TITLE)}
          </p>
          <p className={LOGS_TABLE_EMPTY_HINT_CLASS_NAME}>
            {/*
             * A value is set apart where it could move the words around
             * it: the window's dates in a Persian or Arabic sentence read
             * as one piece, start then end, where the sentence puts them.
             */}
            {writeLogsEmptyMessage(
              getLogsTableEmptyHint(props.emptyMessage),
              translator,
              { setsValuesApart: true },
            )}
          </p>
        </div>
      )}
    </div>
  );
};

export default LogsTable;
