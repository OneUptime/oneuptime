import CompareCriteria from "../../../../../Server/Utils/Monitor/Criteria/CompareCriteria";
import EvaluationSentenceMemo from "../../../../../Server/Utils/Monitor/EvaluationSentenceMemo";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "../../../../../Types/Monitor/CriteriaFilter";
import { describe, expect, test } from "@jest/globals";

/*
 * A WINDOW'S VALUE THAT IS NO NUMBER IS NEVER COMPARED (#11647).
 *
 * A metric read hands a monitor one value a bucket. A bucket's value can be
 * none: a Min or Max of points with nothing to take it from, and - before
 * reads left stale markers out - a bucket that held only a marker. JavaScript
 * reads null as 0: `null < 1` is true, Math.min(null, 5) is 0, and an
 * average counts it. So "Min < 1" fired on a window whose only bucket had no
 * value. These pin that such a value is left out before a window is reduced
 * or compared, for every evaluation type, and that a window of none is no
 * data: nothing fires, nothing is quoted.
 */

// A bucket with no value, as a JSON answer hands one over.
const NONE: number = null as unknown as number;

const EVALUATION_TYPES: Array<EvaluateOverTimeType> = [
  EvaluateOverTimeType.AnyValue,
  EvaluateOverTimeType.AllValues,
  EvaluateOverTimeType.Average,
  EvaluateOverTimeType.Sum,
  EvaluateOverTimeType.MaximumValue,
  EvaluateOverTimeType.MunimumValue,
  EvaluateOverTimeType.Percentile,
];

function filterOf(
  filterType: FilterType,
  evaluationType: EvaluateOverTimeType,
  value: number,
): CriteriaFilter {
  return {
    checkOn: CheckOn.MetricValue,
    filterType: filterType,
    value: value,
    metricMonitorOptions: {
      metricAggregationType: evaluationType,
      metricAlias: "pool_connected",
    },
  } as CriteriaFilter;
}

function compare(data: {
  values: Array<number> | number;
  filterType: FilterType;
  evaluationType: EvaluateOverTimeType;
  threshold: number;
}): string | null {
  return CompareCriteria.compareCriteriaNumbers({
    value: data.values,
    threshold: data.threshold,
    criteriaFilter: filterOf(
      data.filterType,
      data.evaluationType,
      data.threshold,
    ),
    metricDisplayName: "Pool Connected",
  });
}

describe("CompareCriteria and values that are no reading", () => {
  describe("isReading", () => {
    test("a number is a reading, Infinity and 0 included", () => {
      expect(CompareCriteria.isReading(0)).toBe(true);
      expect(CompareCriteria.isReading(-3.5)).toBe(true);
      expect(CompareCriteria.isReading(Infinity)).toBe(true);
      expect(CompareCriteria.isReading(-Infinity)).toBe(true);
    });

    test("null, undefined, NaN and a text are not", () => {
      expect(CompareCriteria.isReading(null)).toBe(false);
      expect(CompareCriteria.isReading(undefined)).toBe(false);
      expect(CompareCriteria.isReading(NaN)).toBe(false);
      expect(CompareCriteria.isReading("5")).toBe(false);
    });

    test("getReadings keeps a window's readings in their order", () => {
      expect(
        CompareCriteria.getReadings([3, NONE, 0, NaN, 7, NONE]),
      ).toEqual([3, 0, 7]);
    });
  });

  describe("reduceWindow leaves them out of every evaluation type", () => {
    test("Average: the mean of the readings, not of a window that counts a null as 0", () => {
      expect(
        CompareCriteria.reduceWindow({
          values: [4, NONE, 8],
          evaluationType: EvaluateOverTimeType.Average,
        }),
      ).toEqual([6]);
    });

    test("Sum, Minimum and Maximum", () => {
      expect(
        CompareCriteria.reduceWindow({
          values: [4, NONE, 8],
          evaluationType: EvaluateOverTimeType.Sum,
        }),
      ).toEqual([12]);
      expect(
        CompareCriteria.reduceWindow({
          values: [4, NONE, 8],
          evaluationType: EvaluateOverTimeType.MunimumValue,
        }),
      ).toEqual([4]);
      expect(
        CompareCriteria.reduceWindow({
          values: [-4, NONE],
          evaluationType: EvaluateOverTimeType.MaximumValue,
        }),
      ).toEqual([-4]);
    });

    test("Any Value and All Values quantify over the readings", () => {
      expect(
        CompareCriteria.reduceWindow({
          values: [4, NONE, 8],
          evaluationType: EvaluateOverTimeType.AllValues,
        }),
      ).toEqual([4, 8]);
      expect(
        CompareCriteria.reduceWindow({
          values: [NONE, 8],
          evaluationType: EvaluateOverTimeType.AnyValue,
        }),
      ).toEqual([8]);
    });

    test.each(EVALUATION_TYPES)(
      "%s of a window with no reading is nothing to compare",
      (evaluationType: EvaluateOverTimeType) => {
        expect(
          CompareCriteria.reduceWindow({
            values: [NONE, NONE],
            evaluationType,
          }),
        ).toEqual([]);
      },
    );
  });

  describe("a falls-below criteria and a window that holds no reading", () => {
    test.each(EVALUATION_TYPES)(
      "%s of [null] < 1 does not fire: it was read as 0, which is less than 1",
      (evaluationType: EvaluateOverTimeType) => {
        expect(
          compare({
            values: [NONE],
            filterType: FilterType.LessThan,
            evaluationType,
            threshold: 1,
          }),
        ).toBeNull();
      },
    );

    test.each([
      FilterType.LessThan,
      FilterType.LessThanOrEqualTo,
      FilterType.EqualTo,
      FilterType.NotEqualTo,
      FilterType.GreaterThanOrEqualTo,
      FilterType.GreaterThan,
    ])(
      "%s compared with a lone value that is no reading does not fire",
      (filterType: FilterType) => {
        for (const threshold of [0, 1, -1]) {
          expect(
            compare({
              values: NONE,
              filterType,
              evaluationType: EvaluateOverTimeType.AnyValue,
              threshold,
            }),
          ).toBeNull();
          expect(
            compare({
              values: NaN,
              filterType,
              evaluationType: EvaluateOverTimeType.AnyValue,
              threshold,
            }),
          ).toBeNull();
        }
      },
    );

    test("Min < 1 over [1, null, 1] reads 1: the series is up", () => {
      expect(
        compare({
          values: [1, NONE, 1],
          filterType: FilterType.LessThan,
          evaluationType: EvaluateOverTimeType.MunimumValue,
          threshold: 1,
        }),
      ).toBeNull();
    });

    test("Avg = 0 over [null] does not fire: no reading is not a reading of 0", () => {
      expect(
        compare({
          values: [NONE],
          filterType: FilterType.EqualTo,
          evaluationType: EvaluateOverTimeType.Average,
          threshold: 0,
        }),
      ).toBeNull();
    });
  });

  describe("real readings still compare as before", () => {
    test("a real 0 still fires < 1, and every evaluation type reads it", () => {
      for (const evaluationType of EVALUATION_TYPES) {
        expect(
          compare({
            values: [0, NONE],
            filterType: FilterType.LessThan,
            evaluationType,
            threshold: 1,
          }),
        ).not.toBeNull();
      }
    });

    test("All Values over [0, null, 0] < 1 fires: every reading is 0", () => {
      expect(
        compare({
          values: [0, NONE, 0],
          filterType: FilterType.LessThan,
          evaluationType: EvaluateOverTimeType.AllValues,
          threshold: 1,
        }),
      ).not.toBeNull();
    });

    test("a lone 0 compared with < 1 fires", () => {
      expect(
        compare({
          values: 0,
          filterType: FilterType.LessThan,
          evaluationType: EvaluateOverTimeType.AnyValue,
          threshold: 1,
        }),
      ).not.toBeNull();
    });

    test("the root cause quotes the readings only, never 'unknown'", () => {
      const message: string | null = compare({
        values: [5, NONE, 7],
        filterType: FilterType.GreaterThan,
        evaluationType: EvaluateOverTimeType.AllValues,
        threshold: 1,
      });

      expect(message).not.toBeNull();
      expect(message).not.toContain("unknown");
      expect(message).toContain("5");
      expect(message).toContain("7");
      expect(message).toContain("all 2 readings");
      // The sentence it is written from, for each reader's language.
      expect(EvaluationSentenceMemo.find(message)).toBeTruthy();
    });
  });
});
