import { scrubSecretsFromText, toNumberOrNull } from "./AdminHealthProbes";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import logger from "Common/Server/Utils/Logger";
import {
  POSTGRES_LOCK_WAIT_QUERY_LENGTH,
  POSTGRES_LOCK_WAITS_LISTED,
  PostgresLockWait,
  PostgresLockWaitsAnswer,
  UNCHECKED_POSTGRES_LOCK_WAITS,
} from "Common/Types/InstallationHealth/PostgresLockWaits";

/*
 * What the PostgreSQL page's "Lock waits" card shows, on every edition
 * (#12785, Common/Types/InstallationHealth/PostgresLockWaits): each query
 * waiting on a lock, joined to each query that blocks it, longest waiting
 * first. The first characters of each statement, with secrets masked: the
 * route that answers it takes a signed-in master admin only, never the
 * master API key, and the support bundle never reads it.
 */

interface LockWaitRow {
  waiting_pid: string | number | null;
  waiting_seconds: string | number | null;
  wait_event_type: string | null;
  wait_event: string | null;
  waiting_query: string | null;
  blocking_pid: string | number | null;
  blocking_state: string | null;
  blocking_seconds: string | number | null;
  blocking_query: string | null;
}

const LOCK_WAITS_SQL: string = `SELECT
  w.pid AS waiting_pid,
  ROUND(EXTRACT(EPOCH FROM (now() - w.query_start))) AS waiting_seconds,
  w.wait_event_type,
  w.wait_event,
  LEFT(w.query, ${POSTGRES_LOCK_WAIT_QUERY_LENGTH}) AS waiting_query,
  b.pid AS blocking_pid,
  b.state AS blocking_state,
  ROUND(EXTRACT(EPOCH FROM (now() - COALESCE(b.xact_start, b.query_start)))) AS blocking_seconds,
  LEFT(b.query, ${POSTGRES_LOCK_WAIT_QUERY_LENGTH}) AS blocking_query
FROM pg_stat_activity w
JOIN LATERAL unnest(pg_blocking_pids(w.pid)) AS blocker(pid) ON true
JOIN pg_stat_activity b ON b.pid = blocker.pid
WHERE w.pid <> pg_backend_pid()
ORDER BY waiting_seconds DESC NULLS LAST
LIMIT ${POSTGRES_LOCK_WAITS_LISTED}`;

const textOrNull: (value: string | null) => string | null = (
  value: string | null,
): string | null => {
  return value ? scrubSecretsFromText(String(value)) : null;
};

export async function getPostgresLockWaits(): Promise<PostgresLockWaitsAnswer> {
  const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
    PostgresAppInstance.getDataSource();

  if (!dataSource) {
    return UNCHECKED_POSTGRES_LOCK_WAITS;
  }

  try {
    const rows: Array<LockWaitRow> = await dataSource.query(LOCK_WAITS_SQL);
    const waits: Array<PostgresLockWait> = [];

    for (const row of rows) {
      const waitingPid: number | null = toNumberOrNull(row.waiting_pid);
      const blockingPid: number | null = toNumberOrNull(row.blocking_pid);

      if (!waitingPid || !blockingPid) {
        continue;
      }

      waits.push({
        waitingPid,
        waitingSeconds: toNumberOrNull(row.waiting_seconds),
        waitEvent:
          row.wait_event_type || row.wait_event
            ? [row.wait_event_type, row.wait_event].filter(Boolean).join(": ")
            : null,
        waitingQuery: textOrNull(row.waiting_query),
        blockingPid,
        blockingState: row.blocking_state ? String(row.blocking_state) : null,
        blockingSeconds: toNumberOrNull(row.blocking_seconds),
        blockingQuery: textOrNull(row.blocking_query),
      });
    }

    return { checked: true, waits };
  } catch (err) {
    logger.error("AdminHealth: failed to read PostgreSQL's lock waits");
    logger.error(err);

    return UNCHECKED_POSTGRES_LOCK_WAITS;
  }
}
