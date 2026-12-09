import {
  QUEUE_WAIT_FIX_AFTER_MS,
  QueueJobsRunBy,
  QueueJobsSetting,
  getQueueJobsRunByOf,
  getQueueJobsSetting,
  getQueueWaitShareOfLimit,
  isQueueWaitNearLimit,
} from "../InstanceCapacity/QueueWait";
import { TELEMETRY_BODY_LIFETIME_SECONDS } from "../InstanceHealth/HealthThresholds";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";
import { INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX as QUEUE_WORKERS_BACKLOG_FIX } from "./QueueWorkersHealth";

/*
 * THE QUEUES THE WORKERS ARE BEHIND ON, FOR ONEUPTIME HEALTH'S
 * QUEUEBACKLOG FINDING (#12931).
 *
 * It counted jobs: more than QUEUE_BACKLOG_LIMIT waiting in one queue, the
 * same for all thirteen, and only the worst. A Runbook or Workflow queue
 * whose two hundred jobs had each waited an hour never said a word, and
 * fifteen hundred telemetry batches a minute old did. Now each queue is
 * judged by how long its oldest waiting job has waited, against its own
 * limit (QueueWait) - the Capacity check's measure, so the two never
 * disagree - and every queue behind is a finding of its own, the one
 * furthest past its limit first, with how many jobs wait as context.
 *
 * Its fix is this install's setting for more room, the Capacity check's
 * own (getQueueJobsSetting): the critical workers' for a critical queue
 * the install leaves to them (#12914), and the standalone quickstart's
 * own, whose app works the queues (#13059). Unless the jobs wait on
 * something more workers would make worse: PostgreSQL near its connection
 * limit, or, for the Telemetry queue, ClickHouse refusing inserts. Its fix
 * then points to that finding.
 *
 * A queue whose wait could not be read is judged by its count, as before.
 *
 * The Telemetry queue says more once its oldest batch has waited longer
 * than OneUptime keeps a batch's body (TELEMETRY_BODY_TTL_SECONDS, six
 * hours unless set): a batch that waited as long is lost when its job
 * runs, so the finding says telemetry is being lost, not only that the
 * workers are behind (#12768).
 */

export const INSTALLATION_HEALTH_QUEUE_WAITED_WORDS: Readonly<{
  withCount: string;
  withoutCount: string;
}> = {
  withCount: translationKey(
    "The oldest job in the {{queue}} queue has waited {{waited}} ({{count}} waiting), so the workers are behind.",
  ),
  withoutCount: translationKey(
    "The oldest job in the {{queue}} queue has waited {{waited}}, so the workers are behind.",
  ),
};

/*
 * The Telemetry queue, its oldest batch older than a batch's body lives
 * ({{lifetime}}, TELEMETRY_BODY_TTL_SECONDS): telemetry is being lost
 * (#12768).
 */
export const INSTALLATION_HEALTH_TELEMETRY_QUEUE_LOSING_WORDS: Readonly<{
  withCount: string;
  withoutCount: string;
}> = {
  withCount: translationKey(
    "The oldest batch in the Telemetry queue has waited {{waited}} ({{count}} waiting), longer than OneUptime keeps a batch ({{lifetime}}): telemetry that waits that long is lost before it is stored.",
  ),
  withoutCount: translationKey(
    "The oldest batch in the Telemetry queue has waited {{waited}}, longer than OneUptime keeps a batch ({{lifetime}}): telemetry that waits that long is lost before it is stored.",
  ),
};

export const INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX: Readonly<{
  postgresFirst: string;
  clickhouseFirst: string;
}> = {
  postgresFirst: translationKey(
    "The jobs wait for PostgreSQL, which is near its connection limit: fix that first (PostgreSQL connections), since more workers would ask it for more connections.",
  ),
  clickhouseFirst: translationKey(
    "The telemetry jobs wait while ClickHouse refuses inserts: fix that first (ClickHouse insert backpressure), since more workers would only send it more.",
  ),
};

// The queue the Telemetry writers' refusals hold up (Capacity's own).
const TELEMETRY_QUEUE: string = "Telemetry";

// How long one queue's oldest waiting job has waited; null: not read.
export interface QueueWaitReading {
  queue: string;
  oldestWaitingMs: number | null;
}

// A queue the workers are behind on.
export interface QueueBehind {
  queue: string;
  oldestWaitingMs: number;
  /*
   * How many jobs wait in it; null when they could not be counted, or
   * were all taken between the two reads.
   */
  waiting: number | null;
  // Waited QUEUE_WAIT_FIX_AFTER_MS: something to fix, not just worth a look.
  isFix: boolean;
  /*
   * The Telemetry queue only: its oldest batch waited longer than a
   * batch's body lives, so telemetry is being lost (#12768).
   */
  isLosingTelemetry: boolean;
}

/*
 * The queues whose oldest job has waited past its limit, the one furthest
 * past it first; and the Telemetry queue once its oldest batch has waited
 * longer than a batch's body lives (`telemetryBodyLifetimeSeconds`, left
 * out: TELEMETRY_BODY_LIFETIME_SECONDS), even before its limit when the
 * install keeps bodies for less.
 */
export function getQueuesBehind(data: {
  waits: ReadonlyArray<QueueWaitReading>;
  counts: ReadonlyArray<{ name: string; waiting: number }>;
  telemetryBodyLifetimeSeconds?: number | undefined;
}): Array<QueueBehind> {
  const behind: Array<QueueBehind> = [];
  const bodyLifetimeMs: number =
    (typeof data.telemetryBodyLifetimeSeconds === "number" &&
    Number.isFinite(data.telemetryBodyLifetimeSeconds) &&
    data.telemetryBodyLifetimeSeconds > 0
      ? data.telemetryBodyLifetimeSeconds
      : TELEMETRY_BODY_LIFETIME_SECONDS) * 1000;

  for (const reading of data.waits) {
    if (
      reading.oldestWaitingMs === null ||
      !Number.isFinite(reading.oldestWaitingMs)
    ) {
      continue;
    }

    const isLosingTelemetry: boolean =
      reading.queue === TELEMETRY_QUEUE &&
      reading.oldestWaitingMs >= bodyLifetimeMs;

    if (
      !isLosingTelemetry &&
      !isQueueWaitNearLimit({
        queue: reading.queue,
        oldestWaitingMs: reading.oldestWaitingMs,
      })
    ) {
      continue;
    }

    const counted: { name: string; waiting: number } | undefined =
      data.counts.find((queue: { name: string }): boolean => {
        return queue.name === reading.queue;
      });

    behind.push({
      queue: reading.queue,
      oldestWaitingMs: reading.oldestWaitingMs,
      waiting: counted && counted.waiting > 0 ? counted.waiting : null,
      isFix:
        reading.oldestWaitingMs >= QUEUE_WAIT_FIX_AFTER_MS || isLosingTelemetry,
      isLosingTelemetry: isLosingTelemetry,
    });
  }

  return behind.sort((a: QueueBehind, b: QueueBehind): number => {
    return getQueueWaitShareOfLimit(b) - getQueueWaitShareOfLimit(a);
  });
}

// The queues whose wait was read: the rest are judged by their count.
export function getQueuesWaitRead(
  waits: ReadonlyArray<QueueWaitReading>,
): Set<string> {
  return new Set<string>(
    waits
      .filter((reading: QueueWaitReading): boolean => {
        return (
          reading.oldestWaitingMs !== null &&
          Number.isFinite(reading.oldestWaitingMs)
        );
      })
      .map((reading: QueueWaitReading): string => {
        return reading.queue;
      }),
  );
}

/*
 * A queue's fix, and what fills it in: what the jobs wait on first, then
 * this install's setting for more room. Null: OneUptime cannot tell how it
 * was installed or who runs the jobs, and the finding keeps the fix that
 * names neither.
 */
export function getQueueBacklogFix(data: {
  queue: string;
  installKind?: ServerInstallKind | undefined;
  runBy?: QueueJobsRunBy | undefined;
  isPostgresNearConnectionLimit: boolean;
  isClickhouseRefusingInserts: boolean;
  // The workers hand the telemetry to telemetry writers (TELEMETRY_WRITER_URL, #12927).
  hasTelemetryWriters?: boolean | undefined;
  // The critical queues the install leaves to critical workers of their own (WORKER_QUEUES, #12914).
  criticalWorkerQueues?: ReadonlyArray<string> | undefined;
}): { fix: string; values: Record<string, string> } | null {
  if (data.isPostgresNearConnectionLimit) {
    return {
      fix: INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.postgresFirst,
      values: {},
    };
  }

  if (data.isClickhouseRefusingInserts && data.queue === TELEMETRY_QUEUE) {
    return {
      fix: INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.clickhouseFirst,
      values: {},
    };
  }

  /*
   * The telemetry writers insert this queue's telemetry: more of them, not
   * more workers. The standalone quickstart runs none (#13059): its app
   * inserts it once its .env names none.
   */
  if (data.hasTelemetryWriters && data.queue === TELEMETRY_QUEUE) {
    return {
      fix:
        data.installKind === ServerInstallKind.DockerComposeQuickstart
          ? QUEUE_WORKERS_BACKLOG_FIX.telemetryWritersOnQuickstart
          : QUEUE_WORKERS_BACKLOG_FIX.telemetryWriters,
      values: {},
    };
  }

  const setting: QueueJobsSetting | null = getQueueJobsSetting({
    installKind: data.installKind,
    runBy: getQueueJobsRunByOf({
      queue: data.queue,
      runBy: data.runBy,
      criticalWorkerQueues: data.criticalWorkerQueues,
    }),
  });

  return setting
    ? { fix: setting.template, values: { ...setting.slots } }
    : null;
}
