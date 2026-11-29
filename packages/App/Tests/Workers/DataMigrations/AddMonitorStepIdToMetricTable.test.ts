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
 * The metric table gained monitorStepId, the step of the monitor whose check
 * wrote a row (#11581), which a window of one step filters by instead of the
 * attributes map. Its DEFAULT, attributes['monitorStepId'], is what fills
 * it: no writer names the column, and a part stored before it has no file
 * for it, so ClickHouse reads the expression from the row's own map. That
 * only holds if the column was added WITH the expression, on the local
 * table and on the Distributed wrapper every insert goes through. Pinned:
 *
 *   - the model declares it as a non-Nullable String with that DEFAULT, a
 *     codec, and the attributes' permissions, named as the attribute is;
 *     the DDL boot schema-sync and CREATE TABLE send carry the DEFAULT
 *     before the codec, and a create sends its "" as NULL, which ClickHouse
 *     fills from the DEFAULT;
 *   - the migration adds the column to the local table (through that same
 *     generator) and then to the wrapper, puts the DEFAULT back on a column
 *     that lacks it with a metadata-only MODIFY, and never rewrites a part;
 *   - it leaves a column that is already right alone, skips a table that
 *     does not exist, tries both tables before failing and then names the
 *     one that failed;
 *   - it runs on the clustered schema, rolls nothing back, and is registered
 *     once, before the two migrations kept last.
 */

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: {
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

import Metric from "Common/Models/AnalyticsModels/Metric";
import ClickhouseDatabase from "Common/Server/Infrastructure/ClickhouseDatabase";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import {
  MONITOR_STEP_ID_COLUMN,
  MONITOR_STEP_ID_COLUMN_DEFAULT_EXPRESSION,
} from "Common/Types/Monitor/MonitorStepIdColumn";
import { MONITOR_STEP_ID_ATTRIBUTE } from "Common/Types/Monitor/MonitorStepSeries";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import AddMonitorStepIdToMetricTable, {
  ColumnDefault,
} from "../../../FeatureSet/Workers/DataMigrations/AddMonitorStepIdToMetricTable";

type MockFunction = ReturnType<typeof jest.fn>;

const metricService: {
  addColumnInDatabase: MockFunction;
  execute: MockFunction;
} = MetricService as unknown as {
  addColumnInDatabase: MockFunction;
  execute: MockFunction;
};

const migrationUtil: {
  tableExists: MockFunction;
  getColumnDefault: MockFunction;
} = ClickHouseMigrationUtil as unknown as {
  tableExists: MockFunction;
  getColumnDefault: MockFunction;
};

const MIGRATION_NAME: string = "AddMonitorStepIdToMetricTable";
const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";
const LOCAL_TABLE: string = "MetricItemV3Local";
const DISTRIBUTED_TABLE: string = "MetricItemV3";

const EXPRESSION: string = "attributes['monitorStepId']";

// How ClickHouse reports the column once it has the DEFAULT.
const MODEL_DEFAULT: ColumnDefault = {
  kind: "DEFAULT",
  expression: EXPRESSION,
};

// A column added without one: rows stored before it would read "".
const NO_DEFAULT: ColumnDefault = { kind: "", expression: "" };

const DISTRIBUTED_ADD_STATEMENT: string = `ALTER TABLE MetricItemV3 ON CLUSTER 'oneuptime' ADD COLUMN IF NOT EXISTS monitorStepId String DEFAULT ${EXPRESSION}`;

const SET_DEFAULT_STATEMENT: (table: string) => string = (
  table: string,
): string => {
  return `ALTER TABLE ${table} ON CLUSTER 'oneuptime' MODIFY COLUMN monitorStepId DEFAULT ${EXPRESSION}`;
};

let savedClusterName: string | undefined;
let missingTables: Set<string>;
let columnDefaults: Map<string, ColumnDefault | null>;
let failingTables: Map<string, Error>;
let loggedWarnings: Array<string>;

function executedStatements(): Array<string> {
  return metricService.execute.mock.calls.map(
    (call: Array<unknown>): string => {
      return call[0] as string;
    },
  );
}

function addedColumnKeys(): Array<string> {
  return metricService.addColumnInDatabase.mock.calls.map(
    (call: Array<unknown>): string => {
      return (call[0] as AnalyticsTableColumn).key;
    },
  );
}

function columnOf(key: string): AnalyticsTableColumn | undefined {
  return new Metric().tableColumns.find(
    (column: AnalyticsTableColumn): boolean => {
      return column.key === key;
    },
  );
}

function stepColumn(): AnalyticsTableColumn {
  const column: AnalyticsTableColumn | undefined =
    AddMonitorStepIdToMetricTable.getColumn(new Metric());

  expect(column).toBeDefined();

  return column!;
}

function generator(): StatementGenerator<Metric> {
  return new StatementGenerator<Metric>({
    modelType: Metric,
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
  columnDefaults = new Map<string, ColumnDefault | null>([
    [LOCAL_TABLE, null],
    [DISTRIBUTED_TABLE, null],
  ]);
  failingTables = new Map<string, Error>();
  loggedWarnings = [];

  metricService.addColumnInDatabase.mockReset();
  metricService.execute.mockReset();
  migrationUtil.tableExists.mockReset();
  migrationUtil.getColumnDefault.mockReset();

  migrationUtil.tableExists.mockImplementation(((table: string) => {
    return Promise.resolve(!missingTables.has(table));
  }) as never);
  migrationUtil.getColumnDefault.mockImplementation(((table: string) => {
    const failure: Error | undefined = failingTables.get(table);
    if (failure) {
      return Promise.reject(failure);
    }
    return Promise.resolve(columnDefaults.get(table) ?? null);
  }) as never);
  // Adding the column makes it exist, with the model's DEFAULT.
  metricService.addColumnInDatabase.mockImplementation((() => {
    columnDefaults.set(LOCAL_TABLE, MODEL_DEFAULT);
    return Promise.resolve(undefined);
  }) as never);
  metricService.execute.mockImplementation(((statement: string) => {
    const table: string = statement.split(" ")[2] || "";
    columnDefaults.set(table, MODEL_DEFAULT);
    return Promise.resolve(undefined);
  }) as never);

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

describe("the monitorStepId column the metric model declares", () => {
  test("a non-Nullable String, defaulting to the step the row's attributes name", () => {
    const column: AnalyticsTableColumn = stepColumn();

    expect(column.key).toBe(MONITOR_STEP_ID_COLUMN);
    expect(column.type).toBe(TableColumnType.Text);
    expect(column.required).toBe(true);
    expect(column.isLowCardinality).toBe(false);
    expect(column.defaultExpression).toBe(
      MONITOR_STEP_ID_COLUMN_DEFAULT_EXPRESSION,
    );
    expect(column.defaultExpression).toBe(EXPRESSION);
    // A create must give a required column a value: "", sent as NULL.
    expect(column.defaultValue).toBe("");
    expect(column.codec).toEqual({ codec: "ZSTD", level: 1 });
    // The read narrows by the sort key already; an index would only cost.
    expect(column.skipIndex).toBeUndefined();
  });

  test("named as the attribute is, so a row names the same step under both", () => {
    expect(MONITOR_STEP_ID_COLUMN).toBe(MONITOR_STEP_ID_ATTRIBUTE);
    expect(EXPRESSION).toBe(`attributes['${MONITOR_STEP_ID_ATTRIBUTE}']`);
  });

  test("the expression reads a column the metric table has, of the type it assumes", () => {
    const attributes: AnalyticsTableColumn | undefined = columnOf("attributes");

    // A non-Nullable Map(String, String): a missing key reads "".
    expect(attributes?.type).toBe(TableColumnType.MapStringString);
    expect(attributes?.required).toBe(true);
  });

  test("its permissions are the attributes': read by everyone who reads metrics, written only as a row is", () => {
    expect(stepColumn().accessControl).toEqual(
      columnOf("attributes")?.accessControl,
    );
  });

  test("ADD COLUMN, as boot schema-sync sends it, carries the DEFAULT before the codec, on the local table of every node", () => {
    const statement: Statement = generator().toAddColumnStatement(stepColumn());
    const sql: string = collapse(statement.query);

    expect(sql).toBe(
      `ALTER TABLE {p0:Identifier}.{p1:Identifier} ON CLUSTER 'oneuptime' ADD COLUMN IF NOT EXISTS monitorStepId String DEFAULT ${EXPRESSION} CODEC(ZSTD(1))`,
    );
    expect(Object.values(statement.query_params)).toEqual([
      "oneuptime",
      LOCAL_TABLE,
    ]);
    expectWellFormed(sql);
    // No index to add after it.
    expect(generator().toAddSkipIndexStatement(stepColumn())).toBeNull();
  });

  test("CREATE TABLE writes the column with its DEFAULT, so a fresh install reads the same", () => {
    const sql: string = collapse(generator().toTableCreateStatement().query);

    expect(sql).toContain(
      `monitorStepId String DEFAULT ${EXPRESSION} CODEC(ZSTD(1)),`,
    );
    // The map it is read from keeps no DEFAULT of its own.
    expect(sql).toMatch(/attributes Map\(String, String\) CODEC\(ZSTD\(3\)\),/);
  });

  test('a create sends its "" as NULL, which ClickHouse fills from the DEFAULT; a step it names is sent as it is', () => {
    const columns: Array<string> = new Metric().tableColumns.map(
      (column: AnalyticsTableColumn): string => {
        return column.key;
      },
    );

    const withEmptyStep: Metric = new Metric();
    withEmptyStep.setColumnValue(MONITOR_STEP_ID_COLUMN, "");
    const empty: string = collapse(
      generator().toCreateStatement({ item: [withEmptyStep] }),
    );

    expect(empty).toContain(` ${columns.join(", ")} )`);
    // Every value NULL: monitorStepId's "" too.
    expect(empty).toContain(
      `(${columns
        .map(() => {
          return "NULL";
        })
        .join(", ")})`,
    );

    const withStep: Metric = new Metric();
    withStep.setColumnValue(MONITOR_STEP_ID_COLUMN, "step-a");
    const named: string = collapse(
      generator().toCreateStatement({ item: [withStep] }),
    );

    expect(named).toContain(
      `(${columns
        .map((key: string): string => {
          return key === MONITOR_STEP_ID_COLUMN ? "'step-a'" : "NULL";
        })
        .join(", ")})`,
    );
  });
});

describe(MIGRATION_NAME, () => {
  test("has a stable name: the runner records migrations by name, so renaming it would run it again", () => {
    const migration: AddMonitorStepIdToMetricTable =
      new AddMonitorStepIdToMetricTable();

    expect(migration).toBeInstanceOf(DataMigrationBase);
    expect(migration.name).toBe(MIGRATION_NAME);
  });

  test("runs on the clustered schema instead of being baselined", () => {
    expect(new AddMonitorStepIdToMetricTable().runsInClusterMode()).toBe(true);
  });

  test("the statements it writes itself are single, well-formed, ON CLUSTER and metadata-only", () => {
    const column: AnalyticsTableColumn = stepColumn();
    const statements: Array<string> = [
      AddMonitorStepIdToMetricTable.getDistributedAddColumnStatement(
        new Metric(),
        column,
      ),
      AddMonitorStepIdToMetricTable.getSetDefaultStatement(LOCAL_TABLE, column),
      AddMonitorStepIdToMetricTable.getSetDefaultStatement(
        DISTRIBUTED_TABLE,
        column,
      ),
    ];

    expect(statements).toEqual([
      DISTRIBUTED_ADD_STATEMENT,
      SET_DEFAULT_STATEMENT(LOCAL_TABLE),
      SET_DEFAULT_STATEMENT(DISTRIBUTED_TABLE),
    ]);

    for (const statement of statements) {
      expectWellFormed(statement);
      // Nothing that drops, rewrites or waits on data.
      expect(statement).not.toMatch(
        /DROP|DELETE|UPDATE|MATERIALIZE|CLEAR|SETTINGS/,
      );
    }
  });

  test("the wrapper's column is the local one's type: what the generator writes for it", () => {
    expect(generator().toFullColumnType(stepColumn()).query).toBe("String");
  });

  test("the statements follow the configured cluster", () => {
    process.env[CLUSTER_ENV_KEY] = "analytics";

    expect(
      AddMonitorStepIdToMetricTable.getSetDefaultStatement(
        LOCAL_TABLE,
        stepColumn(),
      ),
    ).toBe(
      `ALTER TABLE ${LOCAL_TABLE} ON CLUSTER 'analytics' MODIFY COLUMN monitorStepId DEFAULT ${EXPRESSION}`,
    );
  });

  test("adds the column to the local table through the model's own DDL, then to the Distributed wrapper", async () => {
    await new AddMonitorStepIdToMetricTable().migrate();

    expect(addedColumnKeys()).toEqual([MONITOR_STEP_ID_COLUMN]);
    expect(metricService.addColumnInDatabase.mock.calls[0]![0]).toBeInstanceOf(
      AnalyticsTableColumn,
    );
    expect(
      (
        metricService.addColumnInDatabase.mock
          .calls[0]![0] as AnalyticsTableColumn
      ).defaultExpression,
    ).toBe(EXPRESSION);

    expect(executedStatements()).toEqual([DISTRIBUTED_ADD_STATEMENT]);
    expect(metricService.execute.mock.calls[0]![1]).toBe(
      MigrationExecuteOptions,
    );

    // The local table first, then its wrapper.
    expect(
      migrationUtil.tableExists.mock.calls.map((call: Array<unknown>) => {
        return call[0];
      }),
    ).toEqual([LOCAL_TABLE, DISTRIBUTED_TABLE]);
  });

  test("does nothing when boot schema-sync already added it with its DEFAULT", async () => {
    columnDefaults.set(LOCAL_TABLE, MODEL_DEFAULT);
    columnDefaults.set(DISTRIBUTED_TABLE, MODEL_DEFAULT);

    await expect(
      new AddMonitorStepIdToMetricTable().migrate(),
    ).resolves.toBeUndefined();

    expect(metricService.addColumnInDatabase).not.toHaveBeenCalled();
    expect(metricService.execute).not.toHaveBeenCalled();
  });

  test("takes ClickHouse's own formatting of the expression for the model's", async () => {
    columnDefaults.set(LOCAL_TABLE, {
      kind: "DEFAULT",
      expression: "(attributes['monitorStepId'])",
    });
    columnDefaults.set(DISTRIBUTED_TABLE, {
      kind: "DEFAULT",
      expression: "attributes[ 'monitorStepId' ]",
    });

    await new AddMonitorStepIdToMetricTable().migrate();

    expect(metricService.execute).not.toHaveBeenCalled();
  });

  test("puts the DEFAULT back on a column added without one, on both tables", async () => {
    columnDefaults.set(LOCAL_TABLE, NO_DEFAULT);
    columnDefaults.set(DISTRIBUTED_TABLE, NO_DEFAULT);

    await new AddMonitorStepIdToMetricTable().migrate();

    expect(metricService.addColumnInDatabase).not.toHaveBeenCalled();
    expect(executedStatements()).toEqual([
      SET_DEFAULT_STATEMENT(LOCAL_TABLE),
      SET_DEFAULT_STATEMENT(DISTRIBUTED_TABLE),
    ]);
  });

  test("replaces a DEFAULT that is not the model's, and a MATERIALIZED one", async () => {
    columnDefaults.set(LOCAL_TABLE, { kind: "DEFAULT", expression: "''" });
    columnDefaults.set(DISTRIBUTED_TABLE, {
      kind: "MATERIALIZED",
      expression: EXPRESSION,
    });

    await new AddMonitorStepIdToMetricTable().migrate();

    expect(executedStatements()).toEqual([
      SET_DEFAULT_STATEMENT(LOCAL_TABLE),
      SET_DEFAULT_STATEMENT(DISTRIBUTED_TABLE),
    ]);
  });

  test("a DEFAULT of another key of the map is not the model's", async () => {
    columnDefaults.set(LOCAL_TABLE, {
      kind: "DEFAULT",
      expression: "attributes['probeId']",
    });
    columnDefaults.set(DISTRIBUTED_TABLE, MODEL_DEFAULT);

    await new AddMonitorStepIdToMetricTable().migrate();

    expect(executedStatements()).toEqual([SET_DEFAULT_STATEMENT(LOCAL_TABLE)]);
  });

  test("is idempotent: a second run issues nothing", async () => {
    const migration: AddMonitorStepIdToMetricTable =
      new AddMonitorStepIdToMetricTable();

    await migration.migrate();
    const firstRun: number =
      metricService.execute.mock.calls.length +
      metricService.addColumnInDatabase.mock.calls.length;

    await migration.migrate();

    expect(
      metricService.execute.mock.calls.length +
        metricService.addColumnInDatabase.mock.calls.length,
    ).toBe(firstRun);
  });

  test("skips a table that does not exist yet, and still covers the other", async () => {
    missingTables.add(LOCAL_TABLE);

    await expect(
      new AddMonitorStepIdToMetricTable().migrate(),
    ).resolves.toBeUndefined();

    expect(metricService.addColumnInDatabase).not.toHaveBeenCalled();
    expect(executedStatements()).toEqual([DISTRIBUTED_ADD_STATEMENT]);
  });

  test("tries both tables before failing, then fails naming the one that failed", async () => {
    failingTables.set(LOCAL_TABLE, new Error("TIMEOUT_EXCEEDED"));

    await expect(new AddMonitorStepIdToMetricTable().migrate()).rejects.toThrow(
      "AddMonitorStepIdToMetricTable: could not add monitorStepId on MetricItemV3Local: TIMEOUT_EXCEEDED",
    );

    // The wrapper was still covered.
    expect(executedStatements()).toEqual([DISTRIBUTED_ADD_STATEMENT]);
  });

  test("a failed add fails the migration too, so the runner tries again", async () => {
    metricService.addColumnInDatabase.mockImplementation(() => {
      return Promise.reject(new Error("UNKNOWN_TABLE"));
    });

    await expect(new AddMonitorStepIdToMetricTable().migrate()).rejects.toThrow(
      "MetricItemV3Local: UNKNOWN_TABLE",
    );
  });

  test("rollback drops nothing: reads name the column", async () => {
    await expect(
      new AddMonitorStepIdToMetricTable().rollback(),
    ).resolves.toBeUndefined();

    expect(migrationUtil.tableExists).not.toHaveBeenCalled();
    expect(metricService.addColumnInDatabase).not.toHaveBeenCalled();
    expect(metricService.execute).not.toHaveBeenCalled();
  });

  test("never warns on a normal run", async () => {
    await new AddMonitorStepIdToMetricTable().migrate();

    expect(loggedWarnings).toEqual([]);
  });

  test("is registered once, before the two migrations that keep the last slots", () => {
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
