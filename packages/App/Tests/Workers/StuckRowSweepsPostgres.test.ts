/*
 * THE STUCK-ROW SWEEPS READ WHAT IS DUE, THE LONGEST DUE FIRST (#12157),
 * ON POSTGRES.
 *
 * Three jobs look every minute for rows nothing will move on:
 *
 *   - Runbook:TimeoutStuckExecutions: runbook executions Running past the
 *     window their running step was configured for;
 *   - SecurityPlaybooks:RecoverRuns: playbook runs Queued whose job was
 *     lost, and Running ones their worker dropped;
 *   - AIAgent:RevokeMintedRepositoryTokens: the tokens code fixes were
 *     handed, once their run no longer needs them.
 *
 * Each read the newest rows of its kind - a hundred, or five hundred - and
 * worked out in JavaScript which were due. Past that many, the oldest -
 * the ones most likely stuck - were never read, and every run read the
 * same rows that were not due again: a runbook execution's step outputs
 * with them. Now each asks Postgres for the due rows only, the one due
 * longest first.
 *
 * Here the rows are real, in Postgres, and each sweep is the job's own:
 *
 *   - with 1,000 rows not due, made after 10 that are, the first run
 *     handles the 10 and touches none of the 1,000;
 *   - with only rows that are not due, a run reads none;
 *   - a runbook execution Running since before this release (no
 *     stuckAfter) is failed when past its deadline, or given its deadline
 *     - its updatedAt left as it was - and not read again until then.
 *
 * Runbook:RequeueLostScheduledRuns (#12934) reads the same way, every five
 * minutes: the runbook executions Scheduled five minutes or more, the one
 * waiting longest first, by the index of the Scheduled ones. Here its queue
 * is a stand-in (Valkey is real in RequeueLostScheduledRunsValkey), and the
 * rows and its writes are Postgres's: a run queued again keeps its
 * updatedAt, so its wait is still counted from when it was queued.
 *
 * Opt in with RUN_POSTGRES_STUCK_ROW_SWEEPS_TESTS=true against a Postgres
 * migrated to the current head - the Postgres Schema Drift workflow's
 * database right after its drift check
 * (.github/workflows/postgres-schema-drift.yaml runs it). The tables'
 * STRUCTURE is cloned into a unique schema (search_path holds only that
 * schema), dropped afterwards. Credentials from DATABASE_USERNAME /
 * DATABASE_PASSWORD, database from STUCK_ROW_SWEEPS_TEST_DATABASE_NAME or
 * DATABASE_NAME, endpoint from STUCK_ROW_SWEEPS_TEST_DATABASE_HOST / _PORT
 * (default localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */

type CronHandler = () => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

// Imported after the mock above (jest hoists it): the job registers into it.
import "../../FeatureSet/Workers/Jobs/Runbook/TimeoutStuckExecutions";
import "../../FeatureSet/Workers/Jobs/Runbook/RequeueLostScheduledRuns";
import Entities from "Common/Models/DatabaseModels/Index";
import CodeRepositoryMintedToken from "Common/Models/DatabaseModels/CodeRepositoryMintedToken";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import SecurityPlaybookRun from "Common/Models/DatabaseModels/SecurityPlaybookRun";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Queue from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import CodeRepositoryMintedTokenService from "Common/Server/Services/CodeRepositoryMintedTokenService";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunnerJobService from "Common/Server/Services/RunnerJobService";
import SecurityCaseFeedService from "Common/Server/Services/SecurityCaseFeedService";
import SecurityPlaybookRunService from "Common/Server/Services/SecurityPlaybookRunService";
import CodeRepositoryMintedTokens from "Common/Server/Utils/CodeRepository/CodeHost/CodeRepositoryMintedTokens";
import logger from "Common/Server/Utils/Logger";
import { getRunbookExecutionDeduplicationId } from "Common/Server/Utils/Runbook/RunbookExecutionJob";
import {
  RUNBOOK_LOST_RUN_MAX_REQUEUES,
  RUNBOOK_RUN_LOST_AGAIN_REASON,
  RUNBOOK_RUN_LOST_TOO_LONG_REASON,
} from "Common/Server/Utils/Runbook/RunbookLostRuns";
import SecurityPlaybookEngine, {
  SECURITY_PLAYBOOK_STALE_QUEUED_MS,
  SECURITY_PLAYBOOK_STALE_RUNNING_MS,
} from "Common/Server/Utils/SecurityPlaybook/SecurityPlaybookEngine";
import OwnChangeRecorder from "Common/Server/Utils/Telemetry/ChangeDetection/OwnChangeRecorder";
import ObjectID from "Common/Types/ObjectID";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import {
  STUCK_EXECUTION_GRACE_IN_MS,
  getRunningExecutionStuckAfter,
} from "Common/Types/Runbook/RunbookExecutionDeadline";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import SecurityPlaybookRunStatus from "Common/Types/SecurityPlaybook/SecurityPlaybookRunStatus";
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
import { DataSource } from "Common/node_modules/typeorm";

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_STUCK_ROW_SWEEPS_TESTS"] === "true"
    ? describe
    : describe.skip;

// A statement that waits on a lock fails instead of hanging the suite.
const LOCK_TIMEOUT_MS: number = 5000;

const TABLES: ReadonlyArray<string> = [
  "RunbookExecution",
  "SecurityPlaybookRun",
  "CodeRepositoryMintedToken",
  "AIRun",
];

const DASHES: RegExp = /-/g;

const MINUTE_MS: number = 60 * 1000;

// Rows that are not due, and the few that are, as the issue counts them.
const NOT_DUE: number = 1000;
const DUE: number = 10;

describePostgres("the stuck-row sweeps, on Postgres", () => {
  const schema: string = `stuck_row_sweeps_${ObjectID.generate()
    .toString()
    .replace(DASHES, "")}`;

  let database: DataSource;

  const projectId: ObjectID = ObjectID.generate();

  // How many rows each service's reads handed back since the test began.
  let rowsRead: Record<string, number> = {};

  function countRowsRead(name: string, service: { findBy: unknown }): void {
    const original: (...args: Array<unknown>) => Promise<Array<unknown>> = (
      service.findBy as (...args: Array<unknown>) => Promise<Array<unknown>>
    ).bind(service);

    jest
      .spyOn(service as { findBy: () => Promise<Array<unknown>> }, "findBy")
      .mockImplementation((async (
        ...args: Array<unknown>
      ): Promise<Array<unknown>> => {
        const rows: Array<unknown> = await original(...args);
        rowsRead[name] = (rowsRead[name] || 0) + rows.length;
        return rows;
      }) as never);
  }

  function minutesAgo(minutes: number): Date {
    return new Date(Date.now() - minutes * MINUTE_MS);
  }

  // ---- Runbook executions ------------------------------------------------

  // One step, Running since `startedAt`, allowed `windowInMinutes` in all.
  function runningStep(data: {
    startedAt: Date;
    windowInMinutes: number;
  }): Array<RunbookStepExecutionState> {
    return [
      {
        step: {
          id: "step-1",
          order: 1,
          type: RunbookStepType.Bash,
          title: "Restore the database",
          config: {
            script: "restore.sh",
            claimTimeoutInMs: MINUTE_MS,
            timeoutInMs: (data.windowInMinutes - 1) * MINUTE_MS,
          } as never,
        },
        status: RunbookStepExecutionStatus.Running,
        startedAt: data.startedAt.toISOString(),
      },
    ];
  }

  /*
   * `count` Running executions, made a second apart from `createdAt`, as
   * RunRunbook leaves them: their step Running, updatedAt when it was
   * marked so, and stuckAfter its deadline - or none, as an execution
   * written before this release has.
   */
  async function addExecutions(data: {
    count: number;
    createdAt: Date;
    stepStartedAt: Date;
    windowInMinutes: number;
    isStamped: boolean;
  }): Promise<void> {
    const steps: Array<RunbookStepExecutionState> = runningStep({
      startedAt: data.stepStartedAt,
      windowInMinutes: data.windowInMinutes,
    });
    const deadline: Date = getRunningExecutionStuckAfter({
      stepExecutions: steps,
      executionUpdatedAt: data.stepStartedAt,
    });

    await database.query(
      `INSERT INTO "${schema}"."RunbookExecution"
         ("_id", "projectId", "runbookId", "runbookNameSnapshot", "status",
          "stepExecutions", "stuckAfter", "startedAt", "createdAt", "updatedAt", "version")
       SELECT gen_random_uuid(), $1, $2, 'Restore runbook', $3, $4::jsonb, $5,
              $6, $7::timestamptz + make_interval(secs => g), $6, 1
       FROM generate_series(1, $8::int) AS g`,
      [
        projectId.toString(),
        ObjectID.generate().toString(),
        RunbookExecutionStatus.Running,
        JSON.stringify(steps),
        data.isStamped ? deadline : null,
        data.stepStartedAt,
        data.createdAt,
        data.count,
      ],
    );
  }

  interface ExecutionRow {
    _id: string;
    status: string;
    failureReason: string | null;
    stuckAfter: Date | null;
    updatedAt: Date;
  }

  async function executions(): Promise<Array<ExecutionRow>> {
    return await database.query(
      `SELECT "_id", "status", "failureReason", "stuckAfter", "updatedAt"
       FROM "${schema}"."RunbookExecution" ORDER BY "createdAt"`,
    );
  }

  function runSweep(): Promise<void> {
    return mockCapturedJobs["Runbook:TimeoutStuckExecutions"]!();
  }

  /*
   * `count` executions Scheduled since `updatedAt`, made a second apart
   * from `createdAt`, as RunbookStarter leaves them, queued again
   * `requeueCount` times already.
   */
  async function addScheduled(data: {
    count: number;
    createdAt: Date;
    updatedAt: Date;
    requeueCount?: number | undefined;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."RunbookExecution"
         ("_id", "projectId", "runbookId", "runbookNameSnapshot", "status",
          "requeueCount", "createdAt", "updatedAt", "version")
       SELECT gen_random_uuid(), $1, $2, 'Restore runbook', $3, $4,
              $5::timestamptz + make_interval(secs => g), $6, 1
       FROM generate_series(1, $7::int) AS g`,
      [
        projectId.toString(),
        ObjectID.generate().toString(),
        RunbookExecutionStatus.Scheduled,
        data.requeueCount || 0,
        data.createdAt,
        data.updatedAt,
        data.count,
      ],
    );
  }

  interface ScheduledRow {
    _id: string;
    status: string;
    failureReason: string | null;
    completedAt: Date | null;
    requeueCount: number;
    lastRequeuedAt: Date | null;
    updatedAt: Date;
  }

  async function scheduledExecutions(): Promise<Array<ScheduledRow>> {
    return await database.query(
      `SELECT "_id", "status", "failureReason", "completedAt", "requeueCount",
              "lastRequeuedAt", "updatedAt"
       FROM "${schema}"."RunbookExecution" ORDER BY "createdAt"`,
    );
  }

  function runRequeue(): Promise<void> {
    return mockCapturedJobs["Runbook:RequeueLostScheduledRuns"]!();
  }

  // ---- Playbook runs -----------------------------------------------------

  async function addRuns(data: {
    count: number;
    status: SecurityPlaybookRunStatus;
    createdAt: Date;
    updatedAt: Date;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."SecurityPlaybookRun"
         ("_id", "projectId", "securityCaseId", "playbookName", "status",
          "createdAt", "updatedAt", "version")
       SELECT gen_random_uuid(), $1, $2, 'Contain the host', $3,
              $4::timestamptz + make_interval(secs => g), $5, 1
       FROM generate_series(1, $6::int) AS g`,
      [
        projectId.toString(),
        ObjectID.generate().toString(),
        data.status,
        data.createdAt,
        data.updatedAt,
        data.count,
      ],
    );
  }

  async function runIds(data: {
    status: SecurityPlaybookRunStatus;
    updatedBefore?: Date | undefined;
  }): Promise<Array<string>> {
    const rows: Array<{ _id: string }> = await database.query(
      `SELECT "_id" FROM "${schema}"."SecurityPlaybookRun"
       WHERE "status" = $1 AND "updatedAt" < $2 ORDER BY "_id"`,
      [data.status, data.updatedBefore || new Date(Date.now() + MINUTE_MS)],
    );

    return rows.map((row: { _id: string }): string => {
      return row._id;
    });
  }

  // ---- Minted tokens -----------------------------------------------------

  /*
   * `count` tokens not revoked yet, made a second apart from `createdAt`:
   * ending at `expiresAt`, the host last asked to revoke them at
   * `revocationAttemptedAt` (or never), for a run that has ended.
   */
  async function addTokens(data: {
    count: number;
    createdAt: Date;
    expiresAt: Date;
    revocationAttemptedAt: Date | null;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."CodeRepositoryMintedToken"
         ("_id", "projectId", "aiRunId", "workerId", "provider", "hostProjectId",
          "hostTokenId", "expiresAt", "revocationAttemptedAt", "createdAt", "updatedAt", "version")
       SELECT gen_random_uuid(), $1, gen_random_uuid(), $2, 'GitLab', '4217',
              g::text, $3, $4, $5::timestamptz + make_interval(secs => g), $5, 1
       FROM generate_series(1, $6::int) AS g`,
      [
        projectId.toString(),
        ObjectID.generate().toString(),
        data.expiresAt,
        data.revocationAttemptedAt,
        data.createdAt,
        data.count,
      ],
    );
  }

  async function tokensRevoked(): Promise<number> {
    const rows: Array<{ revoked: string }> = await database.query(
      `SELECT count(*) AS "revoked" FROM "${schema}"."CodeRepositoryMintedToken"
       WHERE "revokedAt" IS NOT NULL`,
    );

    return Number(rows[0]!.revoked);
  }

  let addJob: ReturnType<typeof jest.spyOn>;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["STUCK_ROW_SWEEPS_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["STUCK_ROW_SWEEPS_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["STUCK_ROW_SWEEPS_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: {
        options: `-c search_path=${schema} -c lock_timeout=${LOCK_TIMEOUT_MS}`,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of TABLES) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  }, 240000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const table of TABLES) {
      await database.query(`TRUNCATE "${schema}"."${table}"`);
    }

    rowsRead = {};

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
    jest
      .spyOn(RunnerJobService, "cancelJobsForExecution")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OwnChangeRecorder, "recordRunbookExecutions")
      .mockReturnValue(undefined);
    jest
      .spyOn(SecurityCaseFeedService, "createSecurityCaseFeedItem")
      .mockResolvedValue({} as never);

    countRowsRead("RunbookExecution", RunbookExecutionService);
    countRowsRead("SecurityPlaybookRun", SecurityPlaybookRunService);
    countRowsRead(
      "CodeRepositoryMintedToken",
      CodeRepositoryMintedTokenService,
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("Runbook:TimeoutStuckExecutions", () => {
    test("with 1,000 executions inside their window, made after 10 past it, the first run fails the 10 and reads nothing else", async () => {
      // Stuck: a two-minute step, started an hour and a half ago.
      await addExecutions({
        count: DUE,
        createdAt: minutesAgo(95),
        stepStartedAt: minutesAgo(90),
        windowInMinutes: 2,
        isStamped: true,
      });
      // Healthy: an hour-long restore, twenty minutes in - newer, so first by createdAt.
      await addExecutions({
        count: NOT_DUE,
        createdAt: minutesAgo(25),
        stepStartedAt: minutesAgo(20),
        windowInMinutes: 61,
        isStamped: true,
      });

      const before: Array<ExecutionRow> = await executions();

      await runSweep();

      const after: Array<ExecutionRow> = await executions();
      const failed: Array<ExecutionRow> = after.filter(
        (row: ExecutionRow): boolean => {
          return row.status === RunbookExecutionStatus.Failed;
        },
      );

      expect(
        failed.map((row: ExecutionRow): string => {
          return row._id;
        }),
      ).toEqual(
        before.slice(0, DUE).map((row: ExecutionRow): string => {
          return row._id;
        }),
      );
      expect(failed[0]!.failureReason).toContain("Restore the database");

      // The 1,000 are as they were: still Running, not written.
      expect(after.slice(DUE)).toEqual(before.slice(DUE));
      expect(rowsRead["RunbookExecution"]).toBe(DUE);
    });

    test("with only executions inside their window, a run reads none", async () => {
      await addExecutions({
        count: NOT_DUE,
        createdAt: minutesAgo(25),
        stepStartedAt: minutesAgo(20),
        windowInMinutes: 61,
        isStamped: true,
      });

      const before: Array<ExecutionRow> = await executions();

      await runSweep();

      expect(rowsRead["RunbookExecution"] || 0).toBe(0);
      expect(await executions()).toEqual(before);
    });

    test("one Running since before this release is failed when past its deadline, or given it and not read again until then", async () => {
      await addExecutions({
        count: 1,
        createdAt: minutesAgo(95),
        stepStartedAt: minutesAgo(90),
        windowInMinutes: 2,
        isStamped: false,
      });
      await addExecutions({
        count: 1,
        createdAt: minutesAgo(25),
        stepStartedAt: minutesAgo(20),
        windowInMinutes: 61,
        isStamped: false,
      });

      const [stuck, healthy]: Array<ExecutionRow> = await executions();

      await runSweep();

      const [stuckAfterRun, healthyAfterRun]: Array<ExecutionRow> =
        await executions();

      expect(stuckAfterRun!.status).toBe(RunbookExecutionStatus.Failed);
      expect(healthyAfterRun!.status).toBe(RunbookExecutionStatus.Running);
      // Its deadline: twenty minutes in, of 61 and the grace period.
      expect(healthyAfterRun!.stuckAfter!.getTime()).toBe(
        healthy!.updatedAt.getTime() +
          61 * MINUTE_MS +
          STUCK_EXECUTION_GRACE_IN_MS,
      );
      // Its updatedAt is the Worker's last write still: the deadline of a run between steps is reckoned from it.
      expect(healthyAfterRun!.updatedAt).toEqual(healthy!.updatedAt);
      expect(stuck!.stuckAfter).toBeNull();

      rowsRead = {};
      await runSweep();

      expect(rowsRead["RunbookExecution"] || 0).toBe(0);
    });
  });

  describe("Runbook:RequeueLostScheduledRuns", () => {
    // The deduplication ids of the jobs in the Runbook queue: any other execution's job is lost.
    let jobsInQueue: Set<string>;
    // The executions queued, as QueueRunbook queues every run.
    let queued: Array<string>;

    beforeEach(() => {
      jobsInQueue = new Set<string>();
      queued = [];

      jest.spyOn(Queue, "getQueue").mockReturnValue({
        getDeduplicationJobId: async (id: string): Promise<string | null> => {
          return jobsInQueue.has(id) ? `job-${id}` : null;
        },
        getJobState: async (): Promise<string> => {
          return "waiting";
        },
        add: async (
          _name: string,
          jobData: { runbookExecutionId: string },
        ): Promise<Record<string, unknown>> => {
          queued.push(jobData.runbookExecutionId);
          jobsInQueue.add(
            getRunbookExecutionDeduplicationId(jobData.runbookExecutionId),
          );
          return {};
        },
      } as never);
    });

    test("with 1,000 executions Scheduled a minute ago, made after 10 whose job was lost, the first run queues the 10 again, once each, and reads nothing else", async () => {
      await addScheduled({
        count: DUE,
        createdAt: minutesAgo(15),
        updatedAt: minutesAgo(10),
      });
      await addScheduled({
        count: NOT_DUE,
        createdAt: minutesAgo(2),
        updatedAt: minutesAgo(1),
      });

      const before: Array<ScheduledRow> = await scheduledExecutions();
      const lost: Array<string> = before
        .slice(0, DUE)
        .map((row: ScheduledRow): string => {
          return row._id;
        });

      await runRequeue();

      const after: Array<ScheduledRow> = await scheduledExecutions();

      expect([...queued].sort()).toEqual([...lost].sort());

      for (const [index, row] of after.slice(0, DUE).entries()) {
        expect(row.status).toBe(RunbookExecutionStatus.Scheduled);
        expect(row.requeueCount).toBe(1);
        expect(row.lastRequeuedAt).not.toBeNull();
        // Its wait is still counted from when it was queued.
        expect(row.updatedAt).toEqual(before[index]!.updatedAt);
      }

      // The 1,000 are as they were: not read, not written.
      expect(after.slice(DUE)).toEqual(before.slice(DUE));
      expect(rowsRead["RunbookExecution"]).toBe(DUE);

      // The next run finds their jobs in the queue, and leaves them be.
      await runRequeue();

      expect(queued).toHaveLength(DUE);
      expect(await scheduledExecutions()).toEqual(after);
    });

    test("with only executions Scheduled a minute ago, a run reads none", async () => {
      await addScheduled({
        count: NOT_DUE,
        createdAt: minutesAgo(2),
        updatedAt: minutesAgo(1),
      });

      const before: Array<ScheduledRow> = await scheduledExecutions();

      await runRequeue();

      expect(rowsRead["RunbookExecution"] || 0).toBe(0);
      expect(queued).toEqual([]);
      expect(await scheduledExecutions()).toEqual(before);
    });

    test("one whose job was lost after it was queued again three times, or a day after it was queued, is failed with why; one whose job still waits is left alone, however long", async () => {
      await addScheduled({
        count: 1,
        createdAt: minutesAgo(3000),
        updatedAt: minutesAgo(30),
        requeueCount: RUNBOOK_LOST_RUN_MAX_REQUEUES,
      });
      await addScheduled({
        count: 1,
        createdAt: minutesAgo(2000),
        updatedAt: minutesAgo(25 * 60),
      });
      await addScheduled({
        count: 1,
        createdAt: minutesAgo(1900),
        updatedAt: minutesAgo(30 * 60),
        requeueCount: RUNBOOK_LOST_RUN_MAX_REQUEUES,
      });

      const [lostAgain, lostLong, waiting]: Array<ScheduledRow> =
        await scheduledExecutions();

      jobsInQueue.add(getRunbookExecutionDeduplicationId(waiting!._id));

      await runRequeue();

      const [lostAgainAfter, lostLongAfter, waitingAfter]: Array<ScheduledRow> =
        await scheduledExecutions();

      expect(lostAgainAfter!.status).toBe(RunbookExecutionStatus.Failed);
      expect(lostAgainAfter!.failureReason).toBe(RUNBOOK_RUN_LOST_AGAIN_REASON);
      expect(lostAgainAfter!.completedAt).not.toBeNull();
      expect(lostAgainAfter!.requeueCount).toBe(lostAgain!.requeueCount);

      expect(lostLongAfter!.status).toBe(RunbookExecutionStatus.Failed);
      expect(lostLongAfter!.failureReason).toBe(
        RUNBOOK_RUN_LOST_TOO_LONG_REASON,
      );
      expect(lostLongAfter!.requeueCount).toBe(lostLong!.requeueCount);

      expect(waitingAfter).toEqual(waiting);
      expect(queued).toEqual([]);
    });
  });

  describe("SecurityPlaybooks:RecoverRuns", () => {
    test("with 1,000 runs queued just now, made after 10 whose job was lost, the first run queues the 10 again", async () => {
      await addRuns({
        count: DUE,
        status: SecurityPlaybookRunStatus.Queued,
        createdAt: minutesAgo(15),
        updatedAt: minutesAgo(10),
      });
      await addRuns({
        count: NOT_DUE,
        status: SecurityPlaybookRunStatus.Queued,
        createdAt: minutesAgo(1),
        updatedAt: new Date(),
      });

      const lost: Array<string> = await runIds({
        status: SecurityPlaybookRunStatus.Queued,
        updatedBefore: new Date(Date.now() - SECURITY_PLAYBOOK_STALE_QUEUED_MS),
      });

      expect(lost).toHaveLength(DUE);

      await SecurityPlaybookEngine.recoverRuns();

      expect(
        addJob.mock.calls
          .map((call: Array<unknown>): string => {
            return (call[3] as { runId: string }).runId;
          })
          .sort(),
      ).toEqual(lost);
      expect(rowsRead["SecurityPlaybookRun"]).toBe(DUE);
    });

    test("with 1,000 runs that spoke a few minutes ago, made after 10 their worker dropped, the first run fails the 10", async () => {
      await addRuns({
        count: DUE,
        status: SecurityPlaybookRunStatus.Running,
        createdAt: minutesAgo(50),
        updatedAt: minutesAgo(45),
      });
      await addRuns({
        count: NOT_DUE,
        status: SecurityPlaybookRunStatus.Running,
        createdAt: minutesAgo(6),
        updatedAt: minutesAgo(5),
      });

      const dropped: Array<string> = await runIds({
        status: SecurityPlaybookRunStatus.Running,
        updatedBefore: new Date(
          Date.now() - SECURITY_PLAYBOOK_STALE_RUNNING_MS,
        ),
      });

      await SecurityPlaybookEngine.recoverRuns();

      expect(
        await runIds({ status: SecurityPlaybookRunStatus.Failed }),
      ).toEqual(dropped);
      expect(
        await runIds({ status: SecurityPlaybookRunStatus.Running }),
      ).toHaveLength(NOT_DUE);
      expect(rowsRead["SecurityPlaybookRun"]).toBe(DUE);
    });

    test("with only runs queued or running as they should be, a run reads none", async () => {
      await addRuns({
        count: NOT_DUE,
        status: SecurityPlaybookRunStatus.Queued,
        createdAt: minutesAgo(1),
        updatedAt: new Date(),
      });
      await addRuns({
        count: NOT_DUE,
        status: SecurityPlaybookRunStatus.Running,
        createdAt: minutesAgo(6),
        updatedAt: minutesAgo(5),
      });

      await SecurityPlaybookEngine.recoverRuns();

      expect(rowsRead["SecurityPlaybookRun"] || 0).toBe(0);
      expect(addJob).not.toHaveBeenCalled();
    });
  });

  describe("AIAgent:RevokeMintedRepositoryTokens", () => {
    test("with 1,000 tokens the host was asked about a minute ago, made before 10 that ended, the first run marks the 10", async () => {
      await addTokens({
        count: NOT_DUE,
        createdAt: minutesAgo(120),
        expiresAt: new Date(Date.now() + 600 * MINUTE_MS),
        revocationAttemptedAt: minutesAgo(1),
      });
      await addTokens({
        count: DUE,
        createdAt: minutesAgo(60),
        expiresAt: minutesAgo(30),
        revocationAttemptedAt: null,
      });

      expect(await CodeRepositoryMintedTokens.revokeEnded()).toBe(DUE);

      expect(await tokensRevoked()).toBe(DUE);
      expect(rowsRead["CodeRepositoryMintedToken"]).toBe(DUE);
    });

    test("with only tokens the host was asked about a minute ago, a run reads none", async () => {
      await addTokens({
        count: NOT_DUE,
        createdAt: minutesAgo(120),
        expiresAt: new Date(Date.now() + 600 * MINUTE_MS),
        revocationAttemptedAt: minutesAgo(1),
      });

      expect(await CodeRepositoryMintedTokens.revokeEnded()).toBe(0);

      expect(rowsRead["CodeRepositoryMintedToken"] || 0).toBe(0);
    });
  });

  // The models these read, as the sweeps select them: a guard against a column renamed under the SQL above.
  test("the columns written above are the models' own", () => {
    for (const [model, columns] of [
      [
        new RunbookExecution(),
        [
          "stuckAfter",
          "stepExecutions",
          "runbookNameSnapshot",
          "startedAt",
          "requeueCount",
          "lastRequeuedAt",
          "failureReason",
          "completedAt",
        ],
      ],
      [new SecurityPlaybookRun(), ["playbookName", "securityCaseId"]],
      [
        new CodeRepositoryMintedToken(),
        ["revocationAttemptedAt", "hostTokenId", "expiresAt"],
      ],
    ] as const) {
      for (const column of columns) {
        expect(model.hasColumn(column)).toBe(true);
      }
    }
  });
});
