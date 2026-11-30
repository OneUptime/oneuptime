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
 * #11647: every view that rolls MetricItemV3 up - the minute rollup, the
 * per-host, per-cluster, per-container and per-service ones, and the hourly
 * baseline - rolled a stale marker up as an observation of 0. The models'
 * views now leave the rows with no value and no count out; this migration
 * puts that query on the views an install already has, which boot's
 * schema-sync does not see (it checks a view's tables and aggregate
 * functions, not a condition inside).
 *
 * What is pinned:
 *
 *   - one statement a view: ALTER TABLE ... MODIFY QUERY, ON CLUSTER, with
 *     the model's own SELECT in the cluster form boot creates it in (the
 *     local source table) - atomic, so no insert goes by unrolled;
 *   - each query leaves the markers out, and is otherwise the view boot
 *     would create;
 *   - a view that does not exist is left to boot, and a statement that
 *     fails fails the migration, so it is tried again on the next boot;
 *   - its rollback does nothing, it runs on the clustered schema, and it is
 *     registered once, before the two slots kept last.
 *
 * LeaveStaleMarkersOutOfMetricRollupsClickhouse.test.ts runs it against a
 * real ClickHouse server.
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

import {
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import { applyClusterToMaterializedViewQuery } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import { METRIC_ROW_HAS_RECORDED_VALUE_SQL } from "Common/Types/AnalyticsDatabase/MetricRecordedValue";
import MaterializedView from "Common/Types/AnalyticsDatabase/MaterializedView";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import LeaveStaleMarkersOutOfMetricRollups from "../../../FeatureSet/Workers/DataMigrations/LeaveStaleMarkersOutOfMetricRollups";
import { getMaterializedViewModifyQueryStatement } from "../../../FeatureSet/Workers/DataMigrations/MaterializedViewQuery";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;

const metricService: { execute: MockFunction } = MetricService as unknown as {
  execute: MockFunction;
};

const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";
const MIGRATION_NAME: string = "LeaveStaleMarkersOutOfMetricRollups";

// Each view, its target and the local tables a cluster's view names.
const VIEWS: Array<[string, string]> = [
  ["MetricItemAggMV1m_mv", "MetricItemAggMV1mLocal"],
  ["MetricItemAggMV1mByHostV2_mv", "MetricItemAggMV1mByHostV2Local"],
  ["MetricItemAggMV1mByK8sCluster_mv", "MetricItemAggMV1mByK8sClusterLocal"],
  ["MetricItemAggMV1mByContainer_mv", "MetricItemAggMV1mByContainerLocal"],
  ["MetricItemAggMV1mByService_mv", "MetricItemAggMV1mByServiceLocal"],
  ["MetricBaselineHourly_mv", "MetricBaselineHourlyLocal"],
];

let savedClusterName: string | undefined;
let missingViews: Set<string>;
let failing: Error | null;
let infoSpy: MockSpy;

function executedStatements(): Array<string> {
  return metricService.execute.mock.calls.map((call: Array<unknown>) => {
    return call[0] as string;
  });
}

function statementOf(viewName: string): string {
  const view: MaterializedView =
    LeaveStaleMarkersOutOfMetricRollups.getViews().find(
      (candidate: MaterializedView): boolean => {
        return candidate.name === viewName;
      },
    )!;

  return getMaterializedViewModifyQueryStatement(view);
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];

  missingViews = new Set();
  failing = null;

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(async (): Promise<void> => {
    if (failing) {
      throw failing;
    }
  });

  migrationUtil.tableExists.mockReset();
  migrationUtil.tableExists.mockImplementation(
    async (name: unknown): Promise<boolean> => {
      return !missingViews.has(name as string);
    },
  );

  infoSpy = jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  if (savedClusterName === undefined) {
    delete process.env[CLUSTER_ENV_KEY];
  } else {
    process.env[CLUSTER_ENV_KEY] = savedClusterName;
  }

  infoSpy.mockRestore();
});

describe("LeaveStaleMarkersOutOfMetricRollups", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: LeaveStaleMarkersOutOfMetricRollups =
        new LeaveStaleMarkersOutOfMetricRollups();

      expect(migration).toBeInstanceOf(DataMigrationBase);
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      expect(
        new LeaveStaleMarkersOutOfMetricRollups().runsInClusterMode(),
      ).toBe(true);
    });

    test("puts its query on every view that rolls the raw metric rows up", () => {
      expect(
        LeaveStaleMarkersOutOfMetricRollups.getViews().map(
          (view: MaterializedView): string => {
            return view.name;
          },
        ),
      ).toEqual(
        VIEWS.map(([viewName]: [string, string]): string => {
          return viewName;
        }),
      );
    });

    test("is registered once, before the two slots kept last", () => {
      const index: string = fs
        .readFileSync(
          path.resolve(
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
      // After the migrations that recreate any of these views.
      for (const earlier of [
        "RebuildMetricMinuteAggregateMaterializedView",
        "AddMetricEntityMinuteAggregateMaterializedViews",
        "RebuildMetricAggTablesMissingPrimaryEntityId",
        "RebuildMetricBaselineHourlyWithBFloat16Quantiles",
      ]) {
        expect(registered.indexOf(MIGRATION_NAME)).toBeGreaterThan(
          registered.indexOf(earlier),
        );
      }
      expect(registered.indexOf(MIGRATION_NAME)).toBeLessThan(
        registered.indexOf("BackfillIncidentCallTranscriptSignInAccount"),
      );
      expect(registered.slice(-2)).toEqual([
        "BackfillIncidentCallTranscriptSignInAccount",
        "AddAuditLogMcpClientColumns",
      ]);
    });
  });

  describe("the statements", () => {
    test.each(VIEWS)(
      "%s: the model's query, in place, on every node, from the local source table into %s",
      (viewName: string, target: string) => {
        const statement: string = statementOf(viewName);

        expect(
          statement.startsWith(
            `ALTER TABLE ${viewName} ON CLUSTER 'oneuptime' MODIFY QUERY SELECT`,
          ),
        ).toBe(true);
        expect(statement).toContain("FROM MetricItemV3Local");
        expect(statement).not.toContain("CREATE");
        expect(statement).not.toContain(` TO ${target}`);
      },
    );

    test.each(VIEWS)(
      "%s rolls up only the rows that hold a reading",
      (viewName: string) => {
        expect(statementOf(viewName)).toContain(
          METRIC_ROW_HAS_RECORDED_VALUE_SQL,
        );
      },
    );

    test.each(VIEWS)(
      "%s is the view boot creates, from SELECT on",
      (viewName: string) => {
        const view: MaterializedView =
          LeaveStaleMarkersOutOfMetricRollups.getViews().find(
            (candidate: MaterializedView): boolean => {
              return candidate.name === viewName;
            },
          )!;
        const created: string = applyClusterToMaterializedViewQuery(view.query);

        expect(
          statementOf(viewName).replace(
            /^ALTER TABLE \S+ ON CLUSTER '[^']+' MODIFY QUERY /,
            "",
          ),
        ).toBe(created.slice(created.search(/\bSELECT\b/)));
      },
    );

    test("names the cluster it is given", () => {
      process.env[CLUSTER_ENV_KEY] = "analytics";

      expect(statementOf("MetricItemAggMV1m_mv")).toContain(
        "ALTER TABLE MetricItemAggMV1m_mv ON CLUSTER 'analytics' MODIFY QUERY",
      );
    });
  });

  describe("running it", () => {
    test("sets each view's query once, through the migration connection", async () => {
      await new LeaveStaleMarkersOutOfMetricRollups().migrate();

      expect(executedStatements()).toEqual(
        VIEWS.map(([viewName]: [string, string]): string => {
          return statementOf(viewName);
        }),
      );
      for (const call of metricService.execute.mock.calls) {
        expect(call[1]).toBe(
          MigrationExecuteOptions as ClickhouseExecuteOptions,
        );
      }
    });

    test("leaves a view that is not there to boot, and sets the others", async () => {
      missingViews.add("MetricItemAggMV1mByContainer_mv");

      await new LeaveStaleMarkersOutOfMetricRollups().migrate();

      expect(executedStatements()).toHaveLength(VIEWS.length - 1);
      expect(executedStatements().join("\n")).not.toContain(
        "MetricItemAggMV1mByContainer_mv",
      );
      expect(infoSpy).toHaveBeenCalledWith(
        expect.stringContaining(
          "MetricItemAggMV1mByContainer_mv does not exist",
        ),
      );
    });

    test("fails when a query cannot be set, so it is tried again on the next boot", async () => {
      failing = new Error("ALTER of view failed");

      await expect(
        new LeaveStaleMarkersOutOfMetricRollups().migrate(),
      ).rejects.toThrow("ALTER of view failed");
    });

    test("writes the same queries when run again", async () => {
      await new LeaveStaleMarkersOutOfMetricRollups().migrate();
      await new LeaveStaleMarkersOutOfMetricRollups().migrate();

      const statements: Array<string> = executedStatements();

      expect(statements).toHaveLength(2 * VIEWS.length);
      expect(statements.slice(0, VIEWS.length)).toEqual(
        statements.slice(VIEWS.length),
      );
    });

    test("has nothing to roll back", async () => {
      await new LeaveStaleMarkersOutOfMetricRollups().rollback();

      expect(metricService.execute).not.toHaveBeenCalled();
    });
  });
});
