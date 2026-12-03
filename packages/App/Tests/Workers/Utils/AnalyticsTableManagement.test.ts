import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import * as ClusterConfig from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";
import Route from "Common/Types/API/Route";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsTableManagement from "../../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";

class ProjectionTestModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: "SpanProjectionTest",
      singularName: "SpanProjectionTest",
      pluralName: "SpanProjectionTests",
      tableColumns: [
        new AnalyticsTableColumn({
          key: "projectId",
          title: "Project",
          description: "Project",
          required: true,
          type: TableColumnType.ObjectID,
        }),
        new AnalyticsTableColumn({
          key: "traceId",
          title: "Trace",
          description: "Trace",
          required: true,
          type: TableColumnType.Text,
          skipIndex: {
            name: "idx_trace_id",
            type: SkipIndexType.BloomFilter,
            params: [0.01],
            granularity: 1,
          },
        }),
      ],
      crudApiPath: new Route("span-projection-test"),
      primaryKeys: ["projectId"],
      sortKeys: ["projectId"],
      partitionKey: "toYYYYMMDD(createdAt)",
      tableEngine: AnalyticsTableEngine.MergeTree,
      projections: [
        {
          name: "prj_by_trace_id",
          query: "SELECT * ORDER BY projectId, traceId",
        },
      ],
    });
  }
}

interface QueryMockParams {
  query: string;
}

function makeResultSet(rows: Array<JSONObject>): {
  json: () => Promise<{ data: Array<JSONObject> }>;
} {
  return {
    json: async () => {
      return { data: rows };
    },
  };
}

function createSplitReplicaService(data: {
  migrationConnected: boolean;
  onPrimaryQuery?: (query: string) => Array<JSONObject>;
  onReplicaQuery?: (query: string) => Array<JSONObject>;
}): {
  service: AnalyticsDatabaseService<ProjectionTestModel>;
  replicaQueries: Array<string>;
  primaryQueries: Array<string>;
  primaryCommands: Array<string>;
} {
  const replicaQueries: Array<string> = [];
  const primaryQueries: Array<string> = [];
  const primaryCommands: Array<string> = [];

  const replicaClient: ClickhouseClient = {
    query: jest.fn(async (params: QueryMockParams) => {
      replicaQueries.push(params.query);
      const rows: Array<JSONObject> = data.onReplicaQuery
        ? data.onReplicaQuery(params.query)
        : [];
      return makeResultSet(rows);
    }),
    command: jest.fn(async () => {
      throw new Error("Write command must never target the read replica");
    }),
  } as unknown as ClickhouseClient;

  const primaryClient: ClickhouseClient = {
    query: jest.fn(async (params: QueryMockParams) => {
      primaryQueries.push(params.query);
      const rows: Array<JSONObject> = data.onPrimaryQuery
        ? data.onPrimaryQuery(params.query)
        : [];
      return makeResultSet(rows);
    }),
    command: jest.fn(async (params: QueryMockParams) => {
      primaryCommands.push(params.query);
      return { query_id: "primary-cmd" };
    }),
  } as unknown as ClickhouseClient;

  const replicaDb: ClickhouseDatabase = {
    isConnected: jest.fn(() => {
      return true;
    }),
    isReadReplicaDatabase: jest.fn(() => {
      return true;
    }),
    getDataSource: jest.fn(() => {
      return replicaClient;
    }),
    getDatasourceOptions: jest.fn(() => {
      return { database: "oneuptime" };
    }),
  } as unknown as ClickhouseDatabase;

  const primaryMigrationDb: ClickhouseDatabase = {
    isConnected: jest.fn(() => {
      return data.migrationConnected;
    }),
    isReadReplicaDatabase: jest.fn(() => {
      return false;
    }),
    getDataSource: jest.fn(() => {
      return data.migrationConnected ? primaryClient : null;
    }),
    getDatasourceOptions: jest.fn(() => {
      return { database: "oneuptime" };
    }),
  } as unknown as ClickhouseDatabase;

  const service: AnalyticsDatabaseService<ProjectionTestModel> =
    new AnalyticsDatabaseService<ProjectionTestModel>({
      modelType: ProjectionTestModel,
      database: replicaDb,
      ingestDatabase: primaryMigrationDb,
    });
  service.migrationDatabase = primaryMigrationDb;
  service.migrationDatabaseClient = primaryMigrationDb.getDataSource();

  return { service, replicaQueries, primaryQueries, primaryCommands };
}

describe("AnalyticsTableManagement", () => {
  const originalClusterEnv: string | undefined =
    process.env["CLICKHOUSE_CLUSTER_NAME"];

  beforeEach(() => {
    delete process.env["CLICKHOUSE_CLUSTER_NAME"];
    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
  });

  afterEach(() => {
    jest.restoreAllMocks();
    if (originalClusterEnv === undefined) {
      delete process.env["CLICKHOUSE_CLUSTER_NAME"];
    } else {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = originalClusterEnv;
    }
  });

  describe("projection DDL ON CLUSTER", () => {
    test("reconcileProjections emits ON CLUSTER on ADD PROJECTION IF NOT EXISTS and MATERIALIZE PROJECTION", async () => {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = "analytics-prod";
      const { service, primaryCommands, primaryQueries, replicaQueries } =
        createSplitReplicaService({
          migrationConnected: true,
          onPrimaryQuery: () => {
            // Projection does not exist yet on primary.
            return [];
          },
        });

      await (
        AnalyticsTableManagement as unknown as {
          reconcileProjections: (
            s: AnalyticsDatabaseService<AnalyticsBaseModel>,
          ) => Promise<void>;
        }
      ).reconcileProjections(
        service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
      );

      expect(primaryQueries).toHaveLength(1);
      expect(primaryQueries[0]).toContain("system.projections");
      expect(replicaQueries).toHaveLength(0);
      expect(primaryCommands).toEqual([
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ON CLUSTER 'analytics-prod' ADD PROJECTION IF NOT EXISTS `prj_by_trace_id` (SELECT * ORDER BY projectId, traceId)",
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ON CLUSTER 'analytics-prod' MATERIALIZE PROJECTION `prj_by_trace_id` SETTINGS mutations_sync=0",
      ]);
    });

    test("reconcileProjections emits no ON CLUSTER clause when onClusterClause() is empty", async () => {
      jest.spyOn(ClusterConfig, "onClusterClause").mockReturnValue("");
      const { service, primaryCommands } = createSplitReplicaService({
        migrationConnected: true,
        onPrimaryQuery: () => {
          return [];
        },
      });

      await (
        AnalyticsTableManagement as unknown as {
          reconcileProjections: (
            s: AnalyticsDatabaseService<AnalyticsBaseModel>,
          ) => Promise<void>;
        }
      ).reconcileProjections(
        service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
      );

      expect(primaryCommands).toEqual([
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ADD PROJECTION IF NOT EXISTS `prj_by_trace_id` (SELECT * ORDER BY projectId, traceId)",
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` MATERIALIZE PROJECTION `prj_by_trace_id` SETTINGS mutations_sync=0",
      ]);
    });

    test("materializeProjection emits ON CLUSTER and omits it when onClusterClause() is empty", async () => {
      const { service, primaryCommands } = createSplitReplicaService({
        migrationConnected: true,
      });

      await AnalyticsTableManagement.materializeProjection(
        service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
        "prj_by_trace_id",
      );

      expect(primaryCommands).toEqual([
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ON CLUSTER 'oneuptime' MATERIALIZE PROJECTION `prj_by_trace_id`",
      ]);

      jest.spyOn(ClusterConfig, "onClusterClause").mockReturnValue("");
      primaryCommands.length = 0;

      await AnalyticsTableManagement.materializeProjection(
        service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
        "prj_by_trace_id",
      );

      expect(primaryCommands).toEqual([
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` MATERIALIZE PROJECTION `prj_by_trace_id`",
      ]);
    });
  });

  describe("system.* schema metadata reads target primary migration client", () => {
    test("routes system.tables, system.columns, system.data_skipping_indices, and system.projections reads through MigrationExecuteOptions (primary), never the read replica", async () => {
      const { service, primaryQueries, replicaQueries } =
        createSplitReplicaService({
          migrationConnected: true,
          onPrimaryQuery: (query: string): Array<JSONObject> => {
            if (query.includes("SELECT engine_full FROM system.tables")) {
              return [
                {
                  engine_full:
                    "Distributed('oneuptime', 'oneuptime', 'SpanProjectionTestLocal', cityHash64(projectId))",
                },
              ];
            }
            if (query.includes("SELECT engine FROM system.tables")) {
              return [{ engine: "Distributed" }];
            }
            if (query.includes("SELECT name, type FROM system.columns")) {
              return service.model.tableColumns.map(
                (col: AnalyticsTableColumn) => {
                  return { name: col.key, type: "String" };
                },
              );
            }
            if (
              query.includes(
                "SELECT name, type, compression_codec FROM system.columns",
              )
            ) {
              return service.model.tableColumns.map(
                (col: AnalyticsTableColumn) => {
                  return {
                    name: col.key,
                    type: "String",
                    compression_codec: "",
                  };
                },
              );
            }
            if (query.includes("system.data_skipping_indices")) {
              return [{ name: "idx_trace_id" }];
            }
            if (query.includes("system.projections")) {
              return [{ name: "prj_by_trace_id" }];
            }
            if (
              query.includes("SELECT create_table_query FROM system.tables")
            ) {
              return [{ create_table_query: "CREATE MATERIALIZED VIEW mv" }];
            }
            if (query.includes("engine = 'MaterializedView'")) {
              return [{ name: "mv" }];
            }
            return [];
          },
        });

      const executeQuerySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        service,
        "executeQuery",
      );

      const asBase: AnalyticsDatabaseService<AnalyticsBaseModel> =
        service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>;

      expect(
        await AnalyticsTableManagement.getTableEngine(
          asBase,
          "SpanProjectionTest",
        ),
      ).toBe("Distributed");

      expect(
        await (
          AnalyticsTableManagement as unknown as {
            isDistributedTableUpToDate: (
              s: AnalyticsDatabaseService<AnalyticsBaseModel>,
            ) => Promise<boolean>;
          }
        ).isDistributedTableUpToDate(asBase),
      ).toBe(true);

      await (
        AnalyticsTableManagement as unknown as {
          reconcileColumns: (
            s: AnalyticsDatabaseService<AnalyticsBaseModel>,
          ) => Promise<void>;
        }
      ).reconcileColumns(asBase);

      await (
        AnalyticsTableManagement as unknown as {
          reconcileSkipIndexes: (
            s: AnalyticsDatabaseService<AnalyticsBaseModel>,
          ) => Promise<void>;
        }
      ).reconcileSkipIndexes(asBase);

      expect(
        await AnalyticsTableManagement.doesProjectionExist(
          asBase,
          "prj_by_trace_id",
        ),
      ).toBe(true);

      expect(
        await AnalyticsTableManagement.doesMaterializedViewExist(asBase, "mv"),
      ).toBe(true);

      expect(
        await AnalyticsTableManagement.getMaterializedViewCreateQuery(
          asBase,
          "mv",
        ),
      ).toBe("CREATE MATERIALIZED VIEW mv");

      // Every metadata query went to primary via MigrationExecuteOptions, 0 to replica.
      expect(replicaQueries).toHaveLength(0);
      expect(primaryQueries.length).toBeGreaterThanOrEqual(9);
      for (const call of executeQuerySpy.mock.calls) {
        expect(call[1]).toBe(MigrationExecuteOptions);
      }
    });

    test("falls back gracefully to service.database when migration pool is not connected", async () => {
      const { service, primaryQueries, replicaQueries } =
        createSplitReplicaService({
          migrationConnected: false,
          onReplicaQuery: () => {
            return [{ name: "prj_by_trace_id" }];
          },
        });

      const exists: boolean =
        await AnalyticsTableManagement.doesProjectionExist(
          service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
          "prj_by_trace_id",
        );

      expect(exists).toBe(true);
      expect(primaryQueries).toHaveLength(0);
      expect(replicaQueries).toHaveLength(1);
    });
  });
});
