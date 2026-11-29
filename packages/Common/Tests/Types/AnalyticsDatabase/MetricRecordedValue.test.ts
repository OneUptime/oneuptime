import {
  METRIC_ROW_HAS_RECORDED_VALUE_SQL,
  OTLP_FLAG_NO_RECORDED_VALUE,
  getMetricRowHasRecordedValueSql,
  isMetricRowWithRecordedValue,
  isNoRecordedValueDataPoint,
} from "../../../Types/AnalyticsDatabase/MetricRecordedValue";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A STALE MARKER IS, AND HOW A READ TELLS IT FROM A READING (#11647).
 *
 * An OTLP data point flagged NO_RECORDED_VALUE (flags bit 0) holds no value:
 * the Prometheus receiver's stale marker, the end of a series. OneUptime
 * stores it as a row with no value and no count, and every read leaves a row
 * like that out. These pin the flag, the condition (one SQL text for the
 * views and the subqueries, one named through the table for a statement
 * whose SELECT names an aggregate `value` or `count`) and its code twin.
 */

describe("MetricRecordedValue", () => {
  describe("isNoRecordedValueDataPoint", () => {
    test("the flag is OTLP's DATA_POINT_FLAGS_NO_RECORDED_VALUE_MASK, bit 0", () => {
      expect(OTLP_FLAG_NO_RECORDED_VALUE).toBe(1);
    });

    test("a point flagged 1 is a stale marker, as the Prometheus receiver sends one", () => {
      expect(isNoRecordedValueDataPoint({ timeUnixNano: "1", flags: 1 })).toBe(
        true,
      );
    });

    test("the flag is read whatever other bits are set", () => {
      expect(isNoRecordedValueDataPoint({ flags: 3 })).toBe(true);
      expect(isNoRecordedValueDataPoint({ flags: 2 })).toBe(false);
    });

    test("a flag that crossed JSON as text is read", () => {
      expect(isNoRecordedValueDataPoint({ flags: "1" })).toBe(true);
      expect(isNoRecordedValueDataPoint({ flags: "0" })).toBe(false);
    });

    test("no flags - the wire leaves a 0 off - and a flag that is no integer are no marker", () => {
      expect(isNoRecordedValueDataPoint({ asDouble: 0 })).toBe(false);
      expect(isNoRecordedValueDataPoint({ flags: 0, asInt: "0" })).toBe(false);
      expect(isNoRecordedValueDataPoint({ flags: null })).toBe(false);
      expect(isNoRecordedValueDataPoint({ flags: "x" })).toBe(false);
      expect(isNoRecordedValueDataPoint({ flags: 1.5 })).toBe(false);
    });
  });

  describe("the condition a read keeps a row by", () => {
    test("a value or a count: a histogram that sends no sum is kept", () => {
      expect(METRIC_ROW_HAS_RECORDED_VALUE_SQL).toBe(
        "(isNotNull(value) OR isNotNull(count))",
      );
    });

    test("named through the table, for a SELECT that names an aggregate value or count", () => {
      expect(getMetricRowHasRecordedValueSql("MetricItemV3")).toBe(
        "(isNotNull(MetricItemV3.value) OR isNotNull(MetricItemV3.count))",
      );
    });

    test("a name that is no table's is refused, never written into SQL", () => {
      expect(() => {
        return getMetricRowHasRecordedValueSql("MetricItemV3; DROP TABLE x");
      }).toThrow("Not a table name");
      expect(() => {
        return getMetricRowHasRecordedValueSql("db.MetricItemV3");
      }).toThrow("Not a table name");
      expect(() => {
        return getMetricRowHasRecordedValueSql("");
      }).toThrow("Not a table name");
    });
  });

  describe("isMetricRowWithRecordedValue, the condition in code", () => {
    test("a marker's row - no value, no count - holds no reading", () => {
      expect(isMetricRowWithRecordedValue({ value: null, count: null })).toBe(
        false,
      );
      expect(isMetricRowWithRecordedValue({})).toBe(false);
    });

    test("a real 0, and a histogram's count with no sum, are readings", () => {
      expect(isMetricRowWithRecordedValue({ value: 0, count: null })).toBe(
        true,
      );
      expect(isMetricRowWithRecordedValue({ value: null, count: 10 })).toBe(
        true,
      );
      expect(isMetricRowWithRecordedValue({ value: null, count: 0 })).toBe(
        true,
      );
    });
  });
});
