import {
  MERGEABLE_MAX_PARTITIONS,
  RowsPartition,
  getRowsPartition,
  sliceRowsByPartition,
} from "../../../../Server/Utils/Telemetry/TelemetryInsertPartitions";
import { JSONObject } from "../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * Which of a submission's rows fall in which partition - the day or month
 * of a time column - and how rows over too many are sliced (#12716).
 */

const DAY_MS: number = 24 * 60 * 60 * 1000;

const BY_DAY: RowsPartition = { column: "time", unit: "day", keyLength: 10 };

// A row at `at`, its time as ingest writes it.
function rowAt(at: Date, index: number = 0): JSONObject {
  return {
    _id: `row-${at.getTime()}-${index}`,
    time: `${at.toISOString().replace("T", " ").replace("Z", "")}000000`,
  };
}

// A row on each of `days` days from `from`.
function rowsOverDays(from: Date, days: number): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let day: number = 0; day < days; day++) {
    rows.push(rowAt(new Date(from.getTime() + day * DAY_MS)));
  }

  return rows;
}

function slice(
  rows: Array<JSONObject>,
  partition: RowsPartition | null = BY_DAY,
): Array<Array<JSONObject>> | null {
  return sliceRowsByPartition({
    rows: rows,
    partition: partition,
    mergeableMaxPartitions: MERGEABLE_MAX_PARTITIONS,
    sliceMaxPartitions: 1000,
  });
}

// The days a slice's rows fall on.
function daysOf(rows: Array<JSONObject>): Set<string> {
  return new Set(
    rows.map((row: JSONObject): string => {
      return String(row["time"]).substring(0, 10);
    }),
  );
}

const FROM: Date = new Date(Date.UTC(2023, 0, 1, 12, 0, 0));

describe("getRowsPartition", () => {
  test("reads the column and unit of a partition by day or month of one time column", () => {
    expect(getRowsPartition("toYYYYMMDD(time)")).toEqual({
      column: "time",
      unit: "day",
      keyLength: 10,
    });
    expect(getRowsPartition("toYYYYMMDD(startTime)")).toEqual({
      column: "startTime",
      unit: "day",
      keyLength: 10,
    });
    expect(getRowsPartition(" toYYYYMM( bucketTime ) ")).toEqual({
      column: "bucketTime",
      unit: "month",
      keyLength: 7,
    });
  });

  test("reads nothing of any other key, whose rows are never sliced", () => {
    for (const key of [
      undefined,
      "",
      "tuple()",
      "projectId",
      "(toYYYYMMDD(time), projectId)",
      "toDate(time)",
      "toYYYYMMDD(toDate(time))",
    ]) {
      expect(getRowsPartition(key)).toBeNull();
    }
  });

  test("the default ClickHouse lets one insert write is the limit for merging", () => {
    expect(MERGEABLE_MAX_PARTITIONS).toBe(100);
  });
});

describe("sliceRowsByPartition", () => {
  test("leaves telemetry of today, and rows over up to 100 days, to be merged", () => {
    expect(slice([rowAt(FROM, 0), rowAt(FROM, 1), rowAt(FROM, 2)])).toBeNull();
    expect(slice(rowsOverDays(FROM, 100))).toBeNull();
    // Far apart, but on two days only.
    expect(
      slice([rowAt(FROM), rowAt(new Date(FROM.getTime() + 900 * DAY_MS))]),
    ).toBeNull();
  });

  test("puts rows over more than 100 days in one slice of their own, up to 1,000 days", () => {
    for (const days of [101, 365, 1000]) {
      const rows: Array<JSONObject> = rowsOverDays(FROM, days);
      const slices: Array<Array<JSONObject>> | null = slice(rows);

      expect(slices).toHaveLength(1);
      expect(slices![0]).toHaveLength(days);
    }
  });

  test("slices rows over more than 1,000 days into slices of at most 1,000, a day's rows in one slice", () => {
    const rows: Array<JSONObject> = [
      ...rowsOverDays(FROM, 1200),
      // A second row on every day, the rows out of order.
      ...rowsOverDays(new Date(FROM.getTime() + 1000), 1200).reverse(),
    ];

    const slices: Array<Array<JSONObject>> | null = slice(rows);

    expect(slices).toHaveLength(2);
    expect(daysOf(slices![0]!).size).toBe(1000);
    expect(daysOf(slices![1]!).size).toBe(200);
    expect(slices![0]!.length + slices![1]!.length).toBe(2400);

    // No day is in both, and every row is in one.
    for (const day of daysOf(slices![1]!)) {
      expect(daysOf(slices![0]!).has(day)).toBe(false);
    }
    expect(
      new Set(
        [...slices![0]!, ...slices![1]!].map((row: JSONObject): unknown => {
          return row["_id"];
        }),
      ).size,
    ).toBe(2400);
  });

  test("slices by month for a table partitioned by month", () => {
    const byMonth: RowsPartition = {
      column: "time",
      unit: "month",
      keyLength: 7,
    };

    // 365 days are 13 months: merged.
    expect(slice(rowsOverDays(FROM, 365), byMonth)).toBeNull();

    // A row in each of 150 months: on their own.
    const rows: Array<JSONObject> = [];
    for (let month: number = 0; month < 150; month++) {
      rows.push(rowAt(new Date(Date.UTC(2010, month, 15))));
    }
    expect(slice(rows, byMonth)).toEqual([expect.any(Array)]);
  });

  test("counts rows whose time is not text as one partition, and slices nothing it cannot read", () => {
    const untimed: Array<JSONObject> = [
      { _id: "a", time: 1700000000 },
      { _id: "b" },
      { _id: "c", time: null },
    ];

    expect(slice(untimed)).toBeNull();
    expect(slice([...rowsOverDays(FROM, 99), ...untimed])).toBeNull();

    // 100 days and the untimed rows' partition: more than 100.
    const slices: Array<Array<JSONObject>> | null = slice([
      ...rowsOverDays(FROM, 100),
      ...untimed,
    ]);
    expect(slices).toHaveLength(1);
    expect(slices![0]).toHaveLength(103);

    expect(slice(rowsOverDays(FROM, 500), null)).toBeNull();
  });

  test("counts days, not text, when times are not all of one shape", () => {
    // ISO times and ingest's, on the same 101 days: still 101 days.
    const rows: Array<JSONObject> = rowsOverDays(FROM, 101).map(
      (row: JSONObject, index: number): JSONObject => {
        return index % 2 === 0
          ? row
          : { ...row, time: String(row["time"]).replace(" ", "T") };
      },
    );

    expect(slice(rows)).toHaveLength(1);
  });
});
