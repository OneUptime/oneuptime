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
 * attributeKeys (and the cost allocations' labelKeys) keep a map's keys a
 * second time, for the attribute filters' bloom filter. ClickHouse can fill
 * them from the map itself - DEFAULT mapKeys(<map>) - when a row leaves
 * them out, which lets writers stop sending every key twice (#12226). What
 * is pinned here:
 *
 *   - every model that keeps a map's keys declares that DEFAULT on the
 *     column, a non-Nullable Array(String), so a null in an insert that
 *     names its columns once is the DEFAULT too; and CREATE TABLE and ADD
 *     COLUMN carry it, before the codec;
 *   - the migration puts the DEFAULT on the local table and on the
 *     Distributed wrapper of every such table - whose default fills an
 *     INSERT that leaves the column out - with a metadata-only MODIFY, and
 *     adds a column that is missing with it;
 *   - it leaves a column that already has it alone, skips a table that does
 *     not exist, tries every table before failing and then names the one
 *     that failed;
 *   - it covers every model that keeps a map's keys, runs on the clustered
 *     schema rather than being baselined, rolls nothing back, and is
 *     registered once, before the two slots kept last.
 */

type MockService = {
  model: unknown;
  addColumnInDatabase: ReturnType<typeof jest.fn>;
  execute: ReturnType<typeof jest.fn>;
};

/*
 * Each table's service, with its real model: the migration reads the
 * columns from it and runs that table's statements through it.
 */
jest.mock("Common/Server/Services/LogService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/Log") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/SpanService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/Span") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/MetricService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/Metric") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/MutableMetricService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/MutableMetric") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/ExceptionInstanceService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/ExceptionInstance") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/ProfileService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/Profile") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/RumSessionService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/RumSession") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/SecurityEventService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/SecurityEvent") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/ChangeEventService", () => {
  const Model: new () => unknown = (
    jest.requireActual("Common/Models/AnalyticsModels/ChangeEvent") as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});
jest.mock("Common/Server/Services/KubernetesCostAllocationService", () => {
  const Model: new () => unknown = (
    jest.requireActual(
      "Common/Models/AnalyticsModels/KubernetesCostAllocation",
    ) as {
      default: new () => unknown;
    }
  ).default;
  return {
    __esModule: true,
    default: {
      model: new Model(),
      addColumnInDatabase: jest.fn(),
      execute: jest.fn(),
    },
  };
});

jest.mock(
  "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil",
  () => {
    return {
      __esModule: true,
      default: { tableExists: jest.fn(), getColumnDefault: jest.fn() },
    };
  },
);

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import KubernetesCostAllocation from "Common/Models/AnalyticsModels/KubernetesCostAllocation";
import Log from "Common/Models/AnalyticsModels/Log";
import ClickhouseDatabase from "Common/Server/Infrastructure/ClickhouseDatabase";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import KubernetesCostAllocationService from "Common/Server/Services/KubernetesCostAllocationService";
import LogService from "Common/Server/Services/LogService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import logger from "Common/Server/Utils/Logger";
import { mapKeysDefaultExpression } from "Common/Types/AnalyticsDatabase/MapKeysColumn";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import DefaultAttributeKeysToMapKeys, {
  ColumnDefault,
  KEY_COLUMN_SERVICES,
} from "../../../FeatureSet/Workers/DataMigrations/DefaultAttributeKeysToMapKeys";

const migrationUtil: {
  tableExists: ReturnType<typeof jest.fn>;
  getColumnDefault: ReturnType<typeof jest.fn>;
} = ClickHouseMigrationUtil as unknown as {
  tableExists: ReturnType<typeof jest.fn>;
  getColumnDefault: ReturnType<typeof jest.fn>;
};

const services: Array<MockService> =
  KEY_COLUMN_SERVICES as unknown as Array<MockService>;

const MIGRATION_NAME: string = "DefaultAttributeKeysToMapKeys";
const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

// Resolved as the imports above resolve it, so the models share one base class.
const MODELS_DIRECTORY: string = path.dirname(
  require.resolve("Common/Models/AnalyticsModels/Log"),
);

// How ClickHouse reports a column once it has the DEFAULT.
function modelDefault(column: AnalyticsTableColumn): ColumnDefault {
  return { kind: "DEFAULT", expression: column.defaultExpression! };
}

// A keys column as an install has it before this: written, never defaulted.
const NO_DEFAULT: ColumnDefault = { kind: "", expression: "" };

function setDefaultStatement(
  table: string,
  column: string,
  map: string,
): string {
  return `ALTER TABLE ${table} ON CLUSTER 'oneuptime' MODIFY COLUMN ${column} DEFAULT mapKeys(${map})`;
}

let savedClusterName: string | undefined;
let missingTables: Set<string>;
// table -> column -> what system.columns says (absent: the column is missing).
const columnDefaults: Map<string, Map<string, ColumnDefault>> = new Map();
let failingTables: Map<string, Error>;
let loggedWarnings: Array<string>;

function modelOf(service: MockService): AnalyticsBaseModel {
  return service.model as AnalyticsBaseModel;
}

function tablesOf(service: MockService): Array<string> {
  const model: AnalyticsBaseModel = modelOf(service);
  return [`${model.tableName}Local`, model.tableName];
}

function keyColumnsOf(service: MockService): Array<AnalyticsTableColumn> {
  return DefaultAttributeKeysToMapKeys.getKeyColumns(modelOf(service));
}

// Every statement run, through whichever table's service.
function executedStatements(): Array<string> {
  return services.flatMap((service: MockService): Array<string> => {
    return service.execute.mock.calls.map((call: Array<unknown>): string => {
      return call[0] as string;
    });
  });
}

function addedColumns(): Array<string> {
  return services.flatMap((service: MockService): Array<string> => {
    return service.addColumnInDatabase.mock.calls.map(
      (call: Array<unknown>): string => {
        return `${modelOf(service).tableName}.${(call[0] as AnalyticsTableColumn).key}`;
      },
    );
  });
}

function setEveryTable(
  found: (column: AnalyticsTableColumn) => ColumnDefault,
): void {
  for (const service of services) {
    for (const table of tablesOf(service)) {
      const byColumn: Map<string, ColumnDefault> = new Map();
      for (const column of keyColumnsOf(service)) {
        byColumn.set(column.key, found(column));
      }
      columnDefaults.set(table, byColumn);
    }
  }
}

// Every analytics model in the models directory.
function everyAnalyticsModel(): Array<AnalyticsBaseModel> {
  const models: Array<AnalyticsBaseModel> = [];

  for (const file of fs.readdirSync(MODELS_DIRECTORY)) {
    if (!file.endsWith(".ts") || file === "Index.ts") {
      continue;
    }

    const exported: unknown = (
      jest.requireActual(path.join(MODELS_DIRECTORY, file)) as {
        default?: unknown;
      }
    ).default;

    if (
      typeof exported === "function" &&
      exported.prototype instanceof AnalyticsBaseModel
    ) {
      models.push(new (exported as new () => AnalyticsBaseModel)());
    }
  }

  return models;
}

function generatorFor<T extends AnalyticsBaseModel>(
  modelType: new () => T,
): StatementGenerator<T> {
  return new StatementGenerator<T>({
    modelType: modelType,
    database: {
      getDatasourceOptions: (): { database: string } => {
        return { database: "oneuptime" };
      },
    } as unknown as ClickhouseDatabase,
  });
}

const WHITESPACE_RUN: RegExp = /\s+/g;

function collapse(text: string): string {
  return text.replace(WHITESPACE_RUN, " ").trim();
}

// The SQL is one statement: balanced parentheses and quotes, no `;`.
function expectWellFormed(sql: string): void {
  expect(sql).not.toContain(";");
  expect(sql.split("'").length % 2).toBe(1);

  let depth: number = 0;
  for (const character of sql.replace(/'[^']*'/g, "''")) {
    if (character === "(") {
      depth++;
    }
    if (character === ")") {
      depth--;
    }
    expect(depth).toBeGreaterThanOrEqual(0);
  }
  expect(depth).toBe(0);
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];

  missingTables = new Set<string>();
  columnDefaults.clear();
  failingTables = new Map<string, Error>();
  loggedWarnings = [];

  setEveryTable(() => {
    return NO_DEFAULT;
  });

  migrationUtil.tableExists.mockReset();
  migrationUtil.getColumnDefault.mockReset();

  migrationUtil.tableExists.mockImplementation(((table: string) => {
    return Promise.resolve(!missingTables.has(table));
  }) as never);
  migrationUtil.getColumnDefault.mockImplementation(((
    table: string,
    column: string,
  ) => {
    const failure: Error | undefined = failingTables.get(table);
    if (failure) {
      return Promise.reject(failure);
    }
    return Promise.resolve(columnDefaults.get(table)?.get(column) ?? null);
  }) as never);

  for (const service of services) {
    service.addColumnInDatabase.mockReset();
    service.execute.mockReset();

    // Adding the column makes it exist on the local table, with the DEFAULT.
    service.addColumnInDatabase.mockImplementation(((
      column: AnalyticsTableColumn,
    ) => {
      columnDefaults
        .get(`${modelOf(service).tableName}Local`)!
        .set(column.key, modelDefault(column));
      return Promise.resolve(undefined);
    }) as never);
    service.execute.mockImplementation(((statement: string) => {
      const words: Array<string> = statement.split(" ");
      const table: string = words[2] || "";
      const columnKey: string =
        words[words.indexOf("COLUMN") + 1] === "IF"
          ? words[words.indexOf("COLUMN") + 4]!
          : words[words.indexOf("COLUMN") + 1]!;
      const column: AnalyticsTableColumn = keyColumnsOf(service).find(
        (candidate: AnalyticsTableColumn): boolean => {
          return candidate.key === columnKey;
        },
      )!;
      columnDefaults.get(table)!.set(columnKey, modelDefault(column));
      return Promise.resolve(undefined);
    }) as never);
  }

  jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation(((message: unknown) => {
    loggedWarnings.push(String(message));
    return undefined;
  }) as never);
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

describe("the columns that keep a map's keys", () => {
  test("every one defaults to the keys of its map, and is a non-Nullable Array(String)", () => {
    let found: number = 0;

    for (const model of everyAnalyticsModel()) {
      for (const mapColumn of model.tableColumns) {
        if (!mapColumn.mapKeysColumn) {
          continue;
        }

        const keysColumn: AnalyticsTableColumn | null = model.getTableColumn(
          mapColumn.mapKeysColumn,
        );

        expect({ table: model.tableName, type: mapColumn.type }).toEqual({
          table: model.tableName,
          type: TableColumnType.MapStringString,
        });
        expect({
          table: model.tableName,
          column: keysColumn?.key,
          type: keysColumn?.type,
          required: keysColumn?.required,
          defaultExpression: keysColumn?.defaultExpression,
        }).toEqual({
          table: model.tableName,
          column: mapColumn.mapKeysColumn,
          type: TableColumnType.ArrayText,
          required: true,
          defaultExpression: `mapKeys(${mapColumn.key})`,
        });
        // A null in an insert that names its columns once is the DEFAULT.
        expect(StatementGenerator.isNullSameAsLeftOut(keysColumn!)).toBe(true);
        found++;
      }
    }

    // attributeKeys on nine tables, labelKeys on the cost allocations.
    expect(found).toBe(10);
  });

  test("the expression is the map's keys, written by one helper", () => {
    expect(mapKeysDefaultExpression("attributes")).toBe("mapKeys(attributes)");
    expect(mapKeysDefaultExpression("labels")).toBe("mapKeys(labels)");
  });

  test("CREATE TABLE writes the DEFAULT, before the codec, so a new install reads the same", () => {
    expect(
      collapse(generatorFor(Log).toTableCreateStatement().query),
    ).toContain(
      "attributeKeys Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),",
    );
    expect(
      collapse(
        generatorFor(KubernetesCostAllocation).toTableCreateStatement().query,
      ),
    ).toContain(
      "labelKeys Array(String) DEFAULT mapKeys(labels) CODEC(ZSTD(3)),",
    );
  });

  test("ADD COLUMN, as boot schema-sync sends it, carries the DEFAULT too", () => {
    const column: AnalyticsTableColumn = new Log().getTableColumn(
      "attributeKeys",
    )!;
    const sql: string = collapse(
      generatorFor(Log).toAddColumnStatement(column).query,
    );

    expect(sql).toBe(
      "ALTER TABLE {p0:Identifier}.{p1:Identifier} ON CLUSTER 'oneuptime' ADD COLUMN IF NOT EXISTS attributeKeys Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3))",
    );
    expectWellFormed(sql);
  });

  test("the bloom filter the attribute filters read stays on the column", () => {
    expect(new Log().getTableColumn("attributeKeys")!.skipIndex?.name).toBe(
      "idx_attribute_keys",
    );
    expect(
      new KubernetesCostAllocation().getTableColumn("labelKeys")!.skipIndex
        ?.name,
    ).toBe("idx_label_keys");
  });
});

describe(MIGRATION_NAME, () => {
  test("has a stable name: the runner records migrations by name, so renaming it would run it again", () => {
    const migration: DefaultAttributeKeysToMapKeys =
      new DefaultAttributeKeysToMapKeys();

    expect(migration).toBeInstanceOf(DataMigrationBase);
    expect(migration.name).toBe(MIGRATION_NAME);
  });

  test("runs on the clustered schema instead of being baselined", () => {
    expect(new DefaultAttributeKeysToMapKeys().runsInClusterMode()).toBe(true);
  });

  test("covers exactly the tables whose models keep a map's keys", () => {
    const keeping: Array<string> = everyAnalyticsModel()
      .filter((model: AnalyticsBaseModel): boolean => {
        return model.tableColumns.some(
          (column: AnalyticsTableColumn): boolean => {
            return Boolean(column.mapKeysColumn);
          },
        );
      })
      .map((model: AnalyticsBaseModel): string => {
        return model.tableName;
      })
      .sort();

    expect(
      services
        .map((service: MockService): string => {
          return modelOf(service).tableName;
        })
        .sort(),
    ).toEqual(keeping);
    expect(keeping).toHaveLength(10);
  });

  test("the statements it writes are single, well-formed, ON CLUSTER and metadata-only", () => {
    const column: AnalyticsTableColumn = new Log().getTableColumn(
      "attributeKeys",
    )!;
    const statements: Array<string> = [
      DefaultAttributeKeysToMapKeys.getSetDefaultStatement(
        "LogItemV3Local",
        column,
      ),
      DefaultAttributeKeysToMapKeys.getSetDefaultStatement("LogItemV3", column),
      DefaultAttributeKeysToMapKeys.getDistributedAddColumnStatement(
        new Log(),
        column,
      ),
    ];

    expect(statements).toEqual([
      setDefaultStatement("LogItemV3Local", "attributeKeys", "attributes"),
      setDefaultStatement("LogItemV3", "attributeKeys", "attributes"),
      "ALTER TABLE LogItemV3 ON CLUSTER 'oneuptime' ADD COLUMN IF NOT EXISTS attributeKeys Array(String) DEFAULT mapKeys(attributes)",
    ]);

    for (const statement of statements) {
      expectWellFormed(statement);
      // Nothing that drops, rewrites or waits on data, and no type or codec.
      expect(statement).not.toMatch(
        /DROP|DELETE|UPDATE|MATERIALIZE|CLEAR|SETTINGS|CODEC|ALIAS/,
      );
    }
  });

  test("the statements follow the configured cluster", () => {
    process.env[CLUSTER_ENV_KEY] = "analytics";

    expect(
      DefaultAttributeKeysToMapKeys.getSetDefaultStatement(
        "KubernetesCostAllocationV1Local",
        new KubernetesCostAllocation().getTableColumn("labelKeys")!,
      ),
    ).toBe(
      "ALTER TABLE KubernetesCostAllocationV1Local ON CLUSTER 'analytics' MODIFY COLUMN labelKeys DEFAULT mapKeys(labels)",
    );
  });

  test("sets the DEFAULT on the local table and the Distributed wrapper of every table, each through its own service", async () => {
    await new DefaultAttributeKeysToMapKeys().migrate();

    const expected: Array<string> = [];
    for (const service of services) {
      for (const table of tablesOf(service)) {
        for (const column of keyColumnsOf(service)) {
          expected.push(
            setDefaultStatement(
              table,
              column.key,
              column.key === "labelKeys" ? "labels" : "attributes",
            ),
          );
        }
      }
    }

    expect(executedStatements()).toEqual(expected);
    expect(expected).toHaveLength(20);
    expect(addedColumns()).toEqual([]);

    // Each table's statements through that table's service, as migrations run DDL.
    const log: MockService = LogService as unknown as MockService;
    expect(
      log.execute.mock.calls.map((call: Array<unknown>) => {
        return [call[0], call[1]];
      }),
    ).toEqual([
      [
        setDefaultStatement("LogItemV3Local", "attributeKeys", "attributes"),
        MigrationExecuteOptions,
      ],
      [
        setDefaultStatement("LogItemV3", "attributeKeys", "attributes"),
        MigrationExecuteOptions,
      ],
    ]);
    expect(
      (
        KubernetesCostAllocationService as unknown as MockService
      ).execute.mock.calls.map((call: Array<unknown>) => {
        return call[0];
      }),
    ).toEqual([
      setDefaultStatement(
        "KubernetesCostAllocationV1Local",
        "labelKeys",
        "labels",
      ),
      setDefaultStatement("KubernetesCostAllocationV1", "labelKeys", "labels"),
    ]);
  });

  test("does nothing where the DEFAULT is already there, as a new install has it", async () => {
    setEveryTable(modelDefault);

    await expect(
      new DefaultAttributeKeysToMapKeys().migrate(),
    ).resolves.toBeUndefined();

    expect(executedStatements()).toEqual([]);
    expect(addedColumns()).toEqual([]);
  });

  test("takes ClickHouse's own formatting of the expression for the model's", async () => {
    setEveryTable((column: AnalyticsTableColumn): ColumnDefault => {
      return {
        kind: "DEFAULT",
        expression: `(${column.defaultExpression!.replace("(", "( ")})`,
      };
    });

    await new DefaultAttributeKeysToMapKeys().migrate();

    expect(executedStatements()).toEqual([]);
  });

  test("replaces a DEFAULT that is not the model's, and a MATERIALIZED one", async () => {
    columnDefaults
      .get("LogItemV3Local")!
      .set("attributeKeys", { kind: "DEFAULT", expression: "[]" });
    columnDefaults.get("LogItemV3")!.set("attributeKeys", {
      kind: "MATERIALIZED",
      expression: "mapKeys(attributes)",
    });

    await new DefaultAttributeKeysToMapKeys().migrate();

    expect(
      (LogService as unknown as MockService).execute.mock.calls.map(
        (call: Array<unknown>) => {
          return call[0];
        },
      ),
    ).toEqual([
      setDefaultStatement("LogItemV3Local", "attributeKeys", "attributes"),
      setDefaultStatement("LogItemV3", "attributeKeys", "attributes"),
    ]);
  });

  test("adds a column that is missing: to the local table through the model's own DDL, to the wrapper with the DEFAULT", async () => {
    columnDefaults.get("LogItemV3Local")!.delete("attributeKeys");
    columnDefaults.get("LogItemV3")!.delete("attributeKeys");

    await new DefaultAttributeKeysToMapKeys().migrate();

    const log: MockService = LogService as unknown as MockService;
    expect(log.addColumnInDatabase).toHaveBeenCalledTimes(1);
    expect(
      (log.addColumnInDatabase.mock.calls[0]![0] as AnalyticsTableColumn)
        .defaultExpression,
    ).toBe("mapKeys(attributes)");
    expect(
      log.execute.mock.calls.map((call: Array<unknown>) => {
        return call[0];
      }),
    ).toEqual([
      "ALTER TABLE LogItemV3 ON CLUSTER 'oneuptime' ADD COLUMN IF NOT EXISTS attributeKeys Array(String) DEFAULT mapKeys(attributes)",
    ]);
  });

  test("is idempotent: a second run issues nothing", async () => {
    const migration: DefaultAttributeKeysToMapKeys =
      new DefaultAttributeKeysToMapKeys();

    await migration.migrate();
    const firstRun: number = executedStatements().length;

    await migration.migrate();

    expect(executedStatements()).toHaveLength(firstRun);
    expect(firstRun).toBe(20);
  });

  test("skips a table that does not exist yet, and still covers the others", async () => {
    missingTables.add("SpanItemV3Local");
    missingTables.add("SpanItemV3");

    await expect(
      new DefaultAttributeKeysToMapKeys().migrate(),
    ).resolves.toBeUndefined();

    expect(executedStatements()).toHaveLength(18);
    expect(
      executedStatements().some((statement: string): boolean => {
        return statement.startsWith("ALTER TABLE SpanItemV3");
      }),
    ).toBe(false);
  });

  test("tries every table before failing, then fails naming the one that failed", async () => {
    failingTables.set("MetricItemV3Local", new Error("TIMEOUT_EXCEEDED"));

    await expect(new DefaultAttributeKeysToMapKeys().migrate()).rejects.toThrow(
      "DefaultAttributeKeysToMapKeys: could not set the DEFAULT on MetricItemV3Local: TIMEOUT_EXCEEDED",
    );

    // Every other table, the metric table's wrapper included, was covered.
    expect(executedStatements()).toHaveLength(19);
  });

  test("a failed ALTER fails the migration too, so the runner tries again", async () => {
    (LogService as unknown as MockService).execute.mockImplementation(() => {
      return Promise.reject(new Error("CANNOT_ASSIGN_ALTER"));
    });

    await expect(new DefaultAttributeKeysToMapKeys().migrate()).rejects.toThrow(
      "LogItemV3Local: CANNOT_ASSIGN_ALTER; LogItemV3: CANNOT_ASSIGN_ALTER",
    );
  });

  test("rollback changes nothing: the DEFAULT changed no stored value", async () => {
    await expect(
      new DefaultAttributeKeysToMapKeys().rollback(),
    ).resolves.toBeUndefined();

    expect(migrationUtil.tableExists).not.toHaveBeenCalled();
    expect(executedStatements()).toEqual([]);
  });

  test("never warns on a normal run", async () => {
    await new DefaultAttributeKeysToMapKeys().migrate();

    expect(loggedWarnings).toEqual([]);
  });

  test("is registered once, before the two slots kept last", () => {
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

    expect(index).toContain(
      `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
    );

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
    expect(registered[registered.length - 1]).toBe(
      "AddAuditLogMcpClientColumns",
    );
  });
});
