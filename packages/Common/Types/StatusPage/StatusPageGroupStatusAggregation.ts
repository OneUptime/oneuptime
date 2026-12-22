enum StatusPageGroupStatusAggregation {
  WorstStatus = "Worst Status",
  PartialOutage = "Partial Outage",
  Threshold = "Threshold",
  BestStatus = "Best Status",
}

export const DEFAULT_STATUS_PAGE_GROUP_STATUS_AGGREGATION: StatusPageGroupStatusAggregation =
  StatusPageGroupStatusAggregation.WorstStatus;

export const DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT: number = 50;

export const MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT: number = 1;

export const MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT: number = 100;

export const STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES: ReadonlyArray<StatusPageGroupStatusAggregation> =
  Object.values(StatusPageGroupStatusAggregation);

export function isStatusPageGroupStatusAggregation(
  value: unknown,
): value is StatusPageGroupStatusAggregation {
  return (
    typeof value === "string" &&
    STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES.includes(
      value as StatusPageGroupStatusAggregation,
    )
  );
}

/*
 * Normalizes a stored, sent, or form-picked aggregation method. Anything
 * absent or unrecognized falls back to Worst Status, matching how groups have
 * always rolled up.
 */
export function parseStatusPageGroupStatusAggregation(
  value: unknown,
): StatusPageGroupStatusAggregation {
  const unwrapped: unknown =
    value && typeof value === "object" && "value" in value
      ? (value as { value: unknown }).value
      : value;

  if (isStatusPageGroupStatusAggregation(unwrapped)) {
    return unwrapped;
  }

  return DEFAULT_STATUS_PAGE_GROUP_STATUS_AGGREGATION;
}

/*
 * Normalizes a group's offline threshold percentage for evaluation: defaults
 * to 50 when absent or non-numeric, and clamps to [1, 100].
 */
export function resolveOfflineThresholdPercent(value: unknown): number {
  if (
    value === undefined ||
    value === null ||
    typeof value === "boolean" ||
    (typeof value === "string" && value.trim() === "")
  ) {
    return DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT;
  }

  const parsed: number = typeof value === "number" ? value : Number(value);

  if (!Number.isFinite(parsed)) {
    return DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT;
  }

  const rounded: number = Math.round(parsed);

  if (rounded < MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT) {
    return MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT;
  }

  if (rounded > MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT) {
    return MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT;
  }

  return rounded;
}

export function getStatusPageGroupStatusAggregationProblem(
  value: unknown,
): string | null {
  if (value === undefined || value === null) {
    return null;
  }

  if (!isStatusPageGroupStatusAggregation(value)) {
    return `Status Aggregation must be one of: ${STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES.join(", ")}.`;
  }

  return null;
}

export function getOfflineThresholdPercentProblem(
  value: unknown,
): string | null {
  if (value === undefined || value === null) {
    return null;
  }

  if (
    typeof value === "boolean" ||
    (typeof value === "string" && value.trim() === "")
  ) {
    return `Offline Threshold (%) must be a whole number between ${MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT} and ${MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT}.`;
  }

  const parsed: number = typeof value === "number" ? value : Number(value);

  if (
    !Number.isFinite(parsed) ||
    !Number.isInteger(parsed) ||
    parsed < MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT ||
    parsed > MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT
  ) {
    return `Offline Threshold (%) must be a whole number between ${MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT} and ${MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT}.`;
  }

  return null;
}

export default StatusPageGroupStatusAggregation;
