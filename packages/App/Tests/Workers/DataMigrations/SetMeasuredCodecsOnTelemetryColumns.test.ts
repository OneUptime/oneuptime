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
 * The columns #12232 measured get the codec their model declares now, on
 * tables an earlier release created without it: createdAt on every table
 * that has it, and the listed columns of the exception, audit log, network
 * flow and Kubernetes cost tables.
 *
 * What is pinned:
 *
 *   - which columns it changes, and that each codec is its model's own, so
 *     a converged table matches a fresh install; createdAt on every model
 *     that keeps the base columns, MutableMetric too, which boot creates
 *     though the AnalyticsModels registry leaves it out;
 *   - the statement: the local storage table, ON CLUSTER, that column's
 *     codec and nothing else (no type, so the type, default and indexes
 *     stay), through the migration connection;
 *   - a column already on its codec, a column or a table that does not
 *     exist, is left alone; a codec is compared as system.columns writes it;
 *   - every table is tried even after one fails, and then the migration
 *     fails naming it;
 *   - it runs on the clustered schema instead of being baselined, its
 *     rollback does nothing, and it is registered before the two slots
 *     kept last.
 *
 * TelemetryColumnCodecsKeeperClickhouse.test.ts runs it against clusters of
 * ClickHouse 24.8 and 26.7.
 */

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: { execute: jest.fn(), executeQuery: jest.fn() },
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
import MutableMetric from "Common/Models/AnalyticsModels/MutableMetric";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import SetMeasuredCodecsOnTelemetryColumns, {
  COLUMNS_GIVEN_A_CODEC,
  CodecChange,
  getCodecChanges,
  getModelsOfEveryTable,
  normalizeCodec,
} from "../../../FeatureSet/Workers/DataMigrations/SetMeasuredCodecsOnTelemetryColumns";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;
type ModelType = { new (): AnalyticsBaseModel };

const metricService: { execute: MockFunction; executeQuery: MockFunction } =
  MetricService as unknown as {
    execute: MockFunction;
    executeQuery: MockFunction;
  };

const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

const MIGRATION_NAME: string = "SetMeasuredCodecsOnTelemetryColumns";

const CREATED_AT_CODEC: string = "DoubleDelta, ZSTD(1)";

let savedClusterName: string | undefined;
// The codec of each column of each local table, as system.columns writes it; a table not here does not exist.
let codecsOnTheServer: Map<string, Map<string, string>>;
let tablesWhoseAlterFails: Map<string, unknown>;
let infoSpy: MockSpy;
let errorSpy: MockSpy;

function executedStatements(): Array<string> {
  return metricService.execute.mock.calls.map((call: Array<unknown>) => {
    return call[0] as string;
  });
}

function loggedMessages(spy: MockSpy): Array<string> {
  return spy.mock.calls.map((call: Array<unknown>): string => {
    return typeof call[0] === "string" ? call[0] : String(call[0]);
  });
}

// Every table as an earlier release left it: each column of each model, none with a codec.
function earlierRelease(): Map<string, Map<string, string>> {
  const tables: Map<string, Map<string, string>> = new Map<
    string,
    Map<string, string>
  >();

  for (const modelType of getModelsOfEveryTable()) {
    const model: AnalyticsBaseModel = new modelType();
    const columns: Map<string, string> = new Map<string, string>();

    for (const column of model.tableColumns) {
      columns.set(column.key, "");
    }

    tables.set(`${model.tableName}Local`, columns);
  }

  return tables;
}

function changesOf(tableName: string): Array<CodecChange> {
  return getCodecChanges().filter((change: CodecChange): boolean => {
    return change.tableName === tableName;
  });
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];

  codecsOnTheServer = earlierRelease();
  tablesWhoseAlterFails = new Map<string, unknown>();

  metricService.executeQuery.mockReset();
  metricService.executeQuery.mockImplementation(async (query: unknown) => {
    const tablePattern: RegExp = /AND table = '([^']+)'/;
    const table: string = tablePattern.exec(query as string)?.[1] || "";
    const columns: Map<string, string> =
      codecsOnTheServer.get(table) || new Map<string, string>();

    return {
      json: async () => {
        return {
          data: Array.from(columns.entries()).map(
            ([name, codec]: [string, string]) => {
              return { name: name, codec: codec };
            },
          ),
        };
      },
    };
  });

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(
    async (statement: unknown): Promise<void> => {
      const table: string = (statement as string).split(" ")[2] || "";

      if (tablesWhoseAlterFails.has(table)) {
        throw tablesWhoseAlterFails.get(table);
      }
    },
  );

  migrationUtil.tableExists.mockReset();
  migrationUtil.tableExists.mockImplementation(
    async (table: unknown): Promise<boolean> => {
      return codecsOnTheServer.has(table as string);
    },
  );

  infoSpy = jest.spyOn(logger, "info").mockImplementation(() => {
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

  infoSpy.mockRestore();
  errorSpy.mockRestore();
});

describe("SetMeasuredCodecsOnTelemetryColumns", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: SetMeasuredCodecsOnTelemetryColumns =
        new SetMeasuredCodecsOnTelemetryColumns();

      expect(migration).toBeInstanceOf(DataMigrationBase);
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      expect(
        new SetMeasuredCodecsOnTelemetryColumns().runsInClusterMode(),
      ).toBe(true);
    });

    test("its rollback does nothing", async () => {
      await new SetMeasuredCodecsOnTelemetryColumns().rollback();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(metricService.executeQuery).not.toHaveBeenCalled();
    });
  });

  describe("the columns it changes", () => {
    test("the tables boot creates: the registry's, and MutableMetric's, which the registry leaves out", () => {
      expect(getModelsOfEveryTable()).toEqual([
        ...AnalyticsModels,
        MutableMetric,
      ]);
      expect(AnalyticsModels).not.toContain(MutableMetric);
    });

    test("createdAt, to DoubleDelta then ZSTD(1), on every table that has it", () => {
      const withCreatedAt: Array<string> = getModelsOfEveryTable()
        .filter((modelType: ModelType): boolean => {
          return Boolean(new modelType().getTableColumn("createdAt"));
        })
        .map((modelType: ModelType): string => {
          return new modelType().tableName;
        });

      expect(withCreatedAt.length).toBeGreaterThan(10);
      expect(withCreatedAt).toContain("MutableMetricItem");
      expect(
        getCodecChanges()
          .filter((change: CodecChange): boolean => {
            return change.column === "createdAt";
          })
          .map((change: CodecChange): string => {
            return `${change.tableName} ${change.codec}`;
          }),
      ).toEqual(
        withCreatedAt.map((tableName: string): string => {
          return `${tableName} ${CREATED_AT_CODEC}`;
        }),
      );
    });

    test("createdAt on every model that keeps the base columns, in the registry or not", () => {
      const folder: string = path.join(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "Common",
        "Models",
        "AnalyticsModels",
      );
      // A model file that does not set includeBaseColumns: false has createdAt.
      const withBaseColumns: Array<string> = fs
        .readdirSync(folder)
        .filter((file: string): boolean => {
          return (
            file.endsWith(".ts") &&
            file !== "Index.ts" &&
            !fs
              .readFileSync(path.join(folder, file), "utf8")
              .includes("includeBaseColumns: false")
          );
        })
        .map((file: string): string => {
          return file.replace(/\.ts$/, "");
        })
        .sort();

      const changed: Array<string> = getModelsOfEveryTable()
        .filter((modelType: ModelType): boolean => {
          return getCodecChanges().some((change: CodecChange): boolean => {
            return (
              change.column === "createdAt" &&
              change.tableName === new modelType().tableName
            );
          });
        })
        .map((modelType: ModelType): string => {
          return modelType.name;
        })
        .sort();

      expect(withBaseColumns).toContain("MutableMetric");
      expect(changed).toEqual(withBaseColumns);
    });

    test("the exception, audit log, network flow and Kubernetes cost tables' measured columns", () => {
      expect(
        COLUMNS_GIVEN_A_CODEC.map((entry: { modelType: ModelType }): string => {
          return new entry.modelType().tableName;
        }),
      ).toEqual([
        "ExceptionItemV3",
        "AuditLogV2",
        "NetworkFlowV1",
        "KubernetesCostAllocationV1",
      ]);
    });

    test("each codec is the one its model declares, so a converged table matches a fresh install", () => {
      for (const change of getCodecChanges()) {
        const modelType: ModelType | undefined = getModelsOfEveryTable().find(
          (candidate: ModelType): boolean => {
            return new candidate().tableName === change.tableName;
          },
        );
        const column: AnalyticsTableColumn | null =
          new modelType!().getTableColumn(change.column);

        expect(column?.codec).toBeDefined();
        expect(`${change.tableName}.${change.column} ${change.codec}`).toBe(
          `${change.tableName}.${change.column} ${StatementGenerator.buildCodecString(column!.codec!)}`,
        );
      }
    });

    test("a flow's counters are T64 then ZSTD(1), its end ZSTD(1) alone, and the audit log's retention date DoubleDelta then ZSTD(1)", () => {
      const codecs: Map<string, string> = new Map<string, string>(
        getCodecChanges().map((change: CodecChange): [string, string] => {
          return [`${change.tableName}.${change.column}`, change.codec];
        }),
      );

      expect(codecs.get("NetworkFlowV1.octets")).toBe("T64, ZSTD(1)");
      expect(codecs.get("NetworkFlowV1.packets")).toBe("T64, ZSTD(1)");
      expect(codecs.get("NetworkFlowV1.flowEndAt")).toBe("ZSTD(1)");
      expect(codecs.get("AuditLogV2.retentionDate")).toBe(
        "DoubleDelta, ZSTD(1)",
      );
      expect(codecs.get("ExceptionItemV3.fingerprint")).toBe("ZSTD(1)");
      expect(codecs.get("KubernetesCostAllocationV1.podName")).toBe("ZSTD(1)");
    });

    test("no column is changed twice", () => {
      const keys: Array<string> = getCodecChanges().map(
        (change: CodecChange): string => {
          return `${change.tableName}.${change.column}`;
        },
      );

      expect(new Set<string>(keys).size).toBe(keys.length);
    });
  });

  describe("the statements", () => {
    test("give one column its codec on the local storage table, ON CLUSTER, with no type", () => {
      expect(
        SetMeasuredCodecsOnTelemetryColumns.getStatement({
          tableName: "NetworkFlowV1",
          column: "octets",
          codec: "T64, ZSTD(1)",
        }),
      ).toBe(
        "ALTER TABLE NetworkFlowV1Local ON CLUSTER 'oneuptime' MODIFY COLUMN octets CODEC(T64, ZSTD(1))",
      );
    });

    test("follow CLICKHOUSE_CLUSTER_NAME", () => {
      process.env[CLUSTER_ENV_KEY] = "telemetry_cluster";

      expect(
        SetMeasuredCodecsOnTelemetryColumns.getStatement({
          tableName: "AuditLogV2",
          column: "createdAt",
          codec: CREATED_AT_CODEC,
        }),
      ).toBe(
        "ALTER TABLE AuditLogV2Local ON CLUSTER 'telemetry_cluster' MODIFY COLUMN createdAt CODEC(DoubleDelta, ZSTD(1))",
      );
    });

    test("on an earlier release's tables, one per change, in order, through the migration connection", async () => {
      await new SetMeasuredCodecsOnTelemetryColumns().migrate();

      const expected: Array<string> = [];

      for (const tableName of new Set<string>(
        getCodecChanges().map((change: CodecChange): string => {
          return change.tableName;
        }),
      )) {
        for (const change of changesOf(tableName)) {
          expected.push(
            SetMeasuredCodecsOnTelemetryColumns.getStatement(change),
          );
        }
      }

      expect(executedStatements()).toEqual(expected);

      for (const call of metricService.execute.mock.calls) {
        expect(call[1]).toBe(MigrationExecuteOptions);
      }

      for (const call of metricService.executeQuery.mock.calls) {
        expect(call[1]).toBe(MigrationExecuteOptions);
      }
    });

    test("read each table's codecs from system.columns, once", async () => {
      await new SetMeasuredCodecsOnTelemetryColumns().migrate();

      const tables: Array<string> = Array.from(
        new Set<string>(
          getCodecChanges().map((change: CodecChange): string => {
            return `${change.tableName}Local`;
          }),
        ),
      );

      expect(
        metricService.executeQuery.mock.calls.map(
          (call: Array<unknown>): string => {
            return call[0] as string;
          },
        ),
      ).toEqual(
        tables.map((table: string): string => {
          return `SELECT name, compression_codec AS codec FROM system.columns WHERE database = currentDatabase() AND table = '${table}'`;
        }),
      );
    });
  });

  describe("what it leaves alone", () => {
    test("a column already on its codec, as system.columns writes it", async () => {
      codecsOnTheServer
        .get("NetworkFlowV1Local")!
        .set("octets", "CODEC(T64, ZSTD(1))")
        .set("createdAt", "CODEC(DoubleDelta, ZSTD(1))");

      await new SetMeasuredCodecsOnTelemetryColumns().migrate();

      expect(executedStatements()).not.toContain(
        "ALTER TABLE NetworkFlowV1Local ON CLUSTER 'oneuptime' MODIFY COLUMN octets CODEC(T64, ZSTD(1))",
      );
      expect(executedStatements()).not.toContain(
        "ALTER TABLE NetworkFlowV1Local ON CLUSTER 'oneuptime' MODIFY COLUMN createdAt CODEC(DoubleDelta, ZSTD(1))",
      );
      expect(executedStatements()).toContain(
        "ALTER TABLE NetworkFlowV1Local ON CLUSTER 'oneuptime' MODIFY COLUMN packets CODEC(T64, ZSTD(1))",
      );
    });

    test("but not a column on another codec: a flow's end on DoubleDelta goes to ZSTD(1)", async () => {
      codecsOnTheServer
        .get("NetworkFlowV1Local")!
        .set("flowEndAt", "CODEC(DoubleDelta, ZSTD(1))");

      await new SetMeasuredCodecsOnTelemetryColumns().migrate();

      expect(executedStatements()).toContain(
        "ALTER TABLE NetworkFlowV1Local ON CLUSTER 'oneuptime' MODIFY COLUMN flowEndAt CODEC(ZSTD(1))",
      );
    });

    test("a converged install: nothing is sent", async () => {
      for (const change of getCodecChanges()) {
        codecsOnTheServer
          .get(`${change.tableName}Local`)!
          .set(change.column, `CODEC(${change.codec})`);
      }

      await new SetMeasuredCodecsOnTelemetryColumns().migrate();

      expect(metricService.execute).not.toHaveBeenCalled();
    });

    test("a table that does not exist, and a column a table does not have", async () => {
      codecsOnTheServer.delete("AuditLogV2Local");
      codecsOnTheServer.get("NetworkFlowV1Local")!.delete("flowCount");

      await new SetMeasuredCodecsOnTelemetryColumns().migrate();

      for (const statement of executedStatements()) {
        expect(statement).not.toContain("AuditLogV2Local");
        expect(statement).not.toContain(" flowCount ");
      }

      expect(loggedMessages(infoSpy)).toContain(
        "SetMeasuredCodecsOnTelemetryColumns: AuditLogV2Local does not exist; nothing to change.",
      );
      expect(loggedMessages(infoSpy)).toContain(
        "SetMeasuredCodecsOnTelemetryColumns: NetworkFlowV1Local has no flowCount; nothing to change.",
      );
    });
  });

  describe("failures", () => {
    test("every table is tried after one fails, then the migration fails naming it", async () => {
      tablesWhoseAlterFails.set(
        "ExceptionItemV3Local",
        new Error("Timeout exceeded"),
      );

      let error: Error | undefined;

      try {
        await new SetMeasuredCodecsOnTelemetryColumns().migrate();
      } catch (err) {
        error = err as Error;
      }

      expect(error?.message).toBe(
        "SetMeasuredCodecsOnTelemetryColumns: could not set the codecs of ExceptionItemV3Local: Timeout exceeded",
      );
      expect(loggedMessages(errorSpy)).toContain(
        "SetMeasuredCodecsOnTelemetryColumns: failed on ExceptionItemV3Local:",
      );

      // The tables after it were still changed.
      expect(executedStatements()).toContain(
        "ALTER TABLE KubernetesCostAllocationV1Local ON CLUSTER 'oneuptime' MODIFY COLUMN podName CODEC(ZSTD(1))",
      );
    });
  });

  describe("normalizeCodec", () => {
    test.each([
      ["CODEC(DoubleDelta, ZSTD(1))", "DoubleDelta, ZSTD(1)"],
      ["CODEC(T64, ZSTD(1))", "T64,ZSTD(1)"],
      ["codec(zstd(1))", "ZSTD(1)"],
    ])("reads %s as %s", (written: string, declared: string) => {
      expect(normalizeCodec(written)).toBe(normalizeCodec(declared));
    });

    test.each([
      ["", "ZSTD(1)"],
      ["CODEC(DoubleDelta, ZSTD(1))", "ZSTD(1)"],
      ["CODEC(ZSTD(3))", "ZSTD(1)"],
    ])("tells %s from %s", (written: string, declared: string) => {
      expect(normalizeCodec(written)).not.toBe(normalizeCodec(declared));
    });
  });

  describe("its place in the migration chain", () => {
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

    test("is imported and registered exactly once", () => {
      expect(index).toContain(
        `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
      );
      expect(
        registered.filter((name: string): boolean => {
          return name === MIGRATION_NAME;
        }),
      ).toHaveLength(1);
    });

    test("runs after the migration that last set a codec on these tables, and before the two slots kept last", () => {
      const position: number = registered.indexOf(MIGRATION_NAME);

      for (const earlier of [
        "AddZstdCodecToTelemetryIdColumns",
        "AddTelemetryV3ColumnCodecs",
      ]) {
        expect(registered.indexOf(earlier)).toBeGreaterThan(-1);
        expect(position).toBeGreaterThan(registered.indexOf(earlier));
      }

      expect(registered.slice(-2)).toEqual([
        "BackfillIncidentCallTranscriptSignInAccount",
        "AddAuditLogMcpClientColumns",
      ]);
      expect(position).toBeLessThan(registered.length - 2);
    });
  });
});
