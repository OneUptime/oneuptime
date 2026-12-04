import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import ClickhouseSchemaSyncLog, {
  ClickhouseSchemaSyncReport,
} from "Common/Server/Utils/Database/ClickhouseSchemaSyncLog";
import logger from "Common/Server/Utils/Logger";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import {
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
} from "Common/Types/Database/ClickhouseSchemaSync";
import type { SpyInstance } from "jest-mock";
import ClickhouseSchemaSync from "../../../FeatureSet/Workers/Utils/AnalyticsDatabase/ClickhouseSchemaSync";
import AnalyticsTableManagement from "../../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC COULD NOT DO, NOTED AS IT GOES (#12891).
 *
 * The sync only adds, and what it could not do it logged alone - mostly as
 * warnings LOG_LEVEL=ERROR hides. It now notes each in the sync's report,
 * where it logs it: a column whose type differs, with both types; a view it
 * left out, or left as it is, with the telemetry it fills; one it could not
 * create, with the error. The sync writes the report to ClickhouseSchemaSync
 * when it is through, or stops, and goes on as before. ClickHouse is not
 * asked: the reads the sync makes are stand-ins.
 */

type Service = AnalyticsDatabaseService<AnalyticsBaseModel>;

// The private steps the sync takes, called as the sync calls them.
interface SyncSteps {
  reportColumnDrift(
    service: Service,
    existingColumns: Map<string, { type: string; codec: string }>,
    report?: ClickhouseSchemaSyncReport,
  ): void;
  doesMaterializedViewExist(...args: Array<unknown>): Promise<boolean>;
  hasMaterializedViewDrifted(...args: Array<unknown>): Promise<boolean>;
  extractMaterializedViewTarget(query: string): string | null;
  hasAggregateTypeDrift(...args: Array<unknown>): Promise<boolean>;
  createMaterializedView(...args: Array<unknown>): Promise<void>;
}

const steps: SyncSteps = AnalyticsTableManagement as unknown as SyncSteps;

// A table of per-minute metric aggregates, filled by one view.
function service(): Service {
  return {
    model: {
      tableName: "MetricItemAggMV1m",
      pluralName: "Metric 1-Minute Aggregates",
      tableColumns: [
        { key: "projectId", type: TableColumnType.ObjectID },
        { key: "count", type: TableColumnType.Number },
        { key: "p99", type: TableColumnType.AggregateFunction },
      ],
      materializedViews: [
        {
          name: "MetricItemAggMV1mMV",
          query:
            "CREATE MATERIALIZED VIEW MetricItemAggMV1mMV TO MetricItemAggMV1m AS SELECT 1",
        },
      ],
    },
    statementGenerator: {
      toFullColumnType: (column: { key: string }): { query: string } => {
        return {
          query: {
            projectId: "String",
            count: "Int64",
            p99: "AggregateFunction(quantileBFloat16(0.99), Float64)",
          }[column.key] as string,
        };
      },
    },
  } as unknown as Service;
}

function kindsOf(report: ClickhouseSchemaSyncReport): Array<string> {
  return report.getIssues().map((issue: ClickhouseSchemaIssue): string => {
    return issue.kind;
  });
}

beforeEach(() => {
  for (const level of ["error", "warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a column whose type differs from the model", () => {
  test("is noted with the table, the column, both types, and whether it is an aggregate", () => {
    const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

    steps.reportColumnDrift(
      service(),
      new Map([
        ["projectId", { type: "String", codec: "" }],
        ["count", { type: "Int32", codec: "" }],
        [
          "p99",
          { type: "AggregateFunction(quantile(0.99), Float64)", codec: "" },
        ],
      ]),
      report,
    );

    expect(report.getIssues()).toEqual([
      {
        kind: ClickhouseSchemaIssueKind.ColumnType,
        table: "MetricItemAggMV1m",
        column: "count",
        view: null,
        telemetry: null,
        expectedType: "Int64",
        actualType: "Int32",
        isAggregate: false,
        reason: null,
      },
      {
        kind: ClickhouseSchemaIssueKind.ColumnType,
        table: "MetricItemAggMV1m",
        column: "p99",
        view: null,
        telemetry: null,
        expectedType: "AggregateFunction(quantileBFloat16(0.99), Float64)",
        actualType: "AggregateFunction(quantile(0.99), Float64)",
        isAggregate: true,
        reason: null,
      },
    ]);
  });

  test("a sync with no report - a data migration's - logs it as before", () => {
    expect(() => {
      steps.reportColumnDrift(
        service(),
        new Map([["count", { type: "Int32", codec: "" }]]),
      );
    }).not.toThrow();
    expect(logger.warn).toHaveBeenCalled();
  });
});

describe("a materialized view the sync cannot create as the model has it", () => {
  function stubViews(data: {
    exists: boolean;
    drifted?: boolean;
    target?: string | null;
    aggregateDrift?: boolean;
  }): SpyInstance {
    jest
      .spyOn(steps, "doesMaterializedViewExist")
      .mockResolvedValue(data.exists);
    jest
      .spyOn(steps, "hasMaterializedViewDrifted")
      .mockResolvedValue(Boolean(data.drifted));
    jest
      .spyOn(steps, "extractMaterializedViewTarget")
      .mockReturnValue(
        data.target === undefined ? "MetricItemAggMV1m" : data.target,
      );
    jest
      .spyOn(steps, "hasAggregateTypeDrift")
      .mockResolvedValue(Boolean(data.aggregateDrift));

    return jest
      .spyOn(steps, "createMaterializedView")
      .mockResolvedValue(undefined) as unknown as SpyInstance;
  }

  test("missing, and left out since its table's aggregate columns are of an older type: noted with the telemetry that stops filling", async () => {
    const create: SpyInstance = stubViews({
      exists: false,
      aggregateDrift: true,
    });
    const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

    await AnalyticsTableManagement.createMaterializedViews([service()], report);

    expect(create).not.toHaveBeenCalled();
    expect(report.getIssues()).toEqual([
      {
        kind: ClickhouseSchemaIssueKind.ViewLeftOut,
        table: "MetricItemAggMV1m",
        column: null,
        view: "MetricItemAggMV1mMV",
        telemetry: "Metric 1-Minute Aggregates",
        expectedType: null,
        actualType: null,
        isAggregate: true,
        reason: null,
      },
    ]);
  });

  test("drifted, and left as it is - its table's aggregates drifted too, or it fills another table - is noted so", async () => {
    for (const data of [
      { exists: true, drifted: true, aggregateDrift: true },
      { exists: true, drifted: true, target: "SomeOtherTable" },
    ]) {
      stubViews(data);

      const report: ClickhouseSchemaSyncReport =
        new ClickhouseSchemaSyncReport();

      await AnalyticsTableManagement.createMaterializedViews(
        [service()],
        report,
      );

      expect({ data, kinds: kindsOf(report) }).toEqual({
        data,
        kinds: [ClickhouseSchemaIssueKind.ViewLeftAsItIs],
      });
    }
  });

  test("one it could not create is noted with the error, and the sync goes on", async () => {
    stubViews({ exists: false });
    jest
      .spyOn(steps, "createMaterializedView")
      .mockRejectedValue(new Error("Code: 241. Memory limit exceeded"));

    const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

    await expect(
      AnalyticsTableManagement.createMaterializedViews([service()], report),
    ).resolves.toBeUndefined();
    expect(report.getIssues()).toEqual([
      expect.objectContaining({
        kind: ClickhouseSchemaIssueKind.ViewFailed,
        view: "MetricItemAggMV1mMV",
        telemetry: "Metric 1-Minute Aggregates",
        reason: "Code: 241. Memory limit exceeded",
      }),
    ]);
  });

  test("a missing view whose table is as the model has it is created, and nothing is noted", async () => {
    const create: SpyInstance = stubViews({ exists: false });
    const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

    await AnalyticsTableManagement.createMaterializedViews([service()], report);

    expect(create).toHaveBeenCalledTimes(1);
    expect(report.getIssues()).toEqual([]);
  });
});

describe("the sync, run by the migrate Job or by OneUptime as it starts", () => {
  let record: SpyInstance;

  beforeEach(() => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(
        null as unknown as ReturnType<typeof PostgresAppInstance.getDataSource>,
      );
    record = jest
      .spyOn(ClickhouseSchemaSyncLog, "record")
      .mockResolvedValue(true) as unknown as SpyInstance;
  });

  test("writes what it found once it is through", async () => {
    jest
      .spyOn(AnalyticsTableManagement, "createTables")
      .mockImplementation(
        async (
          _services?: Array<Service>,
          report?: ClickhouseSchemaSyncReport,
        ): Promise<void> => {
          report?.note({
            kind: ClickhouseSchemaIssueKind.ColumnType,
            table: "Log",
            column: "severityNumber",
            expectedType: "Int32",
            actualType: "Int8",
          });
        },
      );
    jest
      .spyOn(AnalyticsTableManagement, "createMaterializedViews")
      .mockResolvedValue(undefined);

    await ClickhouseSchemaSync.run();

    expect(record).toHaveBeenCalledTimes(1);

    const written: { report: ClickhouseSchemaSyncReport; error?: unknown } =
      record.mock.calls[0]?.[1] as {
        report: ClickhouseSchemaSyncReport;
        error?: unknown;
      };

    expect(written.error).toBeUndefined();
    expect(kindsOf(written.report)).toEqual([
      ClickhouseSchemaIssueKind.ColumnType,
    ]);
  });

  test("an error that stops it is written, then thrown on, as before", async () => {
    const error: Error = new Error(
      "Timeout exceeded while reading from socket",
    );

    jest
      .spyOn(AnalyticsTableManagement, "createTables")
      .mockRejectedValue(error);
    jest
      .spyOn(AnalyticsTableManagement, "createMaterializedViews")
      .mockResolvedValue(undefined);

    await expect(ClickhouseSchemaSync.run()).rejects.toBe(error);
    expect(record).toHaveBeenCalledTimes(1);
    expect((record.mock.calls[0]?.[1] as { error?: unknown }).error).toBe(
      error,
    );
    expect(
      AnalyticsTableManagement.createMaterializedViews,
    ).not.toHaveBeenCalled();
  });
});
