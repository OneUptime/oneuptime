import Entities from "../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import MonitorTemplateChange from "../../../../Models/DatabaseModels/MonitorTemplateChange";
import NetworkDeviceDiscoveryImport from "../../../../Models/DatabaseModels/NetworkDeviceDiscoveryImport";
import Project from "../../../../Models/DatabaseModels/Project";
import { IndexWhatCrossProjectSweepsRead1809189230000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189230000-IndexWhatCrossProjectSweepsRead";
import MonitorTemplateChangeService from "../../../../Server/Services/MonitorTemplateChangeService";
import NetworkDeviceDiscoveryImportService from "../../../../Server/Services/NetworkDeviceDiscoveryImportService";
import ProjectService from "../../../../Server/Services/ProjectService";
import Query from "../../../../Server/Types/Database/Query";
import QueryUtil from "../../../../Server/Types/Database/QueryUtil";
import InvestigationLimitCatchUp from "../../../../Server/Utils/AI/SRE/InvestigationLimitCatchUp";
import logger from "../../../../Server/Utils/Logger";
import MonitorTemplateChangeRunner from "../../../../Server/Utils/Monitor/MonitorTemplateChangeRunner";
import DiscoveryImportRunner from "../../../../Server/Utils/NetworkDiscovery/DiscoveryImportRunner";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  DataSource,
  EntityMetadata,
  FindManyOptions,
  FindOptionsWhere,
  ObjectLiteral,
  QueryRunner,
  SelectQueryBuilder,
} from "typeorm";

/*
 * THE SWEEPS THAT READ ACROSS EVERY PROJECT READ AN INDEX OF WHAT THEY LOOK
 * FOR, ON POSTGRES (#12214).
 *
 * IndexWhatCrossProjectSweepsRead builds a partial index of the rows each of
 * three reads with no project looks for. Each read is the code's own - the
 * query, columns, order and limit it hands its service, taken from a stubbed
 * service and written as DatabaseService.findBy writes it - run on copies of
 * the three tables (public's columns and indexes, but the migration's) that
 * hold many rows no read wants and a few it does, before and after the
 * migration runs:
 *
 *   - the sweep of the template changes and of the discovery imports a dead
 *     worker left (MonitorTemplateChangeRunner.sweep and
 *     DiscoveryImportRunner.sweep, every minute: those still going and quiet
 *     since the cutoff, oldest first): before, a read of the whole table or
 *     of an index of every row, then a Sort; after, an Index Scan of the new
 *     index alone, in the sweep's order, with no Sort;
 *   - the AI limit catch-up's reads of the projects a daily limit stopped
 *     lately (InvestigationLimitCatchUp.getProjectIds, every five minutes):
 *     before, a scan of the whole "Project" table; after, a scan of the new
 *     index alone;
 *   - each read finds the same rows, in the same order, before and after;
 *   - each new index holds only the rows its read can want: one leaf page;
 *   - a change's and an import's progress writes, which move "updatedAt",
 *     stay HOT: the new index names no column they move;
 *   - up() run again leaves the four as they are; down() drops them.
 *
 * Opt in with RUN_POSTGRES_CROSS_PROJECT_SWEEP_INDEX_TESTS=true against a
 * Postgres migrated to the current head, e.g.
 *
 *   RUN_POSTGRES_CROSS_PROJECT_SWEEP_INDEX_TESTS=true \
 *   CROSS_PROJECT_SWEEP_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   CROSS_PROJECT_SWEEP_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/CrossProjectSweepIndexesPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' columns and indexes are copied from public, into a uniquely named
 * schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_CROSS_PROJECT_SWEEP_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

const MIGRATION: IndexWhatCrossProjectSweepsRead1809189230000 =
  new IndexWhatCrossProjectSweepsRead1809189230000();

// Finished changes and imports, which no sweep wants.
const FINISHED_ROWS: number = 20_000;

// Projects; a few reached a daily limit lately, a few long ago.
const PROJECTS: number = 20_000;

/*
 * Projects a limit stopped lately - within the catch-up's 48 hours - and
 * long ago, by limit. A project can be in both limits' lists.
 */
const STOPPED: Record<string, { lately: number; longAgo: number }> = {
  aiDailyTokenLimitReachedAt: { lately: 7, longAgo: 30 },
  aiDailySpendLimitReachedAt: { lately: 3, longAgo: 40 },
};

// The four indexes, by what each is of.
const INDEX_OF_STILL_GOING: Record<string, string> = {
  MonitorTemplateChange: "IDX_73d9875e03fdc30119e5e8a4f4",
  NetworkDeviceDiscoveryImport: "IDX_6c47d14df6ebc37a2a381fafda",
};
const INDEX_OF_LIMIT: Record<string, string> = {
  aiDailyTokenLimitReachedAt: "IDX_59e94580098667b693a104cd9a",
  aiDailySpendLimitReachedAt: "IDX_79e15d9232cc1d3980dd0337ad",
};
const MIGRATIONS_INDEXES: Array<string> = [
  ...Object.values(INDEX_OF_STILL_GOING),
  ...Object.values(INDEX_OF_LIMIT),
];

const TABLES: Array<string> = [
  "MonitorTemplateChange",
  "NetworkDeviceDiscoveryImport",
  "Project",
];

// A pg_get_indexdef's table: public's, as it names it.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// What a read hands its service's findBy.
interface FindByArgs {
  query: Query<BaseModel>;
  select: Record<string, boolean>;
  sort?: Record<string, SortOrder> | undefined;
  limit: number;
  skip: number;
}

// One of the reads the migration is for, and the index it should read.
interface Read {
  name: string;
  table: string;
  model: { new (): BaseModel };
  index: string;
  findBy: FindByArgs;
}

interface Plan {
  indexes: Array<string>;
  sorts: boolean;
  readsWholeTable: boolean;
}

type FindBy = (args: FindByArgs) => Promise<Array<unknown>>;

function nodesOf(plan: JSONObject): Array<JSONObject> {
  return [
    plan,
    ...((plan["Plans"] as Array<JSONObject> | undefined) || []).flatMap(
      (child: JSONObject): Array<JSONObject> => {
        return nodesOf(child);
      },
    ),
  ];
}

function summaryOf(plan: JSONObject): Plan {
  const nodes: Array<JSONObject> = nodesOf(plan);

  return {
    indexes: nodes
      .filter((node: JSONObject): boolean => {
        return typeof node["Index Name"] === "string";
      })
      .map((node: JSONObject): string => {
        return node["Index Name"] as string;
      }),
    sorts: nodes.some((node: JSONObject): boolean => {
      return (
        node["Node Type"] === "Sort" || node["Node Type"] === "Incremental Sort"
      );
    }),
    readsWholeTable: nodes.some((node: JSONObject): boolean => {
      return node["Node Type"] === "Seq Scan";
    }),
  };
}

// What the code hands a service's findBy while it runs, the service stubbed to find nothing.
async function findByArgsOf(
  service: unknown,
  run: () => Promise<unknown>,
): Promise<Array<FindByArgs>> {
  const findBy: jest.Mock<FindBy> = jest
    .spyOn(service as { findBy: FindBy }, "findBy")
    .mockResolvedValue([]) as unknown as jest.Mock<FindBy>;

  try {
    await run();

    return findBy.mock.calls.map((call: Parameters<FindBy>): FindByArgs => {
      return call[0];
    });
  } finally {
    findBy.mockRestore();
  }
}

/*
 * A read as DatabaseService.findBy hands it to TypeORM: its query serialized
 * (QueryUtil.serializeQuery), the id always among the columns, the order
 * asked for - newest first when none was (getReadSort) - and the id after
 * it, to break ties.
 */
function findOptionsOf(read: Read): FindManyOptions<ObjectLiteral> {
  const sort: Record<string, SortOrder> =
    read.findBy.sort && Object.keys(read.findBy.sort).length > 0
      ? read.findBy.sort
      : { createdAt: SortOrder.Descending };

  return {
    where: QueryUtil.serializeQuery(
      read.model,
      read.findBy.query,
    ) as unknown as FindOptionsWhere<ObjectLiteral>,
    select: { ...read.findBy.select, _id: true },
    order: { ...sort, _id: sort["_id"] || SortOrder.Ascending },
    take: read.findBy.limit,
    skip: read.findBy.skip,
  };
}

describePostgres(
  "the sweeps that read across every project read an index of what they look for, on Postgres (#12214)",
  () => {
    const schema: string = `sweep_indexes_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let database: DataSource;
    let reads: Array<Read> = [];

    // Each read's rows as it found them before the migration: ids, in order.
    const foundBefore: Map<string, Array<string>> = new Map();

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const copyOf: (table: string) => string = (table: string): string => {
      return `"${schema}"."${table}"`;
    };

    // Runs a migration step on the copies: its statements name public's indexes.
    const runOnCopies: (
      step: (runner: QueryRunner) => Promise<void>,
    ) => Promise<void> = async (
      step: (runner: QueryRunner) => Promise<void>,
    ): Promise<void> => {
      const runner: QueryRunner = database.createQueryRunner();
      const runQuery: QueryRunner["query"] = runner.query.bind(runner);

      runner.query = ((statement: string, parameters?: Array<unknown>) => {
        return runQuery(
          statement.split(`"public".`).join(`"${schema}".`),
          parameters,
        );
      }) as QueryRunner["query"];

      try {
        await runner.connect();
        // CREATE INDEX "IDX_..." ON "Project": the copy, first on the search path.
        await step(runner);
      } finally {
        await runner.release();
      }
    };

    // The migration runs once, by whichever test needs it first.
    let migrated: Promise<void> | null = null;
    const migrateOnce: () => Promise<void> = (): Promise<void> => {
      /*
       * No ANALYZE after: the build counted each new index's entries
       * exactly, where ANALYZE would estimate them from a sample.
       */
      migrated =
        migrated ||
        runOnCopies((runner: QueryRunner) => {
          return MIGRATION.up(runner);
        });
      return migrated;
    };

    const metadataOf: (table: string) => EntityMetadata = (
      table: string,
    ): EntityMetadata => {
      const metadata: EntityMetadata | undefined =
        database.entityMetadatas.find((candidate: EntityMetadata): boolean => {
          return (
            candidate.tableName === table && candidate.tableType !== "junction"
          );
        });

      if (!metadata) {
        throw new Error(`No model is the table ${table}`);
      }

      return metadata;
    };

    // A read's statement on its table's copy, as TypeORM writes it, and the alias of its ids.
    const statementOf: (read: Read) => {
      sql: string;
      parameters: Array<unknown>;
      idAlias: string;
    } = (
      read: Read,
    ): { sql: string; parameters: Array<unknown>; idAlias: string } => {
      const builder: SelectQueryBuilder<ObjectLiteral> = database
        .getRepository<ObjectLiteral>(metadataOf(read.table).target)
        .createQueryBuilder()
        .setFindOptions(findOptionsOf(read));
      const [sql, parameters] = builder.getQueryAndParameters();

      return { sql, parameters, idAlias: `${builder.alias}__id` };
    };

    const planOf: (read: Read) => Promise<Plan> = async (
      read: Read,
    ): Promise<Plan> => {
      const { sql, parameters } = statementOf(read);
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await query(`EXPLAIN (FORMAT JSON) ${sql}`, parameters);

      return summaryOf(rows[0]!["QUERY PLAN"][0]!.Plan);
    };

    const idsFound: (read: Read) => Promise<Array<string>> = async (
      read: Read,
    ): Promise<Array<string>> => {
      const { sql, parameters, idAlias } = statementOf(read);

      return (await query(sql, parameters)).map(
        (row: Record<string, string>): string => {
          return row[idAlias]!;
        },
      );
    };

    // The copy's valid indexes, by name.
    const indexNamesOf: (table: string) => Promise<Array<string>> = async (
      table: string,
    ): Promise<Array<string>> => {
      return (
        await query(
          `SELECT ic.relname AS name FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid
            ORDER BY 1`,
          [copyOf(table)],
        )
      ).map((row: { name: string }): string => {
        return row.name;
      });
    };

    // An index of the copies: which it is, the entries its build counted, and its pages.
    const indexOf: (
      index: string,
    ) => Promise<{ oid: number; entries: number; pages: number }> = async (
      index: string,
    ): Promise<{ oid: number; entries: number; pages: number }> => {
      const rows: Array<{ oid: number; entries: number; pages: number }> =
        await query(
          `SELECT c.oid::int AS oid, c.reltuples::int AS entries,
                  (pg_relation_size(c.oid) / current_setting('block_size')::int)::int AS pages
             FROM pg_class c
             JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = $1 AND c.relname = $2`,
          [schema, index],
        );

      if (!rows[0]) {
        throw new Error(`The copies have no index ${index}`);
      }

      return rows[0];
    };

    // Public's indexes of a table, but the migration's, built on the filled copy.
    const copyIndexes: (table: string) => Promise<void> = async (
      table: string,
    ): Promise<void> => {
      const indexes: Array<{ name: string; definition: string }> = await query(
        `SELECT ic.relname AS name, pg_get_indexdef(i.indexrelid) AS definition
           FROM pg_index i
           JOIN pg_class ic ON ic.oid = i.indexrelid
          WHERE i.indrelid = $1::regclass AND i.indisvalid`,
        [`public."${table}"`],
      );

      for (const index of indexes) {
        if (MIGRATIONS_INDEXES.includes(index.name)) {
          continue;
        }

        if (!ON_TABLE.test(index.definition)) {
          throw new Error(
            `Cannot copy an index of ${table}: ${index.definition}`,
          );
        }

        // Under its own name, in the copy's schema: an index lives beside its table.
        await query(
          index.definition.replace(ON_TABLE, ` ON ${copyOf(table)} USING `),
        );
      }
    };

    // The column a change or an import lists what it works on in.
    const listColumnOf: (table: string) => string = (table: string): string => {
      return table === "MonitorTemplateChange" ? "monitorIds" : "hosts";
    };

    beforeAll(async () => {
      for (const silenced of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, silenced).mockImplementation((): void => {
          return undefined;
        });
      }

      // The reads, as the code makes them.
      const now: Date = new Date();
      const [changesSweep] = await findByArgsOf(
        MonitorTemplateChangeService,
        () => {
          return MonitorTemplateChangeRunner.sweep(now);
        },
      );
      const [importsSweep] = await findByArgsOf(
        NetworkDeviceDiscoveryImportService,
        () => {
          return DiscoveryImportRunner.sweep(now);
        },
      );
      const catchUp: Array<FindByArgs> = await findByArgsOf(
        ProjectService,
        () => {
          return InvestigationLimitCatchUp.getProjectIds();
        },
      );

      reads = [
        {
          name: "the sweep of template changes",
          table: "MonitorTemplateChange",
          model: MonitorTemplateChange,
          index: INDEX_OF_STILL_GOING["MonitorTemplateChange"]!,
          findBy: changesSweep!,
        },
        {
          name: "the sweep of discovery imports",
          table: "NetworkDeviceDiscoveryImport",
          model: NetworkDeviceDiscoveryImport,
          index: INDEX_OF_STILL_GOING["NetworkDeviceDiscoveryImport"]!,
          findBy: importsSweep!,
        },
        ...catchUp.map((findBy: FindByArgs): Read => {
          const column: string = Object.keys(findBy.query)[0]!;

          return {
            name: `the catch-up's read of ${column}`,
            table: "Project",
            model: Project,
            index: INDEX_OF_LIMIT[column]!,
            findBy,
          };
        }),
      ];

      database = new DataSource({
        type: "postgres",
        host:
          process.env["CROSS_PROJECT_SWEEP_INDEX_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["CROSS_PROJECT_SWEEP_INDEX_TEST_DATABASE_PORT"] ||
            process.env["DATABASE_PORT"] ||
            5432,
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["CROSS_PROJECT_SWEEP_INDEX_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        // Its search_path on the copies.
        extra: { options: `-c search_path=${schema}`, max: 2 },
      });
      await database.initialize();
      await query(`CREATE SCHEMA "${schema}"`);

      // Each table's columns, defaults and checks; its indexes once it is filled.
      for (const table of TABLES) {
        await query(
          `CREATE TABLE ${copyOf(table)} (LIKE public."${table}" INCLUDING ALL EXCLUDING INDEXES)`,
        );
      }

      await query(
        `INSERT INTO ${copyOf("Project")} ("_id", "version", "name", "slug")
         SELECT gen_random_uuid(), 1, 'Project ' || g, 'project-' || g
           FROM generate_series(1, $1::int) AS g`,
        [PROJECTS],
      );

      for (const [column, stopped] of Object.entries(STOPPED)) {
        // Within the last 40 hours: the catch-up looks back 48.
        await query(
          `UPDATE ${copyOf("Project")} SET "${column}" = now() - random() * interval '40 hours'
            WHERE "_id" IN (SELECT "_id" FROM ${copyOf("Project")} ORDER BY random() LIMIT $1)`,
          [stopped.lately],
        );
        // Ten to thirty days ago.
        await query(
          `UPDATE ${copyOf("Project")} SET "${column}" = now() - interval '10 days' - random() * interval '20 days'
            WHERE "_id" IN (SELECT "_id" FROM ${copyOf("Project")}
                             WHERE "${column}" IS NULL ORDER BY random() LIMIT $1)`,
          [stopped.longAgo],
        );
      }

      const projectIds: Array<string> = (
        await query(
          `SELECT "_id" FROM ${copyOf("Project")} ORDER BY "_id" LIMIT 100`,
        )
      ).map((row: { _id: string }): string => {
        return row._id;
      });

      for (const table of Object.keys(INDEX_OF_STILL_GOING)) {
        // Finished, one a minute over two weeks, across 100 projects: no sweep wants them.
        await query(
          `INSERT INTO ${copyOf(table)} ("_id", "version", "projectId", "status", "settings",
                                         "${listColumnOf(table)}", "results", "progress",
                                         "createdAt", "updatedAt", "resumeCount")
           SELECT gen_random_uuid(), 3, ($2::uuid[])[1 + g % 100],
                  (ARRAY['Completed', 'Failed', 'Stopped'])[1 + g % 3],
                  '{}'::jsonb, '[]'::jsonb, '[]'::jsonb, '{"done": 3, "total": 3}'::jsonb,
                  now() - g * interval '1 minute', now() - g * interval '1 minute' + interval '20 seconds', 0
             FROM generate_series(1, $1::int) AS g`,
          [FINISHED_ROWS, projectIds],
        );

        /*
         * Still going, on pages with room - so that only an index can stop a
         * write to one being HOT: two quiet past the sweep's two minutes (its
         * work), two moving, and one deleted, which no sweep wants.
         */
        await query(`ALTER TABLE ${copyOf(table)} SET (fillfactor = 10)`);
        await query(
          `INSERT INTO ${copyOf(table)} ("_id", "version", "projectId", "status", "settings",
                                         "${listColumnOf(table)}", "results", "progress",
                                         "createdAt", "updatedAt", "deletedAt", "resumeCount")
           SELECT gen_random_uuid(), 2, ($1::uuid[])[s.n], s.status,
                  '{}'::jsonb, '[]'::jsonb, '[]'::jsonb, '{}'::jsonb,
                  now() - s.age, now() - s.quiet, s.deleted, 0
             FROM (VALUES (1, 'Running', interval '1 hour', interval '10 minutes', NULL::timestamptz),
                          (2, 'Queued', interval '30 minutes', interval '20 minutes', NULL::timestamptz),
                          (3, 'Running', interval '1 minute', interval '5 seconds', NULL::timestamptz),
                          (4, 'Queued', interval '10 seconds', interval '10 seconds', NULL::timestamptz),
                          (5, 'Running', interval '2 hours', interval '1 hour', now() - interval '1 hour'))
                  AS s(n, status, age, quiet, deleted)`,
          [projectIds],
        );
      }

      for (const table of TABLES) {
        await copyIndexes(table);
        await query(`ANALYZE ${copyOf(table)}`);
      }
    }, 600_000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    test("the reads are the code's: the two sweeps, and the catch-up's read of each limit", () => {
      expect(
        reads.map((read: Read): string => {
          return `${read.table}: ${read.index}`;
        }),
      ).toEqual([
        `MonitorTemplateChange: ${INDEX_OF_STILL_GOING["MonitorTemplateChange"]}`,
        `NetworkDeviceDiscoveryImport: ${INDEX_OF_STILL_GOING["NetworkDeviceDiscoveryImport"]}`,
        `Project: ${INDEX_OF_LIMIT["aiDailyTokenLimitReachedAt"]}`,
        `Project: ${INDEX_OF_LIMIT["aiDailySpendLimitReachedAt"]}`,
      ]);
    });

    test("before the migration, each read reads the whole table, or an index of every row, and sorts what it found", async () => {
      for (const table of TABLES) {
        for (const index of MIGRATIONS_INDEXES) {
          expect(await indexNamesOf(table)).not.toContain(index);
        }
      }

      for (const read of reads) {
        const plan: Plan = await planOf(read);

        expect({
          read: read.name,
          readsAllOrSorts: plan.readsWholeTable || plan.sorts,
        }).toEqual({ read: read.name, readsAllOrSorts: true });

        foundBefore.set(read.name, await idsFound(read));
      }

      // Two quiet changes, two quiet imports; the projects a limit stopped lately.
      expect(
        reads.map((read: Read): number => {
          return foundBefore.get(read.name)!.length;
        }),
      ).toEqual([
        2,
        2,
        STOPPED["aiDailyTokenLimitReachedAt"]!.lately,
        STOPPED["aiDailySpendLimitReachedAt"]!.lately,
      ]);
    });

    test("up() builds the four, each valid, on its copy", async () => {
      await migrateOnce();

      for (const read of reads) {
        expect(await indexNamesOf(read.table)).toContain(read.index);
      }
    });

    test("after it, each read scans its new index alone - the sweeps in their order, with no Sort - and finds the same rows in the same order", async () => {
      await migrateOnce();

      for (const read of reads) {
        const plan: Plan = await planOf(read);

        expect({
          read: read.name,
          indexes: plan.indexes,
          readsWholeTable: plan.readsWholeTable,
        }).toEqual({
          read: read.name,
          indexes: [read.index],
          readsWholeTable: false,
        });

        // The sweeps read oldest first, the index's order; the catch-up sorts the few it found.
        if (read.table !== "Project") {
          expect({ read: read.name, sorts: plan.sorts }).toEqual({
            read: read.name,
            sorts: false,
          });
        }

        expect({ read: read.name, found: await idsFound(read) }).toEqual({
          read: read.name,
          found: foundBefore.get(read.name),
        });
      }
    });

    test("each new index holds only the rows its read can want: one leaf page", async () => {
      await migrateOnce();

      const held: Record<string, { entries: number; pages: number }> = {};

      for (const index of MIGRATIONS_INDEXES) {
        const { entries, pages } = await indexOf(index);

        held[index] = { entries, pages };
      }

      // The meta page and one leaf each.
      expect(held).toEqual({
        // The four still going and not deleted, of FINISHED_ROWS + 5.
        [INDEX_OF_STILL_GOING["MonitorTemplateChange"]!]: {
          entries: 4,
          pages: 2,
        },
        [INDEX_OF_STILL_GOING["NetworkDeviceDiscoveryImport"]!]: {
          entries: 4,
          pages: 2,
        },
        // Every project a limit ever stopped, of PROJECTS.
        [INDEX_OF_LIMIT["aiDailyTokenLimitReachedAt"]!]: {
          entries:
            STOPPED["aiDailyTokenLimitReachedAt"]!.lately +
            STOPPED["aiDailyTokenLimitReachedAt"]!.longAgo,
          pages: 2,
        },
        [INDEX_OF_LIMIT["aiDailySpendLimitReachedAt"]!]: {
          entries:
            STOPPED["aiDailySpendLimitReachedAt"]!.lately +
            STOPPED["aiDailySpendLimitReachedAt"]!.longAgo,
          pages: 2,
        },
      });
    });

    test("a change's and an import's progress writes stay HOT: the new index names no column they move", async () => {
      await migrateOnce();

      for (const table of Object.keys(INDEX_OF_STILL_GOING)) {
        const runner: QueryRunner = database.createQueryRunner();

        try {
          await runner.connect();
          await runner.startTransaction();

          const going: Array<{ _id: string }> = await runner.query(
            `SELECT "_id" FROM ${copyOf(table)}
              WHERE "status" = 'Running' AND "deletedAt" IS NULL
              ORDER BY "createdAt" DESC LIMIT 1`,
          );

          // As the runners write progress: how far, when, and the row's version.
          for (let done: number = 1; done <= 5; done++) {
            await runner.query(
              `UPDATE ${copyOf(table)}
                  SET "progress" = jsonb_build_object('done', $2::int, 'total', 5),
                      "updatedAt" = clock_timestamp(), "version" = "version" + 1
                WHERE "_id" = $1`,
              [going[0]!._id, done],
            );
          }

          const counts: Array<{ updates: number; hot: number }> =
            await runner.query(
              `SELECT n_tup_upd::int AS updates, n_tup_hot_upd::int AS hot
                 FROM pg_stat_xact_user_tables
                WHERE schemaname = $1 AND relname = $2`,
              [schema, table],
            );

          expect({ table, ...counts[0] }).toEqual({
            table,
            updates: 5,
            hot: 5,
          });
        } finally {
          if (runner.isTransactionActive) {
            await runner.rollbackTransaction();
          }

          await runner.release();
        }
      }
    });

    test("up() run again leaves the four as they are; down() drops them, and only them", async () => {
      await migrateOnce();

      const built: Array<number> = [];

      for (const index of MIGRATIONS_INDEXES) {
        built.push((await indexOf(index)).oid);
      }

      const others: Record<string, Array<string>> = {};

      for (const table of TABLES) {
        others[table] = (await indexNamesOf(table)).filter(
          (name: string): boolean => {
            return !MIGRATIONS_INDEXES.includes(name);
          },
        );
      }

      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.up(runner);
      });

      const again: Array<number> = [];

      for (const index of MIGRATIONS_INDEXES) {
        again.push((await indexOf(index)).oid);
      }

      expect(again).toEqual(built);

      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.down(runner);
      });

      for (const table of TABLES) {
        expect({ table, indexes: await indexNamesOf(table) }).toEqual({
          table,
          indexes: others[table],
        });
      }
    });
  },
);
