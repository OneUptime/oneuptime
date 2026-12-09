/*
 * ONE RULE FOR VALKEY'S MEMORY, THE BACKGROUND JOBS AND POSTGRESQL'S
 * CONNECTIONS (#12768).
 *
 * OneUptime Health speaks of these three in three places:
 *
 *   - its findings: the card on the Health landing page, `npm run doctor`
 *     and diagnose.sh (InstallationHealth);
 *   - Health > Capacity, and the email the Workers' EvaluateInstanceCapacity
 *     job sends the master admins (InstanceCapacity);
 *   - the Master Admin Alerts, by push and SMS (ServerAlerts).
 *
 * Each kept numbers of its own. Valkey was near its limit at 70% on
 * Capacity, worth a look at 80% on the card, and an alert at 90%, while
 * ingest refuses telemetry at 85%; a queue was behind on the card at 1000
 * jobs, on Capacity once its oldest job had waited. So the card could say
 * all was well while an email said Valkey was near its limit. Now each reads
 * its lines here, and Tests/Types/InstanceHealth/HealthThresholds.test.ts
 * fails when one of them keeps a number of its own.
 *
 * Each has three lines:
 *
 *   - near its limit: worth a look on the card (a Warn), near the limit on
 *     Capacity, and an email to the master admins;
 *   - healthy again below: where Capacity's email says it is over, so a
 *     value that hovers at the line is told of once (hysteresis). The card,
 *     which keeps no state, says nothing below the near line;
 *   - fix: where things break. Something to fix on the card, critical in
 *     Capacity's email, and a Master Admin Alert, which says it is over once
 *     the value is back below the near line.
 *
 * Pure, with no Node or browser APIs.
 */

/*
 * Valkey's memory, as a share of its maxmemory. Ingest refuses bulk
 * telemetry from VALKEY_MEMORY_FIX_PERCENT on the Valkey that holds the
 * queues (TelemetryIngestShedding's default for
 * TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT is this line), so that is
 * where its memory is something to fix; 70% leaves room to act before.
 */
export const VALKEY_MEMORY_NEAR_LIMIT_PERCENT: number = 70;
export const VALKEY_MEMORY_HEALTHY_BELOW_PERCENT: number = 60;
export const VALKEY_MEMORY_FIX_PERCENT: number = 85;

/*
 * PostgreSQL's connections in use, as a share of what OneUptime's role can
 * open: max_connections less the slots reserved for superusers (#12770).
 * Past it, PostgreSQL refuses every new connection.
 */
export const POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT: number = 80;
export const POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT: number = 70;
export const POSTGRES_CONNECTIONS_FIX_PERCENT: number = 90;

/*
 * THE BACKGROUND JOBS (#12931): how long a queue's oldest waiting job has
 * waited, not how many jobs wait. A thousand telemetry batches can be
 * minutes of work, and two hundred subscriber fan-outs that waited an hour
 * are an hour late. Each queue has its own limit, since on-call paging
 * (WorkerCritical), the probes' results (MonitorIngest) and the rest of
 * what the critical workers take (CRITICAL_WORKER_QUEUES, #13072) cannot
 * wait the ten minutes bulk telemetry can. Each queue is a QueueName value;
 * a queue not named here has the default. QueueWait applies them.
 */
export interface QueueWaitLimit {
  nearLimitMs: number;
  healthyBelowMs: number;
}

const SECOND_MS: number = 1000;
const MINUTE_MS: number = 60 * SECOND_MS;

export const QUEUE_WAIT_DEFAULT_LIMIT: QueueWaitLimit = {
  nearLimitMs: 10 * MINUTE_MS,
  healthyBelowMs: 2 * MINUTE_MS,
};

export const QUEUE_WAIT_LIMITS: Readonly<Record<string, QueueWaitLimit>> = {
  // On-call paging, and the crons that open incidents (CRITICAL_CRON_JOB_NAMES).
  WorkerCritical: {
    nearLimitMs: 2 * MINUTE_MS,
    healthyBelowMs: 30 * SECOND_MS,
  },
  // The probes' and incoming requests' results, which open incidents.
  MonitorIngest: {
    nearLimitMs: 2 * MINUTE_MS,
    healthyBelowMs: 30 * SECOND_MS,
  },
  // The telemetry monitors' scheduled evaluations, which open their incidents (#13072).
  TelemetryMonitorEvaluation: {
    nearLimitMs: 2 * MINUTE_MS,
    healthyBelowMs: 30 * SECOND_MS,
  },
  /*
   * A new incident's or alert's follow-up: its Slack and Microsoft Teams
   * channels, its "Created" message, SLA and reminders, and its pages when
   * the server that created it stopped first (#13072). Its wait is read
   * from when its first steps handed it over (QueueJobReadyAt).
   */
  RecordCreatedFollowUp: {
    nearLimitMs: 2 * MINUTE_MS,
    healthyBelowMs: 30 * SECOND_MS,
  },
  // Subscriber fan-outs: what status page subscribers are told.
  WorkerNotifications: {
    nearLimitMs: 5 * MINUTE_MS,
    healthyBelowMs: MINUTE_MS,
  },
};

// A queue whose oldest job has waited this long is something to fix.
export const QUEUE_WAIT_FIX_AFTER_MS: number = 60 * MINUTE_MS;

/*
 * A queue whose wait could not be read is judged by how many jobs wait in
 * it: more than this is worth a look.
 */
export const QUEUE_BACKLOG_COUNT_LIMIT: number = 1000;

/*
 * How long a telemetry batch's body waits in Valkey for its job
 * (TelemetryBodyStore; TELEMETRY_BODY_TTL_SECONDS overrides it). A
 * Telemetry job that waited longer finds its body gone, and the batch is
 * lost (TelemetryIngestLossReason.BodyExpired): from there the Telemetry
 * queue's finding says telemetry is being lost, not only that the workers
 * are behind.
 */
export const TELEMETRY_BODY_LIFETIME_SECONDS: number = 6 * 60 * 60;

/*
 * The body lifetime this install sets (TELEMETRY_BODY_TTL_SECONDS), read
 * as TelemetryBodyStore reads it: a whole number of seconds, 1 or more,
 * else TELEMETRY_BODY_LIFETIME_SECONDS.
 */
const WHOLE_NUMBER: RegExp = /^-?\d+$/;

export function readTelemetryBodyLifetimeSeconds(
  env: Record<string, string | undefined>,
): number {
  const raw: string = (env["TELEMETRY_BODY_TTL_SECONDS"] || "").trim();
  const seconds: number = WHOLE_NUMBER.test(raw) ? Number(raw) : NaN;

  return Number.isSafeInteger(seconds) && seconds >= 1
    ? seconds
    : TELEMETRY_BODY_LIFETIME_SECONDS;
}

const isFiniteNumber: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value);
};

/*
 * Whether ingest refuses telemetry for this Valkey's memory: it holds the
 * telemetry queue, refusing is on (`telemetryRefusePercent` above 0), and
 * it is at that line or past it. Bytes against bytes, as the processes that
 * refuse decide it (TelemetryIngestShedding).
 */
export function isValkeyRefusingTelemetry(data: {
  usedBytes: number | null | undefined;
  maxBytes: number | null | undefined;
  // 0 or left out: refusing is off, or this Valkey does not hold the queue.
  telemetryRefusePercent?: number | null | undefined;
}): boolean {
  const refusePercent: number = isFiniteNumber(data.telemetryRefusePercent)
    ? data.telemetryRefusePercent
    : 0;

  return (
    refusePercent > 0 &&
    isFiniteNumber(data.usedBytes) &&
    isFiniteNumber(data.maxBytes) &&
    data.maxBytes > 0 &&
    data.usedBytes >= (data.maxBytes * refusePercent) / 100
  );
}

/*
 * Whether a Valkey's memory is something to fix: from
 * VALKEY_MEMORY_FIX_PERCENT of its maxmemory, or from the line ingest
 * refuses telemetry at when that is set lower. Never for a Valkey with no
 * maxmemory, which has no share to speak of.
 */
export function isValkeyMemoryAtFixLine(data: {
  usedBytes: number | null | undefined;
  maxBytes: number | null | undefined;
  telemetryRefusePercent?: number | null | undefined;
}): boolean {
  if (
    !isFiniteNumber(data.usedBytes) ||
    !isFiniteNumber(data.maxBytes) ||
    data.maxBytes <= 0
  ) {
    return false;
  }

  return (
    data.usedBytes >= (data.maxBytes * VALKEY_MEMORY_FIX_PERCENT) / 100 ||
    isValkeyRefusingTelemetry(data)
  );
}

/*
 * The same, of a share of maxmemory already worked out, as a Master Admin
 * Alert reads it from INFO (ServerAlerts).
 */
export function isValkeyMemoryShareAtFixLine(data: {
  percent: number | null | undefined;
  telemetryRefusePercent?: number | null | undefined;
}): boolean {
  if (!isFiniteNumber(data.percent)) {
    return false;
  }

  const refusePercent: number = isFiniteNumber(data.telemetryRefusePercent)
    ? data.telemetryRefusePercent
    : 0;

  return (
    data.percent >= VALKEY_MEMORY_FIX_PERCENT ||
    (refusePercent > 0 && data.percent >= refusePercent)
  );
}
