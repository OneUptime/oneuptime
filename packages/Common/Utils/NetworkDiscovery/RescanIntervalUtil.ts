/*
 * How often a recurring discovery scan runs again. The form and the server
 * (discovery_scan_hooks.rs) refuse less than the minimum. A scan that was saved
 * with less before the server did runs at the minimum, and one saved with no
 * interval does not run again.
 */

/*
 * A sweep can take the better part of an hour, and a probe runs one at a time:
 * scans that repeat more often than this pile up on it.
 */
export const MINIMUM_RESCAN_INTERVAL_IN_MINUTES: number = 15;

export type ClampRescanIntervalFunction = (
  intervalInMinutes: number | null | undefined,
) => number | null;

/*
 * The minutes between two runs of a scan with this interval, or null when it
 * does not run again.
 */
export const clampRescanIntervalInMinutes: ClampRescanIntervalFunction = (
  intervalInMinutes: number | null | undefined,
): number | null => {
  if (
    typeof intervalInMinutes !== "number" ||
    !isFinite(intervalInMinutes) ||
    intervalInMinutes <= 0
  ) {
    return null;
  }

  return Math.max(intervalInMinutes, MINIMUM_RESCAN_INTERVAL_IN_MINUTES);
};
