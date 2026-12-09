import IsNull from "../BaseDatabase/IsNull";

/*
 * What "unresolved exceptions" means wherever OneUptime counts them: the
 * header bell (DashboardHeaderCountsAPI, and the Dashboard's per-count
 * fallback in Header.tsx) and Home's Needs attention
 * (DashboardHomeOverviewAPI). Neither count has a time limit: an exception
 * nobody resolved still needs someone, however long ago it was last seen.
 *
 * The Exceptions list these counts open reads the same rows through its
 * Unresolved status, inside a time window. A link from one of the counts
 * asks the list for a window that covers every one of them
 * (Dashboard/src/Utils/ExceptionsCoveringTimeRange), so it never opens
 * empty on exceptions it counted (#13131).
 */
export interface UnresolvedExceptionsClauses {
  isResolved: false;
  isArchived: false;
  mergedIntoTelemetryExceptionId: IsNull;
}

export function getUnresolvedExceptionsClauses(): UnresolvedExceptionsClauses {
  return {
    isResolved: false,
    isArchived: false,
    // An exception merged into another is counted, and listed, as that one.
    mergedIntoTelemetryExceptionId: new IsNull(),
  };
}
