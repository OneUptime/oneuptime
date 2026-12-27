/*
 * Lifecycle of a AIInsight. Stored on AIInsight.status and
 * filtered on in the dashboard, so these strings are a wire contract — do
 * not rename them.
 *
 * Every insight is filed as Detected. At the end of each scan the server has
 * those ask for attention that hurt somebody and last (its
 * insight_scan/attention.rs); the rest stays noted. Resolved and Dismissed
 * are the terminal states: a person closed it, or the server resolved what is
 * over (its insight_scan/over.rs).
 */
enum AIInsightStatus {
  // Noted: it does not ask for attention, or not yet.
  Detected = "Detected",
  // It asks for a person's attention.
  ActionRequired = "ActionRequired",
  // An AI fix task was queued for this insight (see fixAiRunId).
  FixOpened = "FixOpened",
  // Handled by a person, or over. Terminal.
  Resolved = "Resolved",
  // A human dismissed the insight as noise/not actionable. Terminal.
  Dismissed = "Dismissed",
}

export default AIInsightStatus;

export class AIInsightStatusHelper {
  /*
   * Terminal = Resolved | Dismissed. The scanner only refreshes (dedupes
   * into) NON-terminal insights; a terminal insight is never reopened by a
   * detector.
   */
  public static isTerminalStatus(status: AIInsightStatus): boolean {
    return (
      status === AIInsightStatus.Resolved ||
      status === AIInsightStatus.Dismissed
    );
  }
}
