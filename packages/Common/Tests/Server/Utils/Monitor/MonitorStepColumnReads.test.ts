import MonitorStepColumnReads, {
  MONITOR_STEP_COLUMN_RETRY_AFTER_MS,
} from "../../../../Server/Utils/Monitor/MonitorStepColumnReads";
import logger from "../../../../Server/Utils/Logger";
import QueryTimeoutException from "../../../../Types/Exception/QueryTimeoutException";
import { ClickHouseError } from "@clickhouse/client";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * Whether a monitor's reads filter a step by the monitorStepId column, or by
 * the attributes map while a table they read has not been given the column
 * (#11581). The refusals below are ClickHouse 26.7's own, as the client
 * reads them: the text between "Exception: " and the error's type.
 */

// The column missing from the table a read names (the new analyzer).
const UNKNOWN_IDENTIFIER: ClickHouseError = new ClickHouseError({
  code: "47",
  type: "UNKNOWN_IDENTIFIER",
  message:
    "Unknown expression or function identifier `monitorStepId` in scope SELECT time, value FROM oneuptime.MetricItemV3 PREWHERE projectId = _CAST('p', 'String') WHERE isNotNull(value) AND monitorStepId IN _CAST(['s', ''], 'Array(String)'). ",
});

// The column on the Distributed wrapper, not yet on a shard's local table.
const FROM_A_SHARD: ClickHouseError = new ClickHouseError({
  code: "47",
  type: "UNKNOWN_IDENTIFIER",
  message:
    "Identifier '__table1.monitorStepId' cannot be resolved from table with name __table1. In scope SELECT __table1.time AS time FROM oneuptime.MetricItemV3Local AS __table1 WHERE __table1.monitorStepId IN ('s', ''). ",
});

// The older analyzer (enable_analyzer = 0).
const OLDER_ANALYZER: ClickHouseError = new ClickHouseError({
  code: "47",
  type: "UNKNOWN_IDENTIFIER",
  message:
    "Missing columns: 'monitorStepId' while processing: 'SELECT time, value FROM oneuptime.MetricItemV3 WHERE monitorStepId IN ('s', '')', required columns: 'time' 'value' 'monitorStepId', maybe you meant: 'time'. ",
});

describe("MonitorStepColumnReads", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("filtersStep: whether a read's filter takes a step at all", () => {
    test("a filter with the step's key takes a step, whatever its values", () => {
      expect(
        MonitorStepColumnReads.filtersStep({ monitorStepId: ["a", ""] }),
      ).toBe(true);
      expect(MonitorStepColumnReads.filtersStep({ monitorStepId: "a" })).toBe(
        true,
      );
      expect(MonitorStepColumnReads.filtersStep({ monitorStepId: [] })).toBe(
        true,
      );
    });

    test("a filter of other attributes, or none, takes no step", () => {
      expect(
        MonitorStepColumnReads.filtersStep({ criteriaFilterKey: "abc" }),
      ).toBe(false);
      expect(MonitorStepColumnReads.filtersStep({ diskPath: "/" })).toBe(false);
      expect(MonitorStepColumnReads.filtersStep({})).toBe(false);
      expect(MonitorStepColumnReads.filtersStep(undefined)).toBe(false);
      expect(MonitorStepColumnReads.filtersStep(null)).toBe(false);
    });

    test("a key the filter only inherits is no step of its own", () => {
      const inherited: Record<string, unknown> = Object.create({
        monitorStepId: "a",
      }) as Record<string, unknown>;

      expect(MonitorStepColumnReads.filtersStep(inherited)).toBe(false);
    });
  });

  describe("filtersOnlyByStep: whether the step is all a read takes from the map", () => {
    test("an over-time window of a step: the step, and nothing to read or group by", () => {
      expect(
        MonitorStepColumnReads.filtersOnlyByStep({
          attributes: { monitorStepId: ["a", ""] },
          readAttributeKeys: [],
        }),
      ).toBe(true);
      expect(
        MonitorStepColumnReads.filtersOnlyByStep({
          attributes: { monitorStepId: "a" },
          readAttributeKeys: [],
        }),
      ).toBe(true);
    });

    test("a read that filters another attribute decodes the map anyway: a disk within its step", () => {
      expect(
        MonitorStepColumnReads.filtersOnlyByStep({
          attributes: { diskPath: "/data", monitorStepId: ["a"] },
          readAttributeKeys: [],
        }),
      ).toBe(false);
    });

    test("a read that groups by, or hands back, an attribute decodes the map anyway: a counted window per probe", () => {
      expect(
        MonitorStepColumnReads.filtersOnlyByStep({
          attributes: { monitorStepId: ["a", ""] },
          readAttributeKeys: ["probeId"],
        }),
      ).toBe(false);
    });

    test("a read that takes no step has none to take from the column", () => {
      expect(
        MonitorStepColumnReads.filtersOnlyByStep({
          attributes: { criteriaFilterKey: "abc" },
          readAttributeKeys: [],
        }),
      ).toBe(false);
      expect(
        MonitorStepColumnReads.filtersOnlyByStep({
          attributes: undefined,
          readAttributeKeys: [],
        }),
      ).toBe(false);
    });
  });

  describe("isMissingColumnError: ClickHouse refusing the column a table lacks", () => {
    test.each([
      ["the new analyzer", UNKNOWN_IDENTIFIER],
      ["a shard's local table", FROM_A_SHARD],
      ["the older analyzer", OLDER_ANALYZER],
    ])("from %s", (_name: string, error: ClickHouseError) => {
      expect(MonitorStepColumnReads.isMissingColumnError(error)).toBe(true);
    });

    test.each([
      ["16", "NO_SUCH_COLUMN_IN_TABLE"],
      ["10", "NOT_FOUND_COLUMN_IN_BLOCK"],
    ])(
      "a part or a shard's answer without it (code %s, %s)",
      (code: string, type: string) => {
        expect(
          MonitorStepColumnReads.isMissingColumnError(
            new ClickHouseError({
              code: code,
              type: type,
              message: "There is no column monitorStepId in table. ",
            }),
          ),
        ).toBe(true);
      },
    );

    test("a refusal the client could not parse is read from its whole text", () => {
      expect(
        MonitorStepColumnReads.isMissingColumnError(
          new Error(
            "Code: 47. DB::Exception: Received from clickhouse-shard-2:9000. DB::Exception: Unknown expression identifier `monitorStepId` in scope SELECT 1. (UNKNOWN_IDENTIFIER) (version 26.7.38.18 (official build))",
          ),
        ),
      ).toBe(true);
    });

    test("a refusal of another identifier is the read's own failure", () => {
      expect(
        MonitorStepColumnReads.isMissingColumnError(
          new ClickHouseError({
            code: "47",
            type: "UNKNOWN_IDENTIFIER",
            message:
              "Unknown expression or function identifier `diskPath` in scope SELECT 1. ",
          }),
        ),
      ).toBe(false);
    });

    test("any other failure naming the column is the read's own", () => {
      for (const error of [
        new ClickHouseError({
          code: "159",
          type: "TIMEOUT_EXCEEDED",
          message:
            "Timeout exceeded: elapsed 45 seconds, reading monitorStepId. ",
        }),
        new ClickHouseError({
          code: "241",
          type: "MEMORY_LIMIT_EXCEEDED",
          message: "Memory limit exceeded while reading monitorStepId. ",
        }),
        new QueryTimeoutException("The read monitorStepId took too long."),
        new Error("socket hang up monitorStepId"),
      ]) {
        expect(MonitorStepColumnReads.isMissingColumnError(error)).toBe(false);
      }
    });

    test("nothing that is not an error is a refusal", () => {
      for (const value of [
        undefined,
        null,
        "",
        47,
        "monitorStepId",
        { code: 47 },
      ]) {
        expect(MonitorStepColumnReads.isMissingColumnError(value)).toBe(false);
      }
    });
  });

  describe("readsColumn and markRefused: five minutes of the map after a refusal", () => {
    const NOW: number = Date.parse("2026-11-29T12:00:00.000Z");

    test("a read filters by the column until something refuses it", () => {
      const reads: MonitorStepColumnReads = new MonitorStepColumnReads();

      expect(reads.readsColumn(NOW)).toBe(true);
      expect(reads.readsColumn(NOW + 10 * 60 * 1000)).toBe(true);
    });

    test("after a refusal the reads filter the map for five minutes, then try the column again", () => {
      const reads: MonitorStepColumnReads = new MonitorStepColumnReads();
      jest.spyOn(logger, "warn").mockImplementation((): void => {});

      reads.markRefused(UNKNOWN_IDENTIFIER, NOW);

      expect(MONITOR_STEP_COLUMN_RETRY_AFTER_MS).toBe(5 * 60 * 1000);
      expect(reads.readsColumn(NOW)).toBe(false);
      expect(
        reads.readsColumn(NOW + MONITOR_STEP_COLUMN_RETRY_AFTER_MS - 1),
      ).toBe(false);
      expect(reads.readsColumn(NOW + MONITOR_STEP_COLUMN_RETRY_AFTER_MS)).toBe(
        true,
      );
    });

    test("a refusal in the five minutes moves them on from itself", () => {
      const reads: MonitorStepColumnReads = new MonitorStepColumnReads();
      jest.spyOn(logger, "warn").mockImplementation((): void => {});

      reads.markRefused(UNKNOWN_IDENTIFIER, NOW);
      reads.markRefused(FROM_A_SHARD, NOW + 60 * 1000);

      expect(
        reads.readsColumn(NOW + MONITOR_STEP_COLUMN_RETRY_AFTER_MS + 1),
      ).toBe(false);
      expect(
        reads.readsColumn(NOW + 60 * 1000 + MONITOR_STEP_COLUMN_RETRY_AFTER_MS),
      ).toBe(true);
    });

    test("says so once a refusal, not once a read: the reads in its five minutes never try", () => {
      const reads: MonitorStepColumnReads = new MonitorStepColumnReads();
      const warn: ReturnType<typeof jest.spyOn> = jest
        .spyOn(logger, "warn")
        .mockImplementation((): void => {});

      // Two reads in flight at once, both refused.
      reads.markRefused(UNKNOWN_IDENTIFIER, NOW);
      reads.markRefused(UNKNOWN_IDENTIFIER, NOW + 5);

      expect(warn).toHaveBeenCalledTimes(1);

      const said: string = String(warn.mock.calls[0]![0]);
      expect(said).toContain("monitorStepId");
      expect(said).toContain("migrate Job");
      expect(said).toContain("5 minutes");

      // Once the five minutes are out and the column is refused again.
      reads.markRefused(
        UNKNOWN_IDENTIFIER,
        NOW + 5 + MONITOR_STEP_COLUMN_RETRY_AFTER_MS,
      );

      expect(warn).toHaveBeenCalledTimes(2);
    });

    test("reset reads the column again at once", () => {
      const reads: MonitorStepColumnReads = new MonitorStepColumnReads();
      jest.spyOn(logger, "warn").mockImplementation((): void => {});

      reads.markRefused(UNKNOWN_IDENTIFIER, NOW);
      reads.reset();

      expect(reads.readsColumn(NOW)).toBe(true);
    });

    test("each MetricService keeps its own: one table's refusal does not stop another's reads", () => {
      const first: MonitorStepColumnReads = new MonitorStepColumnReads();
      const second: MonitorStepColumnReads = new MonitorStepColumnReads();
      jest.spyOn(logger, "warn").mockImplementation((): void => {});

      first.markRefused(UNKNOWN_IDENTIFIER, NOW);

      expect(first.readsColumn(NOW)).toBe(false);
      expect(second.readsColumn(NOW)).toBe(true);
    });
  });
});
