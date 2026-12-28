import {
  KEEP_EVERY_LOG,
  LogRetentionKind,
  RetentionLengthChoices,
} from "./LogRetention";

/*
 * HOW LONG A SERVER KEEPS ITS MONITORS' STATUS HISTORY (OneUptime issue
 * #12211).
 *
 * Each change of a monitor's status writes a row (MonitorStatusTimeline),
 * with the check behind it, and an item in the monitor's feed
 * (MonitorFeed). Nothing deleted either while the monitor was there: one
 * status page's monitors wrote some 4,200 status rows a day, a million and a
 * half a year, each with nine indexes, and every install paid for all of
 * them in its database, its backups and its vacuums. OneUptime Cloud once
 * purged the rows at 120 days and took monitors' only rows with them, so
 * their status pages turned gray (MonitorStatusTimelineReconciler); and
 * people keep this history for their SLAs. So a server keeps all of it, as
 * before, until its master admin picks a length under Admin Dashboard >
 * Settings > Data Retention (GlobalConfig.monitorStatusHistoryRetentionInDays).
 * Then the daily purge by age (OlderRowsPurge) deletes:
 *
 *   - each status change that ended longer ago than the length. A monitor's
 *     current status has not ended, so it is never taken, and neither is a
 *     change that covers part of the last KEPT_STATUS_HISTORY_DAYS (90)
 *     days, which status pages, the monitor overview and monitor groups draw
 *     (StateTimelineRowsKept, kept from every delete by query);
 *   - each item of a monitor's feed created longer ago than the length. On
 *     OneUptime Cloud the feed's own window, three years, applies where it
 *     is the shorter.
 *
 * The shortest length is longer than any SLO looks back (366 days, the
 * longest rolling window ServiceLevelObjectiveService accepts), so no SLO
 * loses a row it measures. Uptime over a range that reaches further back
 * than the length counts only the time the kept changes cover: the time
 * before the oldest one is left out, as the time before a monitor's first
 * check is (UptimeUtil.getTotalDowntimeInSeconds).
 *
 * The log lengths (LogRetention) apply only where billing is off, as
 * OneUptime Cloud keeps its own windows for logs. This one applies wherever
 * it is set, OneUptime Cloud included
 * (LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION).
 */

// The GlobalConfig column the length is kept in.
export type MonitorStatusHistoryRetentionColumn =
  "monitorStatusHistoryRetentionInDays";

export interface MonitorStatusHistoryRetentionPolicy
  extends RetentionLengthChoices {
  kind: LogRetentionKind;
  column: MonitorStatusHistoryRetentionColumn;
  // The tables the length applies to: each one's service says so (DatabaseService.serverLogRetention).
  tables: ReadonlyArray<string>;
}

/*
 * The longest an SLO looks back: a rolling window of 366 days
 * (ServiceLevelObjectiveService.validateWindowDays; a calendar month is
 * shorter). Every length is longer.
 */
export const LONGEST_SLO_WINDOW_IN_DAYS: number = 366;

export const MONITOR_STATUS_HISTORY_RETENTION: MonitorStatusHistoryRetentionPolicy =
  {
    kind: LogRetentionKind.MonitorStatusHistory,
    column: "monitorStatusHistoryRetentionInDays",
    // Every server keeps all of it until its admin picks a length.
    defaultInDays: KEEP_EVERY_LOG,
    choicesInDays: [400, 730, 1095, 1825],
    tables: ["MonitorStatusTimeline", "MonitorFeed"],
    noun: "monitor status changes",
  };
