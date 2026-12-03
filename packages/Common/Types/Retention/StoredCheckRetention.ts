import { KEEP_EVERY_LOG, RetentionLengthChoices } from "./LogRetention";

/*
 * HOW LONG AN INCIDENT, AN ALERT AND A MONITOR STATUS CHANGE KEEP THEIR
 * CHECK IN FULL (OneUptime issue #12203).
 *
 * An incident or an alert a monitor opens keeps the check that opened it
 * (createdStateLog), each change of its state keeps the check behind it
 * (stateChangeLog), and so does each change of a monitor's status
 * (statusChangeLog): View Logs on a timeline shows it, View Cause words a
 * change's root cause from its evaluation summary. A check is up to 256 KB
 * of JSON (StoredCheckEvidence), most of it a Website or API monitor's
 * response body: a page of 91 KB of HTML is kept as 26 KB, the same check
 * without its body as 2 KB. Those rows are kept for years - three on
 * OneUptime Cloud, for good on a self-hosted server - so the body of every
 * check behind every change was the bulk of what the database held, long
 * after anyone would read it.
 *
 * A check is now kept in full for FULL_CHECK_RETENTION's length, and then
 * keeps its summary only (AgedStoredChecks, the Workers job
 * Monitor:TrimAgedStoredChecks): its evaluation summary - the criteria it
 * matched, which View Cause reads - and its other small fields, such as the
 * status code and the response time. The response body and the other large
 * fields go. The incident's or the alert's Evaluation details and Monitor
 * Summary are columns of their own, and stay whole.
 *
 *   - OneUptime Cloud: CLOUD_FULL_CHECK_RETENTION_IN_DAYS.
 *   - A self-hosted server: its master admin's pick, under Admin Dashboard >
 *     Settings > Data Retention (GlobalConfig.fullCheckRetentionInDays): one
 *     of the choices, or empty to keep every check in full. A server starts
 *     at 90 days, an upgraded one too (the column's default).
 */

// The GlobalConfig column the length is kept in.
export type FullCheckRetentionColumn = "fullCheckRetentionInDays";

export interface FullCheckRetentionPolicy extends RetentionLengthChoices {
  column: FullCheckRetentionColumn;
}

// The value of the length for "keep every check in full": stored as empty (null).
export const KEEP_EVERY_CHECK_IN_FULL: number = KEEP_EVERY_LOG;

export const DEFAULT_FULL_CHECK_RETENTION_IN_DAYS: number = 90;

// How long OneUptime Cloud keeps a check in full, whatever GlobalConfig says.
export const CLOUD_FULL_CHECK_RETENTION_IN_DAYS: number = 90;

export const FULL_CHECK_RETENTION: FullCheckRetentionPolicy = {
  column: "fullCheckRetentionInDays",
  defaultInDays: DEFAULT_FULL_CHECK_RETENTION_IN_DAYS,
  choicesInDays: [30, 90, 180, 365, 730],
  noun: "full checks",
};
