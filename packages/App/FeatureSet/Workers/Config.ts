import { parseIntEnvVar } from "Common/Server/EnvironmentConfig";

// A whole number of at least 1, or the default, said when it is not (#12876).
const parseConcurrency: (envName: string, fallback: number) => number = (
  envName: string,
  fallback: number,
): number => {
  return parseIntEnvVar(envName, fallback);
};

export const WORKER_CONCURRENCY: number = parseConcurrency(
  "WORKER_CONCURRENCY",
  100,
);

/*
 * Isolated concurrency pool for life-critical crons (on-call paging,
 * heartbeats, escalations, SLA checks) so batch crons or subscriber bursts
 * never delay paging (#11749).
 */
export const WORKER_CRITICAL_CONCURRENCY: number = parseConcurrency(
  "WORKER_CRITICAL_CONCURRENCY",
  50,
);

/*
 * Isolated concurrency pool for StatusPage subscriber fan-outs, reports, and
 * notification rollups (#11749).
 */
export const WORKER_NOTIFICATIONS_CONCURRENCY: number = parseConcurrency(
  "WORKER_NOTIFICATIONS_CONCURRENCY",
  50,
);

/*
 * How many AI investigations (AIInvestigationQueue) one worker-role server
 * runs at once. Each mostly waits on the model, but holds its conversation
 * in memory while it does. More wait in the queue, incident and alert
 * investigations first.
 */
export const AI_INVESTIGATION_CONCURRENCY: number = parseConcurrency(
  "AI_INVESTIGATION_CONCURRENCY",
  10,
);

/*
 * How many new incidents' and alerts' follow-up jobs (RecordCreatedFollowUp,
 * #12323) one worker process runs at once: their channels, "Created"
 * messages, SLAs, reminders, AI and remediation. Mostly waiting on Slack and
 * Microsoft Teams, so a storm's records queue here instead of all talking to
 * them at once, and their database work stays within the queue jobs' share
 * of the pool.
 */
export const RECORD_CREATED_FOLLOW_UP_CONCURRENCY: number = parseConcurrency(
  "RECORD_CREATED_FOLLOW_UP_CONCURRENCY",
  20,
);

/*
 * How many audit log jobs (AuditLogWrite, #12230) one worker process stores
 * at once. Each is one insert of up to 100 entries, waiting a moment for
 * ClickHouse to store it, so many at once share ClickHouse's writes.
 */
export const AUDIT_LOG_WRITE_CONCURRENCY: number = parseConcurrency(
  "AUDIT_LOG_WRITE_CONCURRENCY",
  50,
);
