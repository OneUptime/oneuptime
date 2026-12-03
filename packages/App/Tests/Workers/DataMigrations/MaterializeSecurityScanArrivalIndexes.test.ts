import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * #12358: the security scan of "Your logs" and the trace and flow scans of
 * "Your OneUptime data" read, every minute, what arrived since their last
 * turn, whenever it happened. The models declare an index of when each row
 * arrived - idx_created_at on the logs and spans tables, idx_ingested_at on
 * the network flows table - which boot schema-sync adds as a definition;
 * this migration builds it for the parts of the days the scans read, in the
 * background.
 *
 * What is pinned:
 *
 *   - the tables, and the index each one's model declares;
 *   - per table, ADD INDEX IF NOT EXISTS with the model's own definition,
 *     then MATERIALIZE INDEX for each day from two before today to one
 *     after (UTC), on the local storage table, ON CLUSTER, the builds queued
 *     without waiting for them (mutations_sync = 0) - never the whole
 *     table;
 *   - a table that does not exist is skipped, a failure on one table does
 *     not stop the others and then fails the migration naming it, it is
 *     safe to run again, its rollback does nothing, it runs on the
 *     clustered schema instead of being baselined, and it is registered
 *     once, before the two slots kept last.
 *
 * SecurityScanArrivalsClickhouse.test.ts measures what the indexes save on
 * a real ClickHouse server, and that this builds them for the parts of the
 * recent days only.
 */

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: { execute: jest.fn() },
  };
});

jest.mock(
  "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil",
  () => {
    return {
      __esModule: true,
      default: { tableExists: jest.fn() },
    };
  },
);

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import Span from "Common/Models/AnalyticsModels/Span";
import {
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import {
  CREATED_AT_INDEX_NAME,
  INGESTED_AT_INDEX_NAME,
} from "Common/Types/AnalyticsDatabase/ArrivalIndex";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import OneUptimeDate from "Common/Types/Date";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import { MaterializeInBackgroundOptions } from "../../../FeatureSet/Workers/DataMigrations/MaterializeAttributeValuesIndex";
import MaterializeSecurityScanArrivalIndexes, {
  BUILT_DAYS_AFTER,
  BUILT_DAYS_BEFORE,
  SECURITY_SCAN_ARRIVAL_INDEXES,
  SecurityScanArrivalIndex,
} from "../../../FeatureSet/Workers/DataMigrations/MaterializeSecurityScanArrivalIndexes";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;

const metricService: { execute: MockFunction } = MetricService as unknown as {
  execute: MockFunction;
};

const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

const MIGRATION_NAME: string = "MaterializeSecurityScanArrivalIndexes";

// 2026-12-03, a little after midnight UTC: the days built are 1 to 4 December.
const NOW: Date = new Date("2026-12-03T00:20:00.000Z");
const DAYS: Array<string> = ["20261201", "20261202", "20261203", "20261204"];

const CREATED_AT_DEFINITION: string =
  "idx_created_at createdAt TYPE set(4096) GRANULARITY 1";
const INGESTED_AT_DEFINITION: string =
  "idx_ingested_at ingestedAt TYPE minmax GRANULARITY 1";

function statementsFor(
  table: string,
  definition: string,
  indexName: string,
): Array<string> {
  return [
    `ALTER TABLE ${table} ON CLUSTER 'oneuptime' ADD INDEX IF NOT EXISTS ${definition}`,
    ...DAYS.map((day: string): string => {
      return `ALTER TABLE ${table} ON CLUSTER 'oneuptime' MATERIALIZE INDEX ${indexName} IN PARTITION ID '${day}'`;
    }),
  ];
}

const LOG_STATEMENTS: Array<string> = statementsFor(
  "LogItemV3Local",
  CREATED_AT_DEFINITION,
  CREATED_AT_INDEX_NAME,
);
const SPAN_STATEMENTS: Array<string> = statementsFor(
  "SpanItemV3Local",
  CREATED_AT_DEFINITION,
  CREATED_AT_INDEX_NAME,
);
const FLOW_STATEMENTS: Array<string> = statementsFor(
  "NetworkFlowV1Local",
  INGESTED_AT_DEFINITION,
  INGESTED_AT_INDEX_NAME,
);

const EXPECTED_STATEMENTS: Array<string> = [
  ...LOG_STATEMENTS,
  ...SPAN_STATEMENTS,
  ...FLOW_STATEMENTS,
];

const DESTRUCTIVE: RegExp = /DROP|DELETE|CLEAR|MODIFY|UPDATE|SETTINGS/;

let savedClusterName: string | undefined;
let missingTables: Array<string>;
let failing: string | null;
let infoSpy: MockSpy;
let warnSpy: MockSpy;
let errorSpy: MockSpy;

function executedStatements(): Array<string> {
  return metricService.execute.mock.calls.map((call: Array<unknown>) => {
    return call[0] as string;
  });
}

function executedOptions(): Array<ClickhouseExecuteOptions> {
  return metricService.execute.mock.calls.map((call: Array<unknown>) => {
    return call[1] as ClickhouseExecuteOptions;
  });
}

function loggedMessages(spy: MockSpy): Array<string> {
  return spy.mock.calls.map((call: Array<unknown>): string => {
    return typeof call[0] === "string" ? call[0] : String(call[0]);
  });
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];

  missingTables = [];
  failing = null;

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(
    async (statement: unknown): Promise<void> => {
      if (failing && (statement as string).includes(failing)) {
        throw new Error(
          "Code: 159. Watching task is executing longer than ...",
        );
      }
    },
  );

  migrationUtil.tableExists.mockReset();
  migrationUtil.tableExists.mockImplementation(
    async (table: unknown): Promise<boolean> => {
      return !missingTables.includes(table as string);
    },
  );

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  infoSpy = jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  if (savedClusterName === undefined) {
    delete process.env[CLUSTER_ENV_KEY];
  } else {
    process.env[CLUSTER_ENV_KEY] = savedClusterName;
  }

  jest.restoreAllMocks();
});

describe("MaterializeSecurityScanArrivalIndexes", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: MaterializeSecurityScanArrivalIndexes =
        new MaterializeSecurityScanArrivalIndexes();

      expect(migration).toBeInstanceOf(DataMigrationBase);
      // The runner records it by this name: renaming it would run it again.
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      expect(
        new MaterializeSecurityScanArrivalIndexes().runsInClusterMode(),
      ).toBe(true);
    });

    test("builds the logs' and spans' index of arrival seconds, and the flows' range of when each was ingested", () => {
      expect(
        SECURITY_SCAN_ARRIVAL_INDEXES.map(
          (index: SecurityScanArrivalIndex): [string, string] => {
            return [new index.modelType().tableName, index.indexName];
          },
        ),
      ).toEqual([
        [new Log().tableName, CREATED_AT_INDEX_NAME],
        [new Span().tableName, CREATED_AT_INDEX_NAME],
        [new NetworkFlow().tableName, INGESTED_AT_INDEX_NAME],
      ]);
    });

    test("each table's model declares the index it builds, on the column the scan reads by", () => {
      const logColumn: AnalyticsTableColumn | undefined =
        MaterializeSecurityScanArrivalIndexes.getIndexedColumn(
          new Log(),
          CREATED_AT_INDEX_NAME,
        );
      const spanColumn: AnalyticsTableColumn | undefined =
        MaterializeSecurityScanArrivalIndexes.getIndexedColumn(
          new Span(),
          CREATED_AT_INDEX_NAME,
        );
      const flowColumn: AnalyticsTableColumn | undefined =
        MaterializeSecurityScanArrivalIndexes.getIndexedColumn(
          new NetworkFlow(),
          INGESTED_AT_INDEX_NAME,
        );

      expect(logColumn?.key).toBe("createdAt");
      expect(spanColumn?.key).toBe("createdAt");
      expect(flowColumn?.key).toBe("ingestedAt");
      expect(logColumn?.skipIndex?.type).toBe(SkipIndexType.Set);
      expect(flowColumn?.skipIndex?.type).toBe(SkipIndexType.MinMax);
    });
  });

  describe("the days it builds", () => {
    test("from two days before the day it runs to one after, oldest first, as the tables name their daily partitions", () => {
      expect(BUILT_DAYS_BEFORE).toBe(2);
      expect(BUILT_DAYS_AFTER).toBe(1);
      expect(
        MaterializeSecurityScanArrivalIndexes.getBuiltPartitionIds(NOW),
      ).toEqual(DAYS);
    });

    /*
     * A scan reads up to a day behind and the hour before its window: 25
     * hours back. A partition is a day of the server's own time zone, at
     * most 14 hours from UTC; the UTC days from two before to one after
     * hold every day that reach can fall in.
     */
    test("hold every day a scan reads, whatever the server's time zone", () => {
      for (const now of [
        new Date("2026-12-03T00:00:00.000Z"),
        new Date("2026-12-03T12:00:00.000Z"),
        new Date("2026-12-03T23:59:59.000Z"),
      ]) {
        const built: Array<string> =
          MaterializeSecurityScanArrivalIndexes.getBuiltPartitionIds(now);
        const oldestRead: Date = new Date(now.getTime() - 25 * 3600 * 1000);

        for (const offsetInHours of [-12, -5, 0, 5.5, 9, 14]) {
          for (const moment of [oldestRead, now]) {
            const local: Date = new Date(
              moment.getTime() + offsetInHours * 3600 * 1000,
            );
            const day: string = local
              .toISOString()
              .slice(0, 10)
              .replace(/-/g, "");

            expect([
              now.toISOString(),
              offsetInHours,
              built.includes(day),
            ]).toEqual([now.toISOString(), offsetInHours, true]);
          }
        }
      }
    });

    test("across the end of a month and of a year", () => {
      expect(
        MaterializeSecurityScanArrivalIndexes.getBuiltPartitionIds(
          new Date("2027-01-01T03:00:00.000Z"),
        ),
      ).toEqual(["20261230", "20261231", "20270101", "20270102"]);
      expect(
        MaterializeSecurityScanArrivalIndexes.getBuiltPartitionIds(
          new Date("2028-03-01T10:00:00.000Z"),
        ),
      ).toEqual(["20280228", "20280229", "20280301", "20280302"]);
    });
  });

  describe("the statements", () => {
    test("add each definition if it is missing, then queue its build for each day, on the local storage tables", async () => {
      await new MaterializeSecurityScanArrivalIndexes().migrate();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
      expect(
        migrationUtil.tableExists.mock.calls.map(
          (call: Array<unknown>): unknown => {
            return call[0];
          },
        ),
      ).toEqual(["LogItemV3Local", "SpanItemV3Local", "NetworkFlowV1Local"]);

      for (const statement of executedStatements()) {
        expect(statement).not.toMatch(DESTRUCTIVE);
      }
    });

    test("never build a whole table: every build names its day", async () => {
      await new MaterializeSecurityScanArrivalIndexes().migrate();

      for (const statement of executedStatements()) {
        if (statement.includes("MATERIALIZE INDEX")) {
          expect(statement).toMatch(/ IN PARTITION ID '\d{8}'$/);
        }
      }
    });

    test("name the cluster from CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "ext_cluster";

      await new MaterializeSecurityScanArrivalIndexes().migrate();

      expect(executedStatements()).toHaveLength(EXPECTED_STATEMENTS.length);

      for (const statement of executedStatements()) {
        expect(statement).toContain(" ON CLUSTER 'ext_cluster' ");
      }
    });

    test("add the definitions through the migration connection, and queue the builds without waiting for them", async () => {
      await new MaterializeSecurityScanArrivalIndexes().migrate();

      const statements: Array<string> = executedStatements();
      const options: Array<ClickhouseExecuteOptions> = executedOptions();

      statements.forEach((statement: string, index: number) => {
        expect([statement, options[index]]).toEqual([
          statement,
          statement.includes("ADD INDEX")
            ? MigrationExecuteOptions
            : MaterializeInBackgroundOptions,
        ]);
      });
      expect(
        MaterializeInBackgroundOptions.clickhouseSettings?.mutations_sync,
      ).toBe("0");
    });
  });

  describe("when something is missing or fails", () => {
    test("a table that does not exist yet is skipped: it is created with the index", async () => {
      missingTables = ["SpanItemV3Local"];

      await new MaterializeSecurityScanArrivalIndexes().migrate();

      expect(executedStatements()).toEqual([
        ...LOG_STATEMENTS,
        ...FLOW_STATEMENTS,
      ]);
      expect(loggedMessages(infoSpy)).toContain(
        "MaterializeSecurityScanArrivalIndexes: SpanItemV3Local does not exist; nothing to build.",
      );
    });

    test("a definition that cannot be added is not built over; the other tables still are, and the migration fails naming it", async () => {
      failing = "LogItemV3Local ON CLUSTER 'oneuptime' ADD INDEX";

      await expect(
        new MaterializeSecurityScanArrivalIndexes().migrate(),
      ).rejects.toThrow(
        "MaterializeSecurityScanArrivalIndexes: could not build idx_created_at on LogItemV3Local: Code: 159.",
      );
      expect(executedStatements()).toEqual([
        LOG_STATEMENTS[0],
        ...SPAN_STATEMENTS,
        ...FLOW_STATEMENTS,
      ]);
      expect(loggedMessages(errorSpy)).toContain(
        "MaterializeSecurityScanArrivalIndexes: failed on LogItemV3Local:",
      );
    });

    test("a build that cannot be queued fails the migration, so the runner tries again", async () => {
      failing = "NetworkFlowV1Local ON CLUSTER 'oneuptime' MATERIALIZE";

      await expect(
        new MaterializeSecurityScanArrivalIndexes().migrate(),
      ).rejects.toThrow("idx_ingested_at on NetworkFlowV1Local");
      expect(executedStatements()).toEqual([
        ...LOG_STATEMENTS,
        ...SPAN_STATEMENTS,
        ...FLOW_STATEMENTS.slice(0, 2),
      ]);
    });

    test("a model that no longer declares its index is skipped with a warning", async () => {
      // The spans table's model, as if it no longer declared its index.
      jest
        .spyOn(MaterializeSecurityScanArrivalIndexes, "getIndexedColumn")
        .mockImplementation(
          (
            model: AnalyticsBaseModel,
            indexName: string,
          ): AnalyticsTableColumn | undefined => {
            if (model.tableName === new Span().tableName) {
              return undefined;
            }

            return model.tableColumns.find(
              (column: AnalyticsTableColumn): boolean => {
                return column.skipIndex?.name === indexName;
              },
            );
          },
        );

      await new MaterializeSecurityScanArrivalIndexes().migrate();

      expect(executedStatements()).toEqual([
        ...LOG_STATEMENTS,
        ...FLOW_STATEMENTS,
      ]);
      expect(loggedMessages(warnSpy)).toContain(
        "MaterializeSecurityScanArrivalIndexes: SpanItemV3 does not declare idx_created_at; skipping.",
      );
    });
  });

  describe("running it again, and rolling it back", () => {
    test("is safe to run again: the same statements, which add nothing and read nothing twice", async () => {
      await new MaterializeSecurityScanArrivalIndexes().migrate();
      await new MaterializeSecurityScanArrivalIndexes().migrate();

      expect(executedStatements()).toEqual([
        ...EXPECTED_STATEMENTS,
        ...EXPECTED_STATEMENTS,
      ]);
    });

    test("rollback drops nothing: the indexes are what keep the scans' reads small", async () => {
      await expect(
        new MaterializeSecurityScanArrivalIndexes().rollback(),
      ).resolves.toBeUndefined();

      expect(metricService.execute).not.toHaveBeenCalled();
    });

    test("is registered exactly once, before the two slots kept last", () => {
      const index: string = fs
        .readFileSync(
          path.join(
            __dirname,
            "..",
            "..",
            "..",
            "FeatureSet",
            "Workers",
            "DataMigrations",
            "Index.ts",
          ),
          "utf8",
        )
        .replace(/\/\*[\s\S]*?\*\//g, " ")
        .replace(/(^|[^:])\/\/[^\n]*/g, "$1");

      const registered: Array<string> = Array.from(
        index.matchAll(/new ([A-Za-z0-9]+)\(\)/g),
      ).map((match: RegExpMatchArray): string => {
        return match[1]!;
      });

      expect(
        registered.filter((name: string): boolean => {
          return name === MIGRATION_NAME;
        }),
      ).toHaveLength(1);
      expect(registered.indexOf(MIGRATION_NAME)).toBeLessThan(
        registered.indexOf("BackfillIncidentCallTranscriptSignInAccount"),
      );
      expect(registered.slice(-2)).toEqual([
        "BackfillIncidentCallTranscriptSignInAccount",
        "AddAuditLogMcpClientColumns",
      ]);
    });
  });
});
