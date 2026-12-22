/*
 * WHAT AN INCIDENT, AN ALERT AND A STATE CHANGE KEEP OF A CHECK, AND HOW
 * BIG IT MAY GET (OneUptime issue #9189).
 *
 * The raw check an incident or an alert keeps (createdStateLog), and the
 * check kept on its state timeline (stateChangeLog) and on the monitor's
 * status timeline (statusChangeLog), are read as JSON text: View Logs.
 *
 *   - An incident or an alert opened for one series of a grouped monitor
 *     keeps that series only: its seriesBreakdown entry, and its points in
 *     metricResult. The other series of the evaluation are not evidence for
 *     it. The copy says which series it kept, and how many the evaluation
 *     looked at (EVIDENCE_SCOPE_FIELD).
 *   - Whatever is left is cut to STORED_CHECK_MAX_SIZE_IN_BYTES of JSON at
 *     most, and a copy that was cut says so (EVIDENCE_TRUNCATED_FIELD).
 *
 * Before, every alert of a grouped fleet monitor kept the whole evaluation -
 * every series of every query, 95 MB of JSON at 16,000 series - three times:
 * on the alert, its Identified row and its Resolved row.
 */

// The most a stored check's JSON may take, in bytes.
export const STORED_CHECK_MAX_SIZE_IN_BYTES: number = 256 * 1024;

// Set (true) on a stored check that was cut to fit.
export const EVIDENCE_TRUNCATED_FIELD: string = "isEvidenceTruncated";

/*
 * Set on a stored check trimmed to its summary once it was kept in full
 * long enough (#12203, AgedStoredChecks), beside EVIDENCE_TRUNCATED_FIELD:
 * { note, keptInFullForDays, removedFields }.
 */
export const EVIDENCE_TRIMMED_FOR_AGE_FIELD: string = "evidenceTrimmedForAge";

/*
 * Set on a stored check kept for one series:
 * { seriesFingerprint, seriesInEvaluation }.
 */
export const EVIDENCE_SCOPE_FIELD: string = "evidenceScope";

export interface StoredCheckEvidenceScope {
  seriesFingerprint: string;
  // How many series the evaluation looked at.
  seriesInEvaluation: number;
}

/*
 * Set on the check a monitor's log keeps (MonitorLog.logBody) of a grouped
 * evaluation whose series were too many to keep in full (#10108): the log
 * keeps STORED_CHECK_MAX_SIZE_IN_BYTES of its series - those the evaluation
 * acted on first - and says here how many there were, so "16,250 series"
 * still reads 16,250.
 */
export const LOGGED_SERIES_FIELD: string = "loggedSeries";

export interface LoggedSeries {
  // How many series (or groups) the evaluation looked at.
  seriesInEvaluation: number;
  // How many of them had a data point.
  seriesWithDataInEvaluation: number;
  // How many the log kept.
  seriesKept: number;
}

// A stored check read back as JSON or as text, as an object; null when it is none.
function asStoredCheck(log: unknown): Record<string, unknown> | null {
  if (log === null || log === undefined) {
    return null;
  }

  if (typeof log === "string") {
    try {
      return asStoredCheck(JSON.parse(log));
    } catch {
      return null;
    }
  }

  if (typeof log !== "object" || Array.isArray(log)) {
    return null;
  }

  return log as Record<string, unknown>;
}

export default class StoredCheckEvidence {
  // Was this stored check cut to fit? A log read back as JSON or as text.
  public static isTrimmed(log: unknown): boolean {
    return asStoredCheck(log)?.[EVIDENCE_TRUNCATED_FIELD] === true;
  }

  /*
   * Was this stored check trimmed to its summary for its age (#12203),
   * rather than cut to fit? A log read back as JSON or as text.
   */
  public static isTrimmedForAge(log: unknown): boolean {
    const check: Record<string, unknown> | null = asStoredCheck(log);
    const marker: unknown = check?.[EVIDENCE_TRIMMED_FOR_AGE_FIELD];

    return (
      StoredCheckEvidence.isTrimmed(check) &&
      typeof marker === "object" &&
      marker !== null &&
      !Array.isArray(marker)
    );
  }
}
