import URL from "Common/Types/API/URL";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { formatDurationUnit } from "Common/Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import FleetLogLines, {
  DEFAULT_FLEET_LOG_FILTERS,
  FleetLogFilters,
  fleetLogFiltersToQuery,
} from "./FleetLogLines";
import { translationKey } from "Common/Types/Translator";
import { isErrorReference } from "Common/Types/Exception/UnexplainedError";
import { DIAGNOSTIC_LOGS_REFERENCE_PARAM } from "Common/UI/Utils/OneUptimeHealthLink";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";

type LogTab = "application" | "clickhouse" | "postgres" | "redis";

// The unit's symbol, as SI writes it in every language.
const MILLISECOND_SYMBOL: string = "\u00A0ms";

/*
 * A count of milliseconds as the reader's language writes the unit: "12 ms",
 * "12 мс" (Intl's short unit), not an English "ms" glued to the number
 * (#8599). An engine with no unit style writes the number in the reader's
 * digits and the unit's symbol.
 */
const formatMillisecondsIn: (
  value: unknown,
  translator: Translator,
) => string = (value: unknown, translator: Translator): string => {
  const count: number = Number(value);

  if (value === null || value === undefined || isNaN(count)) {
    return EMPTY_VALUE_MARK;
  }

  return (
    formatDurationUnit({
      part: { count, unit: "millisecond" },
      locale: translator.language,
      unitDisplay: "short",
      maximumFractionDigits: 0,
    }) || translator.formatNumber(count) + MILLISECOND_SYMBOL
  );
};

const TABS: Array<{ key: LogTab; label: string }> = [
  { key: "application", label: "Application" },
  { key: "clickhouse", label: "ClickHouse" },
  { key: "postgres", label: "Postgres" },
  { key: "redis", label: "Valkey" },
];

// Tailwind text colour for a log level.
const levelClass: (level: string) => string = (level: string): string => {
  const normalized: string = level.toUpperCase();

  if (normalized.includes("ERROR") || normalized === "FATAL") {
    return "text-red-400";
  }

  if (normalized.includes("WARN") || normalized === "CRITICAL") {
    return "text-amber-400";
  }

  if (normalized === "DEBUG" || normalized === "TRACE") {
    return "text-gray-500";
  }

  return "text-gray-300";
};

// A dark, scrollable, monospace panel — the shared look for every log surface.
const LogPanel: FunctionComponent<{
  children: ReactElement | Array<ReactElement>;
}> = (props: {
  children: ReactElement | Array<ReactElement>;
}): ReactElement => {
  return (
    <div className="mt-3 max-h-[28rem] overflow-auto rounded-md bg-gray-900 p-3 font-mono text-xs leading-relaxed text-gray-100">
      {props.children}
    </div>
  );
};

const EmptyNote: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <div className="mt-3 text-sm italic text-gray-500">
      {translator.translateText(props.text) || props.text}
    </div>
  );
};

const SectionNote: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <div className="mt-1 text-xs text-gray-500">
      {translator.translateText(props.text) || props.text}
    </div>
  );
};

/*
 * The filters a page opens with: an error's reference from the address
 * ("Open the matching log lines", #12827), searched for in the last day.
 */
const readInitialFilters: () => FleetLogFilters = (): FleetLogFilters => {
  let reference: string | null = null;

  try {
    reference = Navigation.getQueryStringByName(
      DIAGNOSTIC_LOGS_REFERENCE_PARAM,
    );
  } catch {
    reference = null;
  }

  const search: string = (reference || "").trim().toLowerCase();

  return {
    ...DEFAULT_FLEET_LOG_FILTERS,
    search: isErrorReference(search) ? search : "",
  };
};

const LOGS_ROUTE: string = "/admin/health/logs";

/*
 * Diagnostic logs card for the master-admin health dashboard, on every
 * edition (#12830): the support bundle, which every edition downloads,
 * carries the same logs, so they are read here rather than in a JSON file.
 * Loads on demand (logs can be large), or at once when the page was opened
 * for an error's reference, and shows the four reachable log surfaces in
 * tabs:
 *   - Application: every OneUptime process's warnings and errors of the last
 *     day, filtered and searched (FleetLogLines, #12827).
 *   - ClickHouse: system.errors / text_log / query_log / crash_log.
 *   - Postgres: server log tail (only when logging_collector is on).
 *   - Redis: SLOWLOG + INFO counters (server log files aren't reachable).
 * Not every line a container printed is reachable from the app process — see
 * the note at the foot of the card.
 */
const DiagnosticLogs: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [hasLoaded, setHasLoaded] = useState<boolean>(false);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [data, setData] = useState<JSONObject | null>(null);
  const [activeTab, setActiveTab] = useState<LogTab>("application");
  const [filters, setFilters] = useState<FleetLogFilters>(readInitialFilters);

  /*
   * Every surface, or - for a filter that changed - the processes' lines
   * alone, without reading the datastores' logs again.
   */
  const loadLogs: (data?: {
    filters?: FleetLogFilters | undefined;
    onlyApplication?: boolean | undefined;
  }) => Promise<void> = async (request?: {
    filters?: FleetLogFilters | undefined;
    onlyApplication?: boolean | undefined;
  }): Promise<void> => {
    setError(null);
    setIsLoading(true);

    try {
      const onlyApplication: boolean = Boolean(request?.onlyApplication);
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString())
            .addRoute(LOGS_ROUTE)
            .addQueryParams({
              ...fleetLogFiltersToQuery(request?.filters || filters),
              ...(onlyApplication ? { part: "application" } : {}),
            }),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setData((previous: JSONObject | null): JSONObject => {
        return onlyApplication
          ? { ...(previous || {}), application: response.data["application"] }
          : response.data;
      });
      setHasLoaded(true);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsLoading(false);
    }
  };

  // Opened for an error's reference: its lines, at once.
  useEffect(() => {
    if (filters.search) {
      loadLogs().catch(() => {
        // handled via setError
      });
    }
  }, []);

  const changeFilters: (next: FleetLogFilters) => void = (
    next: FleetLogFilters,
  ): void => {
    setFilters(next);

    loadLogs({ filters: next, onlyApplication: hasLoaded }).catch(() => {
      // handled via setError
    });
  };

  const renderApplication: () => ReactElement = (): ReactElement => {
    return (
      <FleetLogLines
        section={(data?.["application"] || {}) as JSONObject}
        filters={filters}
        isLoading={isLoading}
        onFiltersChange={changeFilters}
      />
    );
  };

  const renderClickhouse: () => ReactElement = (): ReactElement => {
    const section: JSONObject = (data?.["clickhouse"] || {}) as JSONObject;

    if (!section["connected"]) {
      return (
        <EmptyNote text="ClickHouse is not reachable from this instance." />
      );
    }

    const errors: JSONArray = (section["errors"] || []) as JSONArray;
    const logEntries: JSONArray = (section["recentLogEntries"] ||
      []) as JSONArray;
    const failedQueries: JSONArray = (section["failedQueries"] ||
      []) as JSONArray;
    const crashes: JSONArray = (section["crashes"] || []) as JSONArray;

    return (
      <div className="space-y-4">
        <SectionNote text={String(section["note"] || "")} />

        <div>
          <div className="text-sm font-medium text-gray-700">
            {translator.translateText("Error counters (system.errors)")}
          </div>
          {errors.length === 0 ? (
            <EmptyNote text="No errors recorded." />
          ) : (
            <LogPanel>
              {errors.map((row: unknown, index: number): ReactElement => {
                const rowObject: JSONObject = row as JSONObject;

                return (
                  <div key={index} className="whitespace-pre-wrap break-words">
                    <span className="text-gray-500">
                      {String(rowObject["lastErrorTime"] || "")}
                    </span>{" "}
                    <span className="font-semibold text-red-400">
                      {String(rowObject["name"] || "")}
                    </span>{" "}
                    <span className="text-gray-500">
                      (×{String(rowObject["count"] || "0")})
                    </span>{" "}
                    <span>{String(rowObject["lastErrorMessage"] || "")}</span>
                  </div>
                );
              })}
            </LogPanel>
          )}
        </div>

        <div>
          <div className="text-sm font-medium text-gray-700">
            {translator.translateText("Recent server log (system.text_log)")}
          </div>
          {logEntries.length === 0 ? (
            <EmptyNote text="No recent warning/error log lines, or text_log is not enabled." />
          ) : (
            <LogPanel>
              {logEntries.map((row: unknown, index: number): ReactElement => {
                const rowObject: JSONObject = row as JSONObject;
                const level: string = String(rowObject["level"] || "");

                return (
                  <div key={index} className="whitespace-pre-wrap break-words">
                    <span className="text-gray-500">
                      {String(rowObject["time"] || "")}
                    </span>{" "}
                    <span className={`font-semibold ${levelClass(level)}`}>
                      {level}
                    </span>{" "}
                    <span>{String(rowObject["message"] || "")}</span>
                  </div>
                );
              })}
            </LogPanel>
          )}
        </div>

        <div>
          <div className="text-sm font-medium text-gray-700">
            {translator.translateText("Failed queries (system.query_log)")}
          </div>
          {failedQueries.length === 0 ? (
            <EmptyNote text="No recent failed queries." />
          ) : (
            <LogPanel>
              {failedQueries.map(
                (row: unknown, index: number): ReactElement => {
                  const rowObject: JSONObject = row as JSONObject;

                  return (
                    <div
                      key={index}
                      className="whitespace-pre-wrap break-words"
                    >
                      <span className="text-gray-500">
                        {String(rowObject["time"] || "")}
                      </span>{" "}
                      <span className="font-semibold text-red-400">
                        {String(rowObject["type"] || "")}
                      </span>{" "}
                      <span>{String(rowObject["exception"] || "")}</span>
                    </div>
                  );
                },
              )}
            </LogPanel>
          )}
        </div>

        {crashes.length > 0 ? (
          <div>
            <div className="text-sm font-medium text-gray-700">
              {translator.translateText("Crashes (system.crash_log)")}
            </div>
            <LogPanel>
              {crashes.map((row: unknown, index: number): ReactElement => {
                const rowObject: JSONObject = row as JSONObject;

                return (
                  <div key={index} className="whitespace-pre-wrap break-words">
                    <span className="text-gray-500">
                      {String(rowObject["time"] || "")}
                    </span>{" "}
                    <span className="font-semibold text-red-400">
                      {translator.translateTemplate("signal {{signal}}", {
                        signal: String(rowObject["signal"] || ""),
                      })}
                    </span>
                    {"\n"}
                    {String(rowObject["trace"] || "")}
                  </div>
                );
              })}
            </LogPanel>
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderPostgres: () => ReactElement = (): ReactElement => {
    const section: JSONObject = (data?.["postgres"] || {}) as JSONObject;

    if (!section["connected"]) {
      return <EmptyNote text="Postgres is not reachable from this instance." />;
    }

    if (!section["available"]) {
      return (
        <EmptyNote
          text={
            String(section["note"] || "") ||
            translationKey("Postgres logs are not available.")
          }
        />
      );
    }

    const logTail: JSONArray = (section["logTail"] || []) as JSONArray;

    return (
      <div>
        <SectionNote
          text={translator.translateTemplate("Tailing {{file}}.", {
            file:
              String(section["logFile"] || "") ||
              (translator.translateText("log file") as string),
          })}
        />
        {logTail.length === 0 ? (
          <EmptyNote text="Log file is empty." />
        ) : (
          <LogPanel>
            {logTail.map((line: unknown, index: number): ReactElement => {
              return (
                <div key={index} className="whitespace-pre-wrap break-words">
                  {String(line)}
                </div>
              );
            })}
          </LogPanel>
        )}
      </div>
    );
  };

  const renderRedis: () => ReactElement = (): ReactElement => {
    const section: JSONObject = (data?.["redis"] || {}) as JSONObject;

    if (section["configured"] === false) {
      return <EmptyNote text="This OneUptime runs without Valkey." />;
    }

    if (!section["connected"]) {
      return <EmptyNote text="Valkey is not reachable from this instance." />;
    }

    const slowlog: JSONArray = (section["slowlog"] || []) as JSONArray;
    const errorStats: JSONArray = (section["errorStats"] || []) as JSONArray;
    const stats: JSONObject = (section["stats"] || {}) as JSONObject;

    return (
      <div className="space-y-4">
        <SectionNote text={String(section["note"] || "")} />

        <div>
          <div className="text-sm font-medium text-gray-700">
            {translator.translateText("Slow commands (SLOWLOG)")}
          </div>
          {slowlog.length === 0 ? (
            <EmptyNote text="No slow commands recorded." />
          ) : (
            <LogPanel>
              {slowlog.map((row: unknown, index: number): ReactElement => {
                const rowObject: JSONObject = row as JSONObject;

                return (
                  <div key={index} className="whitespace-pre-wrap break-words">
                    <span className="text-gray-500">
                      {String(rowObject["at"] || "")}
                    </span>{" "}
                    <span className="font-semibold text-amber-400">
                      {getValueOrQuietDash(
                        formatMillisecondsIn(
                          rowObject["durationMs"] || 0,
                          translator,
                        ),
                      )}
                    </span>{" "}
                    <span>{String(rowObject["command"] || "")}</span>
                  </div>
                );
              })}
            </LogPanel>
          )}
        </div>

        <div>
          <div className="text-sm font-medium text-gray-700">
            {translator.translateText("Error counters (INFO errorstats)")}
          </div>
          {errorStats.length === 0 ? (
            <EmptyNote text="No error counters reported." />
          ) : (
            <LogPanel>
              {errorStats.map((row: unknown, index: number): ReactElement => {
                const rowObject: JSONObject = row as JSONObject;

                return (
                  <div key={index} className="whitespace-pre-wrap break-words">
                    <span className="font-semibold text-red-400">
                      {String(rowObject["error"] || "")}
                    </span>{" "}
                    <span>{String(rowObject["detail"] || "")}</span>
                  </div>
                );
              })}
            </LogPanel>
          )}
        </div>

        {Object.keys(stats).length > 0 ? (
          <div>
            <div className="text-sm font-medium text-gray-700">
              {translator.translateText("Counters (INFO stats)")}
            </div>
            <div className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 sm:grid-cols-3">
              {Object.keys(stats).map(
                (key: string, index: number): ReactElement => {
                  return (
                    <div key={index} className="text-xs">
                      <span className="text-gray-500">{key}: </span>
                      <span className="font-medium text-gray-700">
                        {String(stats[key] ?? "") || (
                          <TableEmptyValue isSmall={true} />
                        )}
                      </span>
                    </div>
                  );
                },
              )}
            </div>
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderActiveTab: () => ReactElement = (): ReactElement => {
    if (activeTab === "clickhouse") {
      return renderClickhouse();
    }

    if (activeTab === "postgres") {
      return renderPostgres();
    }

    if (activeTab === "redis") {
      return renderRedis();
    }

    return renderApplication();
  };

  return (
    <Card
      title="Diagnostic logs"
      description="Every OneUptime process's recent warnings and errors, and the ClickHouse, Postgres and Valkey logs — for debugging without shelling into the cluster. May contain customer data; credentials are scrubbed."
      buttons={[
        {
          title: hasLoaded ? "Refresh" : "Load logs",
          icon: hasLoaded ? IconProp.Refresh : IconProp.Download,
          buttonStyle: hasLoaded
            ? ButtonStyleType.NORMAL
            : ButtonStyleType.PRIMARY,
          buttonSize: ButtonSize.Small,
          isLoading: isLoading,
          onClick: () => {
            loadLogs().catch(() => {
              // handled via setError
            });
          },
        },
      ]}
    >
      <div>
        {error ? (
          <Alert type={AlertType.DANGER} title={error} className="mb-4" />
        ) : (
          <></>
        )}

        {!hasLoaded && isLoading ? <TableSkeleton /> : <></>}

        {!hasLoaded && !isLoading ? (
          <div className="rounded-lg border border-dashed border-gray-200 p-6 text-center text-sm text-gray-500">
            <TranslatedSentence
              template="Logs are loaded on demand. Click {{button}} to fetch every OneUptime process's recent warnings and errors, and the datastores' logs."
              slots={{
                button: (
                  <span className="font-medium text-gray-700">
                    {translator.translateText("Load logs")}
                  </span>
                ),
              }}
            />
          </div>
        ) : (
          <></>
        )}

        {hasLoaded ? (
          <div>
            {/* Tabs */}
            <div className="flex flex-wrap gap-1 border-b border-gray-200">
              {TABS.map((tab: { key: LogTab; label: string }): ReactElement => {
                const isActive: boolean = activeTab === tab.key;

                return (
                  <button
                    key={tab.key}
                    type="button"
                    className={`-mb-px border-b-2 px-3 py-2 text-sm font-medium ${
                      isActive
                        ? "border-indigo-500 text-indigo-600"
                        : "border-transparent text-gray-500 hover:text-gray-700"
                    }`}
                    onClick={() => {
                      setActiveTab(tab.key);
                    }}
                  >
                    {tab.label}
                  </button>
                );
              })}
            </div>

            <div className="mt-3">{renderActiveTab()}</div>

            <div className="mt-5 rounded-md bg-gray-50 p-3 text-xs text-gray-500">
              {String(data?.["containerLogsNote"] || "")}
            </div>
          </div>
        ) : (
          <></>
        )}
      </div>
    </Card>
  );
};

export default DiagnosticLogs;
