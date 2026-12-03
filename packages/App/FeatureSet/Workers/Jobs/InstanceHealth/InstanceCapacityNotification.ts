import {
  getErrorMessage,
  getLatestInstanceHealthLog,
  InstanceHealthCheckResult,
  notApplicable,
  serializeForMetadata,
} from "./InstanceHealthNotification";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import { Host } from "Common/Server/EnvironmentConfig";
import { readInstanceCapacityFacts } from "Common/Server/Utils/InstanceHealth/InstanceCapacity";
import logger from "Common/Server/Utils/Logger";
import { getServerTranslator } from "Common/Server/Utils/ServerTranslation";
import OneUptimeDate from "Common/Types/Date";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_CHECKS,
  INSTANCE_CAPACITY_VALKEY_NAMES,
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityFacts,
  InstanceCapacityNearLimitBefore,
  InstanceCapacityResult,
  InstanceCapacityState,
  InstanceCapacityWords,
} from "Common/Types/InstanceCapacity/InstanceCapacity";
import { JSONObject } from "Common/Types/JSON";
import { Translator } from "Common/Types/Translator";

/*
 * WHAT THIS SERVER IS ABOUT TO RUN OUT OF, AS AN INSTANCE HEALTH
 * NOTIFICATION (Types/InstanceCapacity holds the rules and the words).
 *
 * Each capacity check keeps one InstanceHealthLog stream of its own, moved
 * by the shared state machine (InstanceHealthNotification): one email to
 * the master admins when a check gets near its limit, nothing more while
 * it stays there, and a Resolved row once it is healthy again. Whether a
 * stream is open is also what the checks' hysteresis reads: a check near
 * its limit stays so until it falls below its lower line.
 *
 * Nothing here schedules anything, so the API reads the same answer the
 * job acts on: the job is EvaluateInstanceCapacity, the API's route
 * /api/admin/health/capacity (App/API/AdminHealth.ts).
 */

// Each check's instance health log stream.
export const INSTANCE_CAPACITY_EVENT_TYPES: Readonly<
  Record<InstanceCapacityCheck, InstanceHealthLogEventType>
> = {
  [InstanceCapacityCheck.ValkeyMemory]:
    InstanceHealthLogEventType.ValkeyCapacityNotification,
  [InstanceCapacityCheck.QueueBacklog]:
    InstanceHealthLogEventType.QueueBacklogNotification,
  [InstanceCapacityCheck.PostgresConnections]:
    InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
  [InstanceCapacityCheck.ProbeBacklog]:
    InstanceHealthLogEventType.ProbeBacklogNotification,
};

// Where the email's button opens: OneUptime Health > Capacity.
export const INSTANCE_CAPACITY_HEALTH_ROUTE: string = "/health/capacity";
export const INSTANCE_CAPACITY_HEALTH_PAGE_BUTTON_TEXT: string =
  "View Capacity";

// Each check's latest log row, or null where it has none.
export type InstanceCapacityLatestLogs = Record<
  InstanceCapacityCheck,
  InstanceHealthLog | null
>;

/*
 * Whether a stream's notification is open: told, or being told - its email
 * pending or waiting out a failed delivery's cooldown. The check was near
 * its limit when it was last evaluated.
 */
export function isCapacityNotificationOpen(
  log: InstanceHealthLog | null,
): boolean {
  return (
    log?.status === InstanceHealthLogStatus.NotificationActive ||
    log?.status === InstanceHealthLogStatus.Running ||
    log?.status === InstanceHealthLogStatus.Failed
  );
}

export function getNearLimitBefore(
  logs: InstanceCapacityLatestLogs,
): InstanceCapacityNearLimitBefore {
  const before: InstanceCapacityNearLimitBefore = {};

  for (const check of INSTANCE_CAPACITY_CHECKS) {
    before[check] = isCapacityNotificationOpen(logs[check]);
  }

  return before;
}

export async function readLatestCapacityLogs(): Promise<InstanceCapacityLatestLogs> {
  const logs: Array<InstanceHealthLog | null> = await Promise.all(
    INSTANCE_CAPACITY_CHECKS.map(
      (check: InstanceCapacityCheck): Promise<InstanceHealthLog | null> => {
        return getLatestInstanceHealthLog(INSTANCE_CAPACITY_EVENT_TYPES[check]);
      },
    ),
  );

  const latest: Partial<InstanceCapacityLatestLogs> = {};

  INSTANCE_CAPACITY_CHECKS.forEach(
    (check: InstanceCapacityCheck, index: number): void => {
      latest[check] = logs[index] || null;
    },
  );

  return latest as InstanceCapacityLatestLogs;
}

// No check has a log row: what a page reads while the log cannot be read.
const NO_LATEST_LOGS: InstanceCapacityLatestLogs = {
  [InstanceCapacityCheck.ValkeyMemory]: null,
  [InstanceCapacityCheck.QueueBacklog]: null,
  [InstanceCapacityCheck.PostgresConnections]: null,
  [InstanceCapacityCheck.ProbeBacklog]: null,
};

/*
 * Each check's outcome now, with the latest log rows it was judged by.
 *
 * The job must know which notifications are open before it acts on them,
 * so a log it cannot read fails the whole evaluation: guessed as closed,
 * every open notification would be emailed again. A page only reads, so
 * it takes the facts without the log (`isLogOptional`): the hysteresis of a
 * value between its two lines is all it loses.
 */
export async function readInstanceCapacity(options?: {
  nowMs?: number | undefined;
  isLogOptional?: boolean | undefined;
}): Promise<{
  results: Array<InstanceCapacityResult>;
  latestLogs: InstanceCapacityLatestLogs;
}> {
  const nowMs: number = options?.nowMs ?? Date.now();
  const [facts, latestLogs]: [
    InstanceCapacityFacts,
    InstanceCapacityLatestLogs,
  ] = await Promise.all([
    readInstanceCapacityFacts(nowMs),
    options?.isLogOptional
      ? readLatestCapacityLogs().catch(
          (error: unknown): InstanceCapacityLatestLogs => {
            logger.warn(
              `InstanceCapacity: the instance health log could not be read, so the capacity checks are judged without it: ${getErrorMessage(error)}`,
            );
            return NO_LATEST_LOGS;
          },
        )
      : readLatestCapacityLogs(),
  ]);

  return {
    results: InstanceCapacityUtil.evaluate({
      facts: facts,
      nearLimitBefore: getNearLimitBefore(latestLogs),
    }),
    latestLogs: latestLogs,
  };
}

// The answer of GET /api/admin/health/capacity.
export async function getInstanceCapacityAnswer(): Promise<InstanceCapacityAnswer> {
  const { results }: { results: Array<InstanceCapacityResult> } =
    await readInstanceCapacity({ isLogOptional: true });

  return {
    results: results,
    checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
  };
}

const withHost: (subject: string) => string = (subject: string): string => {
  return Host ? `${subject} on ${Host}` : subject;
};

/*
 * The email's subject: what is running out, and how close it is, in a
 * line. English, as the other instance health emails are.
 */
export function getCapacitySubject(
  result: InstanceCapacityResult,
  translator: Translator,
): string {
  if (result.valkey) {
    const name: string = INSTANCE_CAPACITY_VALKEY_NAMES[result.valkey.instance];

    return withHost(
      result.valkey.percent === null
        ? `ACTION REQUIRED: ${name} has no memory limit`
        : `ACTION REQUIRED: ${name} is near its memory limit (${InstanceCapacityUtil.formatPercent(result.valkey.percent, translator)} used)`,
    );
  }

  if (result.queue) {
    return withHost(
      `ACTION REQUIRED: Background jobs are falling behind (the ${result.queue.queue} queue's oldest job has waited ${InstanceCapacityUtil.formatDuration(result.queue.oldestWaitingMs, translator)})`,
    );
  }

  if (result.postgres) {
    return withHost(
      `ACTION REQUIRED: PostgreSQL is near its connection limit (${InstanceCapacityUtil.formatPercent(result.postgres.percent, translator)} in use)`,
    );
  }

  if (result.probe) {
    return withHost(
      `ACTION REQUIRED: Global probe ${result.probe.probeName || result.probe.probeId} is falling behind its monitors (${InstanceCapacityUtil.formatPercent(result.probe.percent, translator)} late)`,
    );
  }

  return withHost("ACTION REQUIRED: This server is near one of its limits");
}

// A setting's sentence, with its setting names and figures put in.
export function getSettingSentence(
  words: InstanceCapacityWords,
  translator: Translator,
): string {
  return translator.translateTemplate(words.setting.template, {
    ...words.setting.values,
    ...words.setting.slots,
  });
}

/*
 * A capacity check's outcome as the shared state machine takes it: null
 * when its datastore could not be read (the stream holds where it is), a
 * result that resolves an open notification when nothing is left to
 * measure, and otherwise breaching or clear, with the email's words -
 * what is running out, how close it is, where its limit is, and the
 * setting that gives it more room - and the log row's English.
 */
export function toInstanceHealthCheckResult(
  result: InstanceCapacityResult,
): InstanceHealthCheckResult | null {
  // Words a person reads in a mail client hold a figure to its unit.
  const emailTranslator: Translator = getServerTranslator("en", {
    readByAPerson: true,
  });
  // Words written into a record keep their plain spaces.
  const recordTranslator: Translator = getServerTranslator("en");
  const email: InstanceCapacityWords = InstanceCapacityUtil.getWords(
    result,
    emailTranslator,
  );
  const record: InstanceCapacityWords = InstanceCapacityUtil.getWords(
    result,
    recordTranslator,
  );
  const metadata: JSONObject = {
    capacityCheck: serializeForMetadata(result),
  };

  if (result.state === InstanceCapacityState.Unknown) {
    if (!result.isNotApplicable) {
      return null;
    }

    return notApplicable({
      subject: withHost(
        `${record.title} capacity notification no longer applies`,
      ),
      resolvedMessage: `The ${record.title} capacity notification was resolved: ${record.measure}`,
      snapshot: result,
    });
  }

  const setting: string = getSettingSentence(email, emailTranslator);
  const isCritical: boolean = InstanceCapacityUtil.isCritical(result);

  return {
    isBreaching: result.state === InstanceCapacityState.NearLimit,
    isCritical: isCritical,
    subject: getCapacitySubject(result, emailTranslator),
    badgeText: isCritical ? "Capacity Critical" : "Capacity Warning",
    details: [
      { title: "What is running out: ", text: email.title },
      { title: "How close it is: ", text: email.measure },
      { title: "Its limit: ", text: email.limits.join(" ") },
      { title: "The setting to change: ", text: setting },
    ],
    remediation: setting,
    breachMessage: `${record.title}: near the limit. ${record.measure}`,
    resolvedMessage: `${record.title}: healthy again. ${record.measure}`,
    observedPercent: InstanceCapacityUtil.getObservedPercent(result),
    thresholdPercent: InstanceCapacityUtil.getNearLimitPercent(result.check),
    metadata: metadata,
  };
}
