import Entities from "../../../../Models/DatabaseModels/Index";
import MetricType from "../../../../Models/DatabaseModels/MetricType";
import Service from "../../../../Models/DatabaseModels/Service";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import DuplicateRowMerge, {
  DuplicateRowMergeOptions,
  DuplicateRowMergeResult,
} from "../../../../Server/Infrastructure/Postgres/DuplicateRowMerge";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import {
  MergeDuplicateMetricTypesAndAddUniqueName1809188870000,
  UNIQUE_NAME_INDEX,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188870000-MergeDuplicateMetricTypesAndAddUniqueName";
import MetricTypeService from "../../../../Server/Services/MetricTypeService";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import logger from "../../../../Server/Utils/Logger";
import TelemetryUtil from "../../../../Server/Utils/Telemetry/Telemetry";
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
import crypto from "crypto";
import { DataSource, ObjectLiteral, QueryRunner } from "typeorm";

/*
 * ONE ROW PER METRIC NAME IN A PROJECT, ON POSTGRES (#12213).
 *
 * MergeDuplicateMetricTypesAndAddUniqueName merges the metric types a
 * project has twice, builds a unique index on ("projectId", "name") online,
 * and drops ("projectId") and ("name"). On copies of MetricType and the
 * tables that link it to services - public's columns and indexes, with the
 * two indexes it drops built again by its own down() - before and after it
 * runs:
 *
 *   - two creates of one new metric at once both land before - two
 *     inserts, and two batches of ingest from two services through the real
 *     TelemetryUtil and MetricTypeService - and make one row after, the
 *     losing create reading the row that won;
 *   - the merge keeps the oldest copy, with every service any copy was
 *     linked to (once), the counter semantics of the copy written last, and
 *     a description and unit from one that has them; names that differ but
 *     in case, and other projects' rows, are left alone;
 *   - the reads of the catalog - ingest's lookup of one name, the lookup of
 *     a few, a project's whole catalog, the foreign key's delete of a
 *     project's metric types - find their rows through the unique index,
 *     planned for their values or generic; before, no one index held both
 *     the project and the name;
 *   - a copy created between the merge and the build is merged on the next
 *     attempt, and running it again changes nothing.
 *
 * Opt in with RUN_POSTGRES_METRIC_TYPE_UNIQUE_NAME_TESTS=true against a
 * Postgres migrated to the current head, e.g.
 *
 *   RUN_POSTGRES_METRIC_TYPE_UNIQUE_NAME_TESTS=true \
 *   METRIC_TYPE_UNIQUE_NAME_TEST_DATABASE_HOST=127.0.0.1 \
 *   METRIC_TYPE_UNIQUE_NAME_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/MergeDuplicateMetricTypesAndAddUniqueNamePostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' columns and indexes are copied from public, into a uniquely named
 * schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_METRIC_TYPE_UNIQUE_NAME_TESTS"] === "true"
    ? describe
    : describe.skip;

const MIGRATION: MergeDuplicateMetricTypesAndAddUniqueName1809188870000 =
  new MergeDuplicateMetricTypesAndAddUniqueName1809188870000();

const PROJECT_ID_INDEX: string = "IDX_d25bfc3fab2ebac8e977d88593";
const NAME_INDEX: string = "IDX_2dfba2253270684804431fd3c8";

// The tables that link a metric type to a service; the second only some servers still have.
const LINK_TABLES: ReadonlyArray<{ table: string; column: string }> = [
  { table: "MetricTypeService", column: "serviceId" },
  { table: "MetricTypeTelemetryService", column: "telemetryServiceId" },
];

// A catalog like a hosted server's: projects sharing standard names, one with thousands of its own.
const PROJECTS: number = 400;
const SHARED_NAMES: number = 50;
const OWN_NAMES_OF_THE_BIG_PROJECT: number = 4000;

// pg_get_indexdef's " ON <table> USING ", to point at the copy.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

interface IndexRead {
  index: string;
  condition: string;
  // "Index Scan", "Bitmap Index Scan"...
  nodeType: string;
}

interface Plan {
  reads: Array<IndexRead>;
  readsWholeTable: boolean;
}

// Every node of a plan, depth first.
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
    reads: nodes
      .filter((node: JSONObject): boolean => {
        return typeof node["Index Name"] === "string";
      })
      .map((node: JSONObject): IndexRead => {
        return {
          index: node["Index Name"] as string,
          condition: (node["Index Cond"] as string | undefined) || "",
          nodeType: node["Node Type"] as string,
        };
      }),
    readsWholeTable: nodes.some((node: JSONObject): boolean => {
      return node["Node Type"] === "Seq Scan";
    }),
  };
}

// Whether one index read finds rows by both the project and the name.
function findsByProjectAndName(plan: Plan): boolean {
  return plan.reads.some((read: IndexRead): boolean => {
    return (
      read.condition.includes(`"projectId"`) && read.condition.includes("name")
    );
  });
}

function errorCodeOf(error: unknown): string | undefined {
  const code: unknown =
    (error as { code?: unknown } | null)?.code ??
    (error as { driverError?: { code?: unknown } } | null)?.driverError?.code;

  return typeof code === "string" ? code : undefined;
}

describePostgres(
  "one row per metric name in a project, on Postgres (#12213)",
  () => {
    const schema: string = `metric_type_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let database: DataSource;
    const linkTables: Array<{ table: string; column: string }> = [];

    // The projects, services and seeded rows the tests read, by role.
    const projectOf: (n: number) => string = (n: number): string => {
      return uuidOf(`project-${n}`);
    };
    const services: Map<string, string> = new Map();
    const serviceOf: (name: string) => string = (name: string): string => {
      if (!services.has(name)) {
        services.set(name, ObjectID.generate().toString());
      }
      return services.get(name)!;
    };

    // md5 of a text as a uuid, as the seeding SQL makes them.
    function uuidOf(text: string): string {
      const hex: string = crypto.createHash("md5").update(text).digest("hex");
      return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    }

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const copyOf: (table: string) => string = (table: string): string => {
      return `"${schema}"."${table}"`;
    };

    // Runs a migration step on the copies: its DROP INDEX statements name public's.
    const runOnCopies: (
      step: (runner: QueryRunner) => Promise<void>,
    ) => Promise<void> = async (
      step: (runner: QueryRunner) => Promise<void>,
    ): Promise<void> => {
      const runner: QueryRunner = database.createQueryRunner();
      const dropIndex: typeof OnlineDdl.dropIndex =
        OnlineDdl.dropIndex.bind(OnlineDdl);

      const spy: { mockRestore: () => void } = jest
        .spyOn(OnlineDdl, "dropIndex")
        .mockImplementation(((
          queryRunner: QueryRunner,
          statement: string,
        ): Promise<void> => {
          return dropIndex(
            queryRunner,
            statement.split(`"public".`).join(`"${schema}".`),
          );
        }) as typeof OnlineDdl.dropIndex);

      try {
        await runner.connect();
        // CREATE INDEX ... ON "MetricType": the copy, first on the search path.
        await step(runner);
      } finally {
        spy.mockRestore();
        await runner.release();
      }
    };

    // The copy's valid indexes, by name.
    const indexNames: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      return (
        await query(
          `SELECT ic.relname AS name FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid
            ORDER BY 1`,
          [copyOf("MetricType")],
        )
      ).map((row: { name: string }): string => {
        return row.name;
      });
    };

    const rowsNamed: (
      projectId: string,
      name: string,
    ) => Promise<Array<JSONObject>> = async (
      projectId: string,
      name: string,
    ): Promise<Array<JSONObject>> => {
      return await query(
        `SELECT "_id"::text AS id, "description", "unit", "isMonotonic",
                "aggregationTemporality"
           FROM ${copyOf("MetricType")}
          WHERE "projectId" = $1 AND "name" = $2
          ORDER BY "createdAt", "_id"`,
        [projectId, name],
      );
    };

    // The ids each link table links a metric type to, sorted.
    const linksOf: (
      metricTypeId: string,
    ) => Promise<Record<string, Array<string>>> = async (
      metricTypeId: string,
    ): Promise<Record<string, Array<string>>> => {
      const links: Record<string, Array<string>> = {};

      for (const { table, column } of linkTables) {
        links[table] = (
          await query(
            `SELECT "${column}"::text AS id FROM ${copyOf(table)}
              WHERE "metricTypeId" = $1 ORDER BY 1`,
            [metricTypeId],
          )
        ).map((row: { id: string }): string => {
          return row.id;
        });
      }

      return links;
    };

    const insertMetricType: (row: {
      id?: string;
      projectId: string;
      name: string;
      createdDaysAgo: number;
      updatedDaysAgo: number;
      description?: string;
      unit?: string;
      isMonotonic?: boolean | null;
      aggregationTemporality?: string | null;
      services?: Array<string>;
      telemetryServices?: Array<string>;
    }) => Promise<string> = async (row: {
      id?: string;
      projectId: string;
      name: string;
      createdDaysAgo: number;
      updatedDaysAgo: number;
      description?: string;
      unit?: string;
      isMonotonic?: boolean | null;
      aggregationTemporality?: string | null;
      services?: Array<string>;
      telemetryServices?: Array<string>;
    }): Promise<string> => {
      const id: string = row.id || ObjectID.generate().toString();

      await query(
        `INSERT INTO ${copyOf("MetricType")}
           ("_id", "projectId", "name", "version", "createdAt", "updatedAt",
            "description", "unit", "isMonotonic", "aggregationTemporality")
         VALUES ($1, $2, $3, 1, now() - make_interval(days => $4),
                 now() - make_interval(days => $5), $6, $7, $8, $9)`,
        [
          id,
          row.projectId,
          row.name,
          row.createdDaysAgo,
          row.updatedDaysAgo,
          row.description ?? "",
          row.unit ?? "",
          row.isMonotonic ?? null,
          row.aggregationTemporality ?? null,
        ],
      );

      for (const serviceId of row.services || []) {
        await query(
          `INSERT INTO ${copyOf("MetricTypeService")} ("metricTypeId", "serviceId") VALUES ($1, $2)`,
          [id, serviceId],
        );
      }

      if (
        (row.telemetryServices || []).length > 0 &&
        linkTables.some((link: { table: string }): boolean => {
          return link.table === "MetricTypeTelemetryService";
        })
      ) {
        for (const telemetryServiceId of row.telemetryServices!) {
          await query(
            `INSERT INTO ${copyOf("MetricTypeTelemetryService")} ("metricTypeId", "telemetryServiceId") VALUES ($1, $2)`,
            [id, telemetryServiceId],
          );
        }
      }

      return id;
    };

    // The SQL TypeORM writes for a find on the copy.
    const findSql: (options: {
      where: ObjectLiteral;
      order?: ObjectLiteral;
      take: number;
    }) => [string, Array<unknown>] = (options: {
      where: ObjectLiteral;
      order?: ObjectLiteral;
      take: number;
    }): [string, Array<unknown>] => {
      return database
        .getRepository(MetricType)
        .createQueryBuilder()
        .setFindOptions({
          where: options.where,
          select: { _id: true, name: true },
          ...(options.order ? { order: options.order } : {}),
          take: options.take,
        })
        .getQueryAndParameters() as [string, Array<unknown>];
    };

    const planOf: (
      sql: string,
      parameters: Array<unknown>,
    ) => Promise<Plan> = async (
      sql: string,
      parameters: Array<unknown>,
    ): Promise<Plan> => {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await query(`EXPLAIN (FORMAT JSON) ${sql}`, parameters);

      return summaryOf(rows[0]!["QUERY PLAN"][0]!.Plan);
    };

    // A statement planned generic, as the database plans one it runs often.
    const genericPlanOf: (
      sql: string,
      types: Array<string>,
    ) => Promise<Plan> = async (
      sql: string,
      types: Array<string>,
    ): Promise<Plan> => {
      const runner: QueryRunner = database.createQueryRunner();

      try {
        await runner.connect();
        await runner.query("SET plan_cache_mode = force_generic_plan");
        await runner.query(
          `PREPARE metric_type_read(${types.join(", ")}) AS ${sql}`,
        );

        const values: string = types
          .map((type: string): string => {
            return type === "uuid"
              ? `'${ObjectID.generate().toString()}'`
              : type === "text[]" || type === "varchar[]"
                ? `ARRAY['any']`
                : "'any'";
          })
          .join(", ");
        const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
          await runner.query(
            `EXPLAIN (FORMAT JSON) EXECUTE metric_type_read(${values})`,
          );

        return summaryOf(rows[0]!["QUERY PLAN"][0]!.Plan);
      } finally {
        await runner.query("DEALLOCATE ALL");
        await runner.query("RESET plan_cache_mode");
        await runner.release();
      }
    };

    /*
     * Two inserts of one metric type at once, each in a transaction of its
     * own: the second runs while the first is still open. The error the
     * second ends with, if any.
     */
    const insertTwiceAtOnce: (
      projectId: string,
      name: string,
    ) => Promise<string | null> = async (
      projectId: string,
      name: string,
    ): Promise<string | null> => {
      const first: QueryRunner = database.createQueryRunner();
      const second: QueryRunner = database.createQueryRunner();
      const insert: string = `INSERT INTO ${copyOf("MetricType")} ("projectId", "name", "version") VALUES ($1, $2, 1)`;

      await first.connect();
      await second.connect();

      try {
        await first.startTransaction();
        await second.startTransaction();
        await first.query(insert, [projectId, name]);

        // Waits on the first where a unique index holds them to one.
        const secondInsert: Promise<unknown> = second.query(insert, [
          projectId,
          name,
        ]);
        const outcome: Promise<string | null> = secondInsert.then(
          (): null => {
            return null;
          },
          (error: unknown): string => {
            return errorCodeOf(error) || "unknown";
          },
        );

        await first.commitTransaction();
        const error: string | null = await outcome;

        if (error) {
          await second.rollbackTransaction();
        } else {
          await second.commitTransaction();
        }

        return error;
      } finally {
        await first.release();
        await second.release();
      }
    };

    /*
     * Two batches of ingest naming one new metric at once, from two
     * services, through TelemetryUtil and MetricTypeService on the copies:
     * the fences are apart (each batch's names its own services), and both
     * batches look the metric up and count it before either creates it.
     */
    const ingestTwiceAtOnce: (
      projectId: string,
      name: string,
      serviceIds: [string, string],
    ) => Promise<void> = async (
      projectId: string,
      name: string,
      serviceIds: [string, string],
    ): Promise<void> => {
      TelemetryUtil.clearMetricTypeFenceL1CacheForTests();

      // The services, in the project, as the catalog's reads join them.
      for (const serviceId of serviceIds) {
        await query(
          `INSERT INTO ${copyOf("Service")} ("_id", "projectId", "name") VALUES ($1, $2, $3)`,
          [serviceId, projectId, `service-${serviceId}`],
        );
      }

      const countBy: typeof MetricTypeService.countBy =
        MetricTypeService.countBy.bind(MetricTypeService);
      let arrived: number = 0;
      let releaseBoth: () => void = (): void => {
        return undefined;
      };
      const bothCounted: Promise<void> = new Promise<void>(
        (resolve: () => void) => {
          releaseBoth = resolve;
        },
      );

      const spy: { mockRestore: () => void } = jest
        .spyOn(MetricTypeService, "countBy")
        .mockImplementation((async (
          ...args: Parameters<typeof MetricTypeService.countBy>
        ) => {
          const counted: Awaited<ReturnType<typeof MetricTypeService.countBy>> =
            await countBy(...args);

          // Only the count of the name, before a create (@UniqueColumnBy).
          if (
            !(
              "name" in
              ((args[0].query as Record<string, unknown> | undefined) || {})
            )
          ) {
            return counted;
          }

          arrived++;
          if (arrived >= 2) {
            releaseBoth();
          }
          // Neither inserts until both have counted: what two workers at once do.
          await Promise.race([
            bothCounted,
            new Promise<void>((resolve: () => void) => {
              setTimeout(resolve, 10_000);
            }),
          ]);

          return counted;
        }) as typeof MetricTypeService.countBy);

      try {
        await Promise.all(
          serviceIds.map((serviceId: string): Promise<void> => {
            const metricType: MetricType = new MetricType();
            metricType.name = name;
            metricType.description = "Requests served";
            metricType.unit = "{request}";
            const service: Service = new Service();
            service.id = new ObjectID(serviceId);
            metricType.services = [service];

            return TelemetryUtil.indexMetricNameServiceNameMap({
              projectId: new ObjectID(projectId),
              metricNameServiceNameMap: { [name]: metricType },
            });
          }),
        );
      } finally {
        spy.mockRestore();
      }

      expect(arrived).toBe(2);
    };

    beforeAll(async () => {
      for (const silenced of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, silenced).mockImplementation((): void => {
          return undefined;
        });
      }

      // Every fence open: each batch reconciles what it names.
      jest.spyOn(GlobalCache, "setStringsIfChanged").mockImplementation((async (
        _namespace: string,
        entries: Array<unknown>,
      ): Promise<Array<boolean>> => {
        return entries.map((): boolean => {
          return true;
        });
      }) as never);
      jest.spyOn(GlobalCache, "deleteKeys").mockImplementation((async () => {
        return undefined;
      }) as never);

      database = new DataSource({
        type: "postgres",
        host:
          process.env["METRIC_TYPE_UNIQUE_NAME_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["METRIC_TYPE_UNIQUE_NAME_TEST_DATABASE_PORT"] ||
            process.env["DATABASE_PORT"] ||
            5432,
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["METRIC_TYPE_UNIQUE_NAME_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        // Every connection on the copies.
        extra: { options: `-c search_path=${schema}`, max: 6 },
      });
      await database.initialize();
      await query(`CREATE SCHEMA "${schema}"`);

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);

      for (const link of LINK_TABLES) {
        const exists: Array<{ found: string | null }> = await query(
          `SELECT to_regclass($1)::text AS found`,
          [`public."${link.table}"`],
        );

        if (exists[0]!.found) {
          linkTables.push(link);
        }
      }

      await copyTable("MetricType");

      // The services a metric type is linked to, as its lookup joins them: columns only.
      await query(
        `CREATE TABLE ${copyOf("Service")} (LIKE public."Service" INCLUDING DEFAULTS)`,
      );
      const required: Array<{ column_name: string }> = await query(
        `SELECT column_name FROM information_schema.columns
          WHERE table_schema = $1 AND table_name = 'Service'
            AND is_nullable = 'NO' AND column_name <> '_id'`,
        [schema],
      );
      if (required.length > 0) {
        await query(
          `ALTER TABLE ${copyOf("Service")} ${required
            .map((column: { column_name: string }): string => {
              return `ALTER COLUMN "${column.column_name}" DROP NOT NULL`;
            })
            .join(", ")}`,
        );
      }

      for (const { table } of linkTables) {
        await copyTable(table);
        await query(
          `ALTER TABLE ${copyOf(table)} ADD FOREIGN KEY ("metricTypeId") REFERENCES ${copyOf("MetricType")}("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
        );
      }

      await seedCatalog();

      // The indexes before: down() builds the dropped ones again, and drops the unique one.
      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.down(runner);
      });

      await query(`ANALYZE ${copyOf("MetricType")}`);
      // Copying, filling and indexing outlasts the default.
    }, 600_000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    // A table's columns with their defaults, then public's indexes but the migration's.
    async function copyTable(table: string): Promise<void> {
      const copy: string = copyOf(table);

      await query(
        `CREATE TABLE ${copy} (LIKE public."${table}" INCLUDING DEFAULTS)`,
      );

      const indexes: Array<{ name: string; definition: string }> = await query(
        `SELECT ic.relname AS name, pg_get_indexdef(i.indexrelid) AS definition
             FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid`,
        [`public."${table}"`],
      );

      for (const index of indexes) {
        if (index.name === UNIQUE_NAME_INDEX) {
          continue;
        }

        if (!ON_TABLE.test(index.definition)) {
          throw new Error(
            `Cannot copy an index of ${table}: ${index.definition}`,
          );
        }

        // Under its own name, in the copy's schema: an index lives beside its table.
        await query(index.definition.replace(ON_TABLE, ` ON ${copy} USING `));
      }
    }

    /*
     * Every project sends the standard names; project 1 thousands of its
     * own besides. Then the copies a race left: two groups, and names that
     * differ but in case.
     */
    async function seedCatalog(): Promise<void> {
      await query(
        `INSERT INTO ${copyOf("MetricType")}
           ("_id", "projectId", "name", "version", "createdAt", "updatedAt", "description", "unit")
         SELECT md5('metric-type-' || p || '-' || n)::uuid, md5('project-' || p)::uuid,
                'std.metric.' || n, 1, now() - interval '30 days', now() - interval '30 days', '', ''
           FROM generate_series(1, ${PROJECTS}) AS p, generate_series(1, ${SHARED_NAMES}) AS n`,
      );
      await query(
        `INSERT INTO ${copyOf("MetricType")}
           ("_id", "projectId", "name", "version", "createdAt", "updatedAt", "description", "unit")
         SELECT md5('metric-type-own-' || n)::uuid, md5('project-1')::uuid,
                'own.metric.' || n, 1, now() - interval '30 days', now() - interval '30 days', '', ''
           FROM generate_series(1, ${OWN_NAMES_OF_THE_BIG_PROJECT}) AS n`,
      );

      // Group A: std.metric.7 of project 2, seeded above, and two copies.
      const keptA: string = uuidOf("metric-type-2-7");
      await query(
        `INSERT INTO ${copyOf("MetricTypeService")} ("metricTypeId", "serviceId") VALUES ($1, $2)`,
        [keptA, serviceOf("S1")],
      );
      await insertMetricType({
        projectId: projectOf(2),
        name: "std.metric.7",
        createdDaysAgo: 20,
        updatedDaysAgo: 1,
        description: "CPU time",
        unit: "s",
        isMonotonic: true,
        aggregationTemporality: "Cumulative",
        services: [serviceOf("S1"), serviceOf("S2")],
      });
      await insertMetricType({
        projectId: projectOf(2),
        name: "std.metric.7",
        createdDaysAgo: 10,
        updatedDaysAgo: 5,
        isMonotonic: false,
        aggregationTemporality: "Delta",
        services: [serviceOf("S3")],
        telemetryServices: [serviceOf("T1")],
      });

      // Group B: a name only project 3 has, twice; the kept row has a description of its own.
      await insertMetricType({
        projectId: projectOf(3),
        name: "checkout.duration",
        createdDaysAgo: 9,
        updatedDaysAgo: 9,
        description: "Kept's own",
      });
      await insertMetricType({
        projectId: projectOf(3),
        name: "checkout.duration",
        createdDaysAgo: 8,
        updatedDaysAgo: 2,
        description: "The copy's",
        unit: "ms",
        services: [serviceOf("S4")],
      });

      // Two names that differ but in case: two metrics, as the index compares them.
      await insertMetricType({
        projectId: projectOf(4),
        name: "Requests.Total",
        createdDaysAgo: 7,
        updatedDaysAgo: 7,
      });
      await insertMetricType({
        projectId: projectOf(4),
        name: "requests.total",
        createdDaysAgo: 6,
        updatedDaysAgo: 6,
      });
    }

    test("before: two inserts of one new metric type at once both land", async () => {
      expect(await insertTwiceAtOnce(projectOf(5), "race.sql")).toBeNull();
      expect(await rowsNamed(projectOf(5), "race.sql")).toHaveLength(2);
    });

    test("before: two batches naming a new metric at once, from two services, create it twice", async () => {
      await ingestTwiceAtOnce(projectOf(6), "race.ingest", [
        serviceOf("S5"),
        serviceOf("S6"),
      ]);

      const rows: Array<JSONObject> = await rowsNamed(
        projectOf(6),
        "race.ingest",
      );
      expect(rows).toHaveLength(2);

      // Each copy has the one service its batch named.
      const links: Array<Array<string>> = [];
      for (const row of rows) {
        links.push((await linksOf(row["id"] as string))["MetricTypeService"]!);
      }
      expect(links.flat().sort()).toEqual(
        [serviceOf("S5"), serviceOf("S6")].sort(),
      );
    });

    test("before: no index holds both the project and the name - ingest's lookup of one metric reads one and filters", async () => {
      const [sql, parameters] = findSql({
        where: { projectId: new ObjectID(projectOf(1)), name: "std.metric.7" },
        take: 1,
      });
      const plan: Plan = await planOf(sql, parameters);

      expect(await indexNames()).toEqual(
        expect.arrayContaining([PROJECT_ID_INDEX, NAME_INDEX]),
      );
      expect(await indexNames()).not.toContain(UNIQUE_NAME_INDEX);
      expect(findsByProjectAndName(plan)).toBe(false);
    });

    test("migrates: one row per project and name - the oldest of each, with every service any copy was linked to, once", async () => {
      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.up(runner);
      });

      expect(
        await query(
          `SELECT "projectId", "name", count(*)::int AS copies
             FROM ${copyOf("MetricType")}
            GROUP BY 1, 2 HAVING count(*) > 1`,
        ),
      ).toEqual([]);

      // Group A: the oldest kept, the services of all three, the copy written last's semantics.
      const groupA: Array<JSONObject> = await rowsNamed(
        projectOf(2),
        "std.metric.7",
      );
      expect(groupA).toEqual([
        {
          id: uuidOf("metric-type-2-7"),
          description: "CPU time",
          unit: "s",
          isMonotonic: true,
          aggregationTemporality: "Cumulative",
        },
      ]);
      const linksA: Record<string, Array<string>> = await linksOf(
        uuidOf("metric-type-2-7"),
      );
      expect(linksA["MetricTypeService"]).toEqual(
        [serviceOf("S1"), serviceOf("S2"), serviceOf("S3")].sort(),
      );
      if (linksA["MetricTypeTelemetryService"]) {
        expect(linksA["MetricTypeTelemetryService"]).toEqual([serviceOf("T1")]);
      }

      // Group B: the kept row's own description, the copy's unit and service.
      const groupB: Array<JSONObject> = await rowsNamed(
        projectOf(3),
        "checkout.duration",
      );
      expect(groupB).toHaveLength(1);
      expect(groupB[0]).toMatchObject({
        description: "Kept's own",
        unit: "ms",
      });
      expect(
        (await linksOf(groupB[0]!["id"] as string))["MetricTypeService"],
      ).toEqual([serviceOf("S4")]);

      // The race's copies: one row, with both services.
      const raced: Array<JSONObject> = await rowsNamed(
        projectOf(6),
        "race.ingest",
      );
      expect(raced).toHaveLength(1);
      expect(
        (await linksOf(raced[0]!["id"] as string))["MetricTypeService"],
      ).toEqual([serviceOf("S5"), serviceOf("S6")].sort());
      expect(await rowsNamed(projectOf(5), "race.sql")).toHaveLength(1);

      // Left alone: names that differ but in case, and every other project's.
      expect(await rowsNamed(projectOf(4), "Requests.Total")).toHaveLength(1);
      expect(await rowsNamed(projectOf(4), "requests.total")).toHaveLength(1);
      const total: Array<{ count: number }> = await query(
        `SELECT count(*)::int AS count FROM ${copyOf("MetricType")}`,
      );
      expect(total[0]!.count).toBe(
        PROJECTS * SHARED_NAMES +
          OWN_NAMES_OF_THE_BIG_PROJECT +
          // checkout.duration, the two case variants, race.sql, race.ingest
          5,
      );
    });

    test("after: the unique index is there, and the indexes on the project and on the name are gone", async () => {
      const names: Array<string> = await indexNames();

      expect(names).toContain(UNIQUE_NAME_INDEX);
      expect(names).not.toContain(PROJECT_ID_INDEX);
      expect(names).not.toContain(NAME_INDEX);

      const unique: Array<{ isUnique: boolean; definition: string }> =
        await query(
          `SELECT i.indisunique AS "isUnique", pg_get_indexdef(i.indexrelid) AS definition
             FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND ic.relname = $2`,
          [copyOf("MetricType"), UNIQUE_NAME_INDEX],
        );
      expect(unique[0]!.isUnique).toBe(true);
      expect(unique[0]!.definition).toContain(`("projectId", name)`);
      await query(`ANALYZE ${copyOf("MetricType")}`);
    });

    test("after: ingest's lookup of one metric is a single Index Scan of the unique index, by the project and the name, planned for its values or generic", async () => {
      const [sql, parameters] = findSql({
        where: { projectId: new ObjectID(projectOf(1)), name: "std.metric.7" },
        take: 1,
      });

      const custom: Plan = await planOf(sql, parameters);
      const generic: Plan = await genericPlanOf(sql, ["uuid", "varchar"]);

      for (const plan of [custom, generic]) {
        expect(plan.readsWholeTable).toBe(false);
        expect(
          plan.reads.map((read: IndexRead): [string, string] => {
            return [read.index, read.nodeType];
          }),
        ).toEqual([[UNIQUE_NAME_INDEX, "Index Scan"]]);
        expect(findsByProjectAndName(plan)).toBe(true);
      }
    });

    test("after: the lookup of a few names, and a project's whole catalog, read the unique index alone - by the project and the names, and by the project", async () => {
      const [fewSql, fewParameters] = findSql({
        where: {
          projectId: new ObjectID(projectOf(1)),
          // As the catalog's reads of a few names write it (getCatalogByNames).
          name: QueryHelper.any(["std.metric.1", "own.metric.2"]),
        },
        take: 10,
      });
      const few: Plan = await planOf(fewSql, fewParameters);
      expect(few.readsWholeTable).toBe(false);
      expect(findsByProjectAndName(few)).toBe(true);

      /*
       * PromQL's catalog and the metric explorer: a project's whole catalog,
       * in name order, ties by id as DatabaseService adds - the project's
       * rows alone, as ("projectId") found them, for the largest catalog
       * and a small one.
       */
      for (const project of [1, 2]) {
        const [catalogSql, catalogParameters] = findSql({
          where: { projectId: new ObjectID(projectOf(project)) },
          order: { name: "ASC", _id: "ASC" },
          take: 10000,
        });

        for (const plan of [
          await planOf(catalogSql, catalogParameters),
          await genericPlanOf(catalogSql, ["uuid"]),
        ]) {
          expect({ project, readsWholeTable: plan.readsWholeTable }).toEqual({
            project,
            readsWholeTable: false,
          });
          expect({
            project,
            reads: plan.reads.map((read: IndexRead): string => {
              return read.index;
            }),
          }).toEqual({ project, reads: [UNIQUE_NAME_INDEX] });
          expect(plan.reads[0]!.condition).toContain(`"projectId"`);
        }
      }
    });

    test("after: the foreign key's delete of a deleted project's metric types finds them through the unique index", async () => {
      // As the RI trigger writes it, planned for its value and generic.
      const sql: string = `DELETE FROM ONLY ${copyOf("MetricType")} WHERE $1 OPERATOR(pg_catalog.=) "projectId"`;

      for (const plan of [
        await planOf(sql, [projectOf(2)]),
        await genericPlanOf(sql, ["uuid"]),
      ]) {
        expect(plan.readsWholeTable).toBe(false);
        expect(
          plan.reads.map((read: IndexRead): string => {
            return read.index;
          }),
        ).toEqual([UNIQUE_NAME_INDEX]);
      }
    });

    test("after: of two inserts of one new metric type at once, the second is refused", async () => {
      expect(await insertTwiceAtOnce(projectOf(7), "race.sql")).toBe("23505");
      expect(await rowsNamed(projectOf(7), "race.sql")).toHaveLength(1);
    });

    test("after: two batches naming a new metric at once make one row, linked to both services", async () => {
      await ingestTwiceAtOnce(projectOf(8), "race.ingest", [
        serviceOf("S7"),
        serviceOf("S8"),
      ]);

      const rows: Array<JSONObject> = await rowsNamed(
        projectOf(8),
        "race.ingest",
      );
      expect(rows).toHaveLength(1);
      expect(rows[0]).toMatchObject({
        description: "Requests served",
        unit: "{request}",
      });
      expect(
        (await linksOf(rows[0]!["id"] as string))["MetricTypeService"],
      ).toEqual([serviceOf("S7"), serviceOf("S8")].sort());
    });

    test("after: running it again changes nothing", async () => {
      const before: Array<{ count: number }> = await query(
        `SELECT count(*)::int AS count FROM ${copyOf("MetricType")}`,
      );
      // What the merge answered, run by run.
      const merge: {
        mock: { results: Array<{ value: unknown }> };
        mockRestore: () => void;
      } = jest.spyOn(DuplicateRowMerge, "merge");

      try {
        await runOnCopies((runner: QueryRunner) => {
          return MIGRATION.up(runner);
        });

        const result: DuplicateRowMergeResult = (await merge.mock.results[0]!
          .value) as DuplicateRowMergeResult;
        expect(result.groupsMerged).toBe(0);
      } finally {
        merge.mockRestore();
      }

      expect(
        await query(
          `SELECT count(*)::int AS count FROM ${copyOf("MetricType")}`,
        ),
      ).toEqual(before);
      expect(await indexNames()).toContain(UNIQUE_NAME_INDEX);
    });

    test("a copy created between the merge and the build is merged on the next attempt, and the index built", async () => {
      // Back to before: the two indexes, no unique one.
      await runOnCopies((runner: QueryRunner) => {
        return MIGRATION.down(runner);
      });
      expect(await indexNames()).not.toContain(UNIQUE_NAME_INDEX);

      await insertMetricType({
        projectId: projectOf(9),
        name: "retry.metric",
        createdDaysAgo: 4,
        updatedDaysAgo: 4,
      });
      await insertMetricType({
        projectId: projectOf(9),
        name: "retry.metric",
        createdDaysAgo: 3,
        updatedDaysAgo: 3,
      });

      const merge: typeof DuplicateRowMerge.merge =
        DuplicateRowMerge.merge.bind(DuplicateRowMerge);
      let merges: number = 0;
      const spy: { mockRestore: () => void } = jest
        .spyOn(DuplicateRowMerge, "merge")
        .mockImplementation((async (
          queryRunner: QueryRunner,
          options: DuplicateRowMergeOptions,
        ): Promise<DuplicateRowMergeResult> => {
          const result: DuplicateRowMergeResult = await merge(
            queryRunner,
            options,
          );
          merges++;

          // A worker of the version before creates it again, before the build.
          if (merges === 1) {
            await insertMetricType({
              projectId: projectOf(9),
              name: "retry.metric",
              createdDaysAgo: 0,
              updatedDaysAgo: 0,
              services: [serviceOf("S9")],
            });
          }

          return result;
        }) as typeof DuplicateRowMerge.merge);

      try {
        await runOnCopies((runner: QueryRunner) => {
          return MIGRATION.up(runner);
        });
      } finally {
        spy.mockRestore();
      }

      expect(merges).toBe(2);
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining("merging again (attempt 2 of 5)"),
      );

      const rows: Array<JSONObject> = await rowsNamed(
        projectOf(9),
        "retry.metric",
      );
      expect(rows).toHaveLength(1);
      expect(
        (await linksOf(rows[0]!["id"] as string))["MetricTypeService"],
      ).toEqual([serviceOf("S9")]);

      const names: Array<string> = await indexNames();
      expect(names).toContain(UNIQUE_NAME_INDEX);
      expect(names).not.toContain(PROJECT_ID_INDEX);
      expect(names).not.toContain(NAME_INDEX);

      // No INVALID index left behind by the build that failed.
      const invalid: Array<unknown> = await query(
        `SELECT 1 FROM pg_index WHERE indrelid = $1::regclass AND NOT indisvalid`,
        [copyOf("MetricType")],
      );
      expect(invalid).toEqual([]);
    });
  },
);
