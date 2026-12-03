import { describe, expect, test } from "@jest/globals";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  ArrivalPlace,
  PartialWindowPlace,
  appendAfterArrivalPlace,
  appendArrivalOrder,
  keepPartialWindowPlace,
  readArrivalPlace,
  readPageEnd,
  readPartialWindowPlace,
} from "../../../../Server/Utils/SecurityEvent/ArrivalPaging";
import { JSONObject } from "../../../../Types/JSON";
import {
  echoStatementAsWritten,
  readStatementValues,
} from "../../../Helpers/StatementEcho";

/*
 * Where a paged read of arrivals goes on from (#12358): the log scan and
 * the telemetry scans read a window a page at a time, each page after the
 * last row of the page before - never at an offset into the window, which
 * made ClickHouse read and sort the window up to it again, page after page.
 */

const ARRIVED: Date = new Date("2026-10-27T10:02:17.000Z");

function emptyStatement(): Statement {
  return SQL`SELECT 1 FROM t WHERE projectId = 'p'`;
}

function windowPlace(): PartialWindowPlace {
  return {
    partialWindowStart: "",
    partialWindowProcessed: 0,
    partialWindowLastArrivedAt: "",
    partialWindowLastKeys: [],
  };
}

describe("the order a window is read in", () => {
  test("by the second each row arrived, then by the columns that tell one second's rows apart", () => {
    const statement: Statement = emptyStatement();

    appendArrivalOrder(statement, ["traceId", "spanId"]);

    expect(statement.query).toBe(
      "SELECT 1 FROM t WHERE projectId = 'p' ORDER BY createdAt ASC, traceId ASC, spanId ASC",
    );
  });
});

describe("the rows after a place", () => {
  test("one column: a later second, or the place's second and a later id", () => {
    const statement: Statement = emptyStatement();

    appendAfterArrivalPlace(statement, {
      columns: ["_id"],
      after: {
        createdAt: ARRIVED,
        keys: ["0192f1a0-0000-7000-8000-000000000010"],
      },
    });

    expect(echoStatementAsWritten(statement)).toBe(
      "SELECT 1 FROM t WHERE projectId = 'p' AND createdAt >= _CAST('2026-10-27 10:02:17', 'DateTime') AND (createdAt > _CAST('2026-10-27 10:02:17', 'DateTime') OR (_id > '0192f1a0-0000-7000-8000-000000000010'))",
    );
  });

  test("two columns: in the place's second, a later first id, or the same first id and a later second", () => {
    const statement: Statement = emptyStatement();

    appendAfterArrivalPlace(statement, {
      columns: ["traceId", "spanId"],
      after: { createdAt: ARRIVED, keys: ["trace-b", "span-2"] },
    });

    expect(echoStatementAsWritten(statement)).toBe(
      "SELECT 1 FROM t WHERE projectId = 'p' AND createdAt >= _CAST('2026-10-27 10:02:17', 'DateTime') AND (createdAt > _CAST('2026-10-27 10:02:17', 'DateTime') OR (traceId > 'trace-b') OR (traceId = 'trace-b' AND spanId > 'span-2'))",
    );
  });

  test("three columns: each one past the place, the ones before it equal", () => {
    const statement: Statement = emptyStatement();

    appendAfterArrivalPlace(statement, {
      columns: ["a", "b", "c"],
      after: { createdAt: ARRIVED, keys: ["1", "2", "3"] },
    });

    expect(echoStatementAsWritten(statement)).toContain(
      "OR (a > '1') OR (a = '1' AND b > '2') OR (a = '1' AND b = '2' AND c > '3'))",
    );
  });

  test("every value is bound, never written into the SQL", () => {
    const statement: Statement = emptyStatement();

    appendAfterArrivalPlace(statement, {
      columns: ["_id"],
      after: { createdAt: ARRIVED, keys: ["x' OR 1 = 1 --"] },
    });

    expect(statement.query).not.toContain("OR 1 = 1");
    expect(readStatementValues(statement)).toEqual([
      "2026-10-27 10:02:17",
      "2026-10-27 10:02:17",
      "x' OR 1 = 1 --",
    ]);
    // Balanced, so the conditions after it AND as they did.
    expect(statement.query.split("(").length).toBe(
      statement.query.split(")").length,
    );
  });

  test("a place whose keys are not the read's columns is refused, never read as some other page", () => {
    expect(() => {
      appendAfterArrivalPlace(emptyStatement(), {
        columns: ["traceId", "spanId"],
        after: { createdAt: ARRIVED, keys: ["trace-b"] },
      });
    }).toThrow("has 1 keys, and the read is ordered by 2 columns");

    expect(() => {
      appendAfterArrivalPlace(emptyStatement(), {
        columns: [],
        after: { createdAt: ARRIVED, keys: [] },
      });
    }).toThrow("ordered by 0 columns");
  });
});

describe("the place of a row", () => {
  test("is when it arrived, as ClickHouse answers a DateTime, and its keys", () => {
    expect(
      readArrivalPlace(
        {
          createdAt: "2026-10-27 10:02:17",
          traceId: "trace-b",
          spanId: "span-2",
          name: "GET /",
        },
        ["traceId", "spanId"],
      ),
    ).toEqual({ createdAt: ARRIVED, keys: ["trace-b", "span-2"] });
  });

  test("is none for a row without its arrival time or one of its keys", () => {
    expect(readArrivalPlace(undefined, ["_id"])).toBeNull();
    expect(readArrivalPlace({ _id: "a" }, ["_id"])).toBeNull();
    expect(
      readArrivalPlace({ createdAt: "not a time", _id: "a" }, ["_id"]),
    ).toBeNull();
    expect(
      readArrivalPlace({ createdAt: "2026-10-27 10:02:17" }, ["_id"]),
    ).toBeNull();
    expect(
      readArrivalPlace({ createdAt: "2026-10-27 10:02:17", _id: 7 }, ["_id"]),
    ).toBeNull();
  });
});

describe("where a page ended", () => {
  const rows: Array<JSONObject> = [
    { createdAt: "2026-10-27 10:02:16", _id: "a" },
    { createdAt: "2026-10-27 10:02:17", _id: "b" },
  ];

  test("is the place of its last row", () => {
    expect(readPageEnd(rows, ["_id"], "log line")).toEqual({
      createdAt: ARRIVED,
      keys: ["b"],
    });
  });

  test("is none for a page that came back empty", () => {
    expect(readPageEnd([], ["_id"], "log line")).toBeNull();
  });

  test("a last row without its place fails, rather than read the page again", () => {
    expect(() => {
      readPageEnd([...rows, { _id: "c" }], ["_id"], "log line");
    }).toThrow(
      "A log line the security scan read has no arrival time or no _id, so where the scan got to in its window cannot be kept.",
    );
  });
});

describe("where a scan stopped in a window, kept for its next turn", () => {
  const windowStart: Date = new Date("2026-10-27T10:00:00.000Z");
  const place: ArrivalPlace = {
    createdAt: ARRIVED,
    keys: ["trace-b", "span-2"],
  };

  test("is kept as the window, the rows read and the last of them, and read back as it was", () => {
    const result: PartialWindowPlace = windowPlace();

    keepPartialWindowPlace(result, {
      windowStart,
      processed: 5000,
      after: place,
    });

    expect(result).toEqual({
      partialWindowStart: "2026-10-27T10:00:00.000Z",
      partialWindowProcessed: 5000,
      partialWindowLastArrivedAt: "2026-10-27T10:02:17.000Z",
      partialWindowLastKeys: ["trace-b", "span-2"],
    });

    // As the scan's result is stored: JSON.
    const stored: JSONObject = JSON.parse(JSON.stringify(result));

    expect(readPartialWindowPlace(stored, windowStart)).toEqual({
      after: place,
      processed: 5000,
    });
  });

  test("a stop before the window's first page kept no row: the next turn reads it from its start", () => {
    const result: PartialWindowPlace = windowPlace();

    keepPartialWindowPlace(result, { windowStart, processed: 0, after: null });

    expect(result.partialWindowLastArrivedAt).toBe("");
    expect(result.partialWindowLastKeys).toEqual([]);
    expect(
      readPartialWindowPlace(result as unknown as JSONObject, windowStart),
    ).toEqual({ after: null, processed: 0 });
  });

  test("a place kept in another window is not gone on from", () => {
    expect(
      readPartialWindowPlace(
        {
          partialWindowStart: "2026-10-27T09:59:00.000Z",
          partialWindowProcessed: 5000,
          partialWindowLastArrivedAt: "2026-10-27T09:59:40.000Z",
          partialWindowLastKeys: ["trace-a", "span-1"],
        },
        windowStart,
      ),
    ).toEqual({ after: null, processed: 0 });
    expect(readPartialWindowPlace({}, windowStart)).toEqual({
      after: null,
      processed: 0,
    });
  });

  test("a scan from before #12358 kept the count alone: the next turn passes over that many rows", () => {
    expect(
      readPartialWindowPlace(
        {
          partialWindowStart: "2026-10-27T10:00:00.000Z",
          partialWindowProcessed: 4000,
        },
        windowStart,
      ),
    ).toEqual({ after: null, processed: 4000 });
  });

  test("a place that cannot be read is no place, and a count that is not one is none", () => {
    for (const kept of [
      { partialWindowLastArrivedAt: "never", partialWindowLastKeys: ["a"] },
      { partialWindowLastArrivedAt: ARRIVED.toISOString() },
      {
        partialWindowLastArrivedAt: ARRIVED.toISOString(),
        partialWindowLastKeys: [],
      },
      {
        partialWindowLastArrivedAt: ARRIVED.toISOString(),
        partialWindowLastKeys: ["a", 7],
      },
      {
        partialWindowLastArrivedAt: ARRIVED.toISOString(),
        partialWindowLastKeys: "a",
      },
    ]) {
      expect(
        readPartialWindowPlace(
          {
            partialWindowStart: "2026-10-27T10:00:00.000Z",
            partialWindowProcessed: 100,
            ...kept,
          } as JSONObject,
          windowStart,
        ),
      ).toEqual({ after: null, processed: 100 });
    }

    for (const processed of [-5, "lots", null]) {
      expect(
        readPartialWindowPlace(
          {
            partialWindowStart: "2026-10-27T10:00:00.000Z",
            partialWindowProcessed: processed,
          } as JSONObject,
          windowStart,
        ).processed,
      ).toBe(0);
    }
  });
});
