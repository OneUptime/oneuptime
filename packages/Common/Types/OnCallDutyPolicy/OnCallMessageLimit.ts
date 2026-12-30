/*
 * HOW MANY ON-CALL SMS MESSAGES AND CALLS ONE PERSON GETS IN AN ALERT STORM
 * (OneUptime issue #14381).
 *
 * Off for every project until a Project Owner or Admin turns it on (On-Call
 * Duty -> Settings -> SMS & Call Limits, Project.limitOnCallSmsAndCalls).
 * On, one person gets at most onCallSmsLimit SMS messages and
 * onCallPhoneCallLimit calls within onCallLimitMinutes. Pages past it are
 * held, never dropped: one summary goes out in their place on the same
 * channel, and paging goes back to normal. The server holds and sums up
 * (ou-domain-incidents live_notifications/held.rs and summary.rs); a page of
 * a severity that always gets through (onCallLimitExemptSeverityIds) is sent
 * at once, however many there were.
 *
 * The bounds are the server's too (settings_rules.rs of ou-domain-core's
 * project_defaults), which refuses anything else.
 */

// The most SMS messages, and the most calls, a project may choose.
export const MOST_ON_CALL_MESSAGES: number = 100;

// The longest a project may count over, and so the longest a held page waits.
export const MOST_ON_CALL_LIMIT_MINUTES: number = 30;

// The most severities a project may let through, incidents' and alerts' together.
export const MOST_SEVERITIES_LET_THROUGH: number = 50;

// What is filled in where nobody chose.
export const DEFAULT_ON_CALL_SMS_LIMIT: number = 10;
export const DEFAULT_ON_CALL_PHONE_CALL_LIMIT: number = 5;
export const DEFAULT_ON_CALL_LIMIT_MINUTES: number = 5;

/*
 * A limit as a reader of a response or a row takes it: a whole number from 1
 * to `most`, or `fallback` for anything else - a project read from a server
 * that has no such column yet.
 */
export function readOnCallLimit(
  value: unknown,
  data: { most: number; fallback: number },
): number {
  return typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 1 &&
    value <= data.most
    ? value
    : data.fallback;
}

export interface OnCallLimitSeverity {
  id: string;
  isArchived: boolean;
}

/*
 * The severities whose pages always get through, as their lower-case ids, of
 * incidents and of alerts: `severities` holds a list for each kind, the most
 * severe first. They are those of the kind that the project chose. Where it
 * chose none yet, or none of the kind is left and some that it chose has been
 * deleted, it is the most severe one of the kind in use. A project that chose
 * none of a kind lets none of it through.
 */
export function getSeveritiesLetThrough(data: {
  chosen: unknown;
  severities: Array<Array<OnCallLimitSeverity>>;
}): Array<string> {
  const chosen: Set<string> | null = Array.isArray(data.chosen)
    ? new Set<string>(
        data.chosen.map((id: unknown): string => {
          return String(id).toLowerCase();
        }),
      )
    : null;
  const known: Set<string> = new Set<string>(
    data.severities.flat().map((severity: OnCallLimitSeverity): string => {
      return severity.id.toLowerCase();
    }),
  );
  const isAnyDeleted: boolean = [...(chosen || [])].some(
    (id: string): boolean => {
      return !known.has(id);
    },
  );

  return data.severities
    .flatMap(
      (ofKind: Array<OnCallLimitSeverity>): Array<OnCallLimitSeverity> => {
        const left: Array<OnCallLimitSeverity> = ofKind.filter(
          (severity: OnCallLimitSeverity): boolean => {
            return Boolean(chosen?.has(severity.id.toLowerCase()));
          },
        );

        if (chosen && (left.length > 0 || !isAnyDeleted)) {
          return left;
        }

        return ofKind
          .filter((severity: OnCallLimitSeverity): boolean => {
            return !severity.isArchived;
          })
          .slice(0, 1);
      },
    )
    .map((severity: OnCallLimitSeverity): string => {
      return severity.id.toLowerCase();
    });
}
