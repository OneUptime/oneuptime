import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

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
import AnalyticsModels from "Common/Models/AnalyticsModels/Index";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import {
  ATTRIBUTE_MAP_KEYS_INDEX_NAME,
  attributeMapKeysSkipIndex,
} from "Common/Types/AnalyticsDatabase/AttributeMapKeysIndex";
import { ATTRIBUTE_VALUES_INDEX_NAME } from "Common/Types/AnalyticsDatabase/AttributeValueIndex";
import AnalyticsTableColumn, {
  SkipIndex,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import DataMigrations from "../../../FeatureSet/Workers/DataMigrations/Index";
import MaterializeAttributeMapKeysIndex, {
  ATTRIBUTE_MAP_KEYS_INDEX_MODELS,
} from "../../../FeatureSet/Workers/DataMigrations/MaterializeAttributeMapKeysIndex";
import { MaterializeInBackgroundOptions } from "../../../FeatureSet/Workers/DataMigrations/MaterializeAttributeValuesIndex";

/*
 * MaterializeAttributeMapKeysIndex (#12623, step 1): for each of the log,
 * span, metric and exception tables, the model's idx_attribute_map_keys
 * definition if it is missing, then its build over the parts already on
 * disk, queued in the background. Whether ClickHouse builds it and prunes by
 * it is MaterializeAttributeMapKeysIndexClickhouse.
 */

type MockFunction = ReturnType<typeof jest.fn>;

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";
const TABLES: Array<string> = [
  "LogItemV3",
  "SpanItemV3",
  "MetricItemV3",
  "ExceptionItemV3",
];

const metricService: { execute: MockFunction } = MetricService as unknown as {
  execute: MockFunction;
};
const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

let sent: Array<{ statement: string; options: unknown }>;
let missingTables: Set<string>;
let failing: Map<string, Error>;
let savedClusterName: string | undefined;

function declaresIndex(model: AnalyticsBaseModel): boolean {
  return model.tableColumns.some((column: AnalyticsTableColumn): boolean => {
    return column.getSkipIndexes().some((index: SkipIndex): boolean => {
      return index.name === ATTRIBUTE_MAP_KEYS_INDEX_NAME;
    });
  });
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];
  sent = [];
  missingTables = new Set<string>();
  failing = new Map<string, Error>();

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(
    async (statement: unknown, options: unknown): Promise<void> => {
      sent.push({ statement: statement as string, options });

      for (const [fragment, error] of failing.entries()) {
        if ((statement as string).includes(fragment)) {
          throw error;
        }
      }
    },
  );
  migrationUtil.tableExists.mockReset();
  migrationUtil.tableExists.mockImplementation(
    async (table: unknown): Promise<boolean> => {
      return !missingTables.has(table as string);
    },
  );

  jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "error").mockImplementation(() => {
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

describe("MaterializeAttributeMapKeysIndex", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name, run on the clustered schema", () => {
      const migration: MaterializeAttributeMapKeysIndex =
        new MaterializeAttributeMapKeysIndex();

      expect(migration).toBeInstanceOf(DataMigrationBase);
      expect(migration.name).toBe("MaterializeAttributeMapKeysIndex");
      expect(migration.runsInClusterMode()).toBe(true);
    });

    test("builds the index on exactly the tables whose models declare it: logs, spans, metrics and exceptions", () => {
      const declaring: Array<string> = AnalyticsModels.map(
        (modelType: { new (): AnalyticsBaseModel }): AnalyticsBaseModel => {
          return new modelType();
        },
      )
        .filter(declaresIndex)
        .map((model: AnalyticsBaseModel): string => {
          return model.tableName;
        })
        .sort();

      expect(declaring).toEqual([...TABLES].sort());
      expect(
        ATTRIBUTE_MAP_KEYS_INDEX_MODELS.map(
          (modelType: { new (): AnalyticsBaseModel }): string => {
            return new modelType().tableName;
          },
        ),
      ).toEqual(TABLES);
    });

    test("each model declares it on its attributes column, as the helper defines it", () => {
      for (const modelType of ATTRIBUTE_MAP_KEYS_INDEX_MODELS) {
        const indexed:
          | { column: AnalyticsTableColumn; index: SkipIndex }
          | undefined = MaterializeAttributeMapKeysIndex.getIndexedColumn(
          new modelType(),
        );

        expect(indexed?.column.key).toBe("attributes");
        expect(indexed?.index).toEqual(attributeMapKeysSkipIndex());
      }
    });

    test("the log and span tables keep their value index beside it", () => {
      for (const modelType of ATTRIBUTE_MAP_KEYS_INDEX_MODELS.slice(0, 2)) {
        const indexed:
          | { column: AnalyticsTableColumn; index: SkipIndex }
          | undefined = MaterializeAttributeMapKeysIndex.getIndexedColumn(
          new modelType(),
        );

        expect(
          indexed?.column.getSkipIndexes().map((index: SkipIndex): string => {
            return index.name;
          }),
        ).toEqual([ATTRIBUTE_VALUES_INDEX_NAME, ATTRIBUTE_MAP_KEYS_INDEX_NAME]);
      }
    });
  });

  describe("the statements", () => {
    test("add the definition if it is missing, then queue its build, table by table, on the local tables", async () => {
      await new MaterializeAttributeMapKeysIndex().migrate();

      expect(
        sent.map((each: { statement: string }): string => {
          return each.statement;
        }),
      ).toEqual(
        TABLES.flatMap((table: string): Array<string> => {
          const local: string = `${getStorageTableName(table)}${onClusterClause()}`;

          return [
            `ALTER TABLE ${local} ADD INDEX IF NOT EXISTS idx_attribute_map_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1`,
            `ALTER TABLE ${local} MATERIALIZE INDEX idx_attribute_map_keys`,
          ];
        }),
      );
    });

    test("add through the migration connection, and queue the build without waiting for it", async () => {
      await new MaterializeAttributeMapKeysIndex().migrate();

      for (const each of sent) {
        expect(each.options).toBe(
          each.statement.includes("MATERIALIZE")
            ? MaterializeInBackgroundOptions
            : MigrationExecuteOptions,
        );
      }
    });

    test("name the cluster from CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "oneuptime_cluster";

      await new MaterializeAttributeMapKeysIndex().migrate();

      expect(sent).toHaveLength(8);
      for (const each of sent) {
        expect(each.statement).toContain(" ON CLUSTER 'oneuptime_cluster' ");
      }
    });

    test("add and build the index and nothing else", async () => {
      await new MaterializeAttributeMapKeysIndex().migrate();

      for (const each of sent) {
        expect(each.statement).not.toMatch(
          /DROP|DELETE|CLEAR|MODIFY|UPDATE|attributeKeys/,
        );
      }
    });
  });

  describe("when something is missing or fails", () => {
    test("a table that does not exist yet is skipped: boot creates it with the index", async () => {
      missingTables.add(getStorageTableName("SpanItemV3"));

      await new MaterializeAttributeMapKeysIndex().migrate();

      expect(
        sent.some((each: { statement: string }): boolean => {
          return each.statement.includes(getStorageTableName("SpanItemV3"));
        }),
      ).toBe(false);
      expect(sent).toHaveLength(6);
    });

    test("every table is tried before the migration fails, naming the ones that failed", async () => {
      failing.set(
        `ALTER TABLE ${getStorageTableName("MetricItemV3")}${onClusterClause()} ADD INDEX`,
        new Error("Code: 341. Cannot add index"),
      );

      await expect(
        new MaterializeAttributeMapKeysIndex().migrate(),
      ).rejects.toThrow(
        `MaterializeAttributeMapKeysIndex: could not build idx_attribute_map_keys on ${getStorageTableName("MetricItemV3")}: Code: 341. Cannot add index`,
      );

      // The metric table's build is not queued over a missing definition.
      expect(
        sent.map((each: { statement: string }): string => {
          return each.statement;
        }),
      ).not.toContain(
        `ALTER TABLE ${getStorageTableName("MetricItemV3")}${onClusterClause()} MATERIALIZE INDEX idx_attribute_map_keys`,
      );
      expect(
        sent.map((each: { statement: string }): string => {
          return each.statement;
        }),
      ).toContain(
        `ALTER TABLE ${getStorageTableName("ExceptionItemV3")}${onClusterClause()} MATERIALIZE INDEX idx_attribute_map_keys`,
      );
    });
  });

  describe("running it again, rolling it back, and its place", () => {
    test("is safe to run again: the same statements", async () => {
      await new MaterializeAttributeMapKeysIndex().migrate();
      const first: Array<string> = sent.map(
        (each: { statement: string }): string => {
          return each.statement;
        },
      );
      sent = [];

      await new MaterializeAttributeMapKeysIndex().migrate();

      expect(
        sent.map((each: { statement: string }): string => {
          return each.statement;
        }),
      ).toEqual(first);
    });

    test("rollback sends nothing", async () => {
      await new MaterializeAttributeMapKeysIndex().rollback();

      expect(sent).toEqual([]);
    });

    test("is registered once, after the attribute value index's build", () => {
      const registered: Array<string> = DataMigrations.map(
        (migration: DataMigrationBase): string => {
          return migration.name;
        },
      );

      expect(
        registered.filter((name: string): boolean => {
          return name === "MaterializeAttributeMapKeysIndex";
        }),
      ).toHaveLength(1);
      expect(
        registered.indexOf("MaterializeAttributeMapKeysIndex"),
      ).toBeGreaterThan(registered.indexOf("MaterializeAttributeValuesIndex"));
    });
  });
});
