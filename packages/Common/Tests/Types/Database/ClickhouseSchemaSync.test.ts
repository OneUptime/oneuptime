import ClickhouseSchemaSyncUtil, {
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../../../Types/Database/ClickhouseSchemaSync";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC FOUND, AS EVERY BUILD READS IT (#12891).
 *
 * The latest row of ClickhouseSchemaSync is read by the Migrations page and
 * by OneUptime Health, of the release that runs, or of an older one during
 * an upgrade: so it is read strictly, and what a later build may add reads
 * as unknown.
 */

const SYNCED_AT: string = "2026-12-04T11:58:00.000Z";

function columnType(
  overrides: Partial<ClickhouseSchemaIssue> = {},
): ClickhouseSchemaIssue {
  return {
    kind: ClickhouseSchemaIssueKind.ColumnType,
    table: "MetricItemAggMV1m",
    column: "p99",
    view: null,
    telemetry: null,
    expectedType: "AggregateFunction(quantileBFloat16(0.99), Float64)",
    actualType: "AggregateFunction(quantile(0.99), Float64)",
    isAggregate: true,
    reason: null,
    ...overrides,
  };
}

function sync(
  overrides: Partial<ClickhouseSchemaSyncSnapshot> = {},
): ClickhouseSchemaSyncSnapshot {
  return {
    appVersion: "18.4.0",
    hostName: "oneuptime-migrate-7-x2k9q",
    status: ClickhouseSchemaSyncStatus.Done,
    errorMessage: null,
    issues: [columnType()],
    syncedAt: SYNCED_AT,
    ...overrides,
  };
}

describe("a ClickHouse schema sync, read strictly", () => {
  test("a row as Postgres hands it - its time a Date, its issues parsed JSON - reads as the answer has it", () => {
    expect(
      ClickhouseSchemaSyncUtil.read({
        appVersion: " 18.4.0 ",
        hostName: "oneuptime-migrate-7-x2k9q",
        status: "Done",
        errorMessage: null,
        issues: [
          {
            kind: "ColumnType",
            table: "MetricItemAggMV1m",
            column: "p99",
            expectedType: "AggregateFunction(quantileBFloat16(0.99), Float64)",
            actualType: "AggregateFunction(quantile(0.99), Float64)",
            isAggregate: true,
          },
        ],
        syncedAt: new Date(SYNCED_AT),
      }),
    ).toEqual(sync());
  });

  test("an answer reads back as it was", () => {
    expect(
      ClickhouseSchemaSyncUtil.read(JSON.parse(JSON.stringify(sync()))),
    ).toEqual(sync());
  });

  test("a row without its release, a status it knows or its time is none", () => {
    for (const overrides of [
      { appVersion: "" },
      { status: "Paused" },
      { syncedAt: "never" },
      { syncedAt: null },
    ]) {
      expect({
        overrides,
        sync: ClickhouseSchemaSyncUtil.read({ ...sync(), ...overrides }),
      }).toEqual({ overrides, sync: null });
    }

    expect(ClickhouseSchemaSyncUtil.read(null)).toBe(null);
    expect(ClickhouseSchemaSyncUtil.read([sync()])).toBe(null);
  });

  test("an issue of a kind a later build adds, or without its table, is left out; the others stay, in order", () => {
    const read: ClickhouseSchemaSyncSnapshot | null =
      ClickhouseSchemaSyncUtil.read({
        ...sync(),
        issues: [
          { kind: "SomeLaterKind", table: "Span" },
          { kind: "ViewLeftOut", table: "" },
          {
            kind: "ViewLeftOut",
            table: "MetricItemAggMV1m",
            view: "MetricItemAggMV1mMV",
            telemetry: "Metric 1-Minute Aggregates",
            isAggregate: "yes",
          },
          columnType(),
        ],
      });

    expect(read?.issues).toEqual([
      {
        kind: ClickhouseSchemaIssueKind.ViewLeftOut,
        table: "MetricItemAggMV1m",
        column: null,
        view: "MetricItemAggMV1mMV",
        telemetry: "Metric 1-Minute Aggregates",
        expectedType: null,
        actualType: null,
        isAggregate: false,
        reason: null,
      },
      columnType(),
    ]);
  });

  test("issues that are not a list read as none", () => {
    expect(
      ClickhouseSchemaSyncUtil.read({ ...sync(), issues: "ColumnType" })
        ?.issues,
    ).toEqual([]);
  });
});
