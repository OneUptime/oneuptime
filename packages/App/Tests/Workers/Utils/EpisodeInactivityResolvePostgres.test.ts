jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import ObjectID from "Common/Types/ObjectID";
import { DataSource } from "Common/node_modules/typeorm";
import runEpisodeInactivityResolve, {
  EPISODE_INACTIVITY_RESOLVE_CONCURRENCY,
  EpisodeInactivityResolveResult,
  EpisodeInactivityTables,
  InactiveEpisodesRead,
  getInactiveEpisodesSql,
} from "../../../FeatureSet/Workers/Utils/EpisodeInactivityResolve";
import CronRunReport from "../../../FeatureSet/Workers/Utils/CronRunReport";

/*
 * THE QUIET-EPISODE QUERY, ON POSTGRES.
 *
 * AlertEpisode:ResolveInactiveEpisodes and
 * IncidentEpisode:ResolveInactiveEpisodes read the episodes that are due
 * with one raw query a page (getInactiveEpisodesSql), where they used to
 * read the newest 1,000 open episodes and judge them in JavaScript.
 * EpisodeInactivityResolve.test.ts pins the engine around it against an
 * in-memory stand-in; this runs the SQL itself against the migrated
 * tables' structure and pins:
 *
 *   - the check the job always made: an episode is due once the whole
 *     minutes since its last alert joined reach the rule's timeout - at the
 *     timeout it is, a second short of it it is not; with no last alert
 *     recorded, from when it opened;
 *   - a rule with the timeout off, at 0, or deleted resolves nothing, nor
 *     does an episode that is resolved, deleted or of no rule - and none of
 *     them is even read;
 *   - with 5,000 open episodes, the quiet one created first is resolved in
 *     one run, a keyset page at a time, never more than
 *     EPISODE_INACTIVITY_RESOLVE_CONCURRENCY resolves at once.
 *
 * Opt in with RUN_POSTGRES_EPISODE_AUTO_RESOLVE_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check (the same opt-in as
 * EpisodeAutoResolvePostgres.test.ts, the sibling job's query). The
 * tables' STRUCTURE is cloned into a unique schema, dropped afterwards.
 * Credentials from DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * EPISODE_AUTO_RESOLVE_TEST_DATABASE_NAME or DATABASE_NAME, endpoint from
 * EPISODE_AUTO_RESOLVE_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_EPISODE_AUTO_RESOLVE_TESTS"] === "true"
    ? describe
    : describe.skip;

const DASHES: RegExp = /-/g;

const ALERT_TABLES: EpisodeInactivityTables = {
  episodeTable: "AlertEpisode",
  episodeRuleColumn: "alertGroupingRuleId",
  episodeLastMemberAddedColumn: "lastAlertAddedAt",
  ruleTable: "AlertGroupingRule",
};

const INCIDENT_TABLES: EpisodeInactivityTables = {
  episodeTable: "IncidentEpisode",
  episodeRuleColumn: "incidentGroupingRuleId",
  episodeLastMemberAddedColumn: "lastIncidentAddedAt",
  ruleTable: "IncidentGroupingRule",
};

// Whole seconds, so the boundaries below are exact in Postgres and in JS.
const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const TIMEOUT_MINUTES: number = 30;

function before(minutes: number, seconds: number = 0): Date {
  return new Date(NOW.getTime() - minutes * 60 * 1000 - seconds * 1000);
}

interface Row {
  episodeId: string;
  projectId: string;
  lastMemberAddedAt: Date;
  inactivityTimeoutMinutes: number;
}

describePostgres("the quiet-episode query", () => {
  const schema: string = `episode_inactivity_${ObjectID.generate()
    .toString()
    .replace(DASHES, "")}`;
  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["EPISODE_AUTO_RESOLVE_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["EPISODE_AUTO_RESOLVE_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["EPISODE_AUTO_RESOLVE_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      synchronize: false,
      // The query names its tables bare: these resolve to the clones.
      extra: { options: `-c search_path=${schema},public` },
    });
    await database.initialize();

    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const tables of [ALERT_TABLES, INCIDENT_TABLES]) {
      for (const table of [tables.episodeTable, tables.ruleTable]) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING DEFAULTS INCLUDING INDEXES)`,
        );

        // Only the columns the query reads are written: let the rest be empty.
        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT column_name FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO' AND column_name <> '_id'`,
          [schema, table],
        );

        for (const { column_name } of columns) {
          await database.query(
            `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column_name}" DROP NOT NULL`,
          );
        }
      }
    }
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  afterEach(async () => {
    for (const tables of [ALERT_TABLES, INCIDENT_TABLES]) {
      await database.query(`DELETE FROM "${tables.episodeTable}"`);
      await database.query(`DELETE FROM "${tables.ruleTable}"`);
    }
  });

  async function addRule(
    tables: EpisodeInactivityTables,
    rule: {
      enableInactivityTimeout?: boolean;
      inactivityTimeoutMinutes?: number;
      deleted?: boolean;
    } = {},
  ): Promise<string> {
    const id: string = ObjectID.generate().toString();
    await database.query(
      `INSERT INTO "${tables.ruleTable}" ("_id", "enableInactivityTimeout", "inactivityTimeoutMinutes", "deletedAt") VALUES ($1, $2, $3, $4)`,
      [
        id,
        rule.enableInactivityTimeout ?? true,
        rule.inactivityTimeoutMinutes ?? TIMEOUT_MINUTES,
        rule.deleted ? NOW : null,
      ],
    );
    return id;
  }

  async function addEpisode(
    tables: EpisodeInactivityTables,
    episode: {
      id?: string;
      ruleId: string | null;
      lastMemberAddedAt: Date | null;
      createdAt?: Date;
      resolved?: boolean;
      deleted?: boolean;
    },
  ): Promise<string> {
    const id: string = episode.id || ObjectID.generate().toString();
    await database.query(
      `INSERT INTO "${tables.episodeTable}" ("_id", "projectId", "${tables.episodeRuleColumn}", "${tables.episodeLastMemberAddedColumn}", "createdAt", "resolvedAt", "deletedAt") VALUES ($1, $2, $3, $4, $5, $6, $7)`,
      [
        id,
        ObjectID.generate().toString(),
        episode.ruleId,
        episode.lastMemberAddedAt,
        episode.createdAt || before(24 * 60),
        episode.resolved ? NOW : null,
        episode.deleted ? NOW : null,
      ],
    );
    return id;
  }

  async function read(
    tables: EpisodeInactivityTables,
    which: InactiveEpisodesRead,
    params: Array<unknown>,
  ): Promise<Array<Row>> {
    return await database.query(
      getInactiveEpisodesSql({ tables, read: which }),
      params,
    );
  }

  async function due(tables: EpisodeInactivityTables): Promise<Array<Row>> {
    return await read(tables, "first-page", [NOW, 1000]);
  }

  function idsOf(rows: Array<Row>): Array<string> {
    return rows.map((row: Row) => {
      return row.episodeId;
    });
  }

  for (const tables of [ALERT_TABLES, INCIDENT_TABLES]) {
    test(`${tables.episodeTable}: due exactly at the timeout, not a second short of it, with createdAt when no last ${tables.episodeLastMemberAddedColumn}`, async () => {
      const rule: string = await addRule(tables);

      const atTimeout: string = await addEpisode(tables, {
        ruleId: rule,
        lastMemberAddedAt: before(TIMEOUT_MINUTES),
      });
      const pastTimeout: string = await addEpisode(tables, {
        ruleId: rule,
        lastMemberAddedAt: before(TIMEOUT_MINUTES + 600),
      });
      // 29 minutes 59 seconds: the old check's whole minutes said 29.
      await addEpisode(tables, {
        ruleId: rule,
        lastMemberAddedAt: before(TIMEOUT_MINUTES - 1, 59),
      });
      // Opened long ago, but an alert joined a minute ago.
      await addEpisode(tables, {
        ruleId: rule,
        lastMemberAddedAt: before(1),
        createdAt: before(10 * 24 * 60),
      });
      const openedQuiet: string = await addEpisode(tables, {
        ruleId: rule,
        lastMemberAddedAt: null,
        createdAt: before(TIMEOUT_MINUTES + 1),
      });
      await addEpisode(tables, {
        ruleId: rule,
        lastMemberAddedAt: null,
        createdAt: before(1),
      });

      const rows: Array<Row> = await due(tables);

      expect(idsOf(rows).sort()).toEqual(
        [atTimeout, pastTimeout, openedQuiet].sort(),
      );

      const pastTimeoutRow: Row = rows.find((row: Row) => {
        return row.episodeId === pastTimeout;
      })!;
      expect(new Date(pastTimeoutRow.lastMemberAddedAt).getTime()).toBe(
        before(TIMEOUT_MINUTES + 600).getTime(),
      );
      expect(Number(pastTimeoutRow.inactivityTimeoutMinutes)).toBe(
        TIMEOUT_MINUTES,
      );

      const openedQuietRow: Row = rows.find((row: Row) => {
        return row.episodeId === openedQuiet;
      })!;
      expect(new Date(openedQuietRow.lastMemberAddedAt).getTime()).toBe(
        before(TIMEOUT_MINUTES + 1).getTime(),
      );
    });

    test(`${tables.episodeTable}: a rule with the timeout off, at 0 or deleted, and an episode resolved, deleted or of no rule, are never read`, async () => {
      const timeoutRule: string = await addRule(tables);
      const longTimeoutRule: string = await addRule(tables, {
        inactivityTimeoutMinutes: 24 * 60,
      });
      const timeoutOff: string = await addRule(tables, {
        enableInactivityTimeout: false,
      });
      const zeroTimeout: string = await addRule(tables, {
        inactivityTimeoutMinutes: 0,
      });
      const deletedRule: string = await addRule(tables, { deleted: true });
      const quiet: Date = before(TIMEOUT_MINUTES + 1);

      const dueEpisode: string = await addEpisode(tables, {
        ruleId: timeoutRule,
        lastMemberAddedAt: quiet,
      });
      // Each rule's own timeout: quiet for 31 minutes is not a day.
      await addEpisode(tables, {
        ruleId: longTimeoutRule,
        lastMemberAddedAt: quiet,
      });
      for (const ruleId of [timeoutOff, zeroTimeout, deletedRule, null]) {
        await addEpisode(tables, { ruleId, lastMemberAddedAt: quiet });
      }
      // A rule id whose rule is gone altogether.
      await addEpisode(tables, {
        ruleId: ObjectID.generate().toString(),
        lastMemberAddedAt: quiet,
      });
      await addEpisode(tables, {
        ruleId: timeoutRule,
        lastMemberAddedAt: quiet,
        resolved: true,
      });
      await addEpisode(tables, {
        ruleId: timeoutRule,
        lastMemberAddedAt: quiet,
        deleted: true,
      });

      expect(idsOf(await due(tables))).toEqual([dueEpisode]);
    });

    test(`${tables.episodeTable}: pages in _id order after an id, and re-reads one episode by its id`, async () => {
      const rule: string = await addRule(tables);
      const ids: Array<string> = [];

      for (let index: number = 0; index < 5; index++) {
        ids.push(
          await addEpisode(tables, {
            id: `0000000${index}-0000-4000-8000-000000000000`,
            ruleId: rule,
            lastMemberAddedAt: before(TIMEOUT_MINUTES + 1),
          }),
        );
      }

      const firstPage: Array<Row> = await read(tables, "first-page", [NOW, 2]);
      const secondPage: Array<Row> = await read(tables, "after-id", [
        NOW,
        2,
        ids[1],
      ]);
      const one: Array<Row> = await read(tables, "one-episode", [
        NOW,
        1,
        ids[3],
      ]);

      expect(idsOf(firstPage)).toEqual([ids[0], ids[1]]);
      expect(idsOf(secondPage)).toEqual([ids[2], ids[3]]);
      expect(idsOf(one)).toEqual([ids[3]]);
    });
  }

  test("with 5,000 open episodes, the quiet one created first is resolved in one run - and episodes of rules without the timeout are never read", async () => {
    const tables: EpisodeInactivityTables = ALERT_TABLES;
    const rule: string = await addRule(tables);
    const timeoutOff: string = await addRule(tables, {
      enableInactivityTimeout: false,
    });

    /*
     * 4,999 quiet episodes, and the first one ever created - quiet for two
     * days, its id the highest, so it is on the last page.
     */
    await database.query(
      `INSERT INTO "AlertEpisode" ("_id", "projectId", "alertGroupingRuleId", "lastAlertAddedAt", "createdAt") SELECT (lpad(to_hex(i), 8, '0') || '-0000-4000-8000-000000000000')::uuid, $1::uuid, $2::uuid, $3::timestamptz, $4::timestamptz FROM generate_series(1, 4999) AS i`,
      [
        ObjectID.generate().toString(),
        rule,
        before(TIMEOUT_MINUTES + 5),
        before(60),
      ],
    );
    const firstCreated: string = await addEpisode(tables, {
      id: "ffffffff-0000-4000-8000-000000000000",
      ruleId: rule,
      lastMemberAddedAt: before(2 * 24 * 60),
      createdAt: before(2 * 24 * 60),
    });
    // Episodes quiet for as long, of a rule without the timeout.
    await database.query(
      `INSERT INTO "AlertEpisode" ("_id", "projectId", "alertGroupingRuleId", "lastAlertAddedAt", "createdAt") SELECT (lpad(to_hex(i), 8, '0') || '-1111-4000-8000-000000000000')::uuid, $1::uuid, $2::uuid, $3::timestamptz, $3::timestamptz FROM generate_series(1, 500) AS i`,
      [ObjectID.generate().toString(), timeoutOff, before(2 * 24 * 60)],
    );
    // And recent episodes of the timeout rule: open, not due.
    await database.query(
      `INSERT INTO "AlertEpisode" ("_id", "projectId", "alertGroupingRuleId", "lastAlertAddedAt", "createdAt") SELECT (lpad(to_hex(i), 8, '0') || '-2222-4000-8000-000000000000')::uuid, $1::uuid, $2::uuid, $3::timestamptz, $3::timestamptz FROM generate_series(1, 200) AS i`,
      [ObjectID.generate().toString(), rule, before(1)],
    );

    const timeoutOffEpisodes: Set<string> = new Set(
      (
        await database.query(
          `SELECT "_id"::text AS "id" FROM "AlertEpisode" WHERE "alertGroupingRuleId" = $1`,
          [timeoutOff],
        )
      ).map((row: { id: string }) => {
        return row.id;
      }),
    );
    expect(timeoutOffEpisodes.size).toBe(500);

    const readIds: Set<string> = new Set();
    let inFlight: number = 0;
    let mostInFlight: number = 0;
    const report: CronRunReport = new CronRunReport();

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({
        kind: {
          jobName: "AlertEpisode:ResolveInactiveEpisodes",
          memberName: "alert",
          tables,
          query: async (
            sql: string,
            params: Array<unknown>,
          ): Promise<Array<unknown>> => {
            // Postgres's clock is not the test's: judge every read at NOW.
            const rows: Array<Row> = await database.query(sql, [
              NOW,
              ...params.slice(1),
            ]);
            for (const row of rows) {
              readIds.add(row.episodeId);
            }
            return rows;
          },
          resolveEpisode: async (episodeId: ObjectID): Promise<void> => {
            inFlight++;
            mostInFlight = Math.max(mostInFlight, inFlight);
            try {
              await database.query(
                `UPDATE "AlertEpisode" SET "resolvedAt" = $2 WHERE "_id" = $1`,
                [episodeId.toString(), NOW],
              );
            } finally {
              inFlight--;
            }
          },
          // One run, nothing else grouping: the lock is not under test here.
          withEpisodeLock: <T>(
            _episodeId: ObjectID,
            work: () => Promise<T>,
          ): Promise<T> => {
            return work();
          },
        },
        report,
      });

    expect(result.episodesFound).toBe(5000);
    expect(report.hasFailed()).toBe(false);
    expect(result.episodesResolved).toBe(5000);
    expect(result.episodesNoLongerDue).toBe(0);
    expect(result.stoppedAtDeadline).toBe(false);
    expect(mostInFlight).toBeLessThanOrEqual(
      EPISODE_INACTIVITY_RESOLVE_CONCURRENCY,
    );

    const firstCreatedRows: Array<{ resolvedFirst: boolean }> =
      await database.query(
        `SELECT "resolvedAt" IS NOT NULL AS "resolvedFirst" FROM "AlertEpisode" WHERE "_id" = $1`,
        [firstCreated],
      );
    expect(firstCreatedRows[0]?.resolvedFirst).toBe(true);

    const openRows: Array<{ open: number }> = await database.query(
      `SELECT COUNT(*)::int AS "open" FROM "AlertEpisode" WHERE "resolvedAt" IS NULL`,
    );
    // The 500 of the rule without the timeout and the 200 recent ones.
    expect(openRows[0]?.open).toBe(700);

    // Not one episode of the rule without the timeout was even read.
    expect(readIds.size).toBe(5000);
    for (const episodeId of timeoutOffEpisodes) {
      expect(readIds.has(episodeId)).toBe(false);
    }
  });
});
