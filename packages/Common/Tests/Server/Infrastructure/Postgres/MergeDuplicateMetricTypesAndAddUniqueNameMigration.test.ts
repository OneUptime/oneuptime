import DuplicateRowMerge, {
  ColumnsTakenTogether,
  DuplicateRowMergeOptions,
  DuplicateRowMergeResult,
} from "../../../../Server/Infrastructure/Postgres/DuplicateRowMerge";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import {
  MAX_ATTEMPTS,
  METRIC_TYPE_MERGE,
  MergeDuplicateMetricTypesAndAddUniqueName1809188870000,
  UNIQUE_NAME_INDEX,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188870000-MergeDuplicateMetricTypesAndAddUniqueName";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import Entities from "../../../../Models/DatabaseModels/Index";
import MetricType from "../../../../Models/DatabaseModels/MetricType";
import logger from "../../../../Server/Utils/Logger";
import {
  DataSource,
  DefaultNamingStrategy,
  EntityMetadata,
  MigrationInterface,
  QueryRunner,
} from "typeorm";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * MergeDuplicateMetricTypesAndAddUniqueName (#12213), statement by statement
 * against a fake QueryRunner: MetricType's copies are merged, then the
 * unique index on ("projectId", "name") is built online - and, when a worker
 * of the version before created a copy in between (the build fails with
 * unique_violation), merged and built again, up to MAX_ATTEMPTS times - and
 * only then are ("projectId") and ("name") dropped, online.
 *
 * MergeDuplicateMetricTypesAndAddUniqueNamePostgres.test.ts runs it on
 * Postgres, on rows: the merge, the plans before and after, and two
 * concurrent creates.
 */

const MIGRATION_NAME: string =
  "MergeDuplicateMetricTypesAndAddUniqueName1809188870000";

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

const PROJECT_ID_INDEX: string = "IDX_d25bfc3fab2ebac8e977d88593";
const NAME_INDEX: string = "IDX_2dfba2253270684804431fd3c8";

const BUILD: string = `CREATE UNIQUE INDEX "${UNIQUE_NAME_INDEX}" ON "MetricType" ("projectId", "name") `;
const DROP_PROJECT_ID_INDEX: string = `DROP INDEX "public"."${PROJECT_ID_INDEX}"`;
const DROP_NAME_INDEX: string = `DROP INDEX "public"."${NAME_INDEX}"`;

const TRAILING_TIMESTAMP: RegExp = /(\d{13})$/;

const NOTHING_MERGED: DuplicateRowMergeResult = {
  groupsMerged: 0,
  rowsMerged: 0,
  referencesMoved: 0,
  twinsDropped: 0,
  twinsTakenIn: 0,
};

const UNIQUE_VIOLATION: Error = Object.assign(
  new Error(`could not create unique index "${UNIQUE_NAME_INDEX}"`),
  { code: "23505" },
);

let steps: Array<string>;
let buildFailures: Array<unknown>;

const runner: QueryRunner = {
  isTransactionActive: false,
  query: async (sql: string): Promise<void> => {
    steps.push(`query: ${sql}`);
  },
} as unknown as QueryRunner;

function timestampOf(migration: unknown): number {
  const match: RegExpMatchArray | null = (
    migration as { name: string }
  ).name.match(TRAILING_TIMESTAMP);
  return match ? Number(match[1]) : 0;
}

function migration(): MergeDuplicateMetricTypesAndAddUniqueName1809188870000 {
  return new MergeDuplicateMetricTypesAndAddUniqueName1809188870000();
}

describe("MergeDuplicateMetricTypesAndAddUniqueName", () => {
  beforeEach(() => {
    steps = [];
    buildFailures = [];

    jest
      .spyOn(DuplicateRowMerge, "merge")
      .mockImplementation(
        async (
          _queryRunner: QueryRunner,
          options: DuplicateRowMergeOptions,
        ): Promise<DuplicateRowMergeResult> => {
          steps.push(`merge: ${options.table}`);
          return NOTHING_MERGED;
        },
      );
    jest.spyOn(OnlineDdl, "createIndex").mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ): Promise<void> => {
      steps.push(`build: ${statement}`);
      const failure: unknown = buildFailures.shift();
      if (failure) {
        throw failure;
      }
    }) as never);
    jest.spyOn(OnlineDdl, "dropIndex").mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ): Promise<void> => {
      steps.push(`drop: ${statement}`);
    }) as never);
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      MergeDuplicateMetricTypesAndAddUniqueName1809188870000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return (
          candidate === MergeDuplicateMetricTypesAndAddUniqueName1809188870000
        );
      }),
    ).toHaveLength(1);
    expect(migration().name).toBe(MIGRATION_NAME);

    for (const earlier of registered.slice(0, position)) {
      expect(timestampOf(earlier)).toBeLessThan(timestampOf(migration()));
    }
  });

  test("runs outside a transaction: the builds and drops are online, each merge has a transaction of its own", () => {
    const instance: MigrationInterface & { transaction?: boolean } =
      migration();

    expect(instance.transaction).toBe(false);
  });

  test("merges the copies, builds the unique index online, and only then drops the two indexes it serves for", async () => {
    await migration().up(runner);

    expect(steps).toEqual([
      "merge: MetricType",
      `build: ${BUILD}`,
      `drop: ${DROP_PROJECT_ID_INDEX}`,
      `drop: ${DROP_NAME_INDEX}`,
    ]);
  });

  test("a copy created while the index was being built is merged, and the index built again", async () => {
    buildFailures = [UNIQUE_VIOLATION, UNIQUE_VIOLATION];

    await migration().up(runner);

    expect(steps).toEqual([
      "merge: MetricType",
      `build: ${BUILD}`,
      "merge: MetricType",
      `build: ${BUILD}`,
      "merge: MetricType",
      `build: ${BUILD}`,
      `drop: ${DROP_PROJECT_ID_INDEX}`,
      `drop: ${DROP_NAME_INDEX}`,
    ]);
    expect(logger.warn).toHaveBeenCalledTimes(2);
  });

  test("a translated unique violation (driverError) counts too", async () => {
    buildFailures = [
      Object.assign(new Error("query failed"), {
        driverError: { code: "23505" },
      }),
    ];

    await migration().up(runner);

    expect(
      steps.filter((step: string): boolean => {
        return step === "merge: MetricType";
      }),
    ).toHaveLength(2);
    expect(steps.slice(-2)).toEqual([
      `drop: ${DROP_PROJECT_ID_INDEX}`,
      `drop: ${DROP_NAME_INDEX}`,
    ]);
  });

  test(`after ${MAX_ATTEMPTS} attempts it gives up, saying why, and drops nothing`, async () => {
    buildFailures = Array.from({ length: MAX_ATTEMPTS }, (): Error => {
      return UNIQUE_VIOLATION;
    });

    await expect(migration().up(runner)).rejects.toBe(UNIQUE_VIOLATION);

    expect(
      steps.filter((step: string): boolean => {
        return step === "merge: MetricType";
      }),
    ).toHaveLength(MAX_ATTEMPTS);
    expect(
      steps.filter((step: string): boolean => {
        return step.startsWith("drop: ");
      }),
    ).toEqual([]);
  });

  test("any other failure of the build is thrown at once, without merging again or dropping anything", async () => {
    const lockTimeout: Error = Object.assign(
      new Error("canceling statement due to lock timeout"),
      { code: "55P03" },
    );
    buildFailures = [lockTimeout];

    await expect(migration().up(runner)).rejects.toBe(lockTimeout);

    expect(steps).toEqual(["merge: MetricType", `build: ${BUILD}`]);
  });

  test("down() builds the two indexes again, then drops the unique one online; merged rows stay merged", async () => {
    await migration().down(runner);

    expect(steps).toEqual([
      `query: CREATE INDEX "${NAME_INDEX}" ON "MetricType" ("name") `,
      `query: CREATE INDEX "${PROJECT_ID_INDEX}" ON "MetricType" ("projectId") `,
      `drop: DROP INDEX "public"."${UNIQUE_NAME_INDEX}"`,
    ]);
  });

  describe("what the merge compares and keeps", () => {
    const columnsTakenTogether: Array<string> = (
      METRIC_TYPE_MERGE.takenTogether || []
    ).flatMap((together: ColumnsTakenTogether): ReadonlyArray<string> => {
      return together.columns;
    });

    test("copies are what the index compares: the project and the name, exactly, among every row", () => {
      expect(METRIC_TYPE_MERGE.table).toBe("MetricType");
      expect(METRIC_TYPE_MERGE.duplicateKey).toBe(`"projectId", "name"`);
      // A metric type is deleted, never marked so: the index holds every row.
      expect(METRIC_TYPE_MERGE.where).toBe("TRUE");
      expect(BUILD).toContain(`("projectId", "name")`);
      expect(BUILD).not.toContain("WHERE");
    });

    test("the counter semantics come from the copy written last, a description and a unit from one that has one", () => {
      expect(METRIC_TYPE_MERGE.latestBy).toBe("updatedAt");
      expect([...METRIC_TYPE_MERGE.latestOf].sort()).toEqual([
        "aggregationTemporality",
        "isMonotonic",
      ]);
      expect(METRIC_TYPE_MERGE.keptOrFirstOf).toEqual([]);
      expect(METRIC_TYPE_MERGE.takenTogether).toEqual([
        { columns: ["description"], where: `member."description" <> ''` },
        { columns: ["unit"], where: `member."unit" <> ''` },
      ]);
    });

    test("never takes what makes the row itself - its id, project or name - from a copy, and a column by one rule only", () => {
      const taken: Array<string> = [
        ...METRIC_TYPE_MERGE.latestOf,
        ...METRIC_TYPE_MERGE.keptOrFirstOf,
        ...columnsTakenTogether,
      ];

      for (const own of ["_id", "projectId", "name", "createdAt"]) {
        expect(taken).not.toContain(own);
      }
      expect(new Set(taken).size).toBe(taken.length);
    });

    test("every column it takes is a column of the model", () => {
      const model: MetricType = new MetricType();

      for (const column of [
        ...METRIC_TYPE_MERGE.latestOf,
        ...columnsTakenTogether,
        METRIC_TYPE_MERGE.latestBy,
      ]) {
        expect([column, Boolean(model.getTableColumnMetadata(column))]).toEqual(
          [column, true],
        );
      }
    });
  });

  describe("the model", () => {
    let metadata: EntityMetadata;

    beforeAll(async () => {
      // Metadata is built without connecting to any database.
      const dataSource: DataSource = new DataSource({
        type: "postgres",
        entities: Entities,
      });

      await (
        dataSource as unknown as { buildMetadatas: () => Promise<void> }
      ).buildMetadatas();
      metadata = dataSource.getMetadata(MetricType);
      // Every model, compiled and read: over the 5 s default on a busy runner.
    }, 300_000);

    const columnsOf: (index: IndexMetadata) => Array<string> = (
      index: IndexMetadata,
    ): Array<string> => {
      return index.columns.map((column: { databaseName: string }): string => {
        return column.databaseName;
      });
    };

    test("declares the unique index the migration builds, under the name the generator gives it", () => {
      const unique: Array<IndexMetadata> = metadata.indices.filter(
        (index: IndexMetadata): boolean => {
          return index.isUnique;
        },
      );

      expect(
        unique.map((index: IndexMetadata): [string, Array<string>] => {
          return [index.name, columnsOf(index)];
        }),
      ).toEqual([[UNIQUE_NAME_INDEX, ["projectId", "name"]]]);
      expect(UNIQUE_NAME_INDEX).toBe(
        NAMING.indexName("MetricType", ["projectId", "name"]),
      );
      expect(unique[0]!.where).toBeFalsy();
    });

    test("declares no index on the project or the name alone: the unique index serves them", () => {
      const names: Array<string> = metadata.indices.map(
        (index: IndexMetadata): string => {
          return index.name;
        },
      );

      expect(names).not.toContain(PROJECT_ID_INDEX);
      expect(names).not.toContain(NAME_INDEX);
      expect(PROJECT_ID_INDEX).toBe(
        NAMING.indexName("MetricType", ["projectId"]),
      );
      expect(NAME_INDEX).toBe(NAMING.indexName("MetricType", ["name"]));

      for (const index of metadata.indices) {
        expect([index.name, columnsOf(index)]).not.toEqual([
          index.name,
          ["projectId"],
        ]);
        expect([index.name, columnsOf(index)]).not.toEqual([
          index.name,
          ["name"],
        ]);
      }
    });
  });
});
