import SloStatus from "../../Types/ServiceLevelObjective/SloStatus";
import { Translator } from "../../Types/Translator";
import { formatSloPercent } from "./SloWidgetFormat";

/**
 * The SLO overview's headline, and its words for the budget that is left, in
 * English: the Dashboard looks each one up in the reader's language
 * (SloOverviewTextInLanguage). In one React-free place, so the hero and the
 * KPI strip cannot word the same state two ways, and so every default and
 * null is unit-tested.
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
