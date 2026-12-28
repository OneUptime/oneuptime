import { describe, expect, test } from "@jest/globals";
import { ClickHouseError } from "@clickhouse/client";
import {
  ClickhouseInsertRefusal,
  ClickhouseInsertRefusalCode,
  ClickhouseInsertRefusalGroup,
  formatClickhouseTableList,
  getClickhouseInsertRefusalCode,
  getClickhouseTableTitle,
  groupClickhouseInsertRefusals,
  isClickhouseKeeperUnreachable,
  parseClickhouseInsertRefusal,
  readClickhouseTableName,
} from "../../../Types/AnalyticsDatabase/ClickhouseReplicationHealth";

/*
 * CLICKHOUSE TABLES THAT TURN READ-ONLY, AND A KEEPER CLICKHOUSE CANNOT
 * REACH (#12765).
 *
 * The pure half: which insert errors are refusals OneUptime Health says,
 * a table as a person reads it, a refusal as Valkey kept it, the refusals
 * by kind, and when Keeper is out of reach.
 */

const AT: string = "2026-12-04T10:00:00.000Z";

function refusal(
  table: string,
  code: ClickhouseInsertRefusalCode,
  at: string = AT,
): ClickhouseInsertRefusal {
  return { table: table, code: code, at: at };
}

describe("the refusals OneUptime Health says", () => {
  test.each([
    ["242", ClickhouseInsertRefusalCode.TableIsReadOnly],
    ["243", ClickhouseInsertRefusalCode.NotEnoughSpace],
    ["999", ClickhouseInsertRefusalCode.KeeperException],
    ["225", ClickhouseInsertRefusalCode.NoZookeeper],
    ["516", ClickhouseInsertRefusalCode.AuthenticationFailed],
  ])("ClickHouse's error %s is one", (code: string, expected: string) => {
    expect(
      getClickhouseInsertRefusalCode(
        new ClickHouseError({ message: "refused", code: code, type: "X" }),
      ),
    ).toBe(expected);
  });

  test("an error of another client package, or a numeric code, is read the same", () => {
    const duplicated: Error & { code?: unknown } = new Error("read-only");
    duplicated.code = " 242 ";

    expect(getClickhouseInsertRefusalCode(duplicated)).toBe("242");
    expect(getClickhouseInsertRefusalCode({ code: 243 })).toBe("243");
  });

  test.each([
    // Overload, retried: the backpressure flag says it.
    ["252"],
    ["202"],
    // About the rows an insert carried, not about ClickHouse.
    ["27"],
    ["ECONNRESET"],
    [""],
  ])("%p is not", (code: string) => {
    expect(
      getClickhouseInsertRefusalCode(
        new ClickHouseError({ message: "refused", code: code, type: "X" }),
      ),
    ).toBeNull();
  });

  test("nor is an error with no code, or no error", () => {
    expect(getClickhouseInsertRefusalCode(new Error("boom"))).toBeNull();
    expect(getClickhouseInsertRefusalCode(null)).toBeNull();
    expect(getClickhouseInsertRefusalCode("242")).toBeNull();
    expect(getClickhouseInsertRefusalCode({ code: 242.5 })).toBeNull();
  });
});

describe("a table as a person reads it", () => {
  test.each([
    ["LogItemV3", "Log"],
    ["LogItemV3Local", "Log"],
    ["SpanItemV3", "Span"],
    ["MetricItemV3", "Metric"],
    ["ExceptionItemV3", "Exception Instance"],
    ["MonitorLogV4Local", "Monitor Log"],
  ])("%s reads %s", (table: string, title: string) => {
    expect(getClickhouseTableTitle(table)).toBe(title);
  });

  test("a table OneUptime does not know keeps its name", () => {
    expect(getClickhouseTableTitle("SomeOtherTable")).toBe("SomeOtherTable");
    expect(getClickhouseTableTitle("Local")).toBe("Local");
  });

  test("a name is one ClickHouse gives, and nothing a terminal reads otherwise", () => {
    expect(readClickhouseTableName(" oneuptime.LogItemV3Local ")).toBe(
      "oneuptime.LogItemV3Local",
    );
    expect(readClickhouseTableName("one-uptime.LogItemV3Local")).toBe(
      "one-uptime.LogItemV3Local",
    );
    expect(readClickhouseTableName("Log\u001b[31mItem")).toBeNull();
    expect(readClickhouseTableName("Log Item")).toBeNull();
    expect(readClickhouseTableName("")).toBeNull();
    expect(readClickhouseTableName("x".repeat(201))).toBeNull();
    expect(readClickhouseTableName(42)).toBeNull();
  });

  test("a finding names some tables, and says when there are more", () => {
    expect(
      formatClickhouseTableList({
        names: ["oneuptime.LogItemV3Local", "oneuptime.SpanItemV3Local"],
        count: 2,
      }),
    ).toBe("oneuptime.LogItemV3Local, oneuptime.SpanItemV3Local");
    expect(
      formatClickhouseTableList({
        names: ["oneuptime.LogItemV3Local"],
        count: 7,
      }),
    ).toBe("oneuptime.LogItemV3Local, …");
    expect(formatClickhouseTableList({ names: [], count: 3 })).toBe("…");
  });
});

describe("a refusal as Valkey kept it", () => {
  test("a known code, a table and a time", () => {
    expect(
      parseClickhouseInsertRefusal({
        table: "LogItemV3",
        value: { code: "242", at: "2026-12-04T10:00:00Z" },
      }),
    ).toEqual(
      refusal("LogItemV3", ClickhouseInsertRefusalCode.TableIsReadOnly),
    );
  });

  test.each([
    [{ table: "LogItemV3", value: { code: "252", at: AT } }],
    [{ table: "LogItemV3", value: { code: 242, at: AT } }],
    [{ table: "LogItemV3", value: { code: "242", at: "yesterday" } }],
    [{ table: "LogItemV3", value: { code: "242" } }],
    [{ table: "Log Item", value: { code: "242", at: AT } }],
    [{ table: "LogItemV3", value: null }],
    [{ table: "LogItemV3", value: "242" }],
  ])(
    "anything else is left out: %j",
    (data: { table: unknown; value: unknown }) => {
      expect(parseClickhouseInsertRefusal(data)).toBeNull();
    },
  );
});

describe("the refusals by kind", () => {
  test("a full disk first, then read-only tables; each with its tables by name, and its latest time", () => {
    const groups: Array<ClickhouseInsertRefusalGroup> =
      groupClickhouseInsertRefusals([
        refusal(
          "SpanItemV3",
          ClickhouseInsertRefusalCode.TableIsReadOnly,
          "2026-12-04T09:58:00.000Z",
        ),
        refusal(
          "LogItemV3",
          ClickhouseInsertRefusalCode.TableIsReadOnly,
          "2026-12-04T09:59:00.000Z",
        ),
        refusal("MetricItemV3", ClickhouseInsertRefusalCode.NotEnoughSpace),
        // Its storage table, kept by a writer that names it so: one table.
        refusal(
          "LogItemV3Local",
          ClickhouseInsertRefusalCode.TableIsReadOnly,
          "2026-12-04T09:57:00.000Z",
        ),
      ]);

    expect(groups).toEqual([
      {
        code: ClickhouseInsertRefusalCode.NotEnoughSpace,
        name: "NOT_ENOUGH_SPACE",
        tables: ["Metric"],
        lastAt: AT,
      },
      {
        code: ClickhouseInsertRefusalCode.TableIsReadOnly,
        name: "TABLE_IS_READ_ONLY",
        tables: ["Log", "Span"],
        lastAt: "2026-12-04T09:59:00.000Z",
      },
    ]);
  });

  test("none, none", () => {
    expect(groupClickhouseInsertRefusals([])).toEqual([]);
  });
});

describe("whether ClickHouse can reach Keeper", () => {
  const replicatedTables: { tables: number } = { tables: 40 };

  test("a session that works, it can", () => {
    expect(
      isClickhouseKeeperUnreachable({
        keeper: { sessions: 1, expiredSessions: 0, errorCode: null },
        replicas: {
          ...replicatedTables,
          readOnlyTables: 0,
          sessionExpiredTables: 0,
          maxDelaySeconds: 0,
          missingReplicas: 0,
          readOnlyTableNames: [],
        },
      }),
    ).toBe(false);
  });

  test("a session that expired, or a Keeper error for an answer, it cannot", () => {
    expect(
      isClickhouseKeeperUnreachable({
        keeper: { sessions: 1, expiredSessions: 1, errorCode: null },
        replicas: null,
      }),
    ).toBe(true);
    expect(
      isClickhouseKeeperUnreachable({
        keeper: { sessions: 0, expiredSessions: 0, errorCode: "999" },
        replicas: null,
      }),
    ).toBe(true);
  });

  test("no session while it keeps replicated tables, it cannot; with none, nothing needs one", () => {
    const noSession: {
      sessions: number;
      expiredSessions: number;
      errorCode: string | null;
    } = { sessions: 0, expiredSessions: 0, errorCode: null };

    expect(
      isClickhouseKeeperUnreachable({
        keeper: noSession,
        replicas: {
          ...replicatedTables,
          readOnlyTables: 40,
          sessionExpiredTables: 40,
          maxDelaySeconds: 0,
          missingReplicas: 0,
          readOnlyTableNames: [],
        },
      }),
    ).toBe(true);
    expect(
      isClickhouseKeeperUnreachable({ keeper: noSession, replicas: null }),
    ).toBe(false);
  });

  test("a session that could not be read says nothing either way", () => {
    expect(
      isClickhouseKeeperUnreachable({ keeper: null, replicas: null }),
    ).toBe(false);
    expect(
      isClickhouseKeeperUnreachable({ keeper: undefined, replicas: undefined }),
    ).toBe(false);
  });
});
