import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW LONG THIS SERVER'S INCIDENTS, ALERTS AND MONITOR STATUS CHANGES KEEP
 * THE CHECK BEHIND THEM IN FULL (issue #12203, Types/Retention/
 * StoredCheckRetention), the words of Admin Dashboard > Settings > Data
 * Retention's "Checks Kept with Incidents and Alerts" card: a length picked
 * from its choices, or Forever - empty, which keeps every check in full. A
 * server starts at 90 days. After it, the hourly Monitor:TrimAgedStoredChecks
 * trims a check to its summary. Drawn only where billing is off: OneUptime
 * Cloud keeps checks in full for 90 days, whatever this says.
 *
 * Kept free of React so the card and its tests read these exact strings.
 * Every string is a whole sentence or a whole name, wrapped in
 * translationKey() so AdminOwnPagesStringsLocales finds it, and worded in
 * each of the Admin Dashboard's locale files. The picks are the log card's
 * (LogRetentionCopy): Forever, then the lengths as the page words them.
 */

export const FULL_CHECK_RETENTION_CARD_TEST_ID: string = "full-check-retention";

export const FullCheckRetentionCopy: {
  title: string;
  description: string;
  editButton: string;
  fullChecksTitle: string;
  fullChecksDescription: string;
} = {
  title: translationKey("Checks Kept with Incidents and Alerts"),
  description: translationKey(
    "Incidents, alerts and monitor status changes keep the check behind them: in full for the length below, then as a summary.",
  ),
  editButton: translationKey("Edit Check Retention"),
  fullChecksTitle: translationKey("Full Checks"),
  fullChecksDescription: translationKey(
    "How long a check is kept whole. Then it keeps its status code, response time and matched criteria, not its response body.",
  ),
};

export default FullCheckRetentionCopy;
