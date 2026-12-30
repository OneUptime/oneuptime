import SloStatus from "../../Types/ServiceLevelObjective/SloStatus";
import SloWindowType from "../../Types/ServiceLevelObjective/SloWindowType";
import { Translator } from "../../Types/Translator";
import { DEFAULT_ROLLING_WINDOW_DAYS } from "./SloHealth";
import { formatSloPercent } from "./SloWidgetFormat";
import { withDurationWordsHeld } from "../../Types/NoBreakSpaces";

/**
 * Plain-language copy for the SLO overview.
 *
 * The old overview printed configuration as the raw values it is stored as
 * — "Any Monitor Down", "30 days rolling", an empty cell for the default
 * downtime statuses — which answers "what is in the column" rather than
 * "what does this SLO do". These helpers turn each setting into the sentence
 * an SRE would say, in one React-free place so the hero, the KPI strip and
 * the configuration card cannot word the same setting two ways, and so every
 * default and null is unit-tested.
 */

type ToFiniteNumberFunction = (
  value: number | undefined | null,
) => number | null;

const toFiniteNumber: ToFiniteNumberFunction = (
  value: number | undefined | null,
): number | null => {
  if (typeof value !== "number" || !isFinite(value)) {
    return null;
  }

  return value;
};

export interface SloWindowTextData {
  windowType?: SloWindowType | undefined | null;
  windowDays?: number | undefined | null;
  timezone?: string | undefined | null;
}

type GetWindowDaysFunction = (windowDays: number | undefined | null) => number;

const getWindowDays: GetWindowDaysFunction = (
  windowDays: number | undefined | null,
): number => {
  const days: number | null = toFiniteNumber(windowDays);

  // Same fallback as the worker and SloHealth: the DB default.
  return days === null || days <= 0 ? DEFAULT_ROLLING_WINDOW_DAYS : days;
};

type PluralizeFunction = (count: number, singular: string) => string;

const pluralize: PluralizeFunction = (
  count: number,
  singular: string,
): string => {
  return `${count} ${count === 1 ? singular : `${singular}s`}`;
};

// "30 days", its number held to its word: a chip or a row draws it (#8811).
const pluralizeDays: (count: number) => string = (count: number): string => {
  return withDurationWordsHeld(pluralize(count, "day"));
};

/** "Rolling 30 days" / "Calendar month (Europe/Berlin)" — a chip or a row value. */
export type GetSloWindowTextFunction = (data: SloWindowTextData) => string;

export const getSloWindowText: GetSloWindowTextFunction = (
  data: SloWindowTextData,
): string => {
  if (data.windowType === SloWindowType.CalendarMonth) {
    return `Calendar month (${data.timezone || "UTC"})`;
  }

  return `Rolling ${pluralizeDays(getWindowDays(data.windowDays))}`;
};

/**
 * The same window as a phrase that completes a sentence: "measured over the
 * last 30 days" / "measured over this calendar month (UTC)".
 */
export type GetSloWindowPhraseFunction = (data: SloWindowTextData) => string;

export const getSloWindowPhrase: GetSloWindowPhraseFunction = (
  data: SloWindowTextData,
): string => {
  if (data.windowType === SloWindowType.CalendarMonth) {
    return `this calendar month (${data.timezone || "UTC"})`;
  }

  return `the last ${pluralizeDays(getWindowDays(data.windowDays))}`;
};

/** "Target 99.9%", or null when the target is unknown. */
export type GetSloTargetTextFunction = (
  targetPercentage: number | undefined | null,
) => string | null;

export const getSloTargetText: GetSloTargetTextFunction = (
  targetPercentage: number | undefined | null,
): string | null => {
  const target: string | null = formatSloPercent(targetPercentage);

  return target === null ? null : `Target ${target}`;
};

/**
 * A budget below zero is exceeded, not a useful negative percentage left.
 * Classify before rounding so even a small overage cannot read as 0%.
 * The signed value remains available to calculations and history charts.
 *
 * With the reader's Translator the percentage is written their way ("42,5 %",
 * "<0,1 %"); the words for a spent budget stay English here, for the
 * Dashboard to look up (getSloBudgetRemainingTextInLanguage).
 */
export type GetSloBudgetRemainingTextFunction = (
  percentage: number | undefined | null,
  translator?: Translator | undefined,
) => string | null;

export const getSloBudgetRemainingText: GetSloBudgetRemainingTextFunction = (
  percentage: number | undefined | null,
  translator?: Translator | undefined,
): string | null => {
  const remaining: number | null = toFiniteNumber(percentage);

  if (remaining === null) {
    return null;
  }

  if (remaining < 0) {
    return "Budget exceeded";
  }

  if (remaining === 0) {
    return "No budget left";
  }

  if (remaining < 0.1) {
    return `<${formatSloPercent(0.1, 1, translator)}`;
  }

  return formatSloPercent(Math.min(remaining, 100), 1, translator);
};

/** "No monitors" / "1 monitor" / "12 monitors". */
export type GetSloMonitorCountTextFunction = (count: number) => string;

export const getSloMonitorCountText: GetSloMonitorCountTextFunction = (
  count: number,
): string => {
  if (!isFinite(count) || count <= 0) {
    return "No monitors";
  }

  return pluralize(count, "monitor");
};

export interface SloHeadlineData {
  isEnabled?: boolean | undefined | null;
  isArchived?: boolean | undefined | null;
  sloStatus?: SloStatus | undefined | null;
  // Whether it waits for its service hours, not for a first check (#1599).
  isWaitingForServiceHours?: boolean | undefined;
  lastEvaluatedAt?: Date | string | undefined | null;
  monitorCount?: number | undefined | null;
}

/**
 * The overview's one-line answer to "are we within budget?".
 *
 * Ordered like SloHealth.getSloNotice — from the condition that stops
 * measurement most completely to the budget verdicts — so an archived or
 * disabled SLO never claims a stale "Within error budget" from its last
 * evaluation.
 */
export type GetSloHeadlineFunction = (data: SloHeadlineData) => string;

export const getSloHeadline: GetSloHeadlineFunction = (
  data: SloHeadlineData,
): string => {
  if (data.isArchived === true) {
    return "Archived — not being measured";
  }

  if (data.isEnabled === false) {
    return "Disabled — not being measured";
  }

  /*
   * Set up right, and measured from its monitors' first check (#9354): the
   * banner's own words, never "Cannot be evaluated".
   */
  if (data.sloStatus === SloStatus.Waiting) {
    return data.isWaitingForServiceHours
      ? "Waiting for service hours"
      : "Waiting for the first check";
  }

  if (data.sloStatus === SloStatus.Misconfigured) {
    return "Cannot be evaluated";
  }

  if (data.sloStatus === SloStatus.Paused) {
    return "Measurement paused";
  }

  if (!data.lastEvaluatedAt || !data.sloStatus) {
    return (toFiniteNumber(data.monitorCount) ?? 0) > 0
      ? "Waiting for the first evaluation"
      : "Waiting for monitors";
  }

  if (data.sloStatus === SloStatus.Healthy) {
    return "Within error budget";
  }

  if (data.sloStatus === SloStatus.AtRisk) {
    return "Error budget running low";
  }

  if (data.sloStatus === SloStatus.BudgetExhausted) {
    return "Error budget exhausted";
  }

  return "Status unknown";
};
