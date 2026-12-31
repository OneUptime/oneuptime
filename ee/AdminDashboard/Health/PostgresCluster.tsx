import URL from "Common/Types/API/URL";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ResourceUsageBar from "Common/UI/Components/ResourceUsageBar/ResourceUsageBar";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import {
  MetricInfo,
  MetricInfoTip,
  MetricInfoWrap,
  MetricSectionHeading,
} from "./HealthMetricTooltip";
import HealthLicenseRequired, {
  HealthRequestError,
  toHealthRequestError,
} from "./HealthLicenseRequired";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import { translationKey } from "Common/Types/Translator";
import { formatInline, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
import {
  formatReaderFigure,
  formatReaderNumber,
} from "Common/Types/DateLanguage";

// How many standby / slot / table rows to list before truncating.
const MAX_ROWS_TO_SHOW: number = 10;

// The statement that turns pg_stat_statements on: code, the same in every language.
const ENABLE_STATEMENTS_COMMAND: string =
  "CREATE EXTENSION pg_stat_statements;";

/*
 * ~2.1B (2^31) is the transaction-ID wraparound limit. Postgres aggressively
 * autovacuums as the oldest XID age approaches it and ultimately refuses new
 * write transactions, so headroom toward this number is the wraparound signal.
 */
const XID_WRAPAROUND_LIMIT: number = 2000000000;

const asObject: (value: unknown) => JSONObject = (
  value: unknown,
): JSONObject => {
  return (value || {}) as JSONObject;
};

const asArray: (value: unknown) => JSONArray = (value: unknown): JSONArray => {
  return (value || []) as JSONArray;
};

const toNum: (value: unknown) => number = (value: unknown): number => {
  const parsed: number = Number(value);
  return isNaN(parsed) ? 0 : parsed;
};

const isNum: (value: unknown) => boolean = (value: unknown): boolean => {
  return value !== null && value !== undefined && !isNaN(Number(value));
};

const formatNumber: (value: unknown) => string = (value: unknown): string => {
  const parsed: number = Number(value);
  return isNaN(parsed) ? EMPTY_VALUE_MARK : formatReaderNumber(parsed);
};

// Format a byte count into a human-readable string. Accepts unknown because values arrive as JSON.
const bytesToReadable: (value: unknown) => string = (
  value: unknown,
): string => {
  const bytes: number = typeof value === "number" ? value : Number(value);

  if (value === null || value === undefined || isNaN(bytes)) {
    return EMPTY_VALUE_MARK;
  }

  if (bytes === 0) {
    return `${formatReaderFigure(0, { decimals: 0 })}\u00A0B`;
  }

  const units: Array<string> = ["B", "KB", "MB", "GB", "TB", "PB"];
  const exponent: number = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const scaled: number = bytes / Math.pow(1024, exponent);
  const decimals: number = scaled >= 10 || exponent === 0 ? 0 : 1;

  // The figure held to its unit by a no-break space (#8720).
  return `${formatReaderFigure(scaled, { decimals: decimals })}\u00A0${units[exponent]}`;
};

// Format a duration in seconds into a compact human string (lag, transaction age, uptime).
const formatDuration: (value: unknown) => string = (value: unknown): string => {
  const seconds: number = Number(value);

  if (value === null || value === undefined || isNaN(seconds)) {
    return EMPTY_VALUE_MARK;
  }

  if (seconds < 60) {
    return `${formatReaderFigure(seconds, { decimals: seconds < 10 ? 1 : 0 })}s`;
  }

  if (seconds < 3600) {
    return `${formatReaderFigure(seconds / 60, { decimals: 0 })}m`;
  }

  if (seconds < 86400) {
    return `${formatReaderFigure(seconds / 3600, { decimals: 0 })}h`;
  }

  return `${formatReaderFigure(seconds / 86400, { decimals: 0 })}d`;
};

// Format a millisecond count (pg_stat_statements timings) into a compact human string.
const formatMilliseconds: (value: unknown) => string = (
  value: unknown,
): string => {
  const milliseconds: number = Number(value);

  if (value === null || value === undefined || isNaN(milliseconds)) {
    return EMPTY_VALUE_MARK;
  }

  if (milliseconds < 1000) {
    return `${Math.round(milliseconds)}ms`;
  }

  return formatDuration(milliseconds / 1000);
};

// Relative "x ago" from an ISO timestamp, for last-autovacuum hints.
const timeAgo: (value: unknown, translator: Translator) => string = (
  value: unknown,
  translator: Translator,
): string => {
  if (!value) {
    return translator.translateText("never") as string;
  }

  const time: number = new Date(String(value)).getTime();

  if (isNaN(time)) {
    return EMPTY_VALUE_MARK;
  }

  return translator.translateTemplate("{{duration}} ago", {
    duration: formatDuration((Date.now() - time) / 1000),
  });
};

/*
 * A table's share of the whole database, for the largest-tables list. Returns an
 * empty string when the database size is missing or zero, so callers can render
 * nothing rather than a misleading 0%.
 */
const formatShareOfDatabase: (
  sizeInBytes: unknown,
  databaseSizeInBytes: number,
  translator: Translator,
) => string = (
  sizeInBytes: unknown,
  databaseSizeInBytes: number,
  translator: Translator,
): string => {
  if (databaseSizeInBytes <= 0 || !isNum(sizeInBytes)) {
    return "";
  }

  const percent: number = (toNum(sizeInBytes) / databaseSizeInBytes) * 100;

  if (percent <= 0) {
    return "";
  }

  if (percent < 0.1) {
    return translator.translateTemplate("{{share}} of database", {
      share: `<${formatReaderFigure(0.1, { decimals: 1, isPercent: true })}`,
    });
  }

  return translator.translateTemplate("{{share}} of database", {
    share: formatReaderFigure(percent, { decimals: 1, isPercent: true }),
  });
};

/*
 * Plain-language explanations for every metric on this card. Kept in one place
 * so the copy is easy to review and reuse — each entry drives an info tooltip
 * next to the metric's label.
 */
type MetricInfoKey =
  | "overallStatus"
  | "databaseSize"
  | "commits"
  | "rollbacks"
  | "tempFiles"
  | "streamingReplication"
  | "replicationSlots"
  | "connections"
  | "active"
  | "idle"
  | "idleInTransaction"
  | "waitingOnLock"
  | "cacheHitRatio"
  | "longestTransaction"
  | "deadlocks"
  | "wraparoundHeadroom"
  | "autovacuumHotspots";

const METRIC_INFO: Record<MetricInfoKey, MetricInfo> = {
  overallStatus: {
    title: "Overall status",
    body: translationKey(
      "A roll-up of the signals below. Healthy (green): nothing notable. Degraded (yellow): a soft signal — cache-hit ratio under 90%, connections at 75%+, a standby not streaming, replication lag over 10s, an inactive slot, or 10+ idle-in-transaction sessions. Needs attention (red): a hard problem — sessions blocked on a lock, connections at 90%+, wraparound headroom under 10%, a lost replication slot, or replication lag over 60s.",
    ),
  },
  databaseSize: {
    title: "Database size",
    body: translationKey(
      "Total on-disk size of the current database — tables, indexes, and TOAST data combined — as reported by pg_database_size().",
    ),
  },
  commits: {
    title: "Commits",
    body: translationKey(
      "Transactions committed in this database since the statistics were last reset. A steady climb is just normal write traffic; it's shown next to the reset age so the number has context.",
    ),
  },
  rollbacks: {
    title: "Rollbacks",
    body: translationKey(
      "Transactions rolled back since the last stats reset. A high count relative to commits can point to application errors, deadlocks, or frequently aborted work.",
    ),
  },
  tempFiles: {
    title: "Temp files",
    body: translationKey(
      "Temporary files Postgres spilled to disk since the last stats reset, with total bytes written. Large volumes mean sorts or hashes are exceeding work_mem and falling back to disk.",
    ),
  },
  streamingReplication: {
    title: "Streaming replication",
    body: translationKey(
      "The primary's view of each connected standby — its state and how far behind it is in receiving, writing, flushing, and replaying WAL. Empty on a single-node deployment.",
    ),
  },
  replicationSlots: {
    title: "Replication slots",
    body: translationKey(
      "Named slots that make the primary retain WAL until a consumer (a standby or logical subscriber) has read it. Inactive slots can pile up WAL and fill the disk; a 'lost' slot has already dropped WAL a consumer still needed.",
    ),
  },
  connections: {
    title: "Connections",
    body: translationKey(
      "Server connections in use versus max_connections. Postgres runs one backend process per connection, so approaching the limit starves new sessions. A pooler such as PgBouncer keeps this low.",
    ),
  },
  active: {
    title: "Active",
    body: translationKey("Backends currently executing a query."),
  },
  idle: {
    title: "Idle",
    body: translationKey(
      "Backends connected but not running a query — usually sessions held open by a connection pool.",
    ),
  },
  idleInTransaction: {
    title: "Idle in transaction",
    body: translationKey(
      "Backends that have an open transaction but aren't doing anything. They hold locks and pin old row versions, which blocks vacuum — worth watching closely.",
    ),
  },
  waitingOnLock: {
    title: "Waiting on lock",
    body: translationKey(
      "Backends blocked waiting to acquire a lock held by another session. Sustained values indicate lock contention.",
    ),
  },
  cacheHitRatio: {
    title: "Cache hit ratio",
    body: translationKey(
      "Share of block reads served from Postgres' shared buffers rather than the OS or disk, since the last stats reset. Under ~90% suggests shared_buffers is small relative to the working set. Note: reads served by the OS page cache still count as misses here, so true disk-hit rate is usually higher.",
    ),
  },
  longestTransaction: {
    title: "Longest transaction",
    body: translationKey(
      "Age of the oldest transaction still running. Long-lived transactions hold locks and stop vacuum from reclaiming dead rows.",
    ),
  },
  deadlocks: {
    title: "Deadlocks",
    body: translationKey(
      "Deadlocks detected since the last stats reset. Postgres automatically aborts one transaction to break each one; recurring deadlocks point to conflicting lock ordering in the application.",
    ),
  },
  wraparoundHeadroom: {
    title: "Wraparound headroom",
    body: translationKey(
      "How much room remains before the oldest transaction ID reaches the ~2.1B wraparound limit. As it nears zero, Postgres forces aggressive autovacuum and ultimately refuses new writes. Higher is safer.",
    ),
  },
  autovacuumHotspots: {
    title: "Autovacuum hotspots",
    body: translationKey(
      "Autovacuum is Postgres' background housekeeping process: it reclaims storage from dead tuples (row versions left behind by updates and deletes) and refreshes the planner's statistics, without blocking reads or writes. This lists the tables with the most dead tuples and when each was last autovacuumed — rising dead-tuple counts alongside stale vacuum times cause table bloat and slower scans.",
    ),
  },
};

const PostgresCluster: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [data, setData] = useState<JSONObject | null>(null);
  const [activity, setActivity] = useState<JSONObject | null>(null);
  const [isInitialLoading, setIsInitialLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [error, setError] = useState<HealthRequestError | null>(null);
  /*
   * Each table's columns as wide as a person makes them (Common's
   * Table/ColumnResize): a table's name or a query gives way, a size, a
   * time or a count never.
   */
  const largestTableColumns: ResizableColumns = useResizableColumns({
    tableKey: "admin-postgres-largest-tables-table",
    columns: [
      { id: "table", cellNumber: 1 },
      { id: "total", cellNumber: 2 },
      { id: "heap", cellNumber: 3 },
      { id: "indexes", cellNumber: 4 },
      { id: "toast", cellNumber: 5 },
      { id: "liveRows", cellNumber: 6 },
      { id: "deadRows", cellNumber: 7 },
    ],
  });

  /*
   * ...the running queries'...
   */
  const runningQueryColumns: ResizableColumns = useResizableColumns({
    tableKey: "admin-postgres-running-queries-table",
    columns: [
      { id: "pid", cellNumber: 1 },
      { id: "state", cellNumber: 2 },
      { id: "running", cellNumber: 3 },
      { id: "inTransaction", cellNumber: 4 },
      { id: "query", cellNumber: 5 },
    ],
  });

  /*
   * ...and the statements'.
   */
  const statementColumns: ResizableColumns = useResizableColumns({
    tableKey: "admin-postgres-top-statements-table",
    columns: [
      { id: "query", cellNumber: 1 },
      { id: "calls", cellNumber: 2 },
      { id: "total", cellNumber: 3 },
      { id: "mean", cellNumber: 4 },
      { id: "max", cellNumber: 5 },
      { id: "rows", cellNumber: 6 },
      { id: "cacheHit", cellNumber: 7 },
    ],
  });

  const [activityError, setActivityError] = useState<HealthRequestError | null>(
    null,
  );

  const loadClusterHealth: () => Promise<void> = async (): Promise<void> => {
    setError(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/admin/health/postgres-cluster",
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setData(response.data);
    } catch (err) {
      setError(toHealthRequestError(err));
    }
  };

  const loadActivity: () => Promise<void> = async (): Promise<void> => {
    setActivityError(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/admin/health/postgres-activity",
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setActivity(response.data);
    } catch (err) {
      setActivityError(toHealthRequestError(err));
    }
  };

  // Both cards refresh together so the topology and the live activity agree.
  const loadAll: () => Promise<void> = async (): Promise<void> => {
    try {
      await Promise.all([loadClusterHealth(), loadActivity()]);
    } finally {
      setIsInitialLoading(false);
      setIsRefreshing(false);
    }
  };

  useEffect(() => {
    loadAll().catch(() => {
      // handled via setError / setActivityError
    });
  }, []);

  const refresh: () => void = (): void => {
    setIsRefreshing(true);
    loadAll().catch(() => {
      // handled via setError / setActivityError
    });
  };

  // A small labelled stat cell, with an optional context line under the value.
  const renderStat: (
    label: string,
    value: string,
    hint?: string,
    info?: MetricInfo,
  ) => ReactElement = (
    label: string,
    value: string,
    hint?: string,
    info?: MetricInfo,
  ): ReactElement => {
    return (
      <div className="rounded-lg border border-gray-200 p-3">
        <div className="text-xs text-gray-500 flex items-center">
          {translator.translateText(label)}
          {info ? <MetricInfoTip info={info} /> : <></>}
        </div>
        <div className="text-base font-semibold text-gray-900 mt-1">
          {value}
        </div>
        {hint ? (
          <div className="text-xs text-gray-500 mt-0.5">{hint}</div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderReplication: (
    replication: JSONArray,
    isInRecovery: boolean,
  ) => ReactElement = (
    replication: JSONArray,
    isInRecovery: boolean,
  ): ReactElement => {
    if (replication.length === 0) {
      return (
        <div className="text-xs text-gray-500">
          {isInRecovery
            ? translator.translateText(
                "This node is a standby; replication is observed from the primary.",
              )
            : translator.translateText(
                "No standbys connected (single-node deployment, or streaming replication is not configured).",
              )}
        </div>
      );
    }

    return (
      <div className="space-y-2">
        {replication
          .slice(0, MAX_ROWS_TO_SHOW)
          .map((value: unknown, index: number): ReactElement => {
            const standby: JSONObject = asObject(value);
            const state: string = String(standby["state"] ?? "unknown");
            const streaming: boolean = state === "streaming";
            const lag: number = toNum(standby["replayLagSeconds"]);

            let statusText: string = translationKey("Streaming");
            let statusColor: Color = Green;
            let shouldAnimate: boolean = true;

            if (!streaming) {
              statusText = state;
              statusColor = Yellow;
              shouldAnimate = false;
            } else if (lag > 60) {
              statusText = translationKey("Lagging");
              statusColor = Red;
              shouldAnimate = false;
            } else if (lag > 10) {
              statusText = translationKey("Catching up");
              statusColor = Yellow;
              shouldAnimate = false;
            }

            return (
              <div
                key={index}
                className="flex items-center justify-between rounded-md border border-gray-200 px-3 py-2"
              >
                <div className="min-w-0">
                  <div className="text-sm font-medium text-gray-900 font-mono truncate">
                    {String(standby["applicationName"] ?? "") || (
                      <TableEmptyValue />
                    )}
                    {standby["clientAddr"]
                      ? ` · ${String(standby["clientAddr"])}`
                      : ""}
                  </div>
                  <div className="text-xs text-gray-500">
                    {String(standby["syncState"] ?? "") || (
                      <TableEmptyValue isSmall={true} />
                    )}
                    {formatInline(
                      [
                        "",
                        translator.translateTemplate("replay lag {{lag}}", {
                          lag: formatDuration(lag),
                        }),
                        ...(isNum(standby["bytesBehind"])
                          ? [
                              translator.translateTemplate("{{size}} behind", {
                                size: bytesToReadable(standby["bytesBehind"]),
                              }),
                            ]
                          : []),
                      ],
                      translator,
                    )}
                  </div>
                </div>
                <Statusbubble
                  text={statusText}
                  color={statusColor}
                  shouldAnimate={shouldAnimate}
                />
              </div>
            );
          })}
      </div>
    );
  };

  const renderSlots: (slots: JSONArray) => ReactElement = (
    slots: JSONArray,
  ): ReactElement => {
    if (slots.length === 0) {
      return (
        <div className="text-xs text-gray-500">
          {translator.translateText("No replication slots on this node.")}
        </div>
      );
    }

    return (
      <div className="space-y-2">
        {slots
          .slice(0, MAX_ROWS_TO_SHOW)
          .map((value: unknown, index: number): ReactElement => {
            const slot: JSONObject = asObject(value);
            const active: boolean = Boolean(slot["active"]);
            const walStatus: string = String(slot["walStatus"] ?? "unknown");
            const lost: boolean = walStatus === "lost";

            let statusText: string = translationKey("Active");
            let statusColor: Color = Green;
            let shouldAnimate: boolean = true;

            if (lost) {
              statusText = translationKey("WAL lost");
              statusColor = Red;
              shouldAnimate = false;
            } else if (!active) {
              statusText = translationKey("Inactive");
              statusColor = Yellow;
              shouldAnimate = false;
            }

            return (
              <div
                key={index}
                className="flex items-center justify-between rounded-md border border-gray-200 px-3 py-2"
              >
                <div className="min-w-0">
                  <div className="text-sm font-medium text-gray-900 font-mono truncate">
                    {String(slot["slotName"] ?? "") || <TableEmptyValue />}
                  </div>
                  <div className="text-xs text-gray-500">
                    {String(slot["slotType"] ?? "") || (
                      <TableEmptyValue isSmall={true} />
                    )}
                    {formatInline(
                      [
                        "",
                        // The column's own name, as PostgreSQL writes it.
                        `wal_status ${walStatus}`,
                        ...(isNum(slot["retainedBytes"])
                          ? [
                              translator.translateTemplate("retains {{size}}", {
                                size: bytesToReadable(slot["retainedBytes"]),
                              }),
                            ]
                          : []),
                      ],
                      translator,
                    )}
                  </div>
                </div>
                <Statusbubble
                  text={statusText}
                  color={statusColor}
                  shouldAnimate={shouldAnimate}
                />
              </div>
            );
          })}
      </div>
    );
  };

  const renderContent: () => ReactElement = (): ReactElement => {
    if (isInitialLoading && !data) {
      return <DetailListSkeleton fields={4} />;
    }

    const connected: boolean = Boolean(data?.["connected"]);
    if (!connected) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText(
            "PostgreSQL is not reachable from this instance.",
          )}
        </div>
      );
    }

    const isInRecovery: boolean = Boolean(data?.["isInRecovery"]);
    const role: string = String(
      data?.["role"] ?? (isInRecovery ? "standby" : "primary"),
    );
    const replication: JSONArray = asArray(data?.["replication"]);
    const slots: JSONArray = asArray(data?.["replicationSlots"]);
    const connections: JSONObject = asObject(data?.["connections"]);
    const database: JSONObject = asObject(data?.["database"]);
    const wraparound: JSONObject = asObject(data?.["wraparound"]);
    const topTables: JSONArray = asArray(data?.["topTablesByDeadTuples"]);

    const maxConn: number = toNum(connections["maxConnections"]);
    const totalConn: number = toNum(connections["total"]);
    const connPercent: number | null =
      maxConn > 0 ? (totalConn / maxConn) * 100 : null;
    const blocked: number = toNum(connections["blocked"]);
    const idleInTransaction: number = toNum(connections["idleInTransaction"]);

    const lostSlots: number = slots.filter((value: unknown): boolean => {
      return String(asObject(value)["walStatus"]) === "lost";
    }).length;
    const inactiveSlots: number = slots.filter((value: unknown): boolean => {
      return !asObject(value)["active"];
    }).length;

    const maxReplayLag: number = replication.reduce(
      (max: number, value: unknown): number => {
        return Math.max(max, toNum(asObject(value)["replayLagSeconds"]));
      },
      0,
    );
    const nonStreaming: number = replication.filter(
      (value: unknown): boolean => {
        return String(asObject(value)["state"]) !== "streaming";
      },
    ).length;

    const maxXidAge: number = toNum(wraparound["maxXidAge"]);
    const wrapHeadroom: number | null =
      maxXidAge > 0
        ? Math.max(0, (1 - maxXidAge / XID_WRAPAROUND_LIMIT) * 100)
        : null;

    const cacheHit: number | null = isNum(database["cacheHitRatio"])
      ? toNum(database["cacheHitRatio"])
      : null;

    /*
     * Counters in pg_stat_database accumulate since the last stats reset, so
     * big numbers (commits, deadlocks) only mean something next to their age.
     */
    const statsResetHint: string | undefined = database["statsReset"]
      ? translator.translateTemplate("since stats reset {{time}}", {
          time: timeAgo(database["statsReset"], translator),
        })
      : undefined;

    // Overall verdict — red for a hard problem, yellow for a soft one.
    let statusText: string = translationKey("Healthy");
    let statusColor: Color = Green;
    let shouldAnimate: boolean = true;

    const hasRedSignal: boolean =
      lostSlots > 0 ||
      blocked > 0 ||
      (connPercent !== null && connPercent >= 90) ||
      (wrapHeadroom !== null && wrapHeadroom < 10) ||
      maxReplayLag > 60;

    const hasYellowSignal: boolean =
      nonStreaming > 0 ||
      maxReplayLag > 10 ||
      inactiveSlots > 0 ||
      idleInTransaction > 10 ||
      (connPercent !== null && connPercent >= 75) ||
      (cacheHit !== null && cacheHit < 90);

    if (hasRedSignal) {
      statusText = translationKey("Needs attention");
      statusColor = Red;
      shouldAnimate = false;
    } else if (hasYellowSignal) {
      statusText = translationKey("Degraded");
      statusColor = Yellow;
      shouldAnimate = false;
    }

    // Topology summary line.
    let topology: string = "";
    if (role === "standby") {
      topology = translator.translateText("standby node") as string;
    } else if (replication.length > 0) {
      topology = translator.translatePlural(
        {
          one: "1 primary + {{count}} standby",
          other: "1 primary + {{count}} standbys",
        },
        replication.length,
      );
    } else {
      topology = translator.translateText("single-node") as string;
    }

    return (
      <div className="space-y-6">
        <div className="flex items-center justify-between">
          <div className="text-sm text-gray-600">
            <TranslatedSentence
              template="Cluster {{cluster}}"
              slots={{
                cluster: (
                  <span className="font-mono text-gray-900">
                    {String(data?.["clusterName"] || "") || <TableEmptyValue />}
                  </span>
                ),
              }}
            />
            {formatInline(
              [
                "",
                topology,
                ...(data?.["serverVersion"]
                  ? [
                      translator.translateTemplate("pg {{version}}", {
                        version: String(data["serverVersion"]),
                      }),
                    ]
                  : []),
                ...(isNum(data?.["uptimeSeconds"])
                  ? [
                      translator.translateTemplate("up {{duration}}", {
                        duration: formatDuration(data?.["uptimeSeconds"]),
                      }),
                    ]
                  : []),
              ],
              translator,
            )}
          </div>
          <MetricInfoWrap info={METRIC_INFO.overallStatus}>
            <span className="inline-flex cursor-help">
              <Statusbubble
                text={statusText}
                color={statusColor}
                shouldAnimate={shouldAnimate}
              />
            </span>
          </MetricInfoWrap>
        </div>

        <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
          {renderStat(
            "Database size",
            bytesToReadable(data?.["databaseSizeInBytes"]),
            undefined,
            METRIC_INFO.databaseSize,
          )}
          {renderStat(
            "Commits",
            formatNumber(database["xactCommit"]),
            statsResetHint,
            METRIC_INFO.commits,
          )}
          {renderStat(
            "Rollbacks",
            formatNumber(database["xactRollback"]),
            statsResetHint,
            METRIC_INFO.rollbacks,
          )}
          {renderStat(
            "Temp files",
            formatNumber(database["tempFiles"]),
            isNum(database["tempBytes"])
              ? translator.translateTemplate("{{size}} written", {
                  size: bytesToReadable(database["tempBytes"]),
                })
              : undefined,
            METRIC_INFO.tempFiles,
          )}
        </div>

        {/* Streaming replication — the primary's view of every standby. */}
        <div>
          <MetricSectionHeading
            text="Streaming replication"
            info={METRIC_INFO.streamingReplication}
          />
          {renderReplication(replication, isInRecovery)}
        </div>

        {/* Replication slots — inactive / lost slots silently retain or drop WAL. */}
        <div>
          <MetricSectionHeading
            text="Replication slots"
            info={METRIC_INFO.replicationSlots}
          />
          {renderSlots(slots)}
        </div>

        {/* Connection saturation + lock pressure. */}
        <div>
          <MetricSectionHeading
            text="Connections"
            info={METRIC_INFO.connections}
          />
          {connPercent !== null ? (
            <ResourceUsageBar
              label={translator.translateText("Connections") as string}
              value={connPercent}
              valueLabel={formatReaderFigure(connPercent, {
                decimals: 0,
                isPercent: true,
              })}
              secondaryLabel={`${formatNumber(totalConn)} / ${formatNumber(
                maxConn,
              )}`}
            />
          ) : (
            <></>
          )}
          <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 mt-3">
            {renderStat(
              "Active",
              formatNumber(connections["active"]),
              undefined,
              METRIC_INFO.active,
            )}
            {renderStat(
              "Idle",
              formatNumber(connections["idle"]),
              undefined,
              METRIC_INFO.idle,
            )}
            {renderStat(
              translationKey("Idle in txn"),
              formatNumber(connections["idleInTransaction"]),
              undefined,
              METRIC_INFO.idleInTransaction,
            )}
            {renderStat(
              "Waiting on lock",
              formatNumber(connections["waitingOnLock"]),
              undefined,
              METRIC_INFO.waitingOnLock,
            )}
          </div>
          {blocked > 0 ? (
            <div className="text-xs text-red-700 mt-2">
              {translator.translatePlural(
                {
                  one: "{{count}} session blocked waiting on a lock.",
                  other: "{{count}} sessions blocked waiting on a lock.",
                },
                blocked,
              )}
            </div>
          ) : (
            <></>
          )}
        </div>

        {/* Throughput, cache, transaction age and wraparound headroom. */}
        <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
          {renderStat(
            "Cache hit ratio",
            cacheHit !== null
              ? formatReaderFigure(cacheHit, { decimals: 1, isPercent: true })
              : EMPTY_VALUE_MARK,
            undefined,
            METRIC_INFO.cacheHitRatio,
          )}
          {renderStat(
            "Longest transaction",
            formatDuration(connections["longestTransactionSeconds"]),
            undefined,
            METRIC_INFO.longestTransaction,
          )}
          {renderStat(
            "Deadlocks",
            formatNumber(database["deadlocks"]),
            statsResetHint,
            METRIC_INFO.deadlocks,
          )}
          {renderStat(
            "Wraparound headroom",
            wrapHeadroom !== null
              ? formatReaderFigure(wrapHeadroom, {
                  decimals: 0,
                  isPercent: true,
                })
              : EMPTY_VALUE_MARK,
            undefined,
            METRIC_INFO.wraparoundHeadroom,
          )}
        </div>

        {/* Dead-tuple / autovacuum hotspots. */}
        {topTables.length > 0 ? (
          <div>
            <MetricSectionHeading
              text="Autovacuum hotspots"
              info={METRIC_INFO.autovacuumHotspots}
            />
            <div className="space-y-1">
              {topTables
                .slice(0, MAX_ROWS_TO_SHOW)
                .map((value: unknown, index: number): ReactElement => {
                  const table: JSONObject = asObject(value);
                  return (
                    <div
                      key={index}
                      className="flex justify-between gap-4 text-xs"
                    >
                      <span className="font-mono text-gray-900 truncate">
                        {String(table["name"])}
                      </span>
                      <span className="text-gray-500 whitespace-nowrap">
                        {formatInline(
                          [
                            translator.translateTemplate("{{count}} dead", {
                              count: formatNumber(table["deadTuples"]),
                            }),
                            translator.translateTemplate("vac {{time}}", {
                              time: timeAgo(
                                table["lastAutovacuum"],
                                translator,
                              ),
                            }),
                          ],
                          translator,
                        )}
                      </span>
                    </div>
                  );
                })}
            </div>
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  /*
   * Largest tables by total relation size. Mirrors renderContent()'s early
   * returns so this card never shows a broken table while the first load is in
   * flight or when Postgres is unreachable.
   */
  const renderLargestTables: () => ReactElement = (): ReactElement => {
    if (isInitialLoading && !data) {
      return <TableSkeleton />;
    }

    const connected: boolean = Boolean(data?.["connected"]);
    if (!connected) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText(
            "PostgreSQL is not reachable from this instance.",
          )}
        </div>
      );
    }

    const tablesBySize: JSONArray = asArray(data?.["topTablesBySize"]);

    if (tablesBySize.length === 0) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText("No table sizes were reported.")}
        </div>
      );
    }

    const databaseSizeInBytes: number = toNum(data?.["databaseSizeInBytes"]);

    return (
      <div className="overflow-x-auto">
        {largestTableColumns.styles}
        <table
          className={`${largestTableColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200`}
          {...largestTableColumns.tableAttributes}
        >
          <thead>
            <tr className="text-left text-xs font-medium text-gray-500 uppercase tracking-wider">
              <ResizableHeaderCell
                className="pb-2 pr-4"
                resize={largestTableColumns.getResize(
                  "table",
                  translator.translateText("Table") as string,
                  ColumnWidthKind.Name,
                )}
              >
                <span>{translator.translateText("Table")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={largestTableColumns.getResize(
                  "total",
                  translator.translateText("Total") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Total")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={largestTableColumns.getResize(
                  "heap",
                  translator.translateText("Heap") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Heap")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={largestTableColumns.getResize(
                  "indexes",
                  translator.translateText("Indexes") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Indexes")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={largestTableColumns.getResize(
                  "toast",
                  translator.translateText("Toast") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Toast")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={largestTableColumns.getResize(
                  "liveRows",
                  translator.translateText("Live rows") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Live rows")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 pl-4 text-right"
                resize={largestTableColumns.getResize(
                  "deadRows",
                  translator.translateText("Dead rows") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Dead rows")}</span>
              </ResizableHeaderCell>
            </tr>
          </thead>
          <tbody className="divide-y divide-gray-100">
            {tablesBySize
              .slice(0, MAX_ROWS_TO_SHOW)
              .map((value: unknown, index: number): ReactElement => {
                const table: JSONObject = asObject(value);
                const share: string = formatShareOfDatabase(
                  table["totalSizeInBytes"],
                  databaseSizeInBytes,
                  translator,
                );

                return (
                  <tr key={`postgres-table-by-size-${index}`}>
                    <td className="py-2 pr-4">
                      <div className="text-sm text-gray-900 font-mono whitespace-nowrap">
                        {String(table["name"] || "") || <TableEmptyValue />}
                      </div>
                      {share ? (
                        <div className="text-xs text-gray-500 whitespace-nowrap">
                          {share}
                        </div>
                      ) : (
                        <></>
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-900 tabular-nums whitespace-nowrap">
                      {getValueOrQuietDash(
                        bytesToReadable(table["totalSizeInBytes"]),
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                      {getValueOrQuietDash(
                        bytesToReadable(table["tableSizeInBytes"]),
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                      {getValueOrQuietDash(
                        bytesToReadable(table["indexSizeInBytes"]),
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                      {getValueOrQuietDash(
                        bytesToReadable(table["toastSizeInBytes"]),
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums">
                      {getValueOrQuietDash(formatNumber(table["liveTuples"]))}
                    </td>
                    <td className="py-2 pl-4 text-sm text-right text-gray-700 tabular-nums">
                      {getValueOrQuietDash(formatNumber(table["deadTuples"]))}
                    </td>
                  </tr>
                );
              })}
          </tbody>
        </table>
      </div>
    );
  };

  /*
   * Live activity — blocked sessions, running queries (longest first) and
   * vacuum progress. Mirrors renderContent()'s early returns so the card never
   * shows a broken table while the first load is in flight or when Postgres is
   * unreachable.
   */
  const renderActivity: () => ReactElement = (): ReactElement => {
    if (isInitialLoading && !activity) {
      return <TableSkeleton />;
    }

    /*
     * No payload at all means the /postgres-activity request itself failed
     * (the alert above this content carries the actual error) — distinct from
     * a payload that reports Postgres as unreachable.
     */
    if (!activity) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText("Live activity could not be loaded.")}
        </div>
      );
    }

    const connected: boolean = Boolean(activity["connected"]);
    if (!connected) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText(
            "PostgreSQL is not reachable from this instance.",
          )}
        </div>
      );
    }

    const activeQueries: JSONArray = asArray(activity?.["activeQueries"]);
    const blockedSessions: JSONArray = asArray(activity?.["blockedSessions"]);
    const vacuumProgress: JSONArray = asArray(activity?.["vacuumProgress"]);

    return (
      <div className="space-y-6">
        {/* Blocked sessions first — when any exist, they are the story. */}
        <div>
          <div className="text-sm font-semibold text-gray-900 mb-2">
            {translator.translateText("Blocked sessions")}
          </div>
          {blockedSessions.length === 0 ? (
            <div className="text-xs text-gray-500">
              {translator.translateText("No sessions are blocked on locks.")}
            </div>
          ) : (
            <div className="space-y-2">
              {blockedSessions
                .slice(0, MAX_ROWS_TO_SHOW)
                .map((value: unknown, index: number): ReactElement => {
                  const pair: JSONObject = asObject(value);
                  return (
                    <div
                      key={index}
                      className="rounded-md border border-red-200 bg-red-50 px-3 py-2 space-y-1"
                    >
                      <div className="text-xs font-medium text-red-800">
                        {formatInline(
                          [
                            `PID ${formatNumber(pair["blockedPid"])}${
                              pair["blockedUser"]
                                ? ` (${String(pair["blockedUser"])})`
                                : ""
                            }`,
                            translator.translateTemplate(
                              "waiting {{duration}}",
                              {
                                duration: formatDuration(
                                  pair["blockedForSeconds"],
                                ),
                              },
                            ),
                          ],
                          translator,
                        )}
                      </div>
                      <div
                        className="text-xs font-mono text-gray-900 truncate"
                        title={String(pair["blockedQuery"] ?? "")}
                      >
                        {String(pair["blockedQuery"] ?? "") || (
                          <TableEmptyValue isSmall={true} />
                        )}
                      </div>
                      <div className="text-xs text-gray-600">
                        {translator.translateTemplate(
                          "blocked by PID {{pid}}",
                          {
                            pid: `${formatNumber(pair["blockingPid"])}${
                              pair["blockingUser"]
                                ? ` (${String(pair["blockingUser"])})`
                                : ""
                            }`,
                          },
                          { setsValuesApart: true },
                        )}
                        {pair["blockingState"]
                          ? ` · ${String(pair["blockingState"])}`
                          : ""}
                      </div>
                      <div
                        className="text-xs font-mono text-gray-700 truncate"
                        title={String(pair["blockingQuery"] ?? "")}
                      >
                        {String(pair["blockingQuery"] ?? "") || (
                          <TableEmptyValue isSmall={true} />
                        )}
                      </div>
                    </div>
                  );
                })}
            </div>
          )}
        </div>

        {/* Running queries, longest first — idle-in-transaction included. */}
        <div>
          <div className="text-sm font-semibold text-gray-900 mb-2">
            {translator.translateText("Running queries")}
          </div>
          {activeQueries.length === 0 ? (
            <div className="text-xs text-gray-500">
              {translator.translateText(
                "Nothing is running right now. (This page's own health probe is excluded.)",
              )}
            </div>
          ) : (
            <div className="overflow-x-auto">
              {runningQueryColumns.styles}
              <table
                className={`${runningQueryColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200`}
                {...runningQueryColumns.tableAttributes}
              >
                <thead>
                  <tr className="text-left text-xs font-medium text-gray-500 uppercase tracking-wider">
                    <ResizableHeaderCell
                      className="pb-2 pr-4"
                      resize={runningQueryColumns.getResize(
                        "pid",
                        translator.translateText("PID") as string,
                        ColumnWidthKind.Whole,
                      )}
                    >
                      <span>{translator.translateText("PID")}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="pb-2 px-4"
                      resize={runningQueryColumns.getResize(
                        "state",
                        translator.translateText("State") as string,
                        ColumnWidthKind.Text,
                      )}
                    >
                      <span>{translator.translateText("State")}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="pb-2 px-4 text-right"
                      resize={runningQueryColumns.getResize(
                        "running",
                        translator.translateText("Running") as string,
                        ColumnWidthKind.Whole,
                      )}
                    >
                      <span>{translator.translateText("Running")}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="pb-2 px-4 text-right"
                      resize={runningQueryColumns.getResize(
                        "inTransaction",
                        translator.translateText("In txn") as string,
                        ColumnWidthKind.Whole,
                      )}
                    >
                      <span>{translator.translateText("In txn")}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="pb-2 pl-4"
                      resize={runningQueryColumns.getResize(
                        "query",
                        translator.translateText("Query") as string,
                        ColumnWidthKind.Text,
                      )}
                    >
                      <span>{translator.translateText("Query")}</span>
                    </ResizableHeaderCell>
                  </tr>
                </thead>
                <tbody className="divide-y divide-gray-100">
                  {activeQueries.map(
                    (value: unknown, index: number): ReactElement => {
                      const session: JSONObject = asObject(value);
                      const sessionMeta: string = [
                        session["username"] ? String(session["username"]) : "",
                        session["applicationName"]
                          ? String(session["applicationName"])
                          : "",
                        session["clientAddr"]
                          ? String(session["clientAddr"])
                          : "",
                      ]
                        .filter(Boolean)
                        .join(" · ");

                      return (
                        <tr key={`postgres-active-query-${index}`}>
                          <td className="py-2 pr-4 text-sm text-gray-900 tabular-nums">
                            {getValueOrQuietDash(formatNumber(session["pid"]))}
                          </td>
                          <td className="py-2 px-4">
                            <div className="text-sm text-gray-900 whitespace-nowrap">
                              {String(session["state"] ?? "") || (
                                <TableEmptyValue />
                              )}
                            </div>
                            {session["waitEventType"] ? (
                              <div className="text-xs text-gray-500 whitespace-nowrap">
                                {translator.translateTemplate(
                                  "waits on {{event}}",
                                  {
                                    event: `${String(session["waitEventType"])}${
                                      session["waitEvent"]
                                        ? `: ${String(session["waitEvent"])}`
                                        : ""
                                    }`,
                                  },
                                  { setsValuesApart: true },
                                )}
                              </div>
                            ) : (
                              <></>
                            )}
                          </td>
                          <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                            {getValueOrQuietDash(
                              formatDuration(session["queryAgeSeconds"]),
                            )}
                          </td>
                          <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                            {getValueOrQuietDash(
                              isNum(session["transactionAgeSeconds"]) ? (
                                formatDuration(session["transactionAgeSeconds"])
                              ) : (
                                <TableEmptyValue />
                              ),
                            )}
                          </td>
                          <td className="py-2 pl-4">
                            <div
                              className="text-xs font-mono text-gray-900 truncate max-w-lg"
                              title={String(session["query"] ?? "")}
                            >
                              {String(session["query"] ?? "") || (
                                <TableEmptyValue isSmall={true} />
                              )}
                            </div>
                            {sessionMeta ? (
                              <div className="text-xs text-gray-500 truncate max-w-lg">
                                {sessionMeta}
                              </div>
                            ) : (
                              <></>
                            )}
                          </td>
                        </tr>
                      );
                    },
                  )}
                </tbody>
              </table>
            </div>
          )}
        </div>

        {/* Vacuum progress — pairs with the autovacuum hotspots list above. */}
        <div>
          <div className="text-sm font-semibold text-gray-900 mb-2">
            {translator.translateText("Vacuum progress")}
          </div>
          {vacuumProgress.length === 0 ? (
            <div className="text-xs text-gray-500">
              {translator.translateText("No vacuum is running right now.")}
            </div>
          ) : (
            <div className="space-y-2">
              {vacuumProgress.map(
                (value: unknown, index: number): ReactElement => {
                  const vacuum: JSONObject = asObject(value);
                  const percent: number | null = isNum(vacuum["percentScanned"])
                    ? toNum(vacuum["percentScanned"])
                    : null;
                  const label: string = `${
                    vacuum["tableName"]
                      ? String(vacuum["tableName"])
                      : `PID ${formatNumber(vacuum["pid"])}`
                  } · ${String(vacuum["phase"] ?? EMPTY_VALUE_MARK)}`;

                  return percent !== null ? (
                    <ResourceUsageBar
                      key={index}
                      label={label}
                      value={percent}
                      valueLabel={formatReaderFigure(percent, {
                        decimals: 0,
                        isPercent: true,
                      })}
                      secondaryLabel={`${formatNumber(
                        vacuum["heapBlocksScanned"],
                      )} / ${formatNumber(vacuum["heapBlocksTotal"])} blocks`}
                    />
                  ) : (
                    <div key={index} className="text-xs text-gray-700">
                      {label}
                    </div>
                  );
                },
              )}
            </div>
          )}
        </div>
      </div>
    );
  };

  /*
   * Cumulative statement statistics from pg_stat_statements — or setup
   * instructions when the extension is not available on this instance.
   */
  const renderTopStatements: () => ReactElement = (): ReactElement => {
    if (isInitialLoading && !activity) {
      return <TableSkeleton />;
    }

    // Same failed-request vs unreachable-database distinction as renderActivity().
    if (!activity) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText(
            "Statement statistics could not be loaded.",
          )}
        </div>
      );
    }

    const connected: boolean = Boolean(activity["connected"]);
    if (!connected) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText(
            "PostgreSQL is not reachable from this instance.",
          )}
        </div>
      );
    }

    if (!activity?.["statementsAvailable"]) {
      return (
        <div className="text-sm text-gray-500">
          <TranslatedSentence
            template="The {{extension}} extension is not available on this instance. Add it to {{setting}}, restart PostgreSQL, then run {{command}} to unlock cumulative query statistics."
            slots={{
              // Names and a command, as PostgreSQL spells them.
              extension: <span className="font-mono">pg_stat_statements</span>,
              setting: (
                <span className="font-mono">shared_preload_libraries</span>
              ),
              command: (
                <span className="font-mono">{ENABLE_STATEMENTS_COMMAND}</span>
              ),
            }}
          />
        </div>
      );
    }

    const topStatements: JSONArray = asArray(activity?.["topStatements"]);

    if (topStatements.length === 0) {
      return (
        <div className="text-sm text-gray-500">
          {translator.translateText("No statements have been recorded yet.")}
        </div>
      );
    }

    return (
      <div className="overflow-x-auto">
        {statementColumns.styles}
        <table
          className={`${statementColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200`}
          {...statementColumns.tableAttributes}
        >
          <thead>
            <tr className="text-left text-xs font-medium text-gray-500 uppercase tracking-wider">
              <ResizableHeaderCell
                className="pb-2 pr-4"
                resize={statementColumns.getResize(
                  "query",
                  translator.translateText("Query") as string,
                  ColumnWidthKind.Name,
                )}
              >
                <span>{translator.translateText("Query")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={statementColumns.getResize(
                  "calls",
                  translator.translateText("Calls") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Calls")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={statementColumns.getResize(
                  "total",
                  translator.translateText("Total") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Total")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={statementColumns.getResize(
                  "mean",
                  translator.translateText("Mean") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Mean")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={statementColumns.getResize(
                  "max",
                  translator.translateText("Max") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Max")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 px-4 text-right"
                resize={statementColumns.getResize(
                  "rows",
                  translator.translateText("Rows") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Rows")}</span>
              </ResizableHeaderCell>
              <ResizableHeaderCell
                className="pb-2 pl-4 text-right"
                resize={statementColumns.getResize(
                  "cacheHit",
                  translator.translateText("Cache hit") as string,
                  ColumnWidthKind.Whole,
                )}
              >
                <span>{translator.translateText("Cache hit")}</span>
              </ResizableHeaderCell>
            </tr>
          </thead>
          <tbody className="divide-y divide-gray-100">
            {topStatements.map(
              (value: unknown, index: number): ReactElement => {
                const statement: JSONObject = asObject(value);
                return (
                  <tr key={`postgres-top-statement-${index}`}>
                    <td className="py-2 pr-4">
                      <div
                        className="text-xs font-mono text-gray-900 truncate max-w-lg"
                        title={String(statement["query"] ?? "")}
                      >
                        {String(statement["query"] ?? "") || (
                          <TableEmptyValue isSmall={true} />
                        )}
                      </div>
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums">
                      {getValueOrQuietDash(formatNumber(statement["calls"]))}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-900 tabular-nums whitespace-nowrap">
                      {getValueOrQuietDash(
                        formatMilliseconds(statement["totalMilliseconds"]),
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                      {getValueOrQuietDash(
                        formatMilliseconds(statement["meanMilliseconds"]),
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                      {getValueOrQuietDash(
                        formatMilliseconds(statement["maxMilliseconds"]),
                      )}
                    </td>
                    <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums">
                      {getValueOrQuietDash(formatNumber(statement["rows"]))}
                    </td>
                    <td className="py-2 pl-4 text-sm text-right text-gray-700 tabular-nums">
                      {isNum(statement["cacheHitRatio"]) ? (
                        formatReaderFigure(toNum(statement["cacheHitRatio"]), {
                          decimals: 1,
                          isPercent: true,
                        })
                      ) : (
                        <TableEmptyValue />
                      )}
                    </td>
                  </tr>
                );
              },
            )}
          </tbody>
        </table>
      </div>
    );
  };

  // A 402 means the license, not the datastore: say so instead of the data.
  if (error?.isLicenseRequired || activityError?.isLicenseRequired) {
    return <HealthLicenseRequired />;
  }

  return (
    <>
      <Card
        title="PostgreSQL cluster"
        description="Replication lag, slots, connection saturation, locks and transaction-ID wraparound — the signals behind a failed failover or a stalled primary."
        buttons={[
          {
            title: "Refresh",
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.NORMAL,
            isLoading: isRefreshing,
            onClick: refresh,
          },
        ]}
      >
        <div>
          {error ? (
            <Alert
              type={AlertType.DANGER}
              title={error.message}
              className="mb-4"
            />
          ) : (
            <></>
          )}
          {renderContent()}
        </div>
      </Card>

      <Card
        title="Live activity"
        description="What Postgres is executing right now — blocked sessions, longest-running queries and vacuum progress. Statement text is shown to master admins here and is never part of the support bundle."
        buttons={[
          {
            title: "Refresh",
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.NORMAL,
            isLoading: isRefreshing,
            onClick: refresh,
          },
        ]}
      >
        <div>
          {activityError ? (
            <Alert
              type={AlertType.DANGER}
              title={activityError.message}
              className="mb-4"
            />
          ) : (
            <></>
          )}
          {renderActivity()}
        </div>
      </Card>

      <Card
        title="Slow statements"
        description="The statements that cost the most total execution time since stats were reset (pg_stat_statements). Queries are normalized — literals are replaced with $n placeholders — so no row data appears here."
      >
        <div>
          {activityError ? (
            <Alert
              type={AlertType.DANGER}
              title={activityError.message}
              className="mb-4"
            />
          ) : (
            <></>
          )}
          {renderTopStatements()}
        </div>
      </Card>

      <Card
        title="Largest tables"
        description="Total splits into heap, indexes and toast, so the biggest table is not always the biggest win — an index-heavy, toast-heavy or dead-tuple-heavy table each want a different fix."
      >
        {renderLargestTables()}
      </Card>
    </>
  );
};

export default PostgresCluster;
