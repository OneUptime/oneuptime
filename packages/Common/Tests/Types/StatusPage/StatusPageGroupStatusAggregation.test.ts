import StatusPageGroupStatusAggregation, {
  DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
  DEFAULT_STATUS_PAGE_GROUP_STATUS_AGGREGATION,
  MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
  MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
  STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES,
  getOfflineThresholdPercentProblem,
  getStatusPageGroupStatusAggregationProblem,
  isStatusPageGroupStatusAggregation,
  parseStatusPageGroupStatusAggregation,
  resolveOfflineThresholdPercent,
} from "../../../Types/StatusPage/StatusPageGroupStatusAggregation";
import { describe, expect, test } from "@jest/globals";

describe("StatusPageGroupStatusAggregation type helpers", () => {
  test("defines the four aggregation modes with WorstStatus as default", () => {
    expect(DEFAULT_STATUS_PAGE_GROUP_STATUS_AGGREGATION).toBe(
      StatusPageGroupStatusAggregation.WorstStatus,
    );
    expect(STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES).toEqual([
      StatusPageGroupStatusAggregation.WorstStatus,
      StatusPageGroupStatusAggregation.PartialOutage,
      StatusPageGroupStatusAggregation.Threshold,
      StatusPageGroupStatusAggregation.BestStatus,
    ]);
  });

  describe("isStatusPageGroupStatusAggregation", () => {
    test.each([
      StatusPageGroupStatusAggregation.WorstStatus,
      StatusPageGroupStatusAggregation.PartialOutage,
      StatusPageGroupStatusAggregation.Threshold,
      StatusPageGroupStatusAggregation.BestStatus,
    ])("accepts valid value %s", (value: StatusPageGroupStatusAggregation) => {
      expect(isStatusPageGroupStatusAggregation(value)).toBe(true);
    });

    test.each([
      "",
      "WorstStatus",
      "Majority",
      "worst status",
      null,
      undefined,
      42,
      true,
      { value: StatusPageGroupStatusAggregation.Threshold },
    ])("rejects %p", (value: unknown) => {
      expect(isStatusPageGroupStatusAggregation(value)).toBe(false);
    });
  });

  describe("parseStatusPageGroupStatusAggregation", () => {
    test("reads raw enum strings", () => {
      expect(
        parseStatusPageGroupStatusAggregation(
          StatusPageGroupStatusAggregation.PartialOutage,
        ),
      ).toBe(StatusPageGroupStatusAggregation.PartialOutage);
      expect(
        parseStatusPageGroupStatusAggregation(
          StatusPageGroupStatusAggregation.Threshold,
        ),
      ).toBe(StatusPageGroupStatusAggregation.Threshold);
      expect(
        parseStatusPageGroupStatusAggregation(
          StatusPageGroupStatusAggregation.BestStatus,
        ),
      ).toBe(StatusPageGroupStatusAggregation.BestStatus);
    });

    test("unwraps { value, label } form option objects", () => {
      expect(
        parseStatusPageGroupStatusAggregation({
          label: "Offline threshold",
          value: StatusPageGroupStatusAggregation.Threshold,
        }),
      ).toBe(StatusPageGroupStatusAggregation.Threshold);
    });

    test("falls back to WorstStatus for absent or unrecognized values", () => {
      expect(parseStatusPageGroupStatusAggregation(undefined)).toBe(
        StatusPageGroupStatusAggregation.WorstStatus,
      );
      expect(parseStatusPageGroupStatusAggregation(null)).toBe(
        StatusPageGroupStatusAggregation.WorstStatus,
      );
      expect(parseStatusPageGroupStatusAggregation("Unknown")).toBe(
        StatusPageGroupStatusAggregation.WorstStatus,
      );
      expect(parseStatusPageGroupStatusAggregation({ value: "Unknown" })).toBe(
        StatusPageGroupStatusAggregation.WorstStatus,
      );
    });
  });

  describe("resolveOfflineThresholdPercent", () => {
    test("defaults to 50 for absent, empty, boolean, or non-finite values", () => {
      expect(resolveOfflineThresholdPercent(undefined)).toBe(
        DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
      );
      expect(resolveOfflineThresholdPercent(null)).toBe(50);
      expect(resolveOfflineThresholdPercent("")).toBe(50);
      expect(resolveOfflineThresholdPercent("   ")).toBe(50);
      expect(resolveOfflineThresholdPercent(true)).toBe(50);
      expect(resolveOfflineThresholdPercent(false)).toBe(50);
      expect(resolveOfflineThresholdPercent(Number.NaN)).toBe(50);
      expect(resolveOfflineThresholdPercent(Number.POSITIVE_INFINITY)).toBe(50);
      expect(resolveOfflineThresholdPercent("not-a-number")).toBe(50);
    });

    test("accepts numeric values and numeric strings and rounds/clamps to [1, 100]", () => {
      expect(resolveOfflineThresholdPercent(1)).toBe(
        MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
      );
      expect(resolveOfflineThresholdPercent(100)).toBe(
        MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
      );
      expect(resolveOfflineThresholdPercent("75")).toBe(75);
      expect(resolveOfflineThresholdPercent(33.4)).toBe(33);
      expect(resolveOfflineThresholdPercent(33.6)).toBe(34);
      expect(resolveOfflineThresholdPercent(0)).toBe(1);
      expect(resolveOfflineThresholdPercent(-25)).toBe(1);
      expect(resolveOfflineThresholdPercent(150)).toBe(100);
    });
  });

  describe("validation problem helpers", () => {
    test("getStatusPageGroupStatusAggregationProblem accepts undefined, null, and valid modes", () => {
      expect(getStatusPageGroupStatusAggregationProblem(undefined)).toBeNull();
      expect(getStatusPageGroupStatusAggregationProblem(null)).toBeNull();
      for (const mode of STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES) {
        expect(getStatusPageGroupStatusAggregationProblem(mode)).toBeNull();
      }
    });

    test("getStatusPageGroupStatusAggregationProblem rejects empty string and invalid values", () => {
      expect(getStatusPageGroupStatusAggregationProblem("")).toContain(
        "Status Aggregation must be one of:",
      );
      expect(getStatusPageGroupStatusAggregationProblem("Majority")).toContain(
        "Partial Outage",
      );
      expect(getStatusPageGroupStatusAggregationProblem(123)).toContain(
        "Status Aggregation must be one of:",
      );
    });

    test("getOfflineThresholdPercentProblem accepts undefined, null, and integers 1..100", () => {
      expect(getOfflineThresholdPercentProblem(undefined)).toBeNull();
      expect(getOfflineThresholdPercentProblem(null)).toBeNull();
      expect(getOfflineThresholdPercentProblem(1)).toBeNull();
      expect(getOfflineThresholdPercentProblem(50)).toBeNull();
      expect(getOfflineThresholdPercentProblem(100)).toBeNull();
      expect(getOfflineThresholdPercentProblem("60")).toBeNull();
    });

    test.each([
      0,
      -1,
      101,
      50.5,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      "",
      "   ",
      "fifty",
      true,
      false,
    ])("getOfflineThresholdPercentProblem rejects %p", (value: unknown) => {
      expect(getOfflineThresholdPercentProblem(value)).toBe(
        "Offline Threshold (%) must be a whole number between 1 and 100.",
      );
    });
  });
});
