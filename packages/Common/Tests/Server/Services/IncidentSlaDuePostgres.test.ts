import Entities from "../../../Models/DatabaseModels/Index";
import IncidentSla from "../../../Models/DatabaseModels/IncidentSla";
import IncidentSlaRule from "../../../Models/DatabaseModels/IncidentSlaRule";
import { AddIncidentSlaOpenIndex1809188530000 } from "../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188530000-AddIncidentSlaOpenIndex";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import IncidentSlaService from "../../../Server/Services/IncidentSlaService";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import IncidentSlaDue, {
  IncidentSlaDueStatement,
  IncidentSlaNoteKind,
} from "../../../Server/Utils/Incident/IncidentSlaDue";
import logger from "../../../Server/Utils/Logger";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import IncidentSlaStatus from "../../../Types/Incident/IncidentSlaStatus";
import ObjectID from "../../../Types/ObjectID";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, QueryRunner, Table } from "typeorm";

/*
 * THE SLA JOBS' READS OF WHAT IS DUE, ON POSTGRES (#12331).
 *
 * Every minute IncidentSla:CheckSlaBreaches and both reads of
 * IncidentSla:SendNoteReminders read the ids of the open SLAs with
 * something due, a page at a time in _id order, by a statement Postgres
 * works out (IncidentSlaDue). Each SLA it names is then decided in
 * JavaScript, as it always was. Only a database shows that the statements:
 *
 *   - name no SLA when none is due, and read the open SLAs from an index
 *     of them, never the whole table;
 *   - find the breach of the oldest of 20,000 open SLAs in the first page,
 *     where the read they replace - 10,000 at most, newest first - never
 *     reached it;
 *   - hand every due SLA out once, a page after another;
 *   - name every SLA the JavaScript would act on, and none more than a
 *     couple of minutes before it would (a seeded sweep of SLAs around the
 *     edges the JavaScript counts to: whole minutes, deadlines just passed,
 *     a rule deleted);
 *   - and that the migration builds the very index the model declares.
 *
 * The service's own reads run here: the app's data source is this suite's.
 *
 * Opt in with RUN_POSTGRES_INCIDENT_SLA_DUE_TESTS=true. Any Postgres
 * serves: the suite makes a schema of its own, builds IncidentSla and
 * IncidentSlaRule there as their models make them (no foreign keys), and
 * drops it. Credentials from DATABASE_USERNAME / DATABASE_PASSWORD,
 * database from DATABASE_NAME, endpoint from
 * INCIDENT_SLA_DUE_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_INCIDENT_SLA_DUE_TESTS"] === "true"
    ? describe
    : describe.skip;

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const MINUTE: number = 60 * 1000;
const DAY: number = 24 * 60 * MINUTE;

// The index of the open SLAs (IncidentSla's partial index on _id).
const OPEN_INDEX: string = "IDX_dfca55f7f9bd562088866fe209";

/*
 * IncidentSla's index on status. A resolved SLA ends Met or Breached, so
 * On Track and At Risk are open SLAs only: the breach check may read them
 * from this index instead, just as few.
 */
const STATUS_INDEX: string = "IDX_872fce6c27af1f0aa04cf5b0bc";

// The page the jobs read.
const PAGE_SIZE: number = 500;

const PROJECT_ID: ObjectID = new ObjectID(
  "12331000-0000-4000-8000-000000000001",
);

function at(offsetInMs: number): Date {
  return new Date(NOW.getTime() + offsetInMs);
}

function range(count: number): Array<number> {
  return Array.from({ length: count }, (_value: unknown, index: number) => {
    return index;
  });
}

function idsOf(models: Array<IncidentSla>): Array<string> {
  return models.map((model: IncidentSla): string => {
    return model.id!.toString();
  });
}

interface RuleRow {
  threshold?: number | null;
  internalInterval?: number | null;
  publicInterval?: number | null;
  deletedAt?: Date | null;
}

interface SlaRow {
  ruleId: ObjectID;
  status?: IncidentSlaStatus | undefined;
  startedAt: Date;
  responseDeadline?: Date | null | undefined;
  resolutionDeadline?: Date | null | undefined;
  respondedAt?: Date | null | undefined;
  resolvedAt?: Date | null | undefined;
  lastInternalNoteReminderSentAt?: Date | null | undefined;
  lastPublicNoteReminderSentAt?: Date | null | undefined;
  createdAt?: Date | undefined;
  deletedAt?: Date | null | undefined;
}

const SLA_COLUMNS: Array<string> = [
  "_id",
  "projectId",
  "incidentId",
  "incidentSlaRuleId",
  "status",
  "slaStartedAt",
  "responseDeadline",
  "resolutionDeadline",
  "respondedAt",
  "resolvedAt",
  "lastInternalNoteReminderSentAt",
  "lastPublicNoteReminderSentAt",
  "createdAt",
  "deletedAt",
];

interface Pages {
  ids: Array<string>;
  pageSizes: Array<number>;
}

// A node of a plan EXPLAIN (FORMAT JSON) gives.
interface PlanNode {
  "Node Type"?: string;
  "Relation Name"?: string;
  "Index Name"?: string;
  Plans?: Array<PlanNode>;
}

describePostgres("the SLA jobs' reads of what is due, on Postgres", () => {
  const schema: string = `incident_sla_due_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["INCIDENT_SLA_DUE_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["INCIDENT_SLA_DUE_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database: process.env["DATABASE_NAME"] || "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    const runner: QueryRunner = database.createQueryRunner();

    try {
      // The two tables as their models make them, indexes and all, without foreign keys.
      for (const model of [IncidentSlaRule, IncidentSla]) {
        await runner.createTable(
          Table.create(database.getMetadata(model), database.driver),
          false,
          false,
          true,
        );
      }
    } finally {
      await runner.release();
    }

    // A fixture names only what the reads touch.
    for (const table of ["IncidentSlaRule", "IncidentSla"]) {
      const columns: Array<{ column_name: string }> = await database.query(
        `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
           AND column_name <> '_id'`,
        [schema, table],
      );

      for (const column of columns) {
        await database.query(
          `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
        );
      }
    }

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  }, 120_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    await database.query(`DELETE FROM "${schema}"."IncidentSla"`);
    await database.query(`DELETE FROM "${schema}"."IncidentSlaRule"`);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function insertRule(row: RuleRow): Promise<ObjectID> {
    const id: ObjectID = ObjectID.generate();

    await database.query(
      `INSERT INTO "IncidentSlaRule"
         ("_id", "projectId", "name", "atRiskThresholdInPercentage",
          "internalNoteReminderIntervalInMinutes",
          "publicNoteReminderIntervalInMinutes", "deletedAt")
       VALUES ($1, $2, $3, $4, $5, $6, $7)`,
      [
        id.toString(),
        PROJECT_ID.toString(),
        `Rule ${id.toString()}`,
        row.threshold === undefined ? 80 : row.threshold,
        row.internalInterval ?? null,
        row.publicInterval ?? null,
        row.deletedAt ?? null,
      ],
    );

    return id;
  }

  async function insertSlas(rows: Array<SlaRow>): Promise<Array<ObjectID>> {
    const ids: Array<ObjectID> = [];

    for (let start: number = 0; start < rows.length; start += 1000) {
      const values: Array<unknown> = [];
      const tuples: Array<string> = rows
        .slice(start, start + 1000)
        .map((row: SlaRow): string => {
          const id: ObjectID = ObjectID.generate();
          ids.push(id);

          const cells: Array<unknown> = [
            id.toString(),
            PROJECT_ID.toString(),
            ObjectID.generate().toString(),
            row.ruleId.toString(),
            row.status || IncidentSlaStatus.OnTrack,
            row.startedAt,
            row.responseDeadline ?? null,
            row.resolutionDeadline ?? null,
            row.respondedAt ?? null,
            row.resolvedAt ?? null,
            row.lastInternalNoteReminderSentAt ?? null,
            row.lastPublicNoteReminderSentAt ?? null,
            row.createdAt || row.startedAt,
            row.deletedAt ?? null,
          ];

          return `(${cells
            .map((cell: unknown): string => {
              values.push(cell);
              return `$${values.length}`;
            })
            .join(", ")})`;
        });

      await database.query(
        `INSERT INTO "IncidentSla" (${SLA_COLUMNS.map((column: string) => {
          return `"${column}"`;
        }).join(", ")}) VALUES ${tuples.join(", ")}`,
        values,
      );
    }

    return ids;
  }

  /*
   * Open SLAs with nothing due: On Track, started ten minutes ago, their
   * deadlines hours away and no reminder due for an hour. Created one a
   * second, the newest a second ago.
   */
  async function insertQuietOpenSlas(data: {
    ruleId: ObjectID;
    count: number;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "IncidentSla"
         ("_id", "projectId", "incidentId", "incidentSlaRuleId", "status",
          "slaStartedAt", "responseDeadline", "resolutionDeadline", "createdAt")
       SELECT gen_random_uuid(), $1, gen_random_uuid(), $2, $3,
              $4::timestamptz - interval '10 minutes',
              $4::timestamptz + interval '4 hours',
              $4::timestamptz + interval '8 hours',
              $4::timestamptz - make_interval(secs => g)
         FROM generate_series(1, $5) AS g`,
      [
        PROJECT_ID.toString(),
        data.ruleId.toString(),
        IncidentSlaStatus.OnTrack,
        NOW,
        data.count,
      ],
    );
  }

  // SLAs of incidents resolved long ago: most of the table, which keeps them for years.
  async function insertResolvedSlas(data: {
    ruleId: ObjectID;
    count: number;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "IncidentSla"
         ("_id", "projectId", "incidentId", "incidentSlaRuleId", "status",
          "slaStartedAt", "responseDeadline", "resolutionDeadline",
          "respondedAt", "resolvedAt", "createdAt")
       SELECT gen_random_uuid(), $1, gen_random_uuid(), $2, $3,
              $4::timestamptz - make_interval(hours => g),
              $4::timestamptz - make_interval(hours => g) + interval '1 hour',
              $4::timestamptz - make_interval(hours => g) + interval '4 hours',
              $4::timestamptz - make_interval(hours => g) + interval '5 minutes',
              $4::timestamptz - make_interval(hours => g) + interval '2 hours',
              $4::timestamptz - make_interval(hours => g)
         FROM generate_series(1, $5) AS g`,
      [
        PROJECT_ID.toString(),
        data.ruleId.toString(),
        IncidentSlaStatus.Met,
        NOW,
        data.count,
      ],
    );
  }

  // Every page of a read, as a job reads them: each after the last id of the one before.
  async function readAllPages(
    readPage: (afterId: ObjectID | null) => Promise<Array<ObjectID>>,
  ): Promise<Pages> {
    const pages: Pages = { ids: [], pageSizes: [] };
    let afterId: ObjectID | null = null;

    for (;;) {
      const page: Array<ObjectID> = await readPage(afterId);

      pages.pageSizes.push(page.length);
      pages.ids.push(
        ...page.map((id: ObjectID): string => {
          return id.toString();
        }),
      );

      if (page.length < PAGE_SIZE) {
        return pages;
      }

      afterId = page[page.length - 1]!;
    }
  }

  function readBreachChecksDue(now: Date): Promise<Pages> {
    return readAllPages(
      (afterId: ObjectID | null): Promise<Array<ObjectID>> => {
        return IncidentSlaService.findIdsDueForBreachCheck({
          now: now,
          afterId: afterId,
          limit: PAGE_SIZE,
        });
      },
    );
  }

  function readNoteRemindersDue(
    kind: IncidentSlaNoteKind,
    now: Date,
  ): Promise<Pages> {
    return readAllPages(
      (afterId: ObjectID | null): Promise<Array<ObjectID>> => {
        return IncidentSlaService.findIdsDueForNoteReminder({
          kind: kind,
          now: now,
          afterId: afterId,
          limit: PAGE_SIZE,
        });
      },
    );
  }

  // Every node of the plan Postgres makes for a statement.
  async function planNodesOf(
    statement: IncidentSlaDueStatement,
  ): Promise<Array<PlanNode>> {
    const rows: Array<Record<string, unknown>> = await database.query(
      `EXPLAIN (FORMAT JSON) ${statement.sql}`,
      statement.parameters,
    );
    const nodes: Array<PlanNode> = [];

    const walk: (node: PlanNode) => void = (node: PlanNode): void => {
      nodes.push(node);

      for (const child of node.Plans || []) {
        walk(child);
      }
    };

    walk((rows[0]!["QUERY PLAN"] as Array<{ Plan: PlanNode }>)[0]!.Plan);

    return nodes;
  }

  async function openIds(): Promise<Array<ObjectID>> {
    const rows: Array<{ _id: string }> = await database.query(
      `SELECT "_id" FROM "IncidentSla"
        WHERE "resolvedAt" IS NULL AND "deletedAt" IS NULL
        ORDER BY "_id"`,
    );

    return rows.map((row: { _id: string }): ObjectID => {
      return new ObjectID(row._id);
    });
  }

  test("with nothing due, each read names no SLA, and reads the open ones from an index of them, never the whole table", async () => {
    const ruleId: ObjectID = await insertRule({
      threshold: 80,
      internalInterval: 60,
      publicInterval: 120,
    });
    await insertResolvedSlas({ ruleId: ruleId, count: 40_000 });
    await insertQuietOpenSlas({ ruleId: ruleId, count: 400 });
    await database.query(`VACUUM ANALYZE "${schema}"."IncidentSla"`);
    await database.query(`VACUUM ANALYZE "${schema}"."IncidentSlaRule"`);

    expect(
      await IncidentSlaService.findIdsDueForBreachCheck({
        now: NOW,
        afterId: null,
        limit: PAGE_SIZE,
      }),
    ).toEqual([]);

    for (const kind of ["internal", "public"] as Array<IncidentSlaNoteKind>) {
      expect(
        await IncidentSlaService.findIdsDueForNoteReminder({
          kind: kind,
          now: NOW,
          afterId: null,
          limit: PAGE_SIZE,
        }),
      ).toEqual([]);
    }

    // The statement, and the indexes it may read the open SLAs from.
    const reads: Array<[IncidentSlaDueStatement, Array<string>]> = [
      [
        IncidentSlaDue.getBreachCheckStatement({
          now: NOW,
          afterId: null,
          limit: PAGE_SIZE,
        }),
        [OPEN_INDEX, STATUS_INDEX],
      ],
      [
        IncidentSlaDue.getNoteReminderStatement({
          kind: "internal",
          now: NOW,
          afterId: null,
          limit: PAGE_SIZE,
        }),
        [OPEN_INDEX],
      ],
      [
        IncidentSlaDue.getNoteReminderStatement({
          kind: "public",
          now: NOW,
          afterId: null,
          limit: PAGE_SIZE,
        }),
        [OPEN_INDEX],
      ],
    ];

    for (const [statement, indexes] of reads) {
      const nodes: Array<PlanNode> = await planNodesOf(statement);

      // The open SLAs, from an index of them: never every SLA ever written.
      expect(
        nodes.some((node: PlanNode): boolean => {
          return indexes.includes(node["Index Name"] || "");
        }),
      ).toBe(true);
      expect(
        nodes.filter((node: PlanNode): boolean => {
          return (
            node["Node Type"] === "Seq Scan" &&
            node["Relation Name"] === "IncidentSla"
          );
        }),
      ).toEqual([]);
    }
  }, 120_000);

  test("with 20,000 open SLAs, the breach of the oldest is found in the first page - where the read it replaces never reached it", async () => {
    const ruleId: ObjectID = await insertRule({ threshold: 80 });
    const [oldest] = await insertSlas([
      {
        ruleId: ruleId,
        status: IncidentSlaStatus.OnTrack,
        startedAt: at(-30 * DAY),
        resolutionDeadline: at(-MINUTE),
        createdAt: at(-30 * DAY),
      },
    ]);
    await insertQuietOpenSlas({ ruleId: ruleId, count: 20_000 });

    // The read before #12331: open SLAs On Track or At Risk, 10,000 at most, newest first.
    const readBefore: Array<IncidentSla> = await IncidentSlaService.findBy({
      query: {
        resolvedAt: QueryHelper.isNull(),
        status: QueryHelper.any([
          IncidentSlaStatus.OnTrack,
          IncidentSlaStatus.AtRisk,
        ]),
      },
      select: { _id: true },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });

    expect(readBefore).toHaveLength(10_000);
    expect(idsOf(readBefore)).not.toContain(oldest!.toString());

    const page: Array<ObjectID> =
      await IncidentSlaService.findIdsDueForBreachCheck({
        now: NOW,
        afterId: null,
        limit: PAGE_SIZE,
      });

    expect(
      page.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([oldest!.toString()]);

    const [sla] = await IncidentSlaService.getSlasNeedingBreachCheck({
      ids: page,
    });

    expect(IncidentSlaDue.getBreachCheck({ sla: sla!, now: NOW })).toEqual({
      newStatus: IncidentSlaStatus.ResolutionBreached,
      breachType: "resolution",
    });
  }, 120_000);

  test("every due SLA is named once, a page after another, in _id order", async () => {
    const ruleId: ObjectID = await insertRule({
      threshold: 80,
      internalInterval: 30,
      publicInterval: 60,
    });

    // Response deadline passed unanswered; internal reminder sent 10 minutes ago.
    const breached: Array<ObjectID> = await insertSlas(
      range(1234).map((): SlaRow => {
        return {
          ruleId: ruleId,
          startedAt: at(-20 * MINUTE),
          responseDeadline: at(-MINUTE),
          lastInternalNoteReminderSentAt: at(-10 * MINUTE),
          lastPublicNoteReminderSentAt: at(-10 * MINUTE),
        };
      }),
    );
    // Nothing to move on; the internal reminder 30 minutes on.
    const reminded: Array<ObjectID> = await insertSlas(
      range(600).map((): SlaRow => {
        return {
          ruleId: ruleId,
          startedAt: at(-40 * MINUTE),
          resolutionDeadline: at(8 * 60 * MINUTE),
          lastInternalNoteReminderSentAt: at(-30 * MINUTE),
          lastPublicNoteReminderSentAt: at(-10 * MINUTE),
        };
      }),
    );
    await insertQuietOpenSlas({ ruleId: ruleId, count: 2000 });

    const breachPages: Pages = await readBreachChecksDue(NOW);

    expect(breachPages.pageSizes).toEqual([500, 500, 234]);
    expect(new Set(breachPages.ids).size).toBe(1234);
    expect([...breachPages.ids].sort()).toEqual(breachPages.ids);
    expect(new Set(breachPages.ids)).toEqual(
      new Set(
        breached.map((id: ObjectID): string => {
          return id.toString();
        }),
      ),
    );

    const internalPages: Pages = await readNoteRemindersDue("internal", NOW);

    expect(internalPages.pageSizes).toEqual([500, 100]);
    expect([...internalPages.ids].sort()).toEqual(internalPages.ids);
    expect(new Set(internalPages.ids)).toEqual(
      new Set(
        reminded.map((id: ObjectID): string => {
          return id.toString();
        }),
      ),
    );

    expect((await readNoteRemindersDue("public", NOW)).ids).toEqual([]);
  }, 120_000);

  test("the reads name every SLA the jobs act on, and none more than two minutes before they would", async () => {
    const random: SeededRandom = seededRandom(12331);

    const pick: <T>(items: Array<T>) => T = <T>(items: Array<T>): T => {
      return items[random(items.length)]!;
    };

    // A moment `minutes` from now: on the minute, or just either side of it, or anywhere in it.
    const minutesFromNow: (minutes: number) => Date = (
      minutes: number,
    ): Date => {
      const drift: number =
        random(4) === 0
          ? 0
          : random(2) === 0
            ? random(MINUTE)
            : pick([-1, 1, -999, 999, -59_999, 59_999]);

      return at(minutes * MINUTE + drift);
    };

    const rules: Array<ObjectID> = [
      await insertRule({
        threshold: 80,
        internalInterval: 60,
        publicInterval: 120,
      }),
      // A threshold of 0 reads as 80.
      await insertRule({
        threshold: 0,
        internalInterval: 15,
        publicInterval: null,
      }),
      // An interval of 0 is no reminder.
      await insertRule({
        threshold: 50,
        internalInterval: 0,
        publicInterval: 30,
      }),
      await insertRule({
        threshold: 100,
        internalInterval: 1,
        publicInterval: 7,
      }),
      // Deleted: read as no rule - 80%, and no reminders.
      await insertRule({
        threshold: 1,
        internalInterval: 45,
        publicInterval: 45,
        deletedAt: at(-DAY),
      }),
    ];

    const rows: Array<SlaRow> = range(3000).map((): SlaRow => {
      const startedAt: Date = minutesFromNow(-random(600));

      // A deadline some whole minutes after the start, or one about now.
      const deadline: () => Date | null = (): Date | null => {
        const kind: number = random(5);

        if (kind === 0) {
          return null;
        }

        if (kind === 1) {
          return minutesFromNow(random(5) - 2);
        }

        return new Date(
          startedAt.getTime() +
            (1 + random(720)) * MINUTE +
            (random(3) === 0 ? random(MINUTE) : 0),
        );
      };

      return {
        ruleId: pick(rules),
        status: pick([
          IncidentSlaStatus.OnTrack,
          IncidentSlaStatus.OnTrack,
          IncidentSlaStatus.OnTrack,
          IncidentSlaStatus.AtRisk,
          IncidentSlaStatus.AtRisk,
          IncidentSlaStatus.ResponseBreached,
          IncidentSlaStatus.ResolutionBreached,
          IncidentSlaStatus.Met,
        ]),
        startedAt: startedAt,
        responseDeadline: deadline(),
        resolutionDeadline: deadline(),
        respondedAt: random(2) === 0 ? null : minutesFromNow(-random(600)),
        resolvedAt: random(10) === 0 ? minutesFromNow(-random(60)) : null,
        lastInternalNoteReminderSentAt:
          random(2) === 0 ? null : minutesFromNow(-random(130)),
        lastPublicNoteReminderSentAt:
          random(2) === 0 ? null : minutesFromNow(-random(130)),
        deletedAt: random(30) === 0 ? at(-MINUTE) : null,
      };
    });

    await insertSlas(rows);

    const open: Array<ObjectID> = await openIds();

    // What the breach check reads of them, and which it moves on now, and two minutes on.
    const checked: Array<IncidentSla> =
      await IncidentSlaService.getSlasNeedingBreachCheck({ ids: open });

    const movedOnAt: (now: Date) => Set<string> = (now: Date): Set<string> => {
      return new Set(
        idsOf(
          checked.filter((sla: IncidentSla): boolean => {
            return (
              IncidentSlaDue.getBreachCheck({ sla: sla, now: now }) !== null
            );
          }),
        ),
      );
    };

    const movedOnNow: Set<string> = movedOnAt(NOW);
    const movedOnSoon: Set<string> = movedOnAt(at(2 * MINUTE));
    const named: Set<string> = new Set((await readBreachChecksDue(NOW)).ids);

    // Not vacuous: plenty moved on, and plenty more read that are not.
    expect(movedOnNow.size).toBeGreaterThan(200);
    expect(checked.length - movedOnNow.size).toBeGreaterThan(200);

    // Every SLA the job moves on is read...
    expect(
      [...movedOnNow].filter((id: string): boolean => {
        return !named.has(id);
      }),
    ).toEqual([]);

    // ...and none more than two minutes before it would be.
    expect(
      [...named].filter((id: string): boolean => {
        return !movedOnSoon.has(id);
      }),
    ).toEqual([]);

    for (const kind of ["internal", "public"] as Array<IncidentSlaNoteKind>) {
      const due: Array<IncidentSla> =
        kind === "internal"
          ? await IncidentSlaService.getIncidentsNeedingInternalNoteReminder({
              ids: open,
              now: NOW,
            })
          : await IncidentSlaService.getIncidentsNeedingPublicNoteReminder({
              ids: open,
              now: NOW,
            });

      expect(due.length).toBeGreaterThan(100);

      // Exactly the ones the job posts a reminder for.
      expect(new Set((await readNoteRemindersDue(kind, NOW)).ids)).toEqual(
        new Set(idsOf(due)),
      );
    }
  }, 120_000);

  test("the migration builds the index the model declares, word for word", async () => {
    const definitionOf: () => Promise<string | undefined> = async (): Promise<
      string | undefined
    > => {
      const rows: Array<{ indexdef: string }> = await database.query(
        `SELECT indexdef FROM pg_indexes WHERE schemaname = $1 AND indexname = $2`,
        [schema, OPEN_INDEX],
      );

      return rows[0]?.indexdef;
    };

    const declared: string | undefined = await definitionOf();

    expect(declared).toContain(
      `"IncidentSla" USING btree (_id) WHERE (("resolvedAt" IS NULL) AND ("deletedAt" IS NULL))`,
    );

    await database.query(`DROP INDEX "${schema}"."${OPEN_INDEX}"`);
    expect(await definitionOf()).toBeUndefined();

    const runner: QueryRunner = database.createQueryRunner();

    try {
      await new AddIncidentSlaOpenIndex1809188530000().up(runner);
    } finally {
      await runner.release();
    }

    expect(await definitionOf()).toBe(declared);
  }, 120_000);
});
