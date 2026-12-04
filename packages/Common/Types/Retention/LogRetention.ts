/*
 * HOW LONG A SELF-HOSTED SERVER KEEPS ITS NOTIFICATION AND RUN LOGS
 * (OneUptime issue #12202), AND ITS AI HISTORY (#12205).
 *
 * Every email, SMS, call, push notification, WhatsApp and Telegram message,
 * webhook and workspace message a project sends is logged, and so is every
 * run of a workflow, an on-call policy and a data pipeline, and every call
 * to an AI model. They are the busiest tables of the database. OneUptime
 * Cloud deletes them after a while, each log's service saying how long
 * (DatabaseService.hardDeleteItemsOlderThanInDays): the notification logs
 * after 3 days, workflow and on-call runs and AI Logs after 30, data
 * pipeline runs after 90. A self-hosted server kept every one of them for
 * good, and its database grew without bound. Its master admin now picks how
 * long it keeps each kind, under Admin Dashboard > Settings > Data Retention
 * (GlobalConfig.notificationLogRetentionInDays, runLogRetentionInDays and
 * aiHistoryRetentionInDays):
 *
 *   - Notification logs, what a project's Notification Logs page lists:
 *     its emails, SMS, calls, push notifications, WhatsApp and Telegram
 *     messages, webhooks and workspace messages. 30 days unless changed,
 *     from a week to a year: ten times what Cloud keeps them, where what
 *     reads them back - the record a reaction in a shared channel is about,
 *     an invitation that did not go - works on what is left.
 *   - Run logs: workflow runs, on-call policy runs and the pages they sent
 *     each person, data pipeline runs and AI Logs. 90 days unless changed,
 *     from 90 days to three years: a data pipeline learns when it runs from
 *     its runs, as many as Cloud keeps, and a plan's workflow runs are
 *     counted over the last 30 days.
 *   - AI history (issue #12205): what OneUptime AI did for a project - its
 *     Code tasks, its investigations of incidents and alerts, its chats -
 *     with every step it took (AIRunEvent) and its recordings. 90 days
 *     unless changed, from 30 days to three years, as on OneUptime Cloud
 *     (CLOUD_AI_HISTORY_RETENTION_IN_DAYS). A run still going, a Code task
 *     with a turn newer than the length, one whose pull request is still
 *     open or whose fix is still checked in production, and a chat someone
 *     wrote in since stay (AIRunService and AIConversationService,
 *     getRowsPurgedByAge).
 *
 * Empty keeps every log of its kind, as before. A server starts at the
 * defaults, an upgraded one too. Every day the Workers job
 * HardDelete:HardDeleteOlderItemsInDatabase deletes the logs older than that
 * (OlderRowsPurge), where billing is off; Cloud keeps its own windows. A
 * workflow run that is still waiting and an on-call run that is still paging
 * stay however old they are (DatabaseService.getRowsPurgedByAge).
 *
 * Monitor status history (issue #12211, MonitorStatusHistoryRetention) is a
 * kind of its own: every server keeps all of it unless its master admin
 * picks a length, and the length applies on OneUptime Cloud too
 * (LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION).
 */

import { NO_BREAK_SPACE } from "../NoBreakSpaces";

// The kinds of log a server's master admin keeps for a length of their own.
export enum LogRetentionKind {
  NotificationLogs = "NotificationLogs",
  RunLogs = "RunLogs",
  AIHistory = "AIHistory",
  // Each monitor's status changes and feed (#12211, MonitorStatusHistoryRetention).
  MonitorStatusHistory = "MonitorStatusHistory",
}

/*
 * The kinds whose length applies wherever it is set, OneUptime Cloud
 * included: monitor status history (#12211), kept in full everywhere until
 * a master admin picks a length. The other kinds apply only where billing
 * is off; OneUptime Cloud keeps its own windows for them.
 */
export const LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION: ReadonlyArray<LogRetentionKind> =
  [LogRetentionKind.MonitorStatusHistory];

// The GlobalConfig columns the lengths are kept in.
export type LogRetentionColumn =
  | "notificationLogRetentionInDays"
  | "runLogRetentionInDays"
  | "aiHistoryRetentionInDays";

/*
 * A length a master admin picks from a list, as the helpers below judge and
 * read it: the log kinds here, and how long a check is kept in full
 * (StoredCheckRetention, #12203).
 */
export interface RetentionLengthChoices {
  // Where a server starts, an upgraded one too.
  defaultInDays: number;
  // The lengths a master admin picks from, shortest first.
  choicesInDays: ReadonlyArray<number>;
  // What the length keeps, in a sentence: "notification logs".
  noun: string;
}

export interface LogRetentionPolicy extends RetentionLengthChoices {
  kind: LogRetentionKind;
  column: LogRetentionColumn;
  // The tables of the kind: each one's service says so (DatabaseService.serverLogRetention).
  tables: ReadonlyArray<string>;
}

// The value of a length for "keep every log": what GlobalConfig stores as empty (null).
export const KEEP_EVERY_LOG: number = 0;

export const DEFAULT_NOTIFICATION_LOG_RETENTION_IN_DAYS: number = 30;

export const DEFAULT_RUN_LOG_RETENTION_IN_DAYS: number = 90;

export const DEFAULT_AI_HISTORY_RETENTION_IN_DAYS: number = 90;

/*
 * How long OneUptime Cloud keeps OneUptime AI's history, whatever
 * GlobalConfig says: the window of AIRunService and AIConversationService
 * where billing is on (#12205).
 */
export const CLOUD_AI_HISTORY_RETENTION_IN_DAYS: number = 90;

export const NOTIFICATION_LOG_RETENTION: LogRetentionPolicy = {
  kind: LogRetentionKind.NotificationLogs,
  column: "notificationLogRetentionInDays",
  defaultInDays: DEFAULT_NOTIFICATION_LOG_RETENTION_IN_DAYS,
  choicesInDays: [7, 14, 30, 60, 90, 180, 365],
  tables: [
    "EmailLog",
    "SmsLog",
    "CallLog",
    "PushNotificationLog",
    "WhatsAppLog",
    "TelegramLog",
    "WebhookLog",
    "WorkspaceNotificationLog",
  ],
  noun: "notification logs",
};

export const RUN_LOG_RETENTION: LogRetentionPolicy = {
  kind: LogRetentionKind.RunLogs,
  column: "runLogRetentionInDays",
  defaultInDays: DEFAULT_RUN_LOG_RETENTION_IN_DAYS,
  choicesInDays: [90, 180, 365, 730, 1095],
  tables: [
    "WorkflowLog",
    "OnCallDutyPolicyExecutionLog",
    "UserOnCallLog",
    "DataPipelineRun",
    "LlmLog",
  ],
  noun: "run logs",
};

/*
 * A run's steps (AIRunEvent) and recordings (AIRunRecording) go with it,
 * and a chat's messages (AIConversationMessage) with it: the database
 * deletes them with the row they belong to.
 */
export const AI_HISTORY_RETENTION: LogRetentionPolicy = {
  kind: LogRetentionKind.AIHistory,
  column: "aiHistoryRetentionInDays",
  defaultInDays: DEFAULT_AI_HISTORY_RETENTION_IN_DAYS,
  choicesInDays: [30, 90, 180, 365, 730, 1095],
  tables: ["AIRun", "AIConversation"],
  noun: "AI tasks, investigations and chats",
};

export const LOG_RETENTION_POLICIES: ReadonlyArray<LogRetentionPolicy> = [
  NOTIFICATION_LOG_RETENTION,
  RUN_LOG_RETENTION,
  AI_HISTORY_RETENTION,
];

/*
 * A log kind's policy. Monitor status history has a policy of its own
 * (MonitorStatusHistoryRetention), so it is not asked for here.
 */
export function getLogRetentionPolicy(
  kind: Exclude<LogRetentionKind, LogRetentionKind.MonitorStatusHistory>,
): LogRetentionPolicy {
  return (
    LOG_RETENTION_POLICIES.find((policy: LogRetentionPolicy): boolean => {
      return policy.kind === kind;
    }) || NOTIFICATION_LOG_RETENTION
  );
}

/*
 * How long a server keeps each kind of log, in days, for a run of the purge:
 * KEEP_EVERY_LOG (0) for a kind it keeps every log of.
 */
export type LogRetentionInDays = Record<LogRetentionKind, number>;

// What a server keeps where nothing can be read: every log, as before.
export const KEEP_EVERY_LOG_RETENTION: Readonly<LogRetentionInDays> = {
  [LogRetentionKind.NotificationLogs]: KEEP_EVERY_LOG,
  [LogRetentionKind.RunLogs]: KEEP_EVERY_LOG,
  [LogRetentionKind.AIHistory]: KEEP_EVERY_LOG,
  [LogRetentionKind.MonitorStatusHistory]: KEEP_EVERY_LOG,
};

// Days as a form or an API client may send them: as text.
const DAYS_AS_TEXT: RegExp = /^\d{1,5}$/;

function toNumber(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "string" && DAYS_AS_TEXT.test(value.trim())) {
    return Number(value.trim());
  }

  return null;
}

// Empty, as a form or an API client says it: null, nothing, "" or 0.
function isEmpty(value: unknown): boolean {
  return (
    value === null ||
    value === undefined ||
    (typeof value === "string" && value.trim() === "") ||
    toNumber(value) === KEEP_EVERY_LOG
  );
}

/*
 * A length as GlobalConfig holds it, read for the purge: whole days, held
 * to the kind's shortest choice, or KEEP_EVERY_LOG for empty, 0 and
 * anything that is not a number of days. A value that cannot be read
 * deletes nothing, and one shorter than the shortest choice - written
 * around GlobalConfigService - deletes no more than the shortest choice.
 */
export function readLogRetentionInDays(
  policy: RetentionLengthChoices,
  value: unknown,
): number {
  const days: number | null = toNumber(value);

  if (days === null || days <= 0) {
    return KEEP_EVERY_LOG;
  }

  return Math.max(Math.floor(days), policy.choicesInDays[0]!);
}

// Whether a length deletes anything: every length but KEEP_EVERY_LOG.
export function isLogRetentionOn(days: number): boolean {
  return days !== KEEP_EVERY_LOG;
}

// "7, 14, 30, 60, 90, 180 or 365": the choices as a sentence says them.
function getChoicesText(policy: RetentionLengthChoices): string {
  const choices: ReadonlyArray<number> = policy.choicesInDays;

  return `${choices.slice(0, -1).join(", ")} or ${choices[choices.length - 1]}`;
}

/*
 * What is wrong with a length written to GlobalConfig, or null when it is
 * one of the kind's choices, or empty (null, "" or 0) to keep every log. A
 * number that is not a choice is a mistake, not a length: a typo must never
 * delete more than was meant.
 */
export function getLogRetentionProblem(
  policy: RetentionLengthChoices,
  value: unknown,
): string | null {
  if (isEmpty(value)) {
    return null;
  }

  const days: number | null = toNumber(value);

  if (days !== null && policy.choicesInDays.includes(days)) {
    return null;
  }

  // The last choice and its unit stay on one line (Docs/ux/README.md#numbers-dates-and-plurals).
  return `Pick how long ${policy.noun} are kept: ${getChoicesText(policy)}${NO_BREAK_SPACE}days, or leave it empty to keep every one.`;
}

/*
 * The value GlobalConfig stores for a length getLogRetentionProblem took:
 * the number of days, or null to keep every log.
 */
export function toLogRetentionServerValue(value: unknown): number | null {
  if (isEmpty(value)) {
    return null;
  }

  return toNumber(value);
}
