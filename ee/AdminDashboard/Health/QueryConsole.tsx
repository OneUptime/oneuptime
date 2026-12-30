import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import CodeType from "Common/Types/Code/CodeType";
import { formatReaderNumber } from "Common/Types/DateLanguage";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  findDropdownOption,
  getNamedDropdownOption,
  readPickedDropdownValue,
} from "Common/UI/Components/Dropdown/DropdownChoices";
import CodeEditor from "Common/UI/Components/CodeEditor/CodeEditor";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import API from "Common/UI/Utils/API/API";
import useClipboardCopy, {
  ClipboardCopy,
} from "Common/UI/Utils/UseClipboardCopy";
import { APP_API_URL } from "Common/UI/Config";
import HealthLicenseRequired, {
  isHealthLicenseRequiredError,
} from "./HealthLicenseRequired";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import {
  formatInline,
  translateText,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { formatMillisecondsIn } from "./HealthUnits";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";

type QueryEngine = "postgres" | "clickhouse" | "redis";

interface EngineConfig {
  key: QueryEngine;
  label: string;
  codeType: CodeType;
  placeholder: string;
  // Whether this engine returns tabular results (and therefore supports a row limit).
  tabular: boolean;
  samples: Array<{ label: string; query: string }>;
}

const ENGINES: Array<EngineConfig> = [
  {
    key: "postgres",
    label: "PostgreSQL",
    codeType: CodeType.SQL,
    placeholder: 'SELECT * FROM "User" ORDER BY "createdAt" DESC LIMIT 50;',
    tabular: true,
    samples: [
      {
        label: "Database size",
        query:
          "SELECT pg_size_pretty(pg_database_size(current_database())) AS size;",
      },
      {
        label: "Largest tables",
        query:
          "SELECT relname AS table, pg_size_pretty(pg_total_relation_size(relid)) AS size\nFROM pg_stat_user_tables\nORDER BY pg_total_relation_size(relid) DESC\nLIMIT 20;",
      },
      {
        label: "Active connections",
        query:
          "SELECT state, count(*)\nFROM pg_stat_activity\nWHERE datname = current_database()\nGROUP BY state\nORDER BY count DESC;",
      },
      {
        label: "List tables",
        query:
          "SELECT table_name\nFROM information_schema.tables\nWHERE table_schema = 'public'\nORDER BY table_name;",
      },
    ],
  },
  {
    key: "clickhouse",
    label: "ClickHouse",
    codeType: CodeType.SQL,
    placeholder:
      "SELECT * FROM system.tables WHERE database = currentDatabase() LIMIT 50;",
    tabular: true,
    samples: [
      {
        label: "Tables in database",
        query:
          "SELECT name, engine, total_rows, formatReadableSize(total_bytes) AS size\nFROM system.tables\nWHERE database = currentDatabase()\nORDER BY total_bytes DESC;",
      },
      {
        label: "Largest tables by parts",
        query:
          "SELECT table, count() AS parts, formatReadableSize(sum(bytes_on_disk)) AS size\nFROM system.parts\nWHERE active\nGROUP BY table\nORDER BY sum(bytes_on_disk) DESC\nLIMIT 20;",
      },
      {
        label: "Recent errors",
        query:
          "SELECT name, code, value AS count, last_error_time\nFROM system.errors\nWHERE value > 0\nORDER BY last_error_time DESC\nLIMIT 20;",
      },
      { label: "Server version", query: "SELECT version();" },
    ],
  },
  {
    key: "redis",
    label: "Valkey",
    codeType: CodeType.Text,
    placeholder:
      "# One command per line, redis-cli style.\nDBSIZE\nINFO server\nKEYS *",
    tabular: false,
    samples: [
      { label: "Database size", query: "DBSIZE" },
      { label: "Server info", query: "INFO server" },
      { label: "Memory info", query: "INFO memory" },
      { label: "Scan first 50 keys", query: "SCAN 0 COUNT 50" },
    ],
  },
];

const ROW_LIMIT_OPTIONS: Array<number> = [50, 100, 500, 1000];
const HISTORY_LIMIT: number = 25;
const HISTORY_KEY_PREFIX: string = "oneuptime-admin-query-history-";

interface HistoryEntry {
  query: string;
  at: number;
}

// --- Result shapes the console renders -----------------------------------

interface TableResult {
  kind: "table";
  columns: Array<string>;
  columnTypes: Array<{ name: string; type: string }>;
  rows: JSONArray;
  rowsReturned: number;
  totalRows: number;
  affectedRows: number | null;
  truncated: boolean;
  readOnly: boolean;
  executionTimeMs: number;
  message: string | null;
}

interface RedisCommandResult {
  command: string;
  ok: boolean;
  reply?: JSONValue;
  error?: string;
}

interface RedisResult {
  kind: "redis";
  results: Array<RedisCommandResult>;
  commandsRun: number;
  readOnly: boolean;
  executionTimeMs: number;
}

interface ErrorResult {
  kind: "error";
  error: string;
  executionTimeMs: number | null;
}

// The console answered 402 because of the license (see HealthLicenseRequired).
interface LicenseRequiredResult {
  kind: "licenseRequired";
}

type ConsoleResult =
  | TableResult
  | RedisResult
  | ErrorResult
  | LicenseRequiredResult;

// --- Helpers --------------------------------------------------------------

const getEngineConfig: (engine: QueryEngine) => EngineConfig = (
  engine: QueryEngine,
): EngineConfig => {
  return (
    ENGINES.find((config: EngineConfig): boolean => {
      return config.key === engine;
    }) || ENGINES[0]!
  );
};

const loadHistory: (engine: QueryEngine) => Array<HistoryEntry> = (
  engine: QueryEngine,
): Array<HistoryEntry> => {
  try {
    const raw: string | null = window.localStorage.getItem(
      `${HISTORY_KEY_PREFIX}${engine}`,
    );
    if (!raw) {
      return [];
    }
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? (parsed as Array<HistoryEntry>) : [];
  } catch {
    return [];
  }
};

const saveHistory: (
  engine: QueryEngine,
  entries: Array<HistoryEntry>,
) => void = (engine: QueryEngine, entries: Array<HistoryEntry>): void => {
  try {
    window.localStorage.setItem(
      `${HISTORY_KEY_PREFIX}${engine}`,
      JSON.stringify(entries),
    );
  } catch {
    // Best-effort — history is a convenience, not critical.
  }
};

// Convert a single cell to a readable string for CSV / copy export.
const cellToText: (value: JSONValue) => string = (value: JSONValue): string => {
  if (value === null || value === undefined) {
    return "";
  }
  if (typeof value === "object") {
    return JSON.stringify(value);
  }
  return String(value);
};

// A CSV value needs quoting when it contains a quote, comma or newline.
const CSV_QUOTE_PATTERN: RegExp = /[",\n\r]/;

const toCSV: (columns: Array<string>, rows: JSONArray) => string = (
  columns: Array<string>,
  rows: JSONArray,
): string => {
  const escape: (value: string) => string = (value: string): string => {
    if (CSV_QUOTE_PATTERN.test(value)) {
      return `"${value.replace(/"/g, '""')}"`;
    }
    return value;
  };

  const header: string = columns.map(escape).join(",");
  const body: Array<string> = rows.map((row: JSONValue): string => {
    const rowObject: JSONObject = (row || {}) as JSONObject;
    return columns
      .map((column: string): string => {
        return escape(cellToText(rowObject[column] as JSONValue));
      })
      .join(",");
  });

  return [header, ...body].join("\n");
};

const downloadFile: (
  content: string,
  filename: string,
  mimeType: string,
) => void = (content: string, filename: string, mimeType: string): void => {
  const blob: Blob = new Blob([content], { type: mimeType });
  const url: string = window.URL.createObjectURL(blob);
  const anchor: HTMLAnchorElement = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  document.body.appendChild(anchor);
  anchor.click();
  document.body.removeChild(anchor);
  window.URL.revokeObjectURL(url);
};

const renderCell: (value: JSONValue) => ReactElement = (
  value: JSONValue,
): ReactElement => {
  if (value === null || value === undefined) {
    return <span className="text-gray-500 italic">{SQL_NULL}</span>;
  }
  if (typeof value === "object") {
    return <span className="font-mono text-xs">{JSON.stringify(value)}</span>;
  }
  if (typeof value === "boolean") {
    return <span className="font-mono">{String(value)}</span>;
  }
  return <span>{String(value)}</span>;
};

/*
 * Each result column's id, as its width is remembered: its name - so a
 * column a person widened stays wide for the next query that returns it -
 * with "#2", "#3" after a name the result repeats.
 */
const getResultColumnIds: (columns: Array<string>) => Array<string> = (
  columns: Array<string>,
): Array<string> => {
  const timesSeen: Map<string, number> = new Map();

  return columns.map((column: string): string => {
    const times: number = (timesSeen.get(column) || 0) + 1;

    timesSeen.set(column, times);

    return times === 1 ? column : `${column}#${times}`;
  });
};

// --- Component ------------------------------------------------------------

// SQL's null, drawn as SQL writes it in every language.
const SQL_NULL: string = "NULL";

const QueryConsoleContent: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [engine, setEngine] = useState<QueryEngine>("postgres");
  const [queries, setQueries] = useState<Record<QueryEngine, string>>({
    postgres: "",
    clickhouse: "",
    redis: "",
  });
  const [readOnly, setReadOnly] = useState<boolean>(true);
  const readOnlySwitchId: string = useId();
  const [maxRows, setMaxRows] = useState<number>(100);
  const rowLimitPickerId: string = useId();
  const rowLimitOptions: Array<DropdownOption> = ROW_LIMIT_OPTIONS.map(
    (option: number): DropdownOption => {
      return getNamedDropdownOption(option, formatReaderNumber(option));
    },
  );
  const examplePickerId: string = useId();
  // How many examples were loaded: the examples picker is drawn afresh after each.
  const [examplesPicked, setExamplesPicked] = useState<number>(0);
  const [isRunning, setIsRunning] = useState<boolean>(false);
  const [result, setResult] = useState<ConsoleResult | null>(null);
  const [history, setHistory] = useState<Array<HistoryEntry>>([]);
  /*
   * Copy JSON says "Copied!" once the rows are on the clipboard and "Copy
   * failed" when the browser refused. It used to say nothing either way, and
   * do nothing at all on a page served over plain http (issue #5132).
   */
  const resultClipboard: ClipboardCopy = useClipboardCopy();

  /*
   * A result's columns as wide as a person makes them (Common's
   * Table/ColumnResize), remembered per engine: a long value gives way and
   * shows in full under the pointer. The row number is as wide as it is.
   */
  const resultColumnIds: Array<string> = getResultColumnIds(
    result && result.kind === "table" ? result.columns : [],
  );
  const resultColumns: ResizableColumns = useResizableColumns({
    tableKey: `admin-query-console-${engine}-table`,
    columns: resultColumnIds.map(
      (id: string, index: number): { id: string; cellNumber: number } => {
        return { id: id, cellNumber: index + 2 };
      },
    ),
  });

  const config: EngineConfig = getEngineConfig(engine);

  useEffect(() => {
    setHistory(loadHistory(engine));
  }, [engine]);

  const addToHistory: (query: string) => void = (query: string): void => {
    const trimmed: string = query.trim();
    if (!trimmed) {
      return;
    }

    const existing: Array<HistoryEntry> = loadHistory(engine).filter(
      (entry: HistoryEntry): boolean => {
        return entry.query !== trimmed;
      },
    );
    const updated: Array<HistoryEntry> = [
      { query: trimmed, at: Date.now() },
      ...existing,
    ].slice(0, HISTORY_LIMIT);

    saveHistory(engine, updated);
    setHistory(updated);
  };

  const runQuery: () => Promise<void> = async (): Promise<void> => {
    const query: string = (queries[engine] || "").trim();

    if (!query || isRunning) {
      return;
    }

    setIsRunning(true);
    setResult(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            `/admin/health/query/${engine}`,
          ),
          data: {
            query,
            readOnly,
            maxRows,
          },
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const data: JSONObject = response.data;

      if (!data["success"]) {
        setResult({
          kind: "error",
          error:
            String(data["error"] || "") ||
            (translateText("Query failed.") as string),
          executionTimeMs:
            typeof data["executionTimeMs"] === "number"
              ? (data["executionTimeMs"] as number)
              : null,
        });
      } else if (engine === "redis") {
        setResult({
          kind: "redis",
          results: (data["results"] ||
            []) as unknown as Array<RedisCommandResult>,
          commandsRun: Number(data["commandsRun"] || 0),
          readOnly: Boolean(data["readOnly"]),
          executionTimeMs: Number(data["executionTimeMs"] || 0),
        });
      } else {
        setResult({
          kind: "table",
          columns: (data["columns"] || []) as Array<string>,
          columnTypes: (data["columnTypes"] || []) as Array<{
            name: string;
            type: string;
          }>,
          rows: (data["rows"] || []) as JSONArray,
          rowsReturned: Number(data["rowsReturned"] || 0),
          totalRows: Number(data["totalRows"] || 0),
          affectedRows:
            typeof data["affectedRows"] === "number"
              ? (data["affectedRows"] as number)
              : null,
          truncated: Boolean(data["truncated"]),
          readOnly: Boolean(data["readOnly"]),
          executionTimeMs: Number(data["executionTimeMs"] || 0),
          message:
            typeof data["message"] === "string"
              ? (data["message"] as string)
              : null,
        });
      }

      addToHistory(query);
    } catch (err) {
      if (isHealthLicenseRequiredError(err)) {
        setResult({ kind: "licenseRequired" });
        return;
      }

      setResult({
        kind: "error",
        error: API.getFriendlyMessage(err),
        executionTimeMs: null,
      });
    } finally {
      setIsRunning(false);
    }
  };

  // Keep the latest runQuery reachable from the (once-bound) keydown handler.
  const runQueryRef: React.MutableRefObject<() => Promise<void>> =
    useRef(runQuery);
  runQueryRef.current = runQuery;

  useEffect(() => {
    const handler: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
        event.preventDefault();
        runQueryRef.current().catch(() => {
          // handled via setResult
        });
      }
    };

    window.addEventListener("keydown", handler);
    return () => {
      window.removeEventListener("keydown", handler);
    };
  }, []);

  const setQueryForEngine: (value: string) => void = (value: string): void => {
    setQueries((previous: Record<QueryEngine, string>) => {
      return { ...previous, [engine]: value };
    });
  };

  const renderEngineSelector: () => ReactElement = (): ReactElement => {
    return (
      <div className="inline-flex rounded-md border border-gray-300 bg-gray-50 p-1">
        {ENGINES.map((engineConfig: EngineConfig): ReactElement => {
          const isActive: boolean = engineConfig.key === engine;
          return (
            <button
              key={engineConfig.key}
              type="button"
              onClick={() => {
                setEngine(engineConfig.key);
                setResult(null);
              }}
              className={`px-4 py-1.5 text-sm font-medium rounded transition-colors ${
                isActive
                  ? "bg-white text-indigo-600 shadow-sm"
                  : "text-gray-500 hover:text-gray-700"
              }`}
            >
              {translator.translateText(engineConfig.label) ||
                engineConfig.label}
            </button>
          );
        })}
      </div>
    );
  };

  const renderControls: () => ReactElement = (): ReactElement => {
    return (
      <div className="flex flex-wrap items-center gap-4 mt-4">
        <Button
          title="Run"
          icon={IconProp.Play}
          buttonStyle={ButtonStyleType.PRIMARY}
          buttonSize={ButtonSize.Normal}
          isLoading={isRunning}
          disabled={!(queries[engine] || "").trim()}
          onClick={() => {
            runQuery().catch(() => {
              // handled via setResult
            });
          }}
        />
        <span className="text-xs text-gray-500 -ml-2">
          {translator.translateText("⌘ / Ctrl + ↵")}
        </span>

        <div className="flex items-center gap-2">
          {/*
           * The toolbar's own label style, so it reads like "Row limit"
           * beside it - and a real label: it names the switch, and pressing
           * it flips the switch.
           */}
          <Toggle
            id={readOnlySwitchId}
            value={readOnly}
            onChange={(value: boolean) => {
              setReadOnly(value);
            }}
          />
          <label
            htmlFor={readOnlySwitchId}
            className="cursor-pointer text-sm text-gray-600"
          >
            {translator.translateText("Read-only")}
          </label>
        </div>

        {config.tabular ? (
          <div className="flex items-center gap-2">
            <label htmlFor={rowLimitPickerId} className="text-sm text-gray-600">
              {translator.translateText("Row limit")}
            </label>
            <Dropdown
              inputId={rowLimitPickerId}
              className="relative w-28 overflow-visible"
              // A number of rows, drawn as it is.
              options={rowLimitOptions}
              value={findDropdownOption(rowLimitOptions, maxRows)}
              // A query always returns at most some number of rows.
              isClearable={false}
              onChange={(
                next: DropdownValue | Array<DropdownValue> | null,
              ): void => {
                const picked: string | null = readPickedDropdownValue(next);

                if (picked !== null) {
                  setMaxRows(Number(picked));
                }
              }}
            />
          </div>
        ) : (
          <></>
        )}

        <div className="flex items-center gap-2">
          <label htmlFor={examplePickerId} className="text-sm text-gray-600">
            {translator.translateText("Examples")}
          </label>
          {/*
           * Picking an example loads it and leaves the picker on its prompt
           * again (a new key draws it afresh): it is an action, not a
           * setting the console keeps.
           */}
          <Dropdown
            key={`${engine}-${examplesPicked}`}
            inputId={examplePickerId}
            className="relative w-72 max-w-full overflow-visible"
            placeholder={translator.translateText(
              "Load an example… (replaces editor)",
            )}
            isPlaceholderTranslated={true}
            options={config.samples.map(
              (sample: { label: string; query: string }): DropdownOption => {
                return getNamedDropdownOption(sample.label, sample.label);
              },
            )}
            isClearable={false}
            onChange={(
              next: DropdownValue | Array<DropdownValue> | null,
            ): void => {
              const selected: EngineConfig["samples"][number] | undefined =
                config.samples.find(
                  (sample: { label: string; query: string }): boolean => {
                    return sample.label === readPickedDropdownValue(next);
                  },
                );
              if (selected) {
                setQueryForEngine(selected.query);
              }
              setExamplesPicked((count: number): number => {
                return count + 1;
              });
            }}
          />
        </div>

        <Button
          title="Clear"
          icon={IconProp.Close}
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={ButtonSize.Normal}
          onClick={() => {
            setQueryForEngine("");
            setResult(null);
          }}
        />
      </div>
    );
  };

  const renderTableResult: (tableResult: TableResult) => ReactElement = (
    tableResult: TableResult,
  ): ReactElement => {
    /*
     * Only statements with NO result set at all (DDL, writes, ClickHouse
     * command() no-ops) collapse into a success alert. A read that returns
     * columns but zero rows is still a real (empty) result set - render it as
     * an empty table below so "ran but matched nothing" is distinguishable
     * from "non-query statement".
     */
    if (tableResult.columns.length === 0) {
      return (
        <Alert
          type={AlertType.SUCCESS}
          title={
            tableResult.message ||
            (tableResult.affectedRows !== null
              ? translator.translatePlural(
                  {
                    one: "Statement executed in {{duration}}. {{count}} row affected.",
                    other:
                      "Statement executed in {{duration}}. {{count}} rows affected.",
                  },
                  tableResult.affectedRows,
                  {
                    duration: formatMillisecondsIn(
                      tableResult.executionTimeMs,
                      translator,
                    ),
                  },
                )
              : translator.translateTemplate(
                  "Statement executed in {{duration}}. No rows returned.",
                  {
                    duration: formatMillisecondsIn(
                      tableResult.executionTimeMs,
                      translator,
                    ),
                  },
                ))
          }
        />
      );
    }

    return (
      <div>
        <div className="flex flex-wrap items-center justify-between gap-2 mb-3">
          <div className="text-sm text-gray-500">
            <span className="font-medium text-gray-700">
              {translator.translatePlural(
                { one: "{{count}} row", other: "{{count}} rows" },
                tableResult.rowsReturned,
              )}
            </span>
            {tableResult.truncated ? (
              <span className="text-yellow-600">
                {" "}
                {translator.translateText(
                  "(truncated — more rows available; increase the row limit to see more)",
                )}
              </span>
            ) : (
              <></>
            )}
            {formatInline(
              [
                "",
                formatMillisecondsIn(tableResult.executionTimeMs, translator),
              ],
              translator,
            )}
          </div>
          <div className="flex items-center gap-2">
            <Button
              title={
                resultClipboard.isCopied
                  ? "Copied!"
                  : resultClipboard.isFailed
                    ? "Copy failed"
                    : "Copy JSON"
              }
              icon={
                resultClipboard.isCopied
                  ? IconProp.Check
                  : resultClipboard.isFailed
                    ? IconProp.Alert
                    : IconProp.Copy
              }
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              dataTestId="query-console-copy-json"
              onClick={() => {
                void resultClipboard.copy(
                  JSON.stringify(tableResult.rows, null, 2),
                );
              }}
            />
            <Button
              title="Download CSV"
              icon={IconProp.Download}
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              onClick={() => {
                downloadFile(
                  toCSV(tableResult.columns, tableResult.rows),
                  `query-result-${engine}.csv`,
                  "text/csv",
                );
              }}
            />
          </div>
        </div>

        <div className="overflow-auto max-h-[28rem] rounded-lg border border-gray-200">
          {resultColumns.styles}
          <table
            className={`${resultColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200 text-sm`}
            {...resultColumns.tableAttributes}
          >
            <thead className="bg-gray-50 sticky top-0 z-10">
              <tr>
                <th className="px-3 py-2 text-left text-xs font-medium text-gray-500 w-12">
                  #
                </th>
                {tableResult.columns.map(
                  (column: string, index: number): ReactElement => {
                    const columnType:
                      | { name: string; type: string }
                      | undefined = tableResult.columnTypes.find(
                      (entry: { name: string }): boolean => {
                        return entry.name === column;
                      },
                    );
                    return (
                      <ResizableHeaderCell
                        key={`${column}-${index}`}
                        className="px-3 py-2 text-left text-xs font-semibold text-gray-600 whitespace-nowrap"
                        resize={resultColumns.getResize(
                          resultColumnIds[index] || column,
                          column,
                          ColumnWidthKind.Text,
                        )}
                      >
                        <span>{column}</span>
                        {columnType ? (
                          <span className="ml-1 font-normal text-gray-500">
                            {columnType.type}
                          </span>
                        ) : (
                          <></>
                        )}
                      </ResizableHeaderCell>
                    );
                  },
                )}
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-100 bg-white">
              {tableResult.rows.length === 0 ? (
                <tr>
                  <td
                    colSpan={tableResult.columns.length + 1}
                    className="px-3 py-6 text-center text-sm text-gray-500"
                  >
                    {translator.translateText(
                      "0 rows — the query ran successfully but matched no rows.",
                    )}
                  </td>
                </tr>
              ) : (
                <></>
              )}
              {tableResult.rows.map(
                (row: JSONValue, rowIndex: number): ReactElement => {
                  const rowObject: JSONObject = (row || {}) as JSONObject;
                  return (
                    <tr key={rowIndex} className="hover:bg-gray-50">
                      <td className="px-3 py-2 text-xs text-gray-500 tabular-nums">
                        {rowIndex + 1}
                      </td>
                      {tableResult.columns.map(
                        (column: string, columnIndex: number): ReactElement => {
                          return (
                            <td
                              key={`${rowIndex}-${columnIndex}`}
                              className="px-3 py-2 text-gray-700 max-w-md truncate align-top"
                              title={cellToText(rowObject[column] as JSONValue)}
                            >
                              {renderCell(rowObject[column] as JSONValue)}
                            </td>
                          );
                        },
                      )}
                    </tr>
                  );
                },
              )}
            </tbody>
          </table>
        </div>
      </div>
    );
  };

  const renderRedisResult: (redisResult: RedisResult) => ReactElement = (
    redisResult: RedisResult,
  ): ReactElement => {
    return (
      <div>
        <div className="text-sm text-gray-500 mb-3">
          <span className="font-medium text-gray-700">
            {translator.translatePlural(
              { one: "{{count}} command", other: "{{count}} commands" },
              redisResult.commandsRun,
            )}
          </span>
          {formatInline(
            ["", formatMillisecondsIn(redisResult.executionTimeMs, translator)],
            translator,
          )}
        </div>
        <div className="space-y-3">
          {redisResult.results.map(
            (item: RedisCommandResult, index: number): ReactElement => {
              return (
                <div
                  key={index}
                  className="rounded-lg border border-gray-200 overflow-hidden"
                >
                  <div className="bg-gray-50 px-3 py-2 font-mono text-xs text-gray-600 border-b border-gray-200">
                    {item.command}
                  </div>
                  <div className="px-3 py-2">
                    {item.ok ? (
                      <pre className="whitespace-pre-wrap break-words font-mono text-xs text-gray-800">
                        {typeof item.reply === "object" && item.reply !== null
                          ? JSON.stringify(item.reply, null, 2)
                          : item.reply === null || item.reply === undefined
                            ? "(nil)"
                            : String(item.reply)}
                      </pre>
                    ) : (
                      <span className="text-sm text-red-600">
                        <ErrorInSentence
                          message={item.error}
                          showWhereToLook={true}
                        />
                      </span>
                    )}
                  </div>
                </div>
              );
            },
          )}
        </div>
      </div>
    );
  };

  const renderResult: () => ReactElement = (): ReactElement => {
    if (!result) {
      return (
        <div className="text-sm text-gray-500 py-8 text-center">
          {translator.translateText("Run a query to see results here.")}
        </div>
      );
    }

    if (result.kind === "licenseRequired") {
      return <HealthLicenseRequired />;
    }

    if (result.kind === "error") {
      return (
        <Alert
          type={AlertType.DANGER}
          strongTitle="Query failed"
          title={
            <span className="font-mono whitespace-pre-wrap break-words">
              <ErrorInSentence message={result.error} showWhereToLook={true} />
            </span>
          }
        />
      );
    }

    if (result.kind === "redis") {
      return renderRedisResult(result);
    }

    return renderTableResult(result);
  };

  return (
    <div>
      {!readOnly ? (
        <Alert
          type={AlertType.WARNING}
          strongTitle="Read-only mode is off"
          title="Write and DDL statements WILL be executed against the live datastore. Proceed with caution."
          className="mb-5"
        />
      ) : (
        <></>
      )}

      <Card
        title="Query console"
        description="Run queries against this instance's datastores with its own credentials. Read-only mode (on by default) blocks writes but is not a sandbox: treat this as direct database access."
      >
        <div>
          {renderEngineSelector()}

          <div className="mt-4">
            <CodeEditor
              key={engine}
              type={config.codeType}
              initialValue={queries[engine]}
              value={queries[engine]}
              placeholder={config.placeholder}
              showLineNumbers={true}
              onChange={(value: string) => {
                setQueryForEngine(value);
              }}
            />
          </div>

          {renderControls()}
        </div>
      </Card>

      <Card title="Results">{renderResult()}</Card>

      {history.length > 0 ? (
        <Card
          title="Query history"
          description={translator.translateTemplate(
            "Your last {{datastore}} queries (stored in this browser only).",
            { datastore: config.label },
          )}
        >
          <div className="space-y-2">
            {history.map((entry: HistoryEntry, index: number): ReactElement => {
              return (
                <button
                  key={index}
                  type="button"
                  onClick={() => {
                    setQueryForEngine(entry.query);
                  }}
                  className="block w-full text-left rounded-md border border-gray-200 px-3 py-2 hover:border-indigo-300 hover:bg-indigo-50 transition-colors"
                >
                  <span className="font-mono text-xs text-gray-700 line-clamp-2 whitespace-pre-wrap break-words">
                    {entry.query}
                  </span>
                </button>
              );
            })}
          </div>
        </Card>
      ) : (
        <></>
      )}
    </div>
  );
};

/*
 * The core Health > Query Console page renders this content inside the Health
 * layout on the self-hosted Enterprise Edition. The server refuses the console
 * on OneUptime Cloud and without a license that covers instance health.
 */
export default QueryConsoleContent;
