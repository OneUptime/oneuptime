import Entities from "../../../../Models/DatabaseModels/Index";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import GitHubRunReply from "../../../../Server/Utils/CodeRepository/GitHub/GitHubRunReply";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, EntityManager } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";

/*
 * THE GITHUB RUNS STILL OWED AN ANSWER, CHOSEN IN SQL (#12369), ON POSTGRES.
 *
 * AIAgent:ReportGitHubRunOutcomes answers, every minute, the GitHub runs
 * that finished in the last day and were not answered yet. It used to read
 * the first 100 of the day's finished runs, in no order, and skip the
 * answered ones in code: past 100 GitHub runs a day, the 100 could all be
 * answered ones, and a new run was never answered. Now
 * GitHubRunReply.findRunsAwaitingReport leaves the answered runs out in SQL
 * and reads the longest waiting first, through a partial index of exactly
 * those runs (AddGitHubRunsAwaitingReportIndex). Here, on a real AIRun
 * table: 500 answered runs and 5 waiting ones in the window give the 5; a
 * day with every run answered gives none; and Postgres plans the sweep's
 * query, as TypeORM sends it, through that index.
 *
 * A run GitHub could not take the answer of is held back until its next try
 * (#12613, GitHubRunReply.deferReport), and the read leaves it out until
 * then: 100 runs GitHub keeps failing no longer fill the batch ahead of one
 * that just finished, and the index still serves the read.
 *
 * Opt in with RUN_POSTGRES_AI_INVESTIGATION_TESTS=true against a migrated
 * database (AI_INVESTIGATION_TEST_DATABASE_HOST, _PORT, _NAME). The suite
 * writes to a schema of its own, an AIRun table cloned from public's
 * structure - its indexes included - and drops it afterwards.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_AI_INVESTIGATION_TESTS"] === "true"
    ? describe
    : describe.skip;

const PROJECT_ID: ObjectID = ObjectID.generate();
const INDEX_NAME: string = "IDX_9fbe9136e250ffab4db732267b";

describePostgres("the GitHub runs still owed an answer, on Postgres", () => {
  const schema: string = `github_runs_report_test_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;
  const now: Date = OneUptimeDate.getCurrentDate();
  const since: Date = OneUptimeDate.getSomeHoursAgo(24);

  interface SeededRun {
    finishedMinutesAgo?: number | undefined;
    status?: AIRunStatus | undefined;
    runType?: AIRunType | undefined;
    codeFixTaskType?: CodeFixTaskType | undefined;
    taskContext?: Record<string, unknown> | null | undefined;
    deleted?: boolean | undefined;
  }

  function githubContext(
    reportedAt?: string,
    more: Record<string, unknown> = {},
  ): Record<string, unknown> {
    return {
      github: {
        codeRepositoryId: ObjectID.generate().toString(),
        installationId: "4242",
        organizationName: "acme",
        repositoryName: "api",
        commandType: "Implement",
        instruction: "fix the flaky retry",
        issueNumber: 7,
        ...(reportedAt ? { reportedToGitHubAt: reportedAt } : {}),
        ...more,
      },
    };
  }

  // A run GitHub could not take the answer of, held back until `until`.
  function heldBackContext(until: unknown): Record<string, unknown> {
    return githubContext(undefined, {
      outcomeReportAttempts: 1,
      nextOutcomeReportAt: until,
    });
  }

  async function seedRuns(runs: Array<SeededRun>): Promise<Array<string>> {
    const ids: Array<string> = runs.map((): string => {
      return ObjectID.generate().toString();
    });

    await database.query(
      `INSERT INTO "${schema}"."AIRun"
        ("_id", "version", "projectId", "runType", "status", "codeFixTaskType",
         "completedAt", "taskContext", "deletedAt")
       SELECT * FROM unnest(
         $1::uuid[], $2::int[], $3::uuid[], $4::varchar[], $5::varchar[],
         $6::varchar[], $7::timestamptz[], $8::jsonb[], $9::timestamptz[])`,
      [
        ids,
        ids.map((): number => {
          return 1;
        }),
        ids.map((): string => {
          return PROJECT_ID.toString();
        }),
        runs.map((run: SeededRun): string => {
          return run.runType || AIRunType.CodeFix;
        }),
        runs.map((run: SeededRun): string => {
          return run.status || AIRunStatus.Completed;
        }),
        runs.map((run: SeededRun): string => {
          return run.codeFixTaskType || CodeFixTaskType.GitHubIssueFix;
        }),
        runs.map((run: SeededRun): Date | null => {
          return run.finishedMinutesAgo === undefined
            ? null
            : OneUptimeDate.addRemoveMinutes(now, -run.finishedMinutesAgo);
        }),
        runs.map((run: SeededRun): string | null => {
          return run.taskContext === null
            ? null
            : JSON.stringify(run.taskContext || githubContext());
        }),
        runs.map((run: SeededRun): Date | null => {
          return run.deleted ? now : null;
        }),
      ],
    );

    return ids;
  }

  // The runs a read at `at` (by default, the time of the read) gives.
  async function awaiting(
    limit: number = 100,
    at?: Date | undefined,
  ): Promise<Array<string>> {
    return (
      await GitHubRunReply.findRunsAwaitingReport({ since, limit, now: at })
    ).map((run: AIRun): string => {
      return run.id!.toString();
    });
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["AI_INVESTIGATION_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["AI_INVESTIGATION_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["AI_INVESTIGATION_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public`, max: 4 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    // LIKE copies the indexes, and no foreign key: no project row is needed.
    await database.query(
      `CREATE TABLE "${schema}"."AIRun" (LIKE public."AIRun" INCLUDING ALL)`,
    );
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
  });

  beforeEach(async () => {
    await database.query(`DELETE FROM "${schema}"."AIRun"`);
  });

  afterAll(async () => {
    jest.restoreAllMocks();
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  test("500 answered runs and 5 waiting ones in the window: the 5, the longest waiting first", async () => {
    const answeredAt: string = now.toISOString();

    await seedRuns(
      Array.from({ length: 500 }, (_: unknown, index: number): SeededRun => {
        return {
          finishedMinutesAgo: 1 + (index % 1400),
          taskContext: githubContext(answeredAt),
        };
      }),
    );
    const waiting: Array<string> = await seedRuns(
      [600, 5, 1200, 30, 90].map((minutes: number): SeededRun => {
        return { finishedMinutesAgo: minutes };
      }),
    );

    expect(await awaiting()).toEqual([
      waiting[2],
      waiting[0],
      waiting[4],
      waiting[3],
      waiting[1],
    ]);
  });

  test("a batch smaller than the backlog takes the longest waiting", async () => {
    const waiting: Array<string> = await seedRuns(
      [10, 20, 30].map((minutes: number): SeededRun => {
        return { finishedMinutesAgo: minutes };
      }),
    );

    expect(await awaiting(2)).toEqual([waiting[2], waiting[1]]);
  });

  test("a day of answered runs, and of runs marked unanswerable: nothing to read", async () => {
    await seedRuns([
      { finishedMinutesAgo: 5, taskContext: githubContext(now.toISOString()) },
      // markUnreportable's stamp, on a context with nothing else usable.
      {
        finishedMinutesAgo: 6,
        taskContext: { github: { reportedToGitHubAt: now.toISOString() } },
      },
    ]);

    expect(await awaiting()).toEqual([]);
  });

  test("leaves out what is not a finished GitHub run of the window", async () => {
    const [waiting] = await seedRuns([{ finishedMinutesAgo: 15 }]);

    await seedRuns([
      // Still running.
      { status: AIRunStatus.Running },
      // Finished before the window.
      { finishedMinutesAgo: 25 * 60 },
      // Code runs no GitHub thread started.
      { finishedMinutesAgo: 15, taskContext: { traceId: "a1" } },
      { finishedMinutesAgo: 15, taskContext: null },
      {
        finishedMinutesAgo: 15,
        codeFixTaskType: CodeFixTaskType.FixException,
      },
      // A production review carries a GitHub context, and is not answered this way.
      {
        finishedMinutesAgo: 15,
        codeFixTaskType: CodeFixTaskType.GitHubPullRequestProductionReview,
      },
      // Another kind of run.
      { finishedMinutesAgo: 15, runType: AIRunType.Investigation },
      // Deleted.
      { finishedMinutesAgo: 15, deleted: true },
    ]);

    expect(await awaiting()).toEqual([waiting]);
  });

  test("a run marked between two reads is left out of the next", async () => {
    const [first, second] = await seedRuns([
      { finishedMinutesAgo: 3 },
      { finishedMinutesAgo: 2 },
    ]);

    expect(await awaiting()).toEqual([first, second]);

    await GitHubRunReply.markUnreportable({
      aiRunId: new ObjectID(first!),
      taskContext: githubContext() as never,
    });
    await GitHubRunReply.markReported({
      aiRunId: new ObjectID(second!),
      taskContext: githubContext() as never,
      github: githubContext()["github"] as never,
    });

    expect(await awaiting()).toEqual([]);
  });

  describe("a run GitHub could not take the answer of (#12613)", () => {
    const inTwoMinutes: Date = OneUptimeDate.addRemoveMinutes(now, 2);

    test("is left out until its next try is due, and read again from then", async () => {
      const [heldBack, waiting] = await seedRuns([
        {
          finishedMinutesAgo: 10,
          taskContext: heldBackContext(inTwoMinutes.toISOString()),
        },
        { finishedMinutesAgo: 5 },
      ]);

      expect(await awaiting(100, now)).toEqual([waiting]);
      expect(
        await awaiting(100, OneUptimeDate.addRemoveSeconds(inTwoMinutes, -1)),
      ).toEqual([waiting]);
      expect(await awaiting(100, inTwoMinutes)).toEqual([heldBack, waiting]);
    });

    test("100 runs held back do not hold back a run that finished after them", async () => {
      await seedRuns(
        Array.from({ length: 100 }, (_: unknown, index: number): SeededRun => {
          return {
            finishedMinutesAgo: 120 - index,
            taskContext: heldBackContext(inTwoMinutes.toISOString()),
          };
        }),
      );
      const [newRun] = await seedRuns([{ finishedMinutesAgo: 1 }]);

      expect(await awaiting(100, now)).toEqual([newRun]);

      // Due again: the 100 that waited longest are the batch once more.
      const due: Array<string> = await awaiting(100, inTwoMinutes);

      expect(due).toHaveLength(100);
      expect(due).not.toContain(newRun);
    });

    test("the time deferReport writes is the time the read waits for", async () => {
      const [run] = await seedRuns([{ finishedMinutesAgo: 5 }]);
      const taskContext: Record<string, unknown> = githubContext();

      const nextAt: Date = await GitHubRunReply.deferReport({
        aiRunId: new ObjectID(run!),
        taskContext: taskContext as never,
        github: taskContext["github"] as never,
        now: now,
      });

      expect(nextAt.toISOString()).toBe(inTwoMinutes.toISOString());
      expect(await awaiting(100, now)).toEqual([]);
      expect(await awaiting(100, nextAt)).toEqual([run]);

      // Answered on that try: never read again.
      await GitHubRunReply.markReported({
        aiRunId: new ObjectID(run!),
        taskContext: taskContext as never,
        github: taskContext["github"] as never,
      });

      expect(await awaiting(100, nextAt)).toEqual([]);
    });

    test("a next try that is no time does not fail the read", async () => {
      const [waiting] = await seedRuns([{ finishedMinutesAgo: 5 }]);

      await seedRuns([
        { finishedMinutesAgo: 6, taskContext: heldBackContext("soon") },
        { finishedMinutesAgo: 7, taskContext: heldBackContext(42) },
      ]);

      expect(await awaiting(100, now)).toContain(waiting);
    });
  });

  describe("the index the migration built", () => {
    test("is there, valid, partial over the GitHub runs not yet answered, on when they finished", async () => {
      const rows: Array<{ indexdef: string; indisvalid: boolean }> =
        await database.query(
          `SELECT pg_indexes."indexdef", pg_index."indisvalid"
           FROM pg_indexes
           JOIN pg_class ON pg_class."relname" = pg_indexes."indexname"
           JOIN pg_namespace ON pg_namespace."oid" = pg_class."relnamespace" AND pg_namespace."nspname" = pg_indexes."schemaname"
           JOIN pg_index ON pg_index."indexrelid" = pg_class."oid"
           WHERE pg_indexes."schemaname" = 'public' AND pg_indexes."indexname" = $1`,
          [INDEX_NAME],
        );

      expect(rows).toHaveLength(1);
      expect(rows[0]!.indisvalid).toBe(true);
      expect(rows[0]!.indexdef).toContain(
        `ON public."AIRun" USING btree ("completedAt")`,
      );
      expect(rows[0]!.indexdef).toContain(`'GitHubIssueFix'`);
      expect(rows[0]!.indexdef).toContain(`reportedToGitHubAt`);
      expect(rows[0]!.indexdef).toContain(`"deletedAt" IS NULL`);
    });

    test("serves the sweep's read, as TypeORM sends it", async () => {
      // The clone's copy of the partial index, named by Postgres.
      const indexes: Array<{ indexname: string }> = await database.query(
        `SELECT "indexname" FROM pg_indexes
         WHERE "schemaname" = $1 AND "tablename" = 'AIRun' AND "indexdef" LIKE '%reportedToGitHubAt%'`,
        [schema],
      );

      expect(indexes).toHaveLength(1);

      // What the sweep's read sends, with its parameters.
      const sent: Array<{ sql: string; parameters: Array<unknown> }> = [];
      const realQuery: PostgresQueryRunner["query"] =
        PostgresQueryRunner.prototype.query;
      const readsTheTable: RegExp = /FROM "[^"]+"\."AIRun"/;
      PostgresQueryRunner.prototype.query = function (
        this: PostgresQueryRunner,
        ...args: Parameters<PostgresQueryRunner["query"]>
      ): ReturnType<PostgresQueryRunner["query"]> {
        if (readsTheTable.test(args[0])) {
          sent.push({ sql: args[0], parameters: args[1] || [] });
        }

        return realQuery.apply(this, args);
      };

      try {
        await awaiting();
      } finally {
        PostgresQueryRunner.prototype.query = realQuery;
      }

      expect(sent).toHaveLength(1);
      expect(sent[0]!.sql).toContain(`ORDER BY`);
      expect(sent[0]!.sql).toContain(`reportedToGitHubAt`);
      // The next try's time (#12613), sent as a parameter.
      const isoTime: RegExp = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;

      expect(sent[0]!.sql).toContain(`nextOutcomeReportAt`);
      expect(
        sent[0]!.parameters.some((parameter: unknown) => {
          return typeof parameter === "string" && isoTime.test(parameter);
        }),
      ).toBe(true);

      // Not a read of every code run: the partial index.
      const plan: string = await database.transaction(
        async (manager: EntityManager): Promise<string> => {
          await manager.query(`SET LOCAL enable_seqscan = off`);

          const lines: Array<{ "QUERY PLAN": string }> = await manager.query(
            `EXPLAIN ${sent[0]!.sql}`,
            sent[0]!.parameters,
          );

          return lines
            .map((line: { "QUERY PLAN": string }) => {
              return line["QUERY PLAN"];
            })
            .join("\n");
        },
      );

      expect(plan).toContain(indexes[0]!.indexname);
    });
  });
});
