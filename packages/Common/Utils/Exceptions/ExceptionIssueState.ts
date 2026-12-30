/*
 * WHERE AN EXCEPTION STANDS, AT A GLANCE.
 *
 * An exception group is Unresolved, Resolved or Archived (two switches,
 * isResolved and isArchived). On top of that, three things a person triaging
 * the list needs to see before they open it:
 *
 *   - Regressed: it was resolved and came back. The ingest upsert reopens a
 *     resolved exception on an occurrence that happened after it was resolved
 *     - from another release, when it was resolved in the next release - and
 *     stamps regressedAt (rust/crates/ou-telemetry/src/exception_store.rs).
 *     It reads Regressed while it stays unresolved.
 *   - New: first seen in the last day (NEW_EXCEPTION_WINDOW_MS), the same day
 *     the New Exception finding of the Exceptions AI section looks back over,
 *     while nobody has resolved or archived it.
 *   - Unhandled: at least one occurrence escaped its span uncaught.
 *
 * The Dashboard's list and the exception's page read one definition.
 */

export const NEW_EXCEPTION_WINDOW_MS: number = 24 * 60 * 60 * 1000;

export enum ExceptionIssueBadge {
  Regressed = "regressed",
  New = "new",
  Unhandled = "unhandled",
}

// The parts of an exception group the badges read.
export interface ExceptionIssueStateInput {
  isResolved?: boolean | undefined;
  isArchived?: boolean | undefined;
  regressedAt?: Date | string | undefined | null;
  firstSeenAt?: Date | string | undefined | null;
  unhandled?: boolean | undefined;
}

function toTime(value: Date | string | undefined | null): number | null {
  if (value === undefined || value === null || value === "") {
    return null;
  }

  const time: number =
    value instanceof Date ? value.getTime() : new Date(value).getTime();

  return Number.isNaN(time) ? null : time;
}

// It came back after it was resolved, and nobody has resolved it since.
export function isExceptionRegressed(
  exception: ExceptionIssueStateInput,
): boolean {
  return !exception.isResolved && toTime(exception.regressedAt) !== null;
}

// First seen within the last day, and still open.
export function isExceptionNew(
  exception: ExceptionIssueStateInput,
  now: Date = new Date(),
): boolean {
  if (exception.isResolved || exception.isArchived) {
    return false;
  }

  const firstSeen: number | null = toTime(exception.firstSeenAt);

  if (firstSeen === null) {
    return false;
  }

  const age: number = now.getTime() - firstSeen;

  return age >= 0 && age <= NEW_EXCEPTION_WINDOW_MS;
}

/*
 * The badges an exception carries, in the order they are shown: Regressed
 * and New are one or the other (a regressed exception is not new, whatever
 * its first seen), then Unhandled.
 */
export function getExceptionIssueBadges(
  exception: ExceptionIssueStateInput,
  now: Date = new Date(),
): Array<ExceptionIssueBadge> {
  const badges: Array<ExceptionIssueBadge> = [];

  if (isExceptionRegressed(exception)) {
    badges.push(ExceptionIssueBadge.Regressed);
  } else if (isExceptionNew(exception, now)) {
    badges.push(ExceptionIssueBadge.New);
  }

  if (exception.unhandled) {
    badges.push(ExceptionIssueBadge.Unhandled);
  }

  return badges;
}
