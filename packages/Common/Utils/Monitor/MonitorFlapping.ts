/*
 * MONITOR STATUS FLAPPING DETECTION (issue #13248).
 *
 * Inspects recent MonitorStatusTimeline rows (or status change rows derived
 * from them) and detects when a monitor is rapidly oscillating between
 * statuses within a rolling time window.
 *
 * Rows marked `isMonitoringOff` (monitoring toggled off or paused) are ignored
 * so pausing/resuming a monitor never registers as flapping. Adjacent rows
 * with the same status are collapsed so only real state transitions count.
 *
 * The rows are often the newest few of a monitor's timeline, read with a
 * limit (the monitor overview reads 20). Counting n changes takes n + 1 rows,
 * so a read that fills its limit with rows from inside the window has not
 * seen the window's start: it cannot tell how many changes came before its
 * oldest row. Given the read's limit (`rowLimit`), the result says so
 * (`mayHaveMoreTransitions`), and the count is the least there were (#13529):
 * a monitor that changed status 50 times in 30 minutes reads as "19 or more",
 * never as 19.
 */

import ObjectID from "../../Types/ObjectID";
import MonitorCheckScheduleUtil from "./MonitorCheckScheduleUtil";

export const DEFAULT_MONITOR_FLAPPING_TRANSITIONS: number = 4;
export const DEFAULT_MONITOR_FLAPPING_WINDOW_MINUTES: number = 30;

export interface MonitorFlappingTimelineInput {
  monitorStatusId?: string | ObjectID | null | undefined;
  statusName?: string | null | undefined;
  monitorStatus?:
    | {
        _id?: string | ObjectID | null | undefined;
        name?: string | null | undefined;
      }
    | null
    | undefined;
  startsAt?: Date | string | null | undefined;
  isMonitoringOff?: boolean | null | undefined;
}

export interface MonitorFlappingResult {
  isFlapping: boolean;
  transitionCount: number;
  /*
   * True when the rows filled the read's limit without reaching back past
   * the window's start: older changes in the window were not read, so the
   * window held at least transitionCount changes, maybe more.
   */
  mayHaveMoreTransitions: boolean;
  windowMinutes: number;
  thresholdTransitions: number;
  lastTransitionAt: Date | undefined;
}

const getStatusKey: (row: MonitorFlappingTimelineInput) => string = (
  row: MonitorFlappingTimelineInput,
): string => {
  const statusId: string | ObjectID | null | undefined =
    row.monitorStatusId ?? row.monitorStatus?._id;

  if (statusId !== undefined && statusId !== null) {
    const asString: string = statusId.toString().trim();

    if (asString) {
      return `id:${asString}`;
    }
  }

  const name: string | null | undefined =
    row.statusName ?? row.monitorStatus?.name;

  if (name) {
    const normalized: string = name.trim().toLowerCase();

    if (normalized) {
      return `name:${normalized}`;
    }
  }

  return "";
};

export const detectMonitorFlapping: (data: {
  rows: Array<MonitorFlappingTimelineInput>;
  now?: Date | undefined;
  thresholdTransitions?: number | undefined;
  windowMinutes?: number | undefined;
  /*
   * The most rows the read that returned `rows` could return: rows that
   * fill it may not be all there are. Left out, the rows are taken to be the
   * monitor's whole history.
   */
  rowLimit?: number | undefined;
}) => MonitorFlappingResult = (data: {
  rows: Array<MonitorFlappingTimelineInput>;
  now?: Date | undefined;
  thresholdTransitions?: number | undefined;
  windowMinutes?: number | undefined;
  rowLimit?: number | undefined;
}): MonitorFlappingResult => {
  const now: Date = data.now ?? new Date();
  const thresholdTransitions: number =
    typeof data.thresholdTransitions === "number" &&
    Number.isInteger(data.thresholdTransitions) &&
    data.thresholdTransitions >= 1
      ? data.thresholdTransitions
      : DEFAULT_MONITOR_FLAPPING_TRANSITIONS;

  const windowMinutes: number =
    typeof data.windowMinutes === "number" &&
    Number.isFinite(data.windowMinutes) &&
    data.windowMinutes > 0
      ? data.windowMinutes
      : DEFAULT_MONITOR_FLAPPING_WINDOW_MINUTES;

  const windowStartMs: number = now.getTime() - windowMinutes * 60 * 1000;
  const nowMs: number = now.getTime();

  const normalizedRows: Array<{
    statusKey: string;
    startsAt: Date;
    startsAtMs: number;
  }> = [];

  for (const row of data.rows) {
    if (row.isMonitoringOff === true) {
      continue;
    }

    const statusKey: string = getStatusKey(row);

    if (!statusKey) {
      continue;
    }

    const startsAt: Date | undefined = MonitorCheckScheduleUtil.parseDate(
      row.startsAt ?? undefined,
    );

    if (!startsAt) {
      continue;
    }

    normalizedRows.push({
      statusKey,
      startsAt,
      startsAtMs: startsAt.getTime(),
    });
  }

  // Order oldest to newest so each entry can be compared to the prior status.
  normalizedRows.sort(
    (a: { startsAtMs: number }, b: { startsAtMs: number }): number => {
      return a.startsAtMs - b.startsAtMs;
    },
  );

  let previousStatusKey: string | undefined = undefined;
  let transitionCount: number = 0;
  let lastTransitionAt: Date | undefined = undefined;

  for (const entry of normalizedRows) {
    if (previousStatusKey === undefined) {
      previousStatusKey = entry.statusKey;
      continue;
    }

    if (entry.statusKey === previousStatusKey) {
      continue;
    }

    previousStatusKey = entry.statusKey;

    if (entry.startsAtMs >= windowStartMs && entry.startsAtMs <= nowMs) {
      transitionCount += 1;
      lastTransitionAt = entry.startsAt;
    }
  }

  /*
   * Rows that fill the read's limit may have older ones behind them. Every
   * change in the window was still counted when the oldest row counted from
   * started before the window: the status the window started in was read.
   * Otherwise that row's own start may have been a change, and more may have
   * come before it, so the count is the least there were.
   */
  const mayHaveOlderRows: boolean =
    typeof data.rowLimit === "number" &&
    Number.isInteger(data.rowLimit) &&
    data.rowLimit >= 1 &&
    data.rows.length >= data.rowLimit;
  const oldestRowStartsAtMs: number | undefined = normalizedRows[0]?.startsAtMs;
  const readsBackPastWindowStart: boolean =
    oldestRowStartsAtMs !== undefined && oldestRowStartsAtMs < windowStartMs;

  return {
    isFlapping: transitionCount >= thresholdTransitions,
    transitionCount,
    mayHaveMoreTransitions: mayHaveOlderRows && !readsBackPastWindowStart,
    windowMinutes,
    thresholdTransitions,
    lastTransitionAt,
  };
};
