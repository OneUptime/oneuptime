import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW LONG THIS SERVER KEEPS ITS MONITORS' STATUS HISTORY (issue #12211,
 * Types/Retention/MonitorStatusHistoryRetention), the words of Admin
 * Dashboard > Settings > Data Retention's "Monitor Status History" card: a
 * length picked from its choices, or Forever - empty, which keeps all of
 * it, where every server starts. Every day the purge by age then deletes
 * each status change that ended before it, and each feed item older than
 * it; a monitor's current status, and every change that covers part of the
 * last 90 days, always stay. Drawn on OneUptime Cloud too: the length
 * applies wherever it is set.
 *
 * Kept free of React so the card and its tests read these exact strings.
 * Every string is a whole sentence or a whole name, wrapped in
 * translationKey() so AdminOwnPagesStringsLocales finds it, and worded in
 * each of the Admin Dashboard's locale files. The picks are the log card's
 * (LogRetentionCopy): Forever, then the lengths as the page words them.
 */

export const MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID: string =
  "monitor-status-history-retention";

export const MonitorStatusHistoryRetentionCopy: {
  title: string;
  description: string;
  editButton: string;
  statusChangesTitle: string;
  statusChangesDescription: string;
} = {
  title: translationKey("Monitor Status History"),
  description: translationKey(
    "How long this server keeps each monitor's status changes and feed. Uptime and SLOs are worked out from them. Older ones are deleted every day and can't be brought back.",
  ),
  editButton: translationKey("Edit Monitor Status History Retention"),
  statusChangesTitle: translationKey("Status Changes"),
  statusChangesDescription: translationKey(
    "A monitor's current status and last 90 days of changes always stay. Every length keeps what SLOs measure; uptime further back counts what's kept.",
  ),
};

export default MonitorStatusHistoryRetentionCopy;
