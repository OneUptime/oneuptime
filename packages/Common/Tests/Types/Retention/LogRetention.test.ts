import {
  AI_HISTORY_RETENTION,
  CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
  DEFAULT_AI_HISTORY_RETENTION_IN_DAYS,
  DEFAULT_NOTIFICATION_LOG_RETENTION_IN_DAYS,
  DEFAULT_RUN_LOG_RETENTION_IN_DAYS,
  KEEP_EVERY_LOG,
  KEEP_EVERY_LOG_RETENTION,
  LOG_RETENTION_POLICIES,
  LogRetentionKind,
  LogRetentionPolicy,
  NOTIFICATION_LOG_RETENTION,
  RUN_LOG_RETENTION,
  getLogRetentionPolicy,
  getLogRetentionProblem,
  isLogRetentionOn,
  readLogRetentionInDays,
  toLogRetentionServerValue,
} from "../../../Types/Retention/LogRetention";
import { AI_ACTIVITY_INSIGHTS_WINDOW_IN_DAYS } from "../../../Types/AI/AiActivityInsights";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW LONG A SELF-HOSTED SERVER KEEPS ITS NOTIFICATION AND RUN LOGS (issue
 * #12202) AND ITS AI HISTORY (#12205), as Types/Retention/LogRetention says
 * it: the kinds, the tables of each, where a server starts, the lengths a
 * master admin picks from, how a stored length is read for the purge - a
 * value that cannot be read keeps every log - and what a write may store.
 */

const KINDS: Array<[string, LogRetentionPolicy]> = [
  ["notification logs", NOTIFICATION_LOG_RETENTION],
  ["run logs", RUN_LOG_RETENTION],
  ["AI history", AI_HISTORY_RETENTION],
];

describe("the kinds", () => {
  test("notification logs: what a project's Notification Logs page lists", () => {
    expect(NOTIFICATION_LOG_RETENTION.kind).toBe(
      LogRetentionKind.NotificationLogs,
    );
    expect(NOTIFICATION_LOG_RETENTION.column).toBe(
      "notificationLogRetentionInDays",
    );
    expect([...NOTIFICATION_LOG_RETENTION.tables]).toEqual([
      "EmailLog",
      "SmsLog",
      "CallLog",
      "PushNotificationLog",
      "WhatsAppLog",
      "TelegramLog",
      "WebhookLog",
      "WorkspaceNotificationLog",
    ]);
  });

  test("run logs: workflow, on-call and data pipeline runs, and AI Logs", () => {
    expect(RUN_LOG_RETENTION.kind).toBe(LogRetentionKind.RunLogs);
    expect(RUN_LOG_RETENTION.column).toBe("runLogRetentionInDays");
    expect([...RUN_LOG_RETENTION.tables]).toEqual([
      "WorkflowLog",
      "OnCallDutyPolicyExecutionLog",
      "UserOnCallLog",
      "DataPipelineRun",
      "LlmLog",
    ]);
  });

  /*
   * OneUptime AI's runs and chats (#12205). A run's steps and recordings,
   * and a chat's messages, are not listed: the database deletes them with
   * their run or chat (ON DELETE CASCADE).
   */
  test("AI history: OneUptime AI's runs and chats, which take their steps and messages with them", () => {
    expect(AI_HISTORY_RETENTION.kind).toBe(LogRetentionKind.AIHistory);
    expect(AI_HISTORY_RETENTION.column).toBe("aiHistoryRetentionInDays");
    expect([...AI_HISTORY_RETENTION.tables]).toEqual([
      "AIRun",
      "AIConversation",
    ]);
    expect(AI_HISTORY_RETENTION.noun).toBe(
      "AI tasks, investigations and chats",
    );
  });

  test("no table is of two kinds, and none that must stay is of any", () => {
    const tables: Array<string> = LOG_RETENTION_POLICIES.flatMap(
      (policy: LogRetentionPolicy): Array<string> => {
        return [...policy.tables];
      },
    );

    expect(new Set(tables).size).toBe(tables.length);

    /*
     * A live message OneUptime edits (a row forgotten posts a new message
     * instead), the on-call time a report adds up, and configuration.
     */
    for (const kept of [
      "WorkspaceLiveMessage",
      "OnCallDutyPolicyTimeLog",
      "UserOnCallLogTimeline",
      "AlertLabelRule",
      "ServerEmailLog",
      // Deleted with their run or chat, never on their own.
      "AIRunEvent",
      "AIConversationMessage",
    ]) {
      expect(tables).not.toContain(kept);
    }
  });

  test("each kind is found by its name", () => {
    expect(getLogRetentionPolicy(LogRetentionKind.NotificationLogs)).toBe(
      NOTIFICATION_LOG_RETENTION,
    );
    expect(getLogRetentionPolicy(LogRetentionKind.RunLogs)).toBe(
      RUN_LOG_RETENTION,
    );
    expect(getLogRetentionPolicy(LogRetentionKind.AIHistory)).toBe(
      AI_HISTORY_RETENTION,
    );
    expect(LOG_RETENTION_POLICIES).toEqual([
      NOTIFICATION_LOG_RETENTION,
      RUN_LOG_RETENTION,
      AI_HISTORY_RETENTION,
    ]);
  });
});

describe("where a server starts, and what it picks from", () => {
  test("30 days of notification logs and 90 days of run logs", () => {
    expect(DEFAULT_NOTIFICATION_LOG_RETENTION_IN_DAYS).toBe(30);
    expect(DEFAULT_RUN_LOG_RETENTION_IN_DAYS).toBe(90);
    expect(NOTIFICATION_LOG_RETENTION.defaultInDays).toBe(30);
    expect(RUN_LOG_RETENTION.defaultInDays).toBe(90);
  });

  test("notification logs from a week to a year, never under Cloud's 3 days", () => {
    expect([...NOTIFICATION_LOG_RETENTION.choicesInDays]).toEqual([
      7, 14, 30, 60, 90, 180, 365,
    ]);
  });

  test("run logs from 90 days, as long as Cloud keeps data pipeline runs, to three years", () => {
    expect([...RUN_LOG_RETENTION.choicesInDays]).toEqual([
      90, 180, 365, 730, 1095,
    ]);
  });

  /*
   * 90 days of AI history, as OneUptime Cloud keeps it (#12205), and never
   * under 30: the AI Insights pages read the last 30 days of OneUptime AI's
   * runs (AI_ACTIVITY_INSIGHTS_WINDOW_IN_DAYS).
   */
  test("AI history from 30 days to three years, starting where OneUptime Cloud keeps it", () => {
    expect(DEFAULT_AI_HISTORY_RETENTION_IN_DAYS).toBe(90);
    expect(AI_HISTORY_RETENTION.defaultInDays).toBe(90);
    expect(CLOUD_AI_HISTORY_RETENTION_IN_DAYS).toBe(90);
    expect([...AI_HISTORY_RETENTION.choicesInDays]).toEqual([
      30, 90, 180, 365, 730, 1095,
    ]);
    expect(AI_HISTORY_RETENTION.choicesInDays[0]).toBe(
      AI_ACTIVITY_INSIGHTS_WINDOW_IN_DAYS,
    );
  });

  test.each(KINDS)(
    "%s: the default is one of the choices, which go shortest first",
    (_name: string, policy: LogRetentionPolicy) => {
      expect(policy.choicesInDays).toContain(policy.defaultInDays);
      expect([...policy.choicesInDays]).toEqual(
        [...policy.choicesInDays].sort((a: number, b: number) => {
          return a - b;
        }),
      );
    },
  );
});

describe("a stored length, read for the purge", () => {
  test.each(KINDS)(
    "%s: each choice reads as itself",
    (_name: string, policy: LogRetentionPolicy) => {
      for (const days of policy.choicesInDays) {
        expect(readLogRetentionInDays(policy, days)).toBe(days);
        expect(readLogRetentionInDays(policy, String(days))).toBe(days);
      }
    },
  );

  test.each(KINDS)(
    "%s: empty, 0 and what is no number of days keep every log",
    (_name: string, policy: LogRetentionPolicy) => {
      for (const value of [
        null,
        undefined,
        "",
        "  ",
        0,
        "0",
        -30,
        Number.NaN,
        Number.POSITIVE_INFINITY,
        "thirty",
        "30 days",
        {},
        true,
      ]) {
        expect(readLogRetentionInDays(policy, value)).toBe(KEEP_EVERY_LOG);
      }
    },
  );

  test("a length shorter than the shortest choice deletes no more than it", () => {
    expect(readLogRetentionInDays(NOTIFICATION_LOG_RETENTION, 1)).toBe(7);
    expect(readLogRetentionInDays(NOTIFICATION_LOG_RETENTION, 3)).toBe(7);
    expect(readLogRetentionInDays(RUN_LOG_RETENTION, 30)).toBe(90);
    expect(readLogRetentionInDays(RUN_LOG_RETENTION, 89)).toBe(90);
    expect(readLogRetentionInDays(AI_HISTORY_RETENTION, 1)).toBe(30);
    expect(readLogRetentionInDays(AI_HISTORY_RETENTION, 7)).toBe(30);
  });

  test("a length between the choices is kept, in whole days", () => {
    expect(readLogRetentionInDays(NOTIFICATION_LOG_RETENTION, 45)).toBe(45);
    expect(readLogRetentionInDays(NOTIFICATION_LOG_RETENTION, 30.9)).toBe(30);
    expect(readLogRetentionInDays(RUN_LOG_RETENTION, 400)).toBe(400);
  });

  test("only KEEP_EVERY_LOG deletes nothing", () => {
    expect(isLogRetentionOn(KEEP_EVERY_LOG)).toBe(false);
    expect(isLogRetentionOn(7)).toBe(true);
    expect(isLogRetentionOn(90)).toBe(true);
    expect(KEEP_EVERY_LOG_RETENTION).toEqual({
      [LogRetentionKind.NotificationLogs]: 0,
      [LogRetentionKind.RunLogs]: 0,
      [LogRetentionKind.AIHistory]: 0,
      // Monitor status history too (#12211).
      [LogRetentionKind.MonitorStatusHistory]: 0,
    });
  });
});

describe("what a write may store", () => {
  test.each(KINDS)(
    "%s: each choice, stored as its days",
    (_name: string, policy: LogRetentionPolicy) => {
      for (const days of policy.choicesInDays) {
        expect(getLogRetentionProblem(policy, days)).toBeNull();
        expect(getLogRetentionProblem(policy, String(days))).toBeNull();
        expect(toLogRetentionServerValue(days)).toBe(days);
        expect(toLogRetentionServerValue(String(days))).toBe(days);
      }
    },
  );

  test.each(KINDS)(
    '%s: empty, "" and 0 keep every log, stored empty',
    (_name: string, policy: LogRetentionPolicy) => {
      for (const value of [null, "", " ", 0, "0"]) {
        expect(getLogRetentionProblem(policy, value)).toBeNull();
        expect(toLogRetentionServerValue(value)).toBeNull();
      }
    },
  );

  test("a number that is no choice is refused, naming the choices", () => {
    expect(getLogRetentionProblem(NOTIFICATION_LOG_RETENTION, 45)).toBe(
      "Pick how long notification logs are kept: 7, 14, 30, 60, 90, 180 or 365\u00A0days, or leave it empty to keep every one.",
    );
    expect(getLogRetentionProblem(RUN_LOG_RETENTION, 30)).toBe(
      "Pick how long run logs are kept: 90, 180, 365, 730 or 1095\u00A0days, or leave it empty to keep every one.",
    );
    expect(getLogRetentionProblem(AI_HISTORY_RETENTION, 7)).toBe(
      "Pick how long AI tasks, investigations and chats are kept: 30, 90, 180, 365, 730 or 1095\u00A0days, or leave it empty to keep every one.",
    );
    // A notification log length is no run log length.
    expect(getLogRetentionProblem(RUN_LOG_RETENTION, 7)).not.toBeNull();
    expect(
      getLogRetentionProblem(NOTIFICATION_LOG_RETENTION, 1095),
    ).not.toBeNull();
  });

  test.each(KINDS)(
    "%s: what is no number of days is refused",
    (_name: string, policy: LogRetentionPolicy) => {
      for (const value of [
        -30,
        30.5,
        "thirty",
        "30 days",
        {},
        true,
        Number.NaN,
      ]) {
        expect(getLogRetentionProblem(policy, value)).not.toBeNull();
      }
    },
  );
});
