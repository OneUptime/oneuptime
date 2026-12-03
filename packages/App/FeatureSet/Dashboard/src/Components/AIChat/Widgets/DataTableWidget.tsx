import { AIChatWidget, AIChatWidgetColumn } from "Common/Types/AI/AIChatTypes";
import { isNoValue } from "Common/Types/EmptyValueMark";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Icon from "Common/UI/Components/Icon/Icon";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useClipboardCopy, {
  ClipboardCopy,
} from "Common/UI/Utils/UseClipboardCopy";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import {
  ChatTableCellPiece,
  ChatTableCellText,
  getChatTableCellPieces,
  getChatTableCellText,
  getChatTableWordParts,
} from "Common/UI/Utils/AIChatExport/ChatWidgetData";
import { AIActionTableWords } from "Common/Types/AI/AIActionWords";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useState,
} from "react";
import { DrawnActionSentence } from "../ToolActionWords";
import { getDrawnTableCell, getKnownTableWords } from "../TableWords";

export interface ComponentProps {
  widget: AIChatWidget;
}

// Initial preview cap before the reader chooses "Show all N rows".
export const INITIAL_VISIBLE_ROWS: number = 25;

// A date's cell and a number's keep their one line; text wraps.
function isOneLineColumn(column: AIChatWidgetColumn): boolean {
  return column.type === "number" || column.type === "date";
}

function escapeCsvCell(value: string): string {
  if (
    value.includes(",") ||
    value.includes('"') ||
    value.includes("\n") ||
    value.includes("\r")
  ) {
    return `"${value.replace(/"/g, '""')}"`;
  }
  return value;
}

/*
 * Serializes every row in the table widget as RFC-4180 CSV using the reader's
 * translated column headers and formatted cell values (empty cell for unset
 * values so spreadsheets treat them as blank rather than literal dashes).
 */
export function serializeDataTableCsv(data: {
  columns: Array<AIChatWidgetColumn>;
  rows: Array<JSONObject>;
  words: AIActionTableWords | null;
  translator: Translator;
}): string {
  const { columns, rows, words, translator } = data;
  const headerLine: string = columns
    .map((column: AIChatWidgetColumn): string => {
      const title: string =
        translator.translateText(column.title) || column.title;
      return escapeCsvCell(title);
    })
    .join(",");

  const bodyLines: Array<string> = rows.map(
    (row: JSONObject, rowIndex: number): string => {
      return columns
        .map((column: AIChatWidgetColumn): string => {
          const worded: DrawnActionSentence | null = getDrawnTableCell({
            words,
            rowIndex,
            columnKey: column.key,
            stored: row[column.key],
            translator,
          });
          const cell: ChatTableCellText = getChatTableCellText(
            worded ? worded.text : row[column.key],
            column,
          );
          if (isNoValue(cell.text)) {
            return "";
          }
          const value: string = cell.dateTime ? cell.fullText : cell.text;
          return escapeCsvCell(value);
        })
        .join(",");
    },
  );

  return [headerLine, ...bodyLines].join("\n");
}

const DataTableWidget: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const clipboard: ClipboardCopy = useClipboardCopy({ copiedForMs: 1500 });
  const [isExpanded, setIsExpanded] = useState<boolean>(false);
  const columns: Array<AIChatWidgetColumn> = props.widget.data.columns || [];
  const allRows: Array<JSONObject> = props.widget.data.rows || [];
  const hasMoreRows: boolean = allRows.length > INITIAL_VISIBLE_ROWS;
  const rows: Array<JSONObject> = isExpanded
    ? allRows
    : allRows.slice(0, INITIAL_VISIBLE_ROWS);
  /*
   * A read's table says its cells that are OneUptime's words - a
   * monitor's type, Disabled - in the reader's language, as the card
   * above it does (issue #7394, TableWords); every other cell is data,
   * drawn as stored.
   */
  const words: AIActionTableWords | null = getKnownTableWords(props.widget);

  const handleCopyCsv: () => void = useCallback((): void => {
    const csv: string = serializeDataTableCsv({
      columns,
      rows: allRows,
      words,
      translator,
    });
    void clipboard.copy(csv);
  }, [allRows, clipboard, columns, translator, words]);

  /*
   * Its columns as wide as a person makes them (Common's
   * Table/ColumnResize), remembered by each column's key for every answer
   * Ask AI draws a table in: a number or a date is never cut, a text wraps.
   */
  const resizableColumns: ResizableColumns = useResizableColumns({
    tableKey: "ask-ai-data-table",
    columns: columns.map(
      (
        column: AIChatWidgetColumn,
        index: number,
      ): { id: string; cellNumber: number } => {
        return { id: column.key, cellNumber: index + 1 };
      },
    ),
  });

  if (columns.length === 0 || rows.length === 0) {
    return (
      <div className="py-3 text-center text-xs text-gray-500">
        {translator.translateText("No rows.")}
      </div>
    );
  }

  let copyCsvLabel: string = translator.translateText("Copy CSV") || "Copy CSV";
  if (clipboard.isCopied) {
    copyCsvLabel = translator.translateText("Copied") || "Copied";
  } else if (clipboard.isFailed) {
    copyCsvLabel = translator.translateText("Copy failed") || "Copy failed";
  }

  return (
    <div>
      <div className="overflow-x-auto overscroll-x-contain">
        {resizableColumns.styles}
        <table
          className={`${resizableColumns.getTableWidthClassName("w-full")} border-collapse text-left text-xs`}
          {...resizableColumns.tableAttributes}
        >
          <thead>
            <tr className="border-b border-gray-200 text-[11px] uppercase tracking-wide text-gray-500">
              {columns.map((column: AIChatWidgetColumn) => {
                /*
                 * A tool names its columns in English, marked as keys
                 * (Common/Server/Utils/AI/Toolbox): each is drawn in the
                 * reader's language, and a name a tool builds from what it
                 * read - an attribute grouped by - as it was written. A
                 * conversation saved earlier carries the same English names,
                 * so its tables read in the reader's language too.
                 */
                const title: string =
                  translator.translateText(column.title) || column.title;

                return (
                  <ResizableHeaderCell
                    key={column.key}
                    className={`whitespace-nowrap px-2.5 py-2 font-medium ${
                      column.type === "number" ? "text-right" : "text-left"
                    }`}
                    resize={resizableColumns.getResize(
                      column.key,
                      title,
                      isOneLineColumn(column)
                        ? ColumnWidthKind.Whole
                        : ColumnWidthKind.Prose,
                    )}
                  >
                    <span>{title}</span>
                  </ResizableHeaderCell>
                );
              })}
            </tr>
          </thead>
          <tbody>
            {rows.map((row: JSONObject, rowIndex: number) => {
              return (
                <tr
                  key={rowIndex}
                  className="border-b border-gray-100 last:border-0"
                >
                  {columns.map((column: AIChatWidgetColumn) => {
                    const worded: DrawnActionSentence | null =
                      getDrawnTableCell({
                        words,
                        rowIndex,
                        columnKey: column.key,
                        stored: row[column.key],
                        translator,
                      });
                    const cell: ChatTableCellText = getChatTableCellText(
                      worded ? worded.text : row[column.key],
                      column,
                    );

                    /*
                     * Every column on screen, at any width: a number and a
                     * date keep their one line, and text wraps up to three
                     * lines, the whole value on hover. Cut at one line 22rem
                     * wide, the first column of a table filled a phone and
                     * pushed the others out of sight, with nothing to say
                     * they were there. A word wraps whole, broken only when
                     * it is wider than its column; a long one, or a path - an
                     * endpoint has no spaces to wrap at - anywhere, after its
                     * slashes and before its host's dots first (issue
                     * #6969): broken anywhere, every word let a phone's table
                     * split "Operational" into "Operationa" and "l".
                     *
                     * A date is written as every table writes one, "Oct 14,
                     * 11:57 AM" (Table/TableDate), and whole under the
                     * pointer with how long ago it was. Written whole in the
                     * cell - "Oct 14 2026, 11:57 GMT · 3 minutes ago" - it
                     * took a third of the chat panel, and its year and zone
                     * said the same on every row.
                     */
                    return (
                      <td
                        key={column.key}
                        data-testid="ai-chat-table-cell"
                        className={`px-2.5 py-2 align-top text-gray-700 ${
                          column.type === "number"
                            ? "whitespace-nowrap text-right tabular-nums"
                            : column.type === "date" && cell.dateTime
                              ? "whitespace-nowrap"
                              : "min-w-[5rem] text-left"
                        }`}
                        title={isNoValue(cell.text) ? undefined : cell.fullText}
                      >
                        {/*
                         * A cell with nothing in it - the export's plain-text
                         * mark - is the quiet dash, read out as "Not set" (#8679).
                         */}
                        {isNoValue(cell.text) ? (
                          <TableEmptyValue />
                        ) : column.type === "number" ? (
                          cell.text
                        ) : cell.dateTime ? (
                          <time dateTime={cell.dateTime}>{cell.text}</time>
                        ) : (
                          <span className="line-clamp-3 break-words">
                            {getChatTableCellPieces(cell.text).map(
                              (
                                piece: ChatTableCellPiece,
                                index: number,
                              ): ReactElement => {
                                /*
                                 * A path wraps after its slashes first, and a
                                 * host before its dots: the browser breaks
                                 * anywhere only in a part with no <wbr> left
                                 * that fits the line.
                                 */
                                return piece.breaksAnywhere ? (
                                  <span
                                    key={index}
                                    data-testid="ai-chat-table-cell-long-word"
                                    className="[overflow-wrap:anywhere]"
                                  >
                                    {getChatTableWordParts(piece.text).map(
                                      (
                                        part: string,
                                        partIndex: number,
                                      ): ReactElement => {
                                        return (
                                          <React.Fragment key={partIndex}>
                                            {partIndex > 0 ? <wbr /> : null}
                                            {part}
                                          </React.Fragment>
                                        );
                                      },
                                    )}
                                  </span>
                                ) : (
                                  <React.Fragment key={index}>
                                    {piece.text}
                                  </React.Fragment>
                                );
                              },
                            )}
                          </span>
                        )}
                      </td>
                    );
                  })}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <div className="mt-2 flex flex-wrap items-center justify-between gap-2 border-t border-gray-100 pt-2">
        <div className="flex flex-wrap items-center gap-2 text-xs text-gray-500">
          {hasMoreRows ? (
            <>
              <span>
                {isExpanded
                  ? translator.translatePlural(
                      {
                        one: "Showing all {{count}} row.",
                        other: "Showing all {{count}} rows.",
                      },
                      allRows.length,
                    )
                  : translator.translatePlural(
                      {
                        one: "Showing {{shown}} of {{count}} row.",
                        other: "Showing {{shown}} of {{count}} rows.",
                      },
                      allRows.length,
                      { shown: translator.formatNumber(rows.length) },
                    )}
              </span>
              <button
                type="button"
                aria-expanded={isExpanded}
                data-testid="ai-chat-table-toggle-rows"
                onClick={() => {
                  setIsExpanded((prev: boolean): boolean => {
                    return !prev;
                  });
                }}
                className="font-medium text-indigo-600 transition-colors hover:text-indigo-700"
              >
                {isExpanded
                  ? translator.translateText("Show fewer")
                  : translator.translatePlural(
                      {
                        one: "Show all {{count}} row",
                        other: "Show all {{count}} rows",
                      },
                      allRows.length,
                    )}
              </button>
            </>
          ) : (
            <span>
              {translator.translatePlural(
                {
                  one: "{{count}} row",
                  other: "{{count}} rows",
                },
                allRows.length,
              )}
            </span>
          )}
        </div>
        <button
          type="button"
          data-testid="ai-chat-table-copy-csv"
          data-copy-state={clipboard.status}
          onClick={handleCopyCsv}
          className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs font-medium transition-colors ${
            clipboard.isCopied
              ? "border-emerald-200 bg-emerald-50 text-emerald-700"
              : clipboard.isFailed
                ? "border-red-200 bg-red-50 text-red-700"
                : "border-gray-200 bg-white text-gray-600 hover:bg-gray-50 hover:text-gray-900"
          }`}
        >
          <Icon
            icon={clipboard.isCopied ? IconProp.Check : IconProp.Copy}
            className="h-3 w-3"
          />
          <span aria-live="polite">{copyCsvLabel}</span>
        </button>
      </div>
    </div>
  );
};

export default DataTableWidget;
