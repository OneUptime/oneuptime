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
 * #12537: every read of session headers by id - a page of the session list
 * (`sessionId IN (<the page's ids>)`, #12248), the player's read of one
 * session, the sessions a narrowed list's semi-join found - is pruned only
 * by the bloom filter of sessionId: the table is sorted by start time.
 * idx_session_id let 1% of the granules holding none of a set's ids through
 * for each id, so a fifth of a week's granules for a page of 20. Its
 * successor, idx_session_id_v2, lets 0.1% through. Boot schema-sync adds its
 * DEFINITION; this migration builds it for the parts the table already has,
 * in the background, and leaves idx_session_id where an install has it.
 *
 * What is pinned:
 *
 *   - the model declares idx_session_id_v2 on sessionId, a bloom filter at
 *     0.001 per granule, and no other index of that name in any model;
 *   - the two statements: ADD INDEX IF NOT EXISTS with the model's own
 *     definition, then MATERIALIZE INDEX - on the local storage table, ON
 *     CLUSTER, in that order, the MATERIALIZE queued without waiting for it
 *     (mutations_sync = 0) - and nothing that drops idx_session_id;
 *   - a table that does not exist is skipped, a failure fails the migration
 *     naming the table, it is safe to run again, its rollback does nothing,
 *     it runs on the clustered schema instead of being baselined, and it is
 *     registered once, before the two slots kept last.
 *
 * TightenRumSessionIdBloomFilterClickhouse.test.ts runs it against a real
 * ClickHouse server: what each filter leaves of a page's granules, and
 * that MATERIALIZE INDEX builds the new one for parts written before it.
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
import AnalyticsModels from "Common/Models/AnalyticsModels/Index";
import RumSession, {
  RUM_SESSION_ID_INDEX_NAME,
} from "Common/Models/AnalyticsModels/RumSession";
import {
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import { MaterializeInBackgroundOptions } from "../../../FeatureSet/Workers/DataMigrations/MaterializeAttributeValuesIndex";
import TightenRumSessionIdBloomFilter from "../../../FeatureSet/Workers/DataMigrations/TightenRumSessionIdBloomFilter";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;
type ModelType = { new (): AnalyticsBaseModel };

const metricService: { execute: MockFunction } = MetricService as unknown as {
  execute: MockFunction;
};

const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

const MIGRATION_NAME: string = "TightenRumSessionIdBloomFilter";

const DEFINITION: string =
  "idx_session_id_v2 sessionId TYPE bloom_filter(0.001) GRANULARITY 1";

const EXPECTED_STATEMENTS: Array<string> = [
  `ALTER TABLE RumSessionV1Local ON CLUSTER 'oneuptime' ADD INDEX IF NOT EXISTS ${DEFINITION}`,
  "ALTER TABLE RumSessionV1Local ON CLUSTER 'oneuptime' MATERIALIZE INDEX idx_session_id_v2",
];

const DESTRUCTIVE: RegExp = /DROP|DELETE|CLEAR|MODIFY|UPDATE|SETTINGS/;

let savedClusterName: string | undefined;
let tableExists: boolean;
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

  tableExists = true;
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
  migrationUtil.tableExists.mockImplementation(async (): Promise<boolean> => {
    return tableExists;
  });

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

  infoSpy.mockRestore();
  warnSpy.mockRestore();
  errorSpy.mockRestore();
});

describe("TightenRumSessionIdBloomFilter", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: TightenRumSessionIdBloomFilter =
        new TightenRumSessionIdBloomFilter();

      expect(migration).toBeInstanceOf(DataMigrationBase);
      // The runner records it by this name: renaming it would run it again.
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      expect(new TightenRumSessionIdBloomFilter().runsInClusterMode()).toBe(
        true,
      );
    });

    test("the session headers declare a bloom filter of sessionId at 0.1% a granule, under a name of its own", () => {
      const column: AnalyticsTableColumn | undefined =
        TightenRumSessionIdBloomFilter.getIndexedColumn(new RumSession());

      expect(RUM_SESSION_ID_INDEX_NAME).toBe("idx_session_id_v2");
      expect(column?.key).toBe("sessionId");
      expect(column?.skipIndex).toEqual({
        name: RUM_SESSION_ID_INDEX_NAME,
        type: SkipIndexType.BloomFilter,
        params: [0.001],
        granularity: 1,
      });
      expect(StatementGenerator.toSkipIndexDefinition(column!)).toBe(
        DEFINITION,
      );
    });

    /*
     * Not idx_session_id with new params: an install's parts hold that
     * index's filters at 1%, and a definition at another rate under the
     * same name would read them as filters they are not. Under its own
     * name the new index is built beside the old one, never in its files.
     */
    test("no model declares idx_session_id on the session headers any more, and only they declare the new one", async () => {
      const declaring: Array<string> = AnalyticsModels.map(
        (modelType: ModelType): AnalyticsBaseModel => {
          return new modelType();
        },
      )
        .filter((model: AnalyticsBaseModel): boolean => {
          return Boolean(
            TightenRumSessionIdBloomFilter.getIndexedColumn(model),
          );
        })
        .map((model: AnalyticsBaseModel): string => {
          return model.tableName;
        });

      expect(declaring).toEqual(["RumSessionV1"]);

      const sessionHeaderIndexes: Array<string> = new RumSession().tableColumns
        .filter((column: AnalyticsTableColumn): boolean => {
          return Boolean(column.skipIndex);
        })
        .map((column: AnalyticsTableColumn): string => {
          return column.skipIndex!.name;
        });

      expect(sessionHeaderIndexes).toContain(RUM_SESSION_ID_INDEX_NAME);
      expect(sessionHeaderIndexes).not.toContain("idx_session_id");

      await new TightenRumSessionIdBloomFilter().migrate();

      for (const statement of executedStatements()) {
        expect(statement).toContain("ALTER TABLE RumSessionV1Local ");
      }
    });
  });

  describe("the statements", () => {
    test("add the definition if it is missing, then queue its build, on the local storage table", async () => {
      await new TightenRumSessionIdBloomFilter().migrate();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
      expect(migrationUtil.tableExists).toHaveBeenCalledWith(
        "RumSessionV1Local",
      );

      for (const statement of executedStatements()) {
        // idx_session_id stays: it is not dropped, cleared or changed.
        expect(statement).not.toMatch(DESTRUCTIVE);
        expect(statement).not.toMatch(/\bidx_session_id\b/);
        // The whole table: a partition clause would leave the other days unindexed.
        expect(statement).not.toContain("IN PARTITION");
      }
    });

    test("name the cluster from CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "ext_cluster";

      await new TightenRumSessionIdBloomFilter().migrate();

      for (const statement of executedStatements()) {
        expect(statement).toContain(" ON CLUSTER 'ext_cluster' ");
      }
    });

    test("add the definition through the migration connection, and queue the build without waiting for it", async () => {
      await new TightenRumSessionIdBloomFilter().migrate();

      const options: Array<ClickhouseExecuteOptions> = executedOptions();

      expect(options[0]).toBe(MigrationExecuteOptions);
      expect(options[1]).toBe(MaterializeInBackgroundOptions);
      expect(
        MaterializeInBackgroundOptions.clickhouseSettings?.mutations_sync,
      ).toBe("0");
    });
  });

  describe("when something is missing or fails", () => {
    test("a table that does not exist yet is skipped: it is created with the index", async () => {
      tableExists = false;

      await new TightenRumSessionIdBloomFilter().migrate();

      expect(executedStatements()).toEqual([]);
      expect(loggedMessages(infoSpy)).toContain(
        "TightenRumSessionIdBloomFilter: RumSessionV1Local does not exist; nothing to build.",
      );
    });

    test("a definition that cannot be added is not built over, and the migration fails naming the table", async () => {
      failing = "ADD INDEX";

      await expect(
        new TightenRumSessionIdBloomFilter().migrate(),
      ).rejects.toThrow(
        "TightenRumSessionIdBloomFilter: could not build idx_session_id_v2 on RumSessionV1Local: Code: 159.",
      );
      expect(executedStatements()).toEqual([EXPECTED_STATEMENTS[0]]);
      expect(loggedMessages(errorSpy)).toContain(
        "TightenRumSessionIdBloomFilter: failed on RumSessionV1Local:",
      );
    });

    test("a build that cannot be queued fails the migration, so the runner tries again", async () => {
      failing = "MATERIALIZE";

      await expect(
        new TightenRumSessionIdBloomFilter().migrate(),
      ).rejects.toThrow("RumSessionV1Local");
      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
    });

    test("a model that no longer declares the index is skipped with a warning", async () => {
      const getIndexedColumn: MockSpy = jest
        .spyOn(TightenRumSessionIdBloomFilter, "getIndexedColumn")
        .mockReturnValue(undefined);

      await new TightenRumSessionIdBloomFilter().migrate();

      getIndexedColumn.mockRestore();

      expect(executedStatements()).toEqual([]);
      expect(loggedMessages(warnSpy)).toContain(
        "TightenRumSessionIdBloomFilter: RumSessionV1 does not declare idx_session_id_v2; skipping.",
      );
    });
  });

  describe("running it again, and rolling it back", () => {
    test("is safe to run again: the same statements, which add nothing and read nothing twice", async () => {
      await new TightenRumSessionIdBloomFilter().migrate();
      await new TightenRumSessionIdBloomFilter().migrate();

      expect(executedStatements()).toEqual([
        ...EXPECTED_STATEMENTS,
        ...EXPECTED_STATEMENTS,
      ]);
    });

    test("rollback drops nothing: idx_session_id is still there, and the new index only rules granules out", async () => {
      await expect(
        new TightenRumSessionIdBloomFilter().rollback(),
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
      expect(registered.slice(-2)).toEqual([
        "BackfillIncidentCallTranscriptSignInAccount",
        "AddAuditLogMcpClientColumns",
      ]);
      expect(registered.indexOf(MIGRATION_NAME)).toBeLessThan(
        registered.length - 2,
      );
    });
  });
});
