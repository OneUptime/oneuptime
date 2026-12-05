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
import { AnalyticsServices } from "Common/Server/Services/Index";
import * as ClusterConfig from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import logger from "Common/Server/Utils/Logger";
import Route from "Common/Types/API/Route";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import MaterializedView from "Common/Types/AnalyticsDatabase/MaterializedView";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsTableManagement from "../../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";

// A view's CREATE as boot sends it, and the name it creates.
const CREATED_IF_NOT_EXISTS_ON_CLUSTER: RegExp =
  /^\s*CREATE MATERIALIZED VIEW IF NOT EXISTS (\w+) ON CLUSTER 'oneuptime'\s/;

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

/*
 * SpanProjectionTest as a later release declares it: a column, the skip
 * index on it, a projection and a materialized view more than
 * ProjectionTestModel.
 */
class GrownProjectionTestModel extends AnalyticsBaseModel {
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
        new AnalyticsTableColumn({
          key: "serviceId",
          title: "Service",
          description: "Service",
          required: true,
          type: TableColumnType.ObjectID,
          skipIndex: {
            name: "idx_service_id",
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
        {
          name: "prj_by_service_id",
          query: "SELECT * ORDER BY projectId, serviceId",
        },
      ],
      materializedViews: [
        {
          name: "SpanProjectionTestFromSource_mv",
          query:
            "CREATE MATERIALIZED VIEW IF NOT EXISTS SpanProjectionTestFromSource_mv TO SpanProjectionTest AS SELECT projectId, traceId, serviceId FROM SpanProjectionTestSource",
        },
      ],
    });
  }
}

// What boot asks to learn whether the server has system.projections (#12666).
const LISTS_PROJECTIONS_QUERY: string =
  "SELECT count() AS found FROM system.tables WHERE database = 'system' AND name = 'projections'";

// The local table's definition, which boot reads on a server without it.
const DEFINITION_QUERY: string =
  "SELECT create_table_query FROM system.tables WHERE database = 'oneuptime' AND name = 'SpanProjectionTestLocal'";

// What ClickHouse 24.8, which has no system.projections, answers a read of it.
const NO_SYSTEM_PROJECTIONS: string =
  "Code: 60. DB::Exception: Unknown table expression identifier 'system.projections' in scope SELECT name FROM system.projections. (UNKNOWN_TABLE) (version 24.8.14.39 (official build))";

/*
 * What a ClickHouse cluster holds of SpanProjectionTest, as boot reads it -
 * system.clusters, system.tables, system.columns, system.data_skipping_indices
 * and system.projections - changed by the statements boot sends, which
 * reach every host (they are all ON CLUSTER). The columns have the types
 * GrownProjectionTestModel gives them, the widest model here. The rest of
 * the reads are of the host boot is connected to, which has every table,
 * Distributed table and view that every host has, and maybe more.
 */
class FakeClusterSchema {
  public hosts: number = 1;
  public isLocal: boolean = true;
  // A host that cannot be reached: reading every host's tables fails.
  public unreachableHost: boolean = false;
  // Whether the server has system.projections: ClickHouse 24.8 has not.
  public listsProjections: boolean = true;
  // The tables, Distributed tables and views every host has.
  public readonly tablesOnEveryHost: Set<string> = new Set<string>();
  private localColumns: Array<JSONObject> = [];
  private distributedColumns: Array<JSONObject> = [];
  private readonly skipIndexes: Set<string> = new Set<string>();
  private readonly projections: Set<string> = new Set<string>();
  private readonly views: Map<string, string> = new Map<string, string>();
  private readonly widest: GrownProjectionTestModel =
    new GrownProjectionTestModel();
  private readonly generator: StatementGenerator<GrownProjectionTestModel> =
    new StatementGenerator<GrownProjectionTestModel>({
      modelType: GrownProjectionTestModel,
      database: {} as unknown as ClickhouseDatabase,
    });

  // The schema boot makes from a model on a fresh install.
  public static madeFrom(model: AnalyticsBaseModel): FakeClusterSchema {
    const schema: FakeClusterSchema = new FakeClusterSchema();

    schema.makeLocalTable(model);
    schema.distributedColumns = [...schema.localColumns];
    schema.tablesOnEveryHost.add("SpanProjectionTest");

    for (const view of model.materializedViews || []) {
      schema.views.set(
        view.name,
        ClusterConfig.applyClusterToMaterializedViewQuery(view.query),
      );
      schema.tablesOnEveryHost.add(view.name);
    }

    return schema;
  }

  public answer(query: string): Array<JSONObject> {
    if (query.startsWith("SELECT uniqExact(host_name, port) AS hosts")) {
      return [{ hosts: String(this.hosts), isLocal: this.isLocal ? 1 : 0 }];
    }

    if (
      query === "SELECT name FROM system.tables WHERE database = 'oneuptime'" ||
      query.startsWith("SELECT name FROM clusterAllReplicas(")
    ) {
      if (this.unreachableHost) {
        throw new Error(
          "Code: 279. DB::NetException: All connection tries failed.",
        );
      }

      return FakeClusterSchema.named(this.tablesOnEveryHost);
    }

    const view: RegExpMatchArray | null = query.match(
      /AND name = '(\w+)' AND engine = 'MaterializedView'/,
    );

    if (view) {
      const stored: string | undefined = this.views.get(view[1]!);

      if (!stored) {
        return [];
      }

      return query.startsWith("SELECT create_table_query")
        ? [{ create_table_query: stored }]
        : [{ name: view[1]! }];
    }

    if (query.startsWith("SELECT name, type, compression_codec")) {
      return this.localColumns;
    }

    if (query.startsWith("SELECT name, type FROM system.columns")) {
      return (
        query.endsWith("table = 'SpanProjectionTestLocal'")
          ? this.localColumns
          : this.distributedColumns
      ).map((column: JSONObject): JSONObject => {
        return { name: column["name"], type: column["type"] };
      });
    }

    if (query.includes("system.data_skipping_indices")) {
      return FakeClusterSchema.named(this.skipIndexes);
    }

    if (query.includes("system.projections")) {
      if (!this.listsProjections) {
        throw new Error(NO_SYSTEM_PROJECTIONS);
      }

      return FakeClusterSchema.named(this.projections);
    }

    if (query === DEFINITION_QUERY) {
      return this.tablesOnEveryHost.has("SpanProjectionTestLocal")
        ? [{ create_table_query: this.localDefinition() }]
        : [];
    }

    if (
      query.startsWith("SELECT engine") &&
      query.includes("name = 'SpanProjectionTest'") &&
      this.distributedColumns.length > 0
    ) {
      return query.startsWith("SELECT engine_full")
        ? [
            {
              engine_full:
                "Distributed('oneuptime', 'oneuptime', 'SpanProjectionTestLocal', cityHash64(projectId))",
            },
          ]
        : [{ engine: "Distributed" }];
    }

    return [];
  }

  /*
   * A CREATE TABLE makes the local table GrownProjectionTestModel declares,
   * or the Distributed table in front of it, on every host that lacks it.
   */
  public apply(command: string): void {
    const added: RegExpMatchArray | null = command.match(
      /ADD (COLUMN|INDEX|PROJECTION) IF NOT EXISTS `?(\w+)`?/,
    );
    const view: RegExpMatchArray | null = command.match(
      /CREATE MATERIALIZED VIEW (?:IF NOT EXISTS )?(\w+)/,
    );

    if (
      command.includes("CREATE TABLE IF NOT EXISTS") &&
      command.includes("ENGINE = Distributed")
    ) {
      if (this.distributedColumns.length === 0) {
        this.distributedColumns = [...this.localColumns];
      }
      this.tablesOnEveryHost.add("SpanProjectionTest");
    } else if (command.includes("CREATE TABLE IF NOT EXISTS")) {
      if (this.localColumns.length === 0) {
        this.makeLocalTable(this.widest);
      }
      this.tablesOnEveryHost.add("SpanProjectionTestLocal");
    } else if (added?.[1] === "COLUMN") {
      this.localColumns.push(this.columnOf(added[2]!));
    } else if (added?.[1] === "INDEX") {
      this.skipIndexes.add(added[2]!);
    } else if (added?.[1] === "PROJECTION") {
      this.projections.add(added[2]!);
    } else if (command.includes("CREATE OR REPLACE TABLE")) {
      this.distributedColumns = [...this.localColumns];
      this.tablesOnEveryHost.add("SpanProjectionTest");
    } else if (view) {
      if (!this.views.has(view[1]!)) {
        this.views.set(view[1]!, command);
      }
      this.tablesOnEveryHost.add(view[1]!);
    }
  }

  // The local table, as CREATE TABLE IF NOT EXISTS makes it from a model.
  private makeLocalTable(model: AnalyticsBaseModel): void {
    this.localColumns = model.tableColumns.map(
      (column: AnalyticsTableColumn): JSONObject => {
        return this.columnOf(column.key);
      },
    );

    for (const column of model.tableColumns) {
      if (column.skipIndex) {
        this.skipIndexes.add(column.skipIndex.name);
      }
    }

    for (const projection of model.projections || []) {
      this.projections.add(projection.name);
    }

    this.tablesOnEveryHost.add("SpanProjectionTestLocal");
  }

  /*
   * The local table's definition, as system.tables' create_table_query
   * writes it: its columns, skip indexes and projections.
   */
  private localDefinition(): string {
    const elements: Array<string> = [
      ...this.localColumns.map((column: JSONObject): string => {
        return `\`${column["name"]}\` ${column["type"]}`;
      }),
      ...Array.from(this.skipIndexes).map((name: string): string => {
        return `INDEX ${name} traceId TYPE bloom_filter(0.01) GRANULARITY 1`;
      }),
      ...Array.from(this.projections).map((name: string): string => {
        return `PROJECTION ${name} (SELECT * ORDER BY projectId)`;
      }),
    ];

    return `CREATE TABLE oneuptime.SpanProjectionTestLocal (${elements.join(", ")}) ENGINE = MergeTree PARTITION BY toYYYYMMDD(createdAt) PRIMARY KEY projectId ORDER BY projectId SETTINGS index_granularity = 8192`;
  }

  private columnOf(key: string): JSONObject {
    const column: AnalyticsTableColumn = this.widest.tableColumns.find(
      (candidate: AnalyticsTableColumn): boolean => {
        return candidate.key === key;
      },
    )!;

    return {
      name: key,
      type: this.generator.toFullColumnType(column).query.trim(),
      compression_codec: column.codec
        ? `CODEC(${StatementGenerator.buildCodecString(column.codec)})`
        : "",
    };
  }

  private static named(names: Iterable<string>): Array<JSONObject> {
    return Array.from(names).map((name: string): JSONObject => {
      return { name };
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

// A statement as ClickHouse runs it: each {name:Type} placeholder replaced by its value.
function withParameters(
  query: string,
  parameters?: Record<string, unknown> | undefined,
): string {
  return query.replace(
    /\{(\w+):[^{}]+\}/g,
    (placeholder: string, name: string): string => {
      return parameters && name in parameters
        ? String(parameters[name])
        : placeholder;
    },
  );
}

function createSplitReplicaService<
  TModel extends AnalyticsBaseModel = ProjectionTestModel,
>(data: {
  migrationConnected: boolean;
  modelType?: { new (): TModel } | undefined;
  onPrimaryQuery?: (query: string) => Array<JSONObject>;
  onReplicaQuery?: (query: string) => Array<JSONObject>;
  // Each statement sent to the primary, as ClickHouse runs it.
  onPrimaryCommand?: (command: string) => void;
  /*
   * Whether the server has system.projections, as boot asks it
   * (LISTS_PROJECTIONS_QUERY): ClickHouse 24.10 and later have it, 24.8
   * has not. It has, unless this says otherwise.
   */
  listsProjections?: boolean | undefined;
}): {
  service: AnalyticsDatabaseService<TModel>;
  replicaQueries: Array<string>;
  primaryQueries: Array<string>;
  primaryCommands: Array<string>;
} {
  const replicaQueries: Array<string> = [];
  const primaryQueries: Array<string> = [];
  const primaryCommands: Array<string> = [];

  const listing: Array<JSONObject> = [
    { found: data.listsProjections === false ? "0" : "1" },
  ];

  const replicaClient: ClickhouseClient = {
    query: jest.fn(async (params: QueryMockParams) => {
      replicaQueries.push(params.query);
      if (params.query === LISTS_PROJECTIONS_QUERY) {
        return makeResultSet(listing);
      }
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
      if (params.query === LISTS_PROJECTIONS_QUERY) {
        return makeResultSet(listing);
      }
      const rows: Array<JSONObject> = data.onPrimaryQuery
        ? data.onPrimaryQuery(params.query)
        : [];
      return makeResultSet(rows);
    }),
    command: jest.fn(
      async (
        params: QueryMockParams & {
          query_params?: Record<string, unknown> | undefined;
        },
      ) => {
        const command: string = withParameters(
          params.query,
          params.query_params,
        );
        primaryCommands.push(command);
        data.onPrimaryCommand?.(command);
        return { query_id: "primary-cmd" };
      },
    ),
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

  const service: AnalyticsDatabaseService<TModel> =
    new AnalyticsDatabaseService<TModel>({
      modelType:
        data.modelType ||
        (ProjectionTestModel as unknown as { new (): TModel }),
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

      expect(primaryQueries).toHaveLength(2);
      expect(primaryQueries[0]).toBe(LISTS_PROJECTIONS_QUERY);
      expect(primaryQueries[1]).toContain("system.projections");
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

  /*
   * Boot only adds projections, so one a release renamed stays on the table
   * beside its replacement, and ClickHouse builds both on every insert and
   * merge (#12223: the log and span minute histograms renamed to _v2). Boot
   * now names every projection a table has that its model does not
   * declare, with the statement that drops it - and drops nothing itself.
   */
  describe("projections the model does not declare (#12223)", () => {
    const PROJECTIONS_QUERY: string =
      "SELECT name FROM system.projections WHERE database = 'oneuptime' AND table = 'SpanProjectionTestLocal'";

    async function reconcile(
      service: AnalyticsDatabaseService<ProjectionTestModel>,
    ): Promise<void> {
      await (
        AnalyticsTableManagement as unknown as {
          reconcileProjections: (
            s: AnalyticsDatabaseService<AnalyticsBaseModel>,
          ) => Promise<void>;
        }
      ).reconcileProjections(
        service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
      );
    }

    function logged(level: "warn" | "error"): Array<string> {
      return jest
        .mocked(logger[level])
        .mock.calls.map((call: Array<unknown>): string => {
          const entry: unknown = call[0];

          return typeof entry === "string"
            ? entry
            : String((entry as { message?: unknown })?.message);
        });
    }

    function undeclaredWarning(name: string, onCluster: string): string {
      return `Projection ${name} on SpanProjectionTestLocal is not declared by the model of SpanProjectionTest, yet ClickHouse still builds it on every insert and merge. If no data migration drops it, drop it with: ALTER TABLE \`oneuptime\`.\`SpanProjectionTestLocal\`${onCluster} DROP PROJECTION \`${name}\``;
    }

    test("warns about a projection the table has and the model does not declare, with the statement that drops it, and drops nothing", async () => {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = "analytics-prod";
      const { service, primaryCommands, primaryQueries, replicaQueries } =
        createSplitReplicaService({
          migrationConnected: true,
          onPrimaryQuery: (): Array<JSONObject> => {
            return [
              { name: "prj_by_trace_id" },
              { name: "prj_by_trace_id_old" },
            ];
          },
        });

      await reconcile(service);

      expect(primaryCommands).toEqual([]);
      expect(primaryQueries).toEqual([
        LISTS_PROJECTIONS_QUERY,
        PROJECTIONS_QUERY,
      ]);
      expect(replicaQueries).toEqual([]);
      expect(logged("warn")).toEqual([
        undeclaredWarning(
          "prj_by_trace_id_old",
          " ON CLUSTER 'analytics-prod'",
        ),
      ]);
    });

    test("adds the declared projection the table lacks, and still names the one it should not have", async () => {
      const { service, primaryCommands, primaryQueries } =
        createSplitReplicaService({
          migrationConnected: true,
          onPrimaryQuery: (): Array<JSONObject> => {
            return [{ name: "prj_by_trace_id_old" }];
          },
        });

      await reconcile(service);

      expect(primaryQueries).toEqual([
        LISTS_PROJECTIONS_QUERY,
        PROJECTIONS_QUERY,
      ]);
      expect(primaryCommands).toEqual([
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ON CLUSTER 'oneuptime' ADD PROJECTION IF NOT EXISTS `prj_by_trace_id` (SELECT * ORDER BY projectId, traceId)",
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ON CLUSTER 'oneuptime' MATERIALIZE PROJECTION `prj_by_trace_id` SETTINGS mutations_sync=0",
      ]);
      expect(logged("warn")).toEqual([
        undeclaredWarning("prj_by_trace_id_old", " ON CLUSTER 'oneuptime'"),
      ]);
    });

    test("says nothing about a table that has exactly the projections its model declares", async () => {
      const { service, primaryCommands } = createSplitReplicaService({
        migrationConnected: true,
        onPrimaryQuery: (): Array<JSONObject> => {
          return [{ name: "prj_by_trace_id" }];
        },
      });

      await reconcile(service);

      expect(primaryCommands).toEqual([]);
      expect(logged("warn")).toEqual([]);
    });

    test("checks a table whose model declares no projection too, naming each one it has in order, its name escaped", async () => {
      jest.spyOn(ClusterConfig, "onClusterClause").mockReturnValue("");
      const { service, primaryCommands, primaryQueries } =
        createSplitReplicaService({
          migrationConnected: true,
          onPrimaryQuery: (): Array<JSONObject> => {
            return [{ name: "proj_left_behind" }, { name: "proj_by`hand" }];
          },
        });
      service.model.projections = [];

      await reconcile(service);

      expect(primaryQueries).toEqual([
        LISTS_PROJECTIONS_QUERY,
        PROJECTIONS_QUERY,
      ]);
      expect(primaryCommands).toEqual([]);
      expect(logged("warn")).toEqual([
        "Projection proj_by`hand on SpanProjectionTestLocal is not declared by the model of SpanProjectionTest, yet ClickHouse still builds it on every insert and merge. If no data migration drops it, drop it with: ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` DROP PROJECTION `proj_by``hand`",
        undeclaredWarning("proj_left_behind", ""),
      ]);
    });

    test("reads the table's projections once, however many the model declares", async () => {
      const { service, primaryCommands, primaryQueries } =
        createSplitReplicaService({
          migrationConnected: true,
          onPrimaryQuery: (): Array<JSONObject> => {
            return [{ name: "prj_a" }];
          },
        });
      service.model.projections = [
        { name: "prj_a", query: "SELECT * ORDER BY traceId" },
        { name: "prj_b", query: "SELECT * ORDER BY projectId, traceId" },
        {
          name: "prj_c",
          query: "SELECT projectId, count() AS cnt GROUP BY projectId",
        },
      ];

      await reconcile(service);

      expect(primaryQueries).toEqual([
        LISTS_PROJECTIONS_QUERY,
        PROJECTIONS_QUERY,
      ]);
      expect(
        primaryCommands.map((command: string): string => {
          const match: RegExpMatchArray | null = command.match(
            /(ADD|MATERIALIZE) PROJECTION (?:IF NOT EXISTS )?`(\w+)`/,
          );

          return match ? `${match[1]} ${match[2]}` : command;
        }),
      ).toEqual([
        "ADD prj_b",
        "MATERIALIZE prj_b",
        "ADD prj_c",
        "MATERIALIZE prj_c",
      ]);
      expect(logged("warn")).toEqual([]);
    });

    test("a table whose projections cannot be read is logged and skipped: no DDL, no warning, and startup goes on", async () => {
      const { service, primaryCommands } = createSplitReplicaService({
        migrationConnected: true,
        onPrimaryQuery: (): Array<JSONObject> => {
          throw new Error("Code: 159. Timeout exceeded");
        },
      });

      await expect(reconcile(service)).resolves.toBeUndefined();

      expect(primaryCommands).toEqual([]);
      expect(logged("warn")).toEqual([]);
      expect(logged("error")).toContain(
        "Failed to read the projections of SpanProjectionTest - skipping projection reconciliation.",
      );
    });

    /*
     * ClickHouse 24.8 has no system.projections. Boot asked it anyway, so on
     * every start it logged an error for every table and skipped the
     * table's projections: none added, none named (#12666). There it reads
     * them from the table's definition, as the data migrations do.
     */
    test("on a server without system.projections, as ClickHouse 24.8: reads the projections from the table's definition, adds the declared one it lacks and names the one it should not have", async () => {
      const { service, primaryCommands, primaryQueries } =
        createSplitReplicaService({
          migrationConnected: true,
          listsProjections: false,
          onPrimaryQuery: (query: string): Array<JSONObject> => {
            if (query.includes("system.projections")) {
              throw new Error(NO_SYSTEM_PROJECTIONS);
            }

            return query === DEFINITION_QUERY
              ? [
                  {
                    create_table_query:
                      "CREATE TABLE oneuptime.SpanProjectionTestLocal (`projectId` String, `traceId` String COMMENT 'not a PROJECTION prj_in_a_comment (SELECT 1)', INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1, PROJECTION prj_by_trace_id_old (SELECT * ORDER BY traceId)) ENGINE = MergeTree PARTITION BY toYYYYMMDD(createdAt) PRIMARY KEY projectId ORDER BY projectId",
                  },
                ]
              : [];
          },
        });

      await reconcile(service);

      expect(primaryQueries).toEqual([
        LISTS_PROJECTIONS_QUERY,
        DEFINITION_QUERY,
      ]);
      expect(primaryCommands).toEqual([
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ON CLUSTER 'oneuptime' ADD PROJECTION IF NOT EXISTS `prj_by_trace_id` (SELECT * ORDER BY projectId, traceId)",
        "ALTER TABLE `oneuptime`.`SpanProjectionTestLocal` ON CLUSTER 'oneuptime' MATERIALIZE PROJECTION `prj_by_trace_id` SETTINGS mutations_sync=0",
      ]);
      expect(logged("warn")).toEqual([
        undeclaredWarning("prj_by_trace_id_old", " ON CLUSTER 'oneuptime'"),
      ]);
      expect(logged("error")).toEqual([]);
    });

    test("on a server without system.projections: a table whose definition has the projections its model declares gets nothing, and nothing is said", async () => {
      const { service, primaryCommands } = createSplitReplicaService({
        migrationConnected: true,
        listsProjections: false,
        onPrimaryQuery: (query: string): Array<JSONObject> => {
          if (query.includes("system.projections")) {
            throw new Error(NO_SYSTEM_PROJECTIONS);
          }

          return query === DEFINITION_QUERY
            ? [
                {
                  create_table_query:
                    "CREATE TABLE oneuptime.SpanProjectionTestLocal (`projectId` String, `traceId` String, PROJECTION prj_by_trace_id (SELECT * ORDER BY projectId, traceId)) ENGINE = MergeTree ORDER BY projectId",
                },
              ]
            : [];
        },
      });

      await reconcile(service);

      expect(primaryCommands).toEqual([]);
      expect(logged("warn")).toEqual([]);
      expect(logged("error")).toEqual([]);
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
      expect(replicaQueries).toHaveLength(2);
      expect(replicaQueries[0]).toBe(LISTS_PROJECTIONS_QUERY);
    });
  });

  /*
   * Boot sent CREATE TABLE IF NOT EXISTS ... ON CLUSTER for every analytics
   * table on every start, though once a table exists it does nothing on any
   * host: each still went through the Keeper DDL queue and waited for every
   * host's DDLWorker. On a compose install of 18.3.0 the 34 of them took 5.5
   * of the 6.9 seconds the schema sync added to every restart (#12138).
   * Boot now reads once which tables every host of the cluster has, and
   * sends the CREATE only for a table some host lacks. The rest of the sync
   * reads as before and adds what a model added since, so a boot of an
   * unchanged schema sends no DDL at all.
   */
  describe("a boot of a schema that has not changed (#12138)", () => {
    const HOSTS_QUERY: string =
      "SELECT uniqExact(host_name, port) AS hosts, max(is_local) AS isLocal FROM system.clusters WHERE cluster = 'oneuptime'";
    const TABLES_OF_THIS_HOST_QUERY: string =
      "SELECT name FROM system.tables WHERE database = 'oneuptime'";
    const TABLES_ON_EVERY_ONE_OF_TWO_HOSTS_QUERY: string =
      "SELECT name FROM clusterAllReplicas('oneuptime', system.tables) WHERE database = 'oneuptime' GROUP BY name HAVING count() >= 2";
    const CREATE_LOCAL_TABLE: string =
      "CREATE TABLE IF NOT EXISTS oneuptime.SpanProjectionTestLocal";

    // The service boot syncs, against a cluster that holds schema.
    function serviceOn(schema: FakeClusterSchema): {
      service: AnalyticsDatabaseService<AnalyticsBaseModel>;
      primaryQueries: Array<string>;
      primaryCommands: Array<string>;
    } {
      const { service, primaryQueries, primaryCommands } =
        createSplitReplicaService<GrownProjectionTestModel>({
          migrationConnected: true,
          modelType: GrownProjectionTestModel,
          onPrimaryQuery: (query: string): Array<JSONObject> => {
            return schema.answer(query);
          },
          onPrimaryCommand: (command: string): void => {
            schema.apply(command);
          },
          listsProjections: schema.listsProjections,
        });

      return {
        service:
          service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
        primaryQueries,
        primaryCommands,
      };
    }

    async function boot(
      services: Array<AnalyticsDatabaseService<AnalyticsBaseModel>>,
    ): Promise<void> {
      await AnalyticsTableManagement.createTables(services);
      await AnalyticsTableManagement.createMaterializedViews(services);
    }

    // Each statement, as what it does and to what.
    function statements(commands: Array<string>): Array<string> {
      return commands.map((command: string): string => {
        const text: string = command.replace(/\s+/g, " ").trim();
        const what: RegExpMatchArray | null = text.match(
          /(CREATE TABLE IF NOT EXISTS \S+|CREATE OR REPLACE TABLE \S+|CREATE MATERIALIZED VIEW (?:IF NOT EXISTS )?\S+|ADD (?:COLUMN|INDEX|PROJECTION) IF NOT EXISTS `?\w+|MATERIALIZE PROJECTION `?\w+)/,
        );

        return what ? what[1]!.replace(/`/g, "") : text;
      });
    }

    function logged(level: "info" | "warn" | "error"): Array<string> {
      return jest
        .mocked(logger[level])
        .mock.calls.map((call: Array<unknown>): string => {
          const entry: unknown = call[0];

          return typeof entry === "string"
            ? entry
            : String((entry as { message?: unknown })?.message);
        });
    }

    test("an unchanged schema on a cluster of one host: no DDL at all, its tables read from this host once for the tables and once for the views, and nothing to report", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      const { service, primaryQueries, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(primaryCommands).toEqual([]);
      expect(primaryQueries.slice(0, 2)).toEqual([
        HOSTS_QUERY,
        TABLES_OF_THIS_HOST_QUERY,
      ]);
      expect(
        primaryQueries.filter((query: string): boolean => {
          return query === HOSTS_QUERY || query === TABLES_OF_THIS_HOST_QUERY;
        }),
      ).toEqual([
        HOSTS_QUERY,
        TABLES_OF_THIS_HOST_QUERY,
        HOSTS_QUERY,
        TABLES_OF_THIS_HOST_QUERY,
      ]);
      expect(logged("warn")).toEqual([]);
      expect(logged("error")).toEqual([]);
    });

    test("an unchanged schema on a cluster of two hosts: no DDL, every host's tables read through clusterAllReplicas, a table counting once per host that has it", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.hosts = 2;
      const { service, primaryQueries, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(primaryCommands).toEqual([]);
      expect(primaryQueries.slice(0, 2)).toEqual([
        HOSTS_QUERY,
        TABLES_ON_EVERY_ONE_OF_TWO_HOSTS_QUERY,
      ]);
      expect(logged("warn")).toEqual([]);
    });

    test("a model change reconciles on the next boot: the column, skip index, projection and materialized view it added go out ON CLUSTER, the Distributed table is re-made to show the column, the table is not created again, and the boot after sends nothing", async () => {
      // Made by the release before: no serviceId, its index, its projection or the view.
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new ProjectionTestModel(),
      );
      const { service, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(statements(primaryCommands)).toEqual([
        "ADD COLUMN IF NOT EXISTS serviceId",
        "ADD INDEX IF NOT EXISTS idx_service_id",
        "ADD PROJECTION IF NOT EXISTS prj_by_service_id",
        "MATERIALIZE PROJECTION prj_by_service_id",
        "CREATE OR REPLACE TABLE oneuptime.SpanProjectionTest",
        "CREATE MATERIALIZED VIEW IF NOT EXISTS SpanProjectionTestFromSource_mv",
      ]);
      for (const command of primaryCommands) {
        expect(command).toContain(" ON CLUSTER 'oneuptime'");
      }

      primaryCommands.length = 0;
      await boot([service]);

      expect(primaryCommands).toEqual([]);
    });

    test("on ClickHouse 24.8, which has no system.projections: an unchanged schema gets no DDL and nothing is reported, and a model change adds its projection once (#12666)", async () => {
      const unchanged: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      unchanged.listsProjections = false;
      const first: {
        service: AnalyticsDatabaseService<AnalyticsBaseModel>;
        primaryCommands: Array<string>;
      } = serviceOn(unchanged);

      await boot([first.service]);

      expect(first.primaryCommands).toEqual([]);
      expect(logged("warn")).toEqual([]);
      expect(logged("error")).toEqual([]);

      // Made by the release before: no serviceId, its index, its projection or the view.
      const grown: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new ProjectionTestModel(),
      );
      grown.listsProjections = false;
      const second: {
        service: AnalyticsDatabaseService<AnalyticsBaseModel>;
        primaryCommands: Array<string>;
      } = serviceOn(grown);

      await boot([second.service]);

      expect(statements(second.primaryCommands)).toEqual([
        "ADD COLUMN IF NOT EXISTS serviceId",
        "ADD INDEX IF NOT EXISTS idx_service_id",
        "ADD PROJECTION IF NOT EXISTS prj_by_service_id",
        "MATERIALIZE PROJECTION prj_by_service_id",
        "CREATE OR REPLACE TABLE oneuptime.SpanProjectionTest",
        "CREATE MATERIALIZED VIEW IF NOT EXISTS SpanProjectionTestFromSource_mv",
      ]);

      second.primaryCommands.length = 0;
      await boot([second.service]);

      expect(second.primaryCommands).toEqual([]);
      expect(logged("error")).toEqual([]);
    });

    test("a table some host lacks, as a host new to the cluster does: its CREATE TABLE IF NOT EXISTS goes out ON CLUSTER, and nothing else", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.hosts = 2;
      schema.tablesOnEveryHost.delete("SpanProjectionTestLocal");
      const { service, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(statements(primaryCommands)).toEqual([CREATE_LOCAL_TABLE]);
      expect(primaryCommands[0]).toContain(" ON CLUSTER 'oneuptime'");
    });

    /*
     * Until #12657 boot looked for the Distributed table and the views on
     * this host only: a host that lacked them while this one had them -
     * a host new to the cluster, or one that lost them - never got them.
     */
    test("a Distributed table some host lacks while this host has it as the model wants, as a host new to the cluster does: CREATE TABLE IF NOT EXISTS ... ON CLUSTER makes it there and replaces no host's copy, and the boot after sends nothing (#12657)", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.hosts = 2;
      schema.tablesOnEveryHost.delete("SpanProjectionTest");
      const { service, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(primaryCommands).toEqual([
        "CREATE TABLE IF NOT EXISTS oneuptime.SpanProjectionTest ON CLUSTER 'oneuptime' AS oneuptime.SpanProjectionTestLocal ENGINE = Distributed('oneuptime', oneuptime, SpanProjectionTestLocal, cityHash64(projectId))",
      ]);
      expect(logged("info")).toContain(
        "Distributed table SpanProjectionTest is missing on some host of the cluster - creating it there.",
      );

      primaryCommands.length = 0;
      await boot([service]);

      expect(primaryCommands).toEqual([]);
    });

    test("a view some host lacks while this host has it as the model defines it: the model's CREATE MATERIALIZED VIEW IF NOT EXISTS ... ON CLUSTER makes it there, which does nothing on the hosts that have it, and the boot after sends nothing (#12657)", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.hosts = 2;
      schema.tablesOnEveryHost.delete("SpanProjectionTestFromSource_mv");
      const { service, primaryQueries, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(primaryCommands).toEqual([
        "CREATE MATERIALIZED VIEW IF NOT EXISTS SpanProjectionTestFromSource_mv ON CLUSTER 'oneuptime' TO SpanProjectionTestLocal AS SELECT projectId, traceId, serviceId FROM SpanProjectionTestSourceLocal",
      ]);
      expect(logged("info")).toContain(
        "Materialized view SpanProjectionTestFromSource_mv is missing on some host of the cluster - creating it there.",
      );
      // Read for the tables, then again for the views.
      expect(
        primaryQueries.filter((query: string): boolean => {
          return (
            query === HOSTS_QUERY ||
            query === TABLES_ON_EVERY_ONE_OF_TWO_HOSTS_QUERY
          );
        }),
      ).toEqual([
        HOSTS_QUERY,
        TABLES_ON_EVERY_ONE_OF_TWO_HOSTS_QUERY,
        HOSTS_QUERY,
        TABLES_ON_EVERY_ONE_OF_TWO_HOSTS_QUERY,
      ]);

      primaryCommands.length = 0;
      await boot([service]);

      expect(primaryCommands).toEqual([]);
    });

    test("a host that lacks the local table, the Distributed table in front of it and the view, as a host new to the cluster does: each goes out IF NOT EXISTS ... ON CLUSTER, in the order the host needs them, and nothing is replaced (#12657)", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.hosts = 2;
      for (const name of [
        "SpanProjectionTestLocal",
        "SpanProjectionTest",
        "SpanProjectionTestFromSource_mv",
      ]) {
        schema.tablesOnEveryHost.delete(name);
      }
      const { service, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(statements(primaryCommands)).toEqual([
        CREATE_LOCAL_TABLE,
        "CREATE TABLE IF NOT EXISTS oneuptime.SpanProjectionTest",
        "CREATE MATERIALIZED VIEW IF NOT EXISTS SpanProjectionTestFromSource_mv",
      ]);
      for (const command of primaryCommands) {
        expect(command).toContain(" ON CLUSTER 'oneuptime'");
        expect(command).not.toContain("CREATE OR REPLACE");
      }
    });

    test("which tables every host has is read for the views once a boot, whatever the number of views, and only for a view this host has (#12657)", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      const first: ReturnType<typeof serviceOn> = serviceOn(schema);
      const second: ReturnType<typeof serviceOn> = serviceOn(schema);

      await AnalyticsTableManagement.createMaterializedViews([
        first.service,
        second.service,
      ]);

      const reads: Array<string> = [
        ...first.primaryQueries,
        ...second.primaryQueries,
      ];
      expect(
        reads.filter((query: string): boolean => {
          return query === HOSTS_QUERY || query === TABLES_OF_THIS_HOST_QUERY;
        }),
      ).toEqual([HOSTS_QUERY, TABLES_OF_THIS_HOST_QUERY]);
      expect([...first.primaryCommands, ...second.primaryCommands]).toEqual([]);

      // A model without a view, and a view this host lacks: nothing to read.
      const withoutView: ReturnType<typeof createSplitReplicaService> =
        createSplitReplicaService({ migrationConnected: true });
      const fresh: ReturnType<typeof serviceOn> = serviceOn(
        new FakeClusterSchema(),
      );

      await AnalyticsTableManagement.createMaterializedViews([
        withoutView.service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
        fresh.service,
      ]);

      expect(withoutView.primaryQueries).toEqual([]);
      expect(fresh.primaryQueries).not.toContain(HOSTS_QUERY);
      expect(statements(fresh.primaryCommands)).toEqual([
        "CREATE MATERIALIZED VIEW IF NOT EXISTS SpanProjectionTestFromSource_mv",
      ]);
    });

    test("a fresh install creates the table, the Distributed table in front of it and the view, as before", async () => {
      const { service, primaryQueries, primaryCommands } = serviceOn(
        new FakeClusterSchema(),
      );

      await boot([service]);

      expect(primaryQueries.slice(0, 2)).toEqual([
        HOSTS_QUERY,
        TABLES_OF_THIS_HOST_QUERY,
      ]);
      expect(statements(primaryCommands)).toEqual([
        CREATE_LOCAL_TABLE,
        "CREATE OR REPLACE TABLE oneuptime.SpanProjectionTest",
        "CREATE MATERIALIZED VIEW IF NOT EXISTS SpanProjectionTestFromSource_mv",
      ]);
    });

    test("when every host's tables cannot be read - a host that cannot be reached - the CREATE goes out for every table, as before; the Distributed table and the view this host has are left as they are; and a warning for each read says what is done instead", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.hosts = 2;
      schema.unreachableHost = true;
      const { service, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(statements(primaryCommands)).toEqual([CREATE_LOCAL_TABLE]);
      expect(logged("warn")).toEqual([
        "Could not read which tables every host of ClickHouse cluster oneuptime has - issuing CREATE TABLE IF NOT EXISTS ... ON CLUSTER for every analytics table, as on a first start.",
        "Could not read which tables every host of ClickHouse cluster oneuptime has - creating only the materialized views this host lacks.",
      ]);
    });

    test("a cluster this server does not define: the CREATE goes out for every table, to report it as before", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.hosts = 0;
      schema.isLocal = false;
      const { service, primaryQueries, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(primaryQueries[0]).toBe(HOSTS_QUERY);
      expect(primaryQueries).not.toContain(TABLES_OF_THIS_HOST_QUERY);
      expect(statements(primaryCommands)).toEqual([CREATE_LOCAL_TABLE]);
      expect(logged("warn")).toEqual([]);
    });

    test("a cluster of one host that is not this server: its tables are read from it, not from this server's own", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      schema.isLocal = false;
      const { service, primaryQueries, primaryCommands } = serviceOn(schema);

      await boot([service]);

      expect(primaryQueries.slice(0, 2)).toEqual([
        HOSTS_QUERY,
        "SELECT name FROM clusterAllReplicas('oneuptime', system.tables) WHERE database = 'oneuptime' GROUP BY name HAVING count() >= 1",
      ]);
      expect(primaryCommands).toEqual([]);
    });

    test("reads which tables every host has once a boot, whatever the number of tables", async () => {
      const schema: FakeClusterSchema = FakeClusterSchema.madeFrom(
        new GrownProjectionTestModel(),
      );
      const first: ReturnType<typeof serviceOn> = serviceOn(schema);
      const second: ReturnType<typeof serviceOn> = serviceOn(schema);

      await AnalyticsTableManagement.createTables([
        first.service,
        second.service,
      ]);

      const reads: Array<string> = [
        ...first.primaryQueries,
        ...second.primaryQueries,
      ];
      expect(
        reads.filter((query: string): boolean => {
          return query === HOSTS_QUERY;
        }),
      ).toHaveLength(1);
      expect(
        reads.filter((query: string): boolean => {
          return query === TABLES_OF_THIS_HOST_QUERY;
        }),
      ).toHaveLength(1);
      expect([...first.primaryCommands, ...second.primaryCommands]).toEqual([]);
    });

    test("the cluster's name and the database are quoted as strings in both reads", async () => {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = "it's";
      const { service, primaryQueries } = createSplitReplicaService({
        migrationConnected: true,
        onPrimaryQuery: (query: string): Array<JSONObject> => {
          return query.startsWith("SELECT uniqExact(host_name, port) AS hosts")
            ? [{ hosts: "3", isLocal: 1 }]
            : [];
        },
      });

      await AnalyticsTableManagement.getTablesOnEveryHost(
        service as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>,
      );

      expect(primaryQueries).toEqual([
        "SELECT uniqExact(host_name, port) AS hosts, max(is_local) AS isLocal FROM system.clusters WHERE cluster = 'it''s'",
        "SELECT name FROM clusterAllReplicas('it''s', system.tables) WHERE database = 'oneuptime' GROUP BY name HAVING count() >= 3",
      ]);
    });
  });

  /*
   * Boot sends a view's own CREATE, ON CLUSTER, to a host that lacks it
   * while this one has it (#12657), and looks for it on every host by the
   * name its model gives it. So the CREATE has to do nothing on the hosts
   * that have the view, and has to name it as the model does.
   */
  test("every view boot creates is created IF NOT EXISTS, ON CLUSTER, under the name its model gives it (#12657)", () => {
    const views: Array<{ table: string; view: MaterializedView }> =
      AnalyticsServices.flatMap(
        (
          service: AnalyticsDatabaseService<AnalyticsBaseModel>,
        ): Array<{ table: string; view: MaterializedView }> => {
          return (service.model.materializedViews || []).map(
            (
              view: MaterializedView,
            ): { table: string; view: MaterializedView } => {
              return { table: service.model.tableName, view };
            },
          );
        },
      );

    expect(views.length).toBeGreaterThan(0);
    expect(
      views
        .filter(({ view }: { view: MaterializedView }): boolean => {
          const created: RegExpMatchArray | null =
            ClusterConfig.applyClusterToMaterializedViewQuery(view.query).match(
              CREATED_IF_NOT_EXISTS_ON_CLUSTER,
            );

          return created?.[1] !== view.name;
        })
        .map(({ table, view }: { table: string; view: MaterializedView }) => {
          return `${table}: ${view.name}`;
        }),
    ).toEqual([]);
  });
});
