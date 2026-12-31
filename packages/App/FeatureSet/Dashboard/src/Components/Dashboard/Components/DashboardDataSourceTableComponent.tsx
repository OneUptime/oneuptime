import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import DashboardDataSourceTableComponentType, {
  DataSourceTableColumnSetting,
} from "Common/Types/Dashboard/DashboardComponents/DashboardDataSourceTableComponent";
import { TableThresholdStyle } from "Common/Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { DashboardValueMapping } from "Common/Types/Dashboard/DashboardValueMapping";
import {
  ArrangedDataSourceTableColumn,
  arrangeDataSourceTableColumns,
  isDateColumn,
  isNumberColumn,
  readDataSourceTableColumns,
} from "Common/Utils/Dashboard/DataSourceTableColumns";
import { readTableThresholdStyle } from "Common/Utils/Dashboard/TableThresholds";
import { findValueMapping } from "Common/Utils/Dashboard/ValueMappings";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DataSourceTableResult, {
  DataSourceTableColumn,
} from "Common/Types/DataSource/DataSourceTableResult";
import DataSourceQueryConfig from "Common/Types/DataSource/DataSourceQueryConfig";
import DataSourceQueryUtil from "../../../Utils/DataSourceQuery";
import { fillDataSourceVariables } from "../../../Utils/DataSourceVariables";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import { isPublicDashboard } from "../Utils/PublicDashboardContext";
import {
  capDataSourceTableRows,
  getRunnableDataSourceQueries,
  sortDataSourceTableRows,
} from "../Utils/DataSourceWidget";
import useWhyWidgetIsEmpty, {
  EmptyWidgetQuery,
  getEmptyWidgetQuery,
} from "../Utils/UseWhyWidgetIsEmpty";
import DataSourceWidgetPlaceholder from "./DataSourceWidgetPlaceholder";
import DashboardTableTextRoom, {
  TableTextRoom,
} from "./DashboardTableTextRoom";
import DashboardWidgetLine from "./DashboardWidgetLine";
import DashboardMappedValue from "./DashboardMappedValue";
import DashboardTableHeader from "./DashboardTableHeader";
import DashboardTableValueCell from "./DashboardTableValueCell";
import {
  DashboardRowTimeLabeller,
  getDashboardRowTimeLabeller,
} from "../Utils/DashboardDateTime";
import {
  DashboardTableRoom,
  useDashboardTableRoom,
} from "./DashboardTableRoom";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import API from "Common/UI/Utils/API/API";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import DashboardWidgetError from "./DashboardWidgetError";
import DashboardWidgetEmpty, {
  DashboardWidgetNoDataReason,
} from "./DashboardWidgetEmpty";
import JSONFunctions from "Common/Types/JSONFunctions";
import { JSONValue } from "Common/Types/JSON";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  DASHBOARD_WIDGET_SORT_ARGUMENT,
  DashboardWidgetSortChoice,
  DashboardWidgetSortColumnInfo,
  DashboardWidgetSortDirection,
  DashboardWidgetSortKind,
  findDashboardWidgetSortColumn,
} from "Common/Types/Dashboard/DashboardWidgetSort";
import useDashboardWidgetSort, {
  DashboardWidgetSortState,
  useReportDashboardWidgetSortColumns,
} from "Common/UI/Utils/UseDashboardWidgetSort";
import DashboardSortableColumnHeader from "./DashboardSortableColumnHeader";
import useDashboardWidgetColumns, {
  DashboardWidgetColumn,
  DashboardWidgetColumns,
  WIDGET_TABLE_NAME_LINE_CLASS_NAME,
  WIDGET_TABLE_TEXT_CELL_CLASS_NAME,
} from "./DashboardWidgetColumns";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import { getReaderNumberLocale } from "Common/Types/DateLanguage";
import { useDashboardWidgetPlace } from "./DashboardWidgetPreview";
import {
  DASHBOARD_WIDGET_EMPTY_ROW_CLASS_NAME,
  DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME,
  DASHBOARD_WIDGET_SETUP_LINE_TEST_ID,
  DASHBOARD_WIDGET_SETUP_NAME_CLASS_NAME,
  DashboardWidgetSetupNeed,
  getDashboardWidgetSetupLine,
} from "./DashboardWidgetSetupCopy";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardDataSourceTableComponentType;
}

/*
 * How a result column sorts: numbers highest first, dates newest first,
 * everything else A to Z.
 */
function getColumnSortKind(
  column: DataSourceTableColumn,
): DashboardWidgetSortKind {
  if (isNumberColumn(column)) {
    return DashboardWidgetSortKind.Number;
  }

  return isDateColumn(column)
    ? DashboardWidgetSortKind.Date
    : DashboardWidgetSortKind.Text;
}

// The boxes of this table's cells: a number's, and any other value's.
const NUMBER_CELL_CLASS_NAME: string =
  "px-3 py-1.5 text-xs text-right tabular-nums";
const CELL_CLASS_NAME: string = "px-3 py-1.5 text-xs text-gray-600";

/*
 * Table renderer for widgets bound to an EXTERNAL Data Source: runs the
 * stored query through /data-source/query (Table result kind) and renders
 * the returned rows. Styling mirrors the metric table widget so the two
 * modes are indistinguishable at a glance.
 *
 * Its columns are the query's; the widget says how each is shown (issue
 * #22006): whether, where, under which name, and how its values read
 * (Utils/Dashboard/DataSourceTableColumns). A hidden one still sorts the
 * rows. A widget saved before columns had settings draws them all, as the
 * query returns them.
 *
 * The rows come in the query's own order. A header click sorts the rows
 * the query returned (issue #5082): its column first one way, then the
 * other, then back to the query's order - remembered in the viewer's
 * browser, with the widget's own sort (arguments.sort) as the order
 * everyone starts on. The widget's Max Rows trims AFTER sorting, so "top
 * 10 by this column" means what it says; the connector's own row cap still
 * applies first, as the query decides what comes back.
 *
 * On a public dashboard (issue #10226) it is drawn only when it reads this
 * project's metrics: the dashboard's public PromQL route runs its stored
 * query and sends only the rows it draws - sorted the same way, as many as
 * its Max Rows - so a new sort there reads them again.
 */
const DashboardDataSourceTableComponent: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { isShort, isNarrow }: DashboardWidgetRoom = useDashboardWidgetRoom();
  /*
   * One line a row where there is little room, a value past 16rem cut there
   * and whole under the pointer: over the lines it takes, "/api/checkout"
   * broke in three, and left room for two rows.
   */
  const areRowsOneLine: boolean = isShort || isNarrow;
  const tableRoom: DashboardTableRoom = useDashboardTableRoom();
  const [result, setResult] = useState<DataSourceTableResult | null>(null);
  // Its query, while that comes back empty.
  const [emptyQueries, setEmptyQueries] = useState<Array<EmptyWidgetQuery>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);

  const storedColumnSettings: unknown = props.component.arguments.columns;
  const columnSettings: Array<DataSourceTableColumnSetting> | null =
    useMemo(() => {
      return readDataSourceTableColumns(storedColumnSettings);
    }, [storedColumnSettings]);

  // Every column the query returned, in the table's order, hidden or not.
  const arrangedColumns: Array<ArrangedDataSourceTableColumn> = useMemo(() => {
    return arrangeDataSourceTableColumns({
      returned: result?.columns || [],
      settings: columnSettings,
    });
  }, [result, columnSettings]);

  const columns: Array<ArrangedDataSourceTableColumn> = useMemo(() => {
    return arrangedColumns.filter(
      (arranged: ArrangedDataSourceTableColumn): boolean => {
        return arranged.isShown;
      },
    );
  }, [arrangedColumns]);

  const thresholdStyle: TableThresholdStyle = readTableThresholdStyle(
    props.component.arguments.thresholdStyle,
  );

  const sortColumns: Array<DashboardWidgetSortColumnInfo> = useMemo(() => {
    return arrangedColumns.map(
      (
        arranged: ArrangedDataSourceTableColumn,
      ): DashboardWidgetSortColumnInfo => {
        return {
          key: arranged.column.key,
          title: arranged.title,
          kind: getColumnSortKind(arranged.column),
          isTitleUserText: true,
        };
      },
    );
  }, [arrangedColumns]);

  // The query's order until a viewer or the widget's own sort says otherwise.
  const widgetSort: DashboardWidgetSortState = useDashboardWidgetSort({
    dashboardId: props.dashboardId,
    componentId: props.componentId.toString(),
    columns: sortColumns,
    // Before the first answer the columns are not known yet.
    areColumnsKnown: result !== null,
    savedSort: (props.component.arguments as Record<string, unknown>)[
      DASHBOARD_WIDGET_SORT_ARGUMENT
    ],
    builtInSort: null,
    onSavedSortChange: props.onWidgetSortChange,
  });

  useReportDashboardWidgetSortColumns(props.onWidgetSortColumnsChange, {
    columns: sortColumns,
    builtInSort: null,
  });

  // What the query returned, for the widget settings' column list.
  const { onWidgetTableResultChange } = props;

  useEffect(() => {
    if (result) {
      onWidgetTableResultChange?.(result);
    }
  }, [result, onWidgetTableResultChange]);

  const sortKey: string | null = widgetSort.sort?.column || null;
  const sortDirection: DashboardWidgetSortDirection =
    widgetSort.sort?.direction || DashboardWidgetSortDirection.Ascending;

  // The query it runs, signed in or on a public dashboard.
  const runnableQuery: DataSourceQueryConfig | undefined = useMemo(() => {
    return getRunnableDataSourceQueries(props.component.arguments.query)[0];
  }, [props.component.arguments.query]);

  const isConfigured: boolean = Boolean(runnableQuery);

  /*
   * What the table says until its query is set up, for where it is drawn:
   * a click opens its settings only on the board being edited (issue
   * #7160).
   */
  const setupMessage: string = getDashboardWidgetSetupLine(
    DashboardWidgetSetupNeed.Query,
    useDashboardWidgetPlace(props.isEditMode),
  );

  const queryConfig: DataSourceQueryConfig | undefined = runnableQuery;

  /*
   * On a public dashboard the server sends only the rows the table draws
   * (issue #10226): the ones its sort puts first, as many as its Max Rows.
   * So there a new sort of a table that keeps only some rows is a new
   * read; every other table sorts the rows it has, here. A table with
   * column settings asks again too: its own sort may be by a column it
   * hides, which only the server can go back to (issue #22006).
   */
  const maxRows: number | undefined = props.component.arguments.maxRows;
  const isSortedByServer: boolean =
    isPublicDashboard() &&
    (columnSettings !== null ||
      (maxRows !== undefined && maxRows !== null && maxRows > 0));
  const publicSortKey: string = isSortedByServer
    ? `${sortKey || ""}:${sortKey ? sortDirection : ""}`
    : "";

  const startAndEndDate: ReturnType<
    typeof RangeStartAndEndDateTimeUtil.getStartAndEndDate
  > = useMemo(() => {
    return RangeStartAndEndDateTimeUtil.getStartAndEndDate(
      props.dashboardStartAndEndDate,
    );
  }, [props.dashboardStartAndEndDate, props.refreshTick]);

  const fetchStateRef: React.MutableRefObject<{
    componentId: string;
    queryConfig: DataSourceQueryConfig | undefined;
    variables: Array<DashboardVariable> | undefined;
    startDate: Date | undefined;
    endDate: Date | undefined;
    sort: DashboardWidgetSortChoice | null;
  }> = useRef({
    componentId: props.componentId.toString(),
    queryConfig: queryConfig,
    variables: props.variables,
    startDate: startAndEndDate?.startValue,
    endDate: startAndEndDate?.endValue,
    sort: widgetSort.sort || null,
  });
  fetchStateRef.current = {
    componentId: props.componentId.toString(),
    queryConfig: queryConfig,
    variables: props.variables,
    startDate: startAndEndDate?.startValue,
    endDate: startAndEndDate?.endValue,
    sort: widgetSort.sort || null,
  };

  // Monotonic id of the newest fetch — see the staleness guard below.
  const fetchSequenceRef: React.MutableRefObject<number> = useRef(0);

  const fetchRows: () => Promise<void> = useCallback(async () => {
    const state: typeof fetchStateRef.current = fetchStateRef.current;
    /*
     * Staleness guard: refresh ticks and config edits can overlap slow
     * requests — only the NEWEST fetch may write state, or an old
     * response would overwrite a newer result (and clear a newer error).
     */
    const fetchId: number = ++fetchSequenceRef.current;
    setIsLoading(true);

    if (!state.queryConfig || !state.startDate || !state.endDate) {
      setIsLoading(false);
      return;
    }

    try {
      /*
       * The query with the dashboard's variables filled the way its source
       * reads them; a public dashboard's route fills its own.
       */
      const filledQuery: string | Promise<string> = isPublicDashboard()
        ? ""
        : fillDataSourceVariables({
            queryConfig: state.queryConfig,
            variables: state.variables,
          });
      // Sent at once unless the source's type must be read first.
      const query: string =
        typeof filledQuery === "string" ? filledQuery : await filledQuery;

      // A public dashboard's stored query, by this widget, in its sort.
      const fetched: DataSourceTableResult = isPublicDashboard()
        ? await DataSourceQueryUtil.fetchPublicTable({
            target: {
              componentId: state.componentId,
              queryIndex: 0,
              variables: state.variables,
            },
            startDate: state.startDate,
            endDate: state.endDate,
            sort: state.sort,
          })
        : await DataSourceQueryUtil.fetchTable({
            queryConfig: { ...state.queryConfig, query },
            startDate: state.startDate,
            endDate: state.endDate,
          });
      const emptyQuery: EmptyWidgetQuery | null = getEmptyWidgetQuery({
        queryConfig: state.queryConfig,
        filledQuery: query,
        isEmpty: fetched.rows.length === 0,
        startDate: state.startDate,
        endDate: state.endDate,
        // A table draws its query's values at the end of the time range.
        isInstant: true,
      });
      if (fetchId !== fetchSequenceRef.current) {
        return;
      }
      setResult(fetched);
      setEmptyQueries(emptyQuery ? [emptyQuery] : []);
      setError("");
    } catch (err: unknown) {
      if (fetchId !== fetchSequenceRef.current) {
        return;
      }
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  }, []);

  useEffect(() => {
    fetchRows();
  }, [
    startAndEndDate,
    queryConfig,
    props.variables,
    props.refreshTick,
    publicSortKey,
    fetchRows,
  ]);

  const sortedRows: Array<{ [key: string]: JSONValue }> = useMemo(() => {
    return sortDataSourceTableRows(result?.rows || [], sortKey, sortDirection);
  }, [result, sortKey, sortDirection]);

  /*
   * The widget's own row cap, applied AFTER sorting so "top 10 by this
   * column" means what it says. The connector's cap already ran server-side
   * — this only trims what gets drawn.
   */
  const visibleRows: Array<{ [key: string]: JSONValue }> = useMemo(() => {
    return capDataSourceTableRows(
      sortedRows,
      props.component.arguments.maxRows,
    );
  }, [sortedRows, props.component.arguments.maxRows]);

  // A cell's words. A number is written by its own cell (DashboardTableValueCell).
  const formatCell: (
    value: JSONValue,
    column: DataSourceTableColumn,
  ) => string = useCallback(
    (value: JSONValue, column: DataSourceTableColumn): string => {
      if (value === null || value === undefined) {
        return EMPTY_VALUE_MARK;
      }
      if (isDateColumn(column)) {
        const parsed: Date = new Date(String(value));
        return isNaN(parsed.getTime())
          ? String(value)
          : parsed.toLocaleString(getReaderNumberLocale());
      }
      return String(value);
    },
    [],
  );

  /*
   * A narrow widget's dates are as short as tells its rows apart, whole under
   * the pointer: written out, one took two lines and half of the widget.
   */
  const rowTimeLabellers: Map<string, DashboardRowTimeLabeller> =
    useMemo(() => {
      const labellers: Map<string, DashboardRowTimeLabeller> = new Map();

      for (const { column } of isNarrow ? columns : []) {
        if (isDateColumn(column)) {
          labellers.set(
            column.key,
            getDashboardRowTimeLabeller(
              visibleRows.map((row: { [key: string]: JSONValue }): string => {
                return String(row[column.key] ?? "");
              }),
            ),
          );
        }
      }

      return labellers;
    }, [isNarrow, columns, visibleRows]);

  const title: string | undefined = props.component.arguments.tableTitle;
  const description: string | undefined =
    props.component.arguments.tableDescription;

  /*
   * Its columns as wide as each person makes them: a number is never cut,
   * any other value gives way to 8rem (the first, the row's name, to 10rem).
   */
  const widgetColumns: DashboardWidgetColumns = useDashboardWidgetColumns(
    columns.map(
      (
        { column }: ArrangedDataSourceTableColumn,
        index: number,
      ): DashboardWidgetColumn => {
        return {
          id: column.key,
          kind: isNumberColumn(column)
            ? ColumnWidthKind.Whole
            : index === 0
              ? ColumnWidthKind.Name
              : ColumnWidthKind.Text,
        };
      },
    ),
  );

  const noDataReason: string = useWhyWidgetIsEmpty({
    emptyQueries: emptyQueries,
    isSomethingDrawn: false,
    onEmptyQueriesChange: props.onWidgetEmptyQueriesChange,
  });

  // A public dashboard is served no query of it to run: nothing to draw.
  if (isPublicDashboard() && !isConfigured) {
    return <DataSourceWidgetPlaceholder icon={IconProp.TableCells} />;
  }

  if (!isConfigured) {
    return (
      <div className="flex flex-col items-center justify-center w-full h-full gap-1.5">
        <div className="w-10 h-10 rounded-full bg-indigo-50 flex items-center justify-center">
          <div className="h-5 w-5 text-indigo-300">
            <Icon icon={IconProp.TableCells} className="h-5 w-5" />
          </div>
        </div>
        <p className={DASHBOARD_WIDGET_SETUP_NAME_CLASS_NAME}>
          {title || translator.translateText("Data Source Table")}
        </p>
        <p
          className={DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME}
          data-testid={DASHBOARD_WIDGET_SETUP_LINE_TEST_ID}
        >
          {translator.translateText(setupMessage)}
        </p>
      </div>
    );
  }

  if (isLoading && !result) {
    return (
      <div className="h-full flex flex-col animate-pulse p-1">
        <div className="h-3 w-24 bg-gray-100 rounded mb-3"></div>
        <div className="flex-1 space-y-2">
          {Array.from({ length: 5 }).map((_: unknown, i: number) => {
            return (
              <div key={i} className="flex gap-4">
                <div className="h-3 w-28 bg-gray-50 rounded"></div>
                <div className="h-3 w-14 bg-gray-50 rounded ml-auto"></div>
              </div>
            );
          })}
        </div>
      </div>
    );
  }

  if (error) {
    return <DashboardWidgetError icon={IconProp.TableCells} error={error} />;
  }

  const isTruncated: boolean =
    Boolean(result?.truncated) || visibleRows.length < sortedRows.length;
  const rowCountText: string = `${translator.translatePlural(
    { one: "{{count}} row", other: "{{count}} rows" },
    visibleRows.length,
  )}${isTruncated ? ` ${translator.translateText("(truncated)")}` : ""}`;

  /*
   * One cell. A number is drawn as a metric table's (DashboardTableValueCell):
   * its unit, its decimals, its thresholds and its mappings. A date is
   * written for its reader, on one line. Any other value is the query's own
   * words, read the way they are written: over the lines it takes, or on one
   * line (above). Its column keeps room for them (DashboardTableTextRoom),
   * and a word longer than that breaks before it pushes the numbers out
   * (#7524).
   */
  const renderCell: (
    value: JSONValue,
    arranged: ArrangedDataSourceTableColumn,
  ) => ReactElement = (
    value: JSONValue,
    arranged: ArrangedDataSourceTableColumn,
  ): ReactElement => {
    const { column, setting }: ArrangedDataSourceTableColumn = arranged;
    const isEmpty: boolean = value === null || value === undefined;

    if (isNumberColumn(column) && (isEmpty || typeof value === "number")) {
      return (
        <DashboardTableValueCell
          key={column.key}
          value={typeof value === "number" ? value : undefined}
          column={{
            decimals: setting.decimals,
            unit: setting.unit,
            factor: 1,
            thresholds: setting.thresholds || null,
            valueMappings: setting.valueMappings || null,
          }}
          defaultDecimals={undefined}
          thresholdStyle={thresholdStyle}
          cellClassName={NUMBER_CELL_CLASS_NAME}
          valueClassName="text-gray-600"
        />
      );
    }

    const text: string = formatCell(value ?? null, column);

    if (isDateColumn(column) && !isEmpty) {
      const shortText: string | null =
        rowTimeLabellers.get(column.key)?.(String(value)) || null;

      return (
        <td
          key={column.key}
          title={shortText ? text : undefined}
          className={`${CELL_CLASS_NAME} whitespace-nowrap`}
        >
          {shortText || text}
        </td>
      );
    }

    const mapping: DashboardValueMapping | null = findValueMapping({
      value: isEmpty ? null : String(value),
      mappings: setting.valueMappings,
    });

    if (mapping) {
      return (
        <td
          key={column.key}
          className={CELL_CLASS_NAME}
          title={isEmpty ? undefined : text}
        >
          <DashboardMappedValue
            mapping={mapping}
            valueText={isEmpty ? undefined : text}
            isValueShown={setting.valueMappings?.isValueShown === true}
          />
        </td>
      );
    }

    /*
     * The words are a box of their own in the cell: a cell cannot be as wide
     * as its words, which is what keeps an English name on an Arabic board
     * under its column's name (IsolatedLine).
     */
    return (
      <td
        key={column.key}
        className={CELL_CLASS_NAME}
        title={areRowsOneLine && text ? text : undefined}
      >
        <DashboardTableTextRoom
          text={text}
          room={areRowsOneLine ? TableTextRoom.Line : TableTextRoom.Lines}
        >
          <DashboardWidgetLine
            text={text}
            className={
              areRowsOneLine
                ? WIDGET_TABLE_NAME_LINE_CLASS_NAME
                : WIDGET_TABLE_TEXT_CELL_CLASS_NAME
            }
          />
        </DashboardTableTextRoom>
      </td>
    );
  };

  return (
    <div
      className="h-full overflow-auto flex flex-col"
      style={{
        opacity: isLoading ? 0.5 : 1,
        transition: "opacity 0.2s ease-in-out",
      }}
    >
      <DashboardTableHeader
        title={title}
        description={description}
        rowCount={rowCountText}
        rowCountText={rowCountText}
        rowCountNumber={translator.formatNumber(visibleRows.length)}
      />
      {columns.length === 0 || (isNarrow && visibleRows.length === 0) ? (
        <div className="min-h-0 flex-1">
          <DashboardWidgetEmpty
            icon={IconProp.TableCells}
            message={
              columns.length === 0 && arrangedColumns.length > 0
                ? "Every column of this table is hidden."
                : "No rows returned."
            }
            reason={noDataReason}
          />
        </div>
      ) : (
        <div
          className={`flex-1 overflow-auto rounded-md border border-gray-100 ${
            isShort ? "" : "mx-1 mb-1"
          }`}
        >
          {widgetColumns.resizable.styles}
          <table
            className={`${widgetColumns.tableWidthClassName} text-sm text-left ${tableRoom.tableClassName}`}
            {...widgetColumns.resizable.tableAttributes}
          >
            <thead className="text-xs text-gray-400 uppercase bg-gray-50/80 sticky top-0 border-b border-gray-100">
              <tr>
                {columns.map(
                  ({
                    column,
                    title: label,
                  }: ArrangedDataSourceTableColumn): ReactElement => {
                    return (
                      <DashboardSortableColumnHeader
                        key={column.key}
                        label={label}
                        // The query's names, or an editor's: as written.
                        isLabelUserText={true}
                        alignRight={isNumberColumn(column)}
                        paddingClassName={
                          tableRoom.headerPaddingClassName || "px-3 py-2"
                        }
                        sortColumn={findDashboardWidgetSortColumn(
                          sortColumns,
                          column.key,
                        )}
                        sort={widgetSort.sort}
                        onSortClick={widgetSort.onColumnClick}
                        resize={widgetColumns.getResize(column.key)}
                      />
                    );
                  },
                )}
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-50">
              {visibleRows.map(
                (
                  row: { [key: string]: JSONValue },
                  rowIndex: number,
                ): ReactElement => {
                  return (
                    <tr key={rowIndex} className="hover:bg-gray-50/60">
                      {columns.map(
                        (
                          arranged: ArrangedDataSourceTableColumn,
                        ): ReactElement => {
                          return renderCell(
                            row[arranged.column.key] ?? null,
                            arranged,
                          );
                        },
                      )}
                    </tr>
                  );
                },
              )}
              {/*
               * The query named its columns and returned no row: the
               * headers stay, over the readable no-data row every list
               * draws (#8038). It drew the headers over nothing at all.
               */}
              {visibleRows.length === 0 && (
                <tr>
                  <td
                    colSpan={columns.length}
                    className={DASHBOARD_WIDGET_EMPTY_ROW_CLASS_NAME}
                  >
                    {translator.translateText("No rows returned.")}
                    <DashboardWidgetNoDataReason reason={noDataReason} />
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(
      prev.dashboardStartAndEndDate,
      next.dashboardStartAndEndDate,
    )
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(prev.component.arguments, next.component.arguments)
  ) {
    return false;
  }

  return JSONFunctions.deepEqual(prev.variables, next.variables);
}

export default React.memo(DashboardDataSourceTableComponent, arePropsEqual);
